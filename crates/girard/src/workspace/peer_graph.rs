//! Answers the Microsoft 365 tools. Reads go straight to Graph; a tool that
//! sends, posts or changes something first shows the user what it would do
//! in a card in the caller's chat (an MCP request item marked `graph`), and
//! runs only once they approve.

use futures::{FutureExt as _, future::BoxFuture};
use serde_json::{Value, json};

use super::ask_user::{Asked, Pending};
use super::peer_mcp::PeerReply;
use super::*;
use crate::{graph, graph_card::GraphRequestView, local_server::GraphCall};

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
        self.ask(
            caller,
            REQUEST_PREFIX,
            Asked::Graph(call),
            patient,
            |s, id, cx| s.push_mcp_request(id, view.to_value(), cx),
            cx,
        )
    }

    /// Runs the write the user approved, or tells the agent they didn't.
    pub(super) fn graph_decided(&mut self, request_id: &str, allow: bool, cx: &mut Context<Self>) {
        let Some(Pending {
            asked: Asked::Graph(call),
            reply,
            ..
        }) = self.take_ask(request_id, |a| matches!(a, Asked::Graph(_)))
        else {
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
