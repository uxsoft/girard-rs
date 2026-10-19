//! Answers the Assistant Intercom tools: assistants see each other and
//! message one another, apart from any project.

use serde_json::{Value, json};

use super::peers::{last_request, peer_message, status_name};
use super::*;
use crate::{
    local_server::{self, Sender, ToolCall},
    session::{Delivery, QueuedMessage},
};

impl Workspace {
    pub(super) fn assistant_call(
        &mut self,
        caller: &Entity<Session>,
        call: ToolCall,
        cx: &mut Context<Self>,
    ) -> Result<Value, String> {
        let caller_id = caller.read(cx).id().to_string();
        let name = self.assistant_name(caller.read(cx), cx);
        let peers = self.assistant_sessions(&caller_id, cx);
        match call {
            ToolCall::List => Ok(Value::Array(
                peers.iter().map(|s| self.assistant_entry(s, cx)).collect(),
            )),
            ToolCall::Send { to, message } => {
                let from = Sender::Assistant {
                    name: &name,
                    id: &caller_id,
                };
                self.send_to_peers(&peers, to, from, &message, cx)
            }
            _ => Err("This tool is not available to assistants.".into()),
        }
    }

    /// The registered assistants' sessions that can receive messages, except
    /// `caller`, in sidebar order.
    fn assistant_sessions(&self, caller: &str, cx: &App) -> Vec<Entity<Session>> {
        self.assistants
            .read(cx)
            .entries
            .iter()
            .filter(|e| e.record.session_id != caller)
            .filter_map(|e| self.session_by_id(&e.record.session_id, cx))
            .filter(|s| !s.read(cx).read_only())
            .collect()
    }

    fn assistant_snapshot<'a>(
        &self,
        session: &Session,
        cx: &'a App,
    ) -> Option<&'a crate::assistants::Snapshot> {
        let id = session.record.assistant_id.as_deref()?;
        self.assistants.read(cx).entry_for(id)?.snapshot.as_ref()
    }

    pub(super) fn assistant_name(&self, session: &Session, cx: &App) -> String {
        self.assistant_snapshot(session, cx)
            .map(|s| s.config.name.clone())
            .unwrap_or_else(|| session.record.title.clone())
    }

    fn assistant_entry(&self, session: &Entity<Session>, cx: &App) -> Value {
        let s = session.read(cx);
        let mut entry = json!({
            "id": s.id(),
            "name": self.assistant_name(s, cx),
            "status": status_name(s.status()),
            "folder": s.record.cwd,
        });
        if let Some(snapshot) = self.assistant_snapshot(s, cx) {
            entry["about"] = local_server::excerpt(&snapshot.instructions, 500).into();
        }
        if let Some(request) = last_request(&s.record) {
            entry["last_request"] = request.into();
        }
        entry
    }

    /// Like [`Workspace::deliver_peer_message`], except that an idle assistant
    /// still syncing its repository or loading secrets gets the message
    /// queued; `refresh_assistants` sends it once the assistant can start.
    pub(super) fn deliver_to_assistant(
        &self,
        target: &Entity<Session>,
        from: Sender,
        body: &str,
        cx: &mut Context<Self>,
    ) -> Result<Delivery, String> {
        if self.assistant_waiting(target, cx) {
            self.queue_for_assistant(target, peer_message(from, body), cx);
            return Ok(Delivery::Queued);
        }
        self.deliver_peer_message(target, from, body, cx)
    }

    /// Queues `message` for an assistant that can't start yet;
    /// `refresh_assistants` sends it once the sync ends.
    pub(super) fn queue_for_assistant(
        &self,
        target: &Entity<Session>,
        message: QueuedMessage,
        cx: &mut Context<Self>,
    ) {
        let id = target.read(cx).record.assistant_id.clone();
        target.update(cx, |s, cx| s.enqueue(message, cx));
        if let Some(id) = id {
            self.assistants.update(cx, |h, _| h.notify_when_synced(&id));
        }
    }

    /// Whether an idle assistant can't start a turn yet because its
    /// repository is syncing or its secrets are loading.
    pub(super) fn assistant_waiting(&self, target: &Entity<Session>, cx: &App) -> bool {
        let s = target.read(cx);
        !s.is_busy()
            && (!self.mcp.read(cx).ready()
                || s.record
                    .assistant_id
                    .as_deref()
                    .and_then(|id| self.assistants.read(cx).entry_for(id))
                    .is_some_and(|e| {
                        e.syncing
                            || !e.mcp.read(cx).ready()
                            || (e.snapshot.is_none() && e.error.is_none())
                    }))
    }

    /// Asks an assistant to rebase its repository after Wisp's own rebase hit conflicts.
    pub(super) fn resolve_assistant_conflict(
        &mut self,
        id: &str,
        branch: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(session_id) = self
            .assistants
            .read(cx)
            .entry_for(id)
            .map(|e| e.record.session_id.clone())
        else {
            return;
        };
        let Some(session) = self.session_by_id(&session_id, cx) else {
            return;
        };
        let body = format!(
            "Wisp couldn't sync your repository: your local commits and origin/{branch} have \
diverged and an automatic rebase hit conflicts. Run `git fetch origin` and \
`git rebase origin/{branch}`. Resolve each conflict so both sides' intent survives (memory, \
instructions, skills, configuration), then `git rebase --continue` until the rebase is done and \
the working tree is clean. Then `git push origin {branch}`. Never force-push. Ask the user if a \
conflict is ambiguous."
        );
        if let Err(error) = self.deliver_to_assistant(&session, Sender::Wisp, &body, cx) {
            let title = session.read(cx).record.title.clone();
            window.push_notification(
                format!("Could not ask \"{title}\" to resolve sync conflicts: {error}"),
                cx,
            );
        }
    }
}
