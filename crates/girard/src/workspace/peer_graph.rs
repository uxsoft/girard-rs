//! Answers the Microsoft 365 tools. Reads go straight to Graph; a tool that
//! sends, posts or changes something first shows the user what it would do
//! in a card in the caller's chat (an MCP request item marked `graph`), and
//! runs only once they approve.

use futures::{FutureExt as _, channel::oneshot, future::BoxFuture};
use serde_json::{Value, json};

use super::peer_mcp::PeerReply;
use super::*;
use crate::{
    graph,
    graph_card::GraphRequestView,
    local_server::{GraphCall, decision_timeout},
};

/// A write waiting for the user's approval.
pub(super) struct PendingGraph {
    session: WeakEntity<Session>,
    call: GraphCall,
    reply: oneshot::Sender<Result<Value, String>>,
}

/// The request ids of Microsoft 365 approvals start with this.
pub(super) const REQUEST_PREFIX: &str = "graph-";

impl Workspace {
    pub(super) fn graph_call(
        &mut self,
        caller: &Entity<Session>,
        call: GraphCall,
        patient: bool,
        cx: &mut Context<Self>,
    ) -> PeerReply {
        let Some(spec) = graph::api::spec(call.tool) else {
            return PeerReply::Now(Err(format!("Unknown tool: {}", call.tool)));
        };
        if !spec.write {
            return PeerReply::Later(run(call));
        }
        let view = GraphRequestView::new(call.tool, spec.area, &call.args);
        let request_id = format!("{REQUEST_PREFIX}{}", uuid::Uuid::new_v4().simple());
        let (reply, answer) = oneshot::channel();
        let (gone, abandoned) = oneshot::channel::<()>();
        self.pending_graph.insert(
            request_id.clone(),
            PendingGraph {
                session: caller.downgrade(),
                call,
                reply,
            },
        );
        caller.update(cx, |s, cx| {
            s.push_mcp_request(request_id.clone(), view.to_value(), cx)
        });
        cx.spawn(async move |this, cx| {
            let timer = cx.background_executor().timer(decision_timeout(patient));
            let expired = matches!(
                futures::future::select(abandoned, timer).await,
                futures::future::Either::Right(_)
            );
            this.update(cx, |this, cx| {
                this.graph_request_ended(&request_id, expired, cx)
            })
            .ok();
        })
        .detach();
        PeerReply::Later(
            async move {
                // Dropped with this future when the harness gives up on the
                // call, which ends the request.
                let _gone = gone;
                answer
                    .await
                    .unwrap_or_else(|_| Err("The request was cancelled.".into()))
            }
            .boxed(),
        )
    }

    /// Ends an approval the user didn't answer.
    fn graph_request_ended(&mut self, request_id: &str, expired: bool, cx: &mut Context<Self>) {
        let Some(pending) = self.pending_graph.remove(request_id) else {
            return;
        };
        if expired {
            pending
                .reply
                .send(Ok(json!({
                    "status": "cancelled",
                    "reason": "The user didn't answer in time.",
                })))
                .ok();
        }
        if let Some(session) = pending.session.upgrade() {
            session.update(cx, |s, cx| s.cancel_mcp_request(request_id, cx));
        }
    }

    /// Runs the write the user approved, or tells the agent they didn't.
    pub(super) fn graph_decided(&mut self, request_id: &str, allow: bool, cx: &mut Context<Self>) {
        let Some(PendingGraph { call, reply, .. }) = self.pending_graph.remove(request_id) else {
            return;
        };
        if !allow {
            reply
                .send(Ok(json!({
                    "status": "declined",
                    "note": "The user declined. Don't retry; ask what they'd like instead.",
                })))
                .ok();
            return;
        }
        let answer = run(call);
        cx.background_executor()
            .spawn(async move {
                reply.send(answer.await).ok();
            })
            .detach();
    }
}

/// Calls Graph on the tokio runtime.
fn run(call: GraphCall) -> BoxFuture<'static, Result<Value, String>> {
    async move {
        let GraphCall { tool, args } = call;
        crate::runtime::on_tokio(async move { Ok(graph::api::run(tool, args).await) })
            .await
            .unwrap_or_else(|err| Err(format!("{err:#}")))
    }
    .boxed()
}
