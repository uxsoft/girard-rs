//! Requests that wait for the user in a card in the caller's chat: changes
//! to MCP servers, Microsoft 365 writes and computer access. Each answers the
//! agent once the user has, or ends when the harness gives up on the call or
//! the user doesn't answer in time.

use futures::{FutureExt as _, channel::oneshot};
use serde_json::{Value, json};

use super::peer_mcp::{PeerReply, PlannedChange};
use super::*;
use crate::local_server::{GraphCall, decision_timeout};

/// What a request asks the user for.
pub(super) enum Asked {
    Mcp(PlannedChange),
    Graph(GraphCall),
    /// Computer access for every app the session gets on Allow: those it has,
    /// and the new ones.
    Computer {
        apps: Vec<String>,
    },
}

/// A request waiting for the user's answer.
pub(super) struct Pending {
    pub(super) session: WeakEntity<Session>,
    pub(super) asked: Asked,
    pub(super) reply: oneshot::Sender<Result<Value, String>>,
}

impl Workspace {
    /// Asks the user for `asked` in the card `show` pushes onto the caller's
    /// chat with the request's id, which starts with `prefix`. Answers once
    /// the user has, or the request was abandoned or timed out.
    pub(super) fn ask(
        &mut self,
        caller: &Entity<Session>,
        prefix: &str,
        asked: Asked,
        patient: bool,
        show: impl FnOnce(&mut Session, String, &mut Context<Session>),
        cx: &mut Context<Self>,
    ) -> PeerReply {
        let request_id = format!("{prefix}{}", uuid::Uuid::new_v4().simple());
        let (reply, answer) = oneshot::channel();
        let (gone, abandoned) = oneshot::channel::<()>();
        self.pending_asks.insert(
            request_id.clone(),
            Pending {
                session: caller.downgrade(),
                asked,
                reply,
            },
        );
        caller.update(cx, |s, cx| show(s, request_id.clone(), cx));
        cx.spawn(async move |this, cx| {
            let timer = cx.background_executor().timer(decision_timeout(patient));
            let expired = matches!(
                futures::future::select(abandoned, timer).await,
                futures::future::Either::Right(_)
            );
            this.update(cx, |this, cx| this.ask_ended(&request_id, expired, cx))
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

    /// Takes the request `request_id` out of the waiting ones if it asked
    /// what `kind` accepts. One of another kind stays waiting, its card and
    /// its caller's answer untouched.
    pub(super) fn take_ask(
        &mut self,
        request_id: &str,
        kind: impl FnOnce(&Asked) -> bool,
    ) -> Option<Pending> {
        let pending = self.pending_asks.get(request_id)?;
        if !kind(&pending.asked) {
            tracing::warn!("{request_id} was answered as a request of another kind");
            return None;
        }
        self.pending_asks.remove(request_id)
    }

    /// Ends a request the user didn't answer: the harness gave up on it, or
    /// it waited too long.
    fn ask_ended(&mut self, request_id: &str, expired: bool, cx: &mut Context<Self>) {
        let Some(pending) = self.pending_asks.remove(request_id) else {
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
}

#[cfg(test)]
mod tests;
