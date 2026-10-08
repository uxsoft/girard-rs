//! Answers the session messaging server: which sessions share a project,
//! and delivering messages between them.

use futures::StreamExt as _;
use serde_json::{Value, json};

use super::*;
use crate::{
    kanban::{self, Stage},
    peers::{self, PeerCall, PeerRequest, PeerServer},
    session::{Delivery, QueuedMessage},
    store::{ChatItem, ChatPresentation},
};

impl Workspace {
    /// Starts the server and the loop handing its requests to the workspace.
    pub(super) fn start_peers(cx: &mut Context<Self>) -> Option<PeerServer> {
        let (tx, mut rx) = futures::channel::mpsc::unbounded::<PeerRequest>();
        let server = match PeerServer::start(tx, crate::wisp_tools::shared(cx)) {
            Ok(server) => server,
            Err(err) => {
                tracing::error!("session messaging server failed to start: {err:#}");
                return None;
            }
        };
        cx.spawn(async move |this, cx| {
            while let Some(PeerRequest {
                caller,
                call,
                reply,
            }) = rx.next().await
            {
                let result = this
                    .update(cx, |this, cx| this.peer_call(&caller, call, cx))
                    .unwrap_or_else(|_| Err("Wisp is closing.".into()));
                reply.send(result).ok();
            }
        })
        .detach();
        Some(server)
    }

    fn peer_call(
        &mut self,
        caller: &str,
        call: PeerCall,
        cx: &mut Context<Self>,
    ) -> Result<Value, String> {
        let caller_session = self
            .sessions
            .iter()
            .find(|s| s.read(cx).id() == caller)
            .cloned()
            .ok_or("Your session is no longer open in Wisp.")?;
        let caller_record = &caller_session.read(cx).record;
        let project_id = caller_record
            .project_id
            .clone()
            .ok_or("Your session does not belong to a project.")?;
        let from_label = caller_record.title.clone();
        let peers = self.peer_sessions(&project_id, caller, cx);
        match call {
            PeerCall::List => Ok(Value::Array(
                peers.iter().map(|s| self.peer_entry(s, cx)).collect(),
            )),
            PeerCall::Send { to, message } => {
                let targets: Vec<(String, Option<Entity<Session>>)> =
                    if to.iter().any(|id| id == "all") {
                        peers
                            .iter()
                            .map(|s| (s.read(cx).id().to_string(), Some(s.clone())))
                            .collect()
                    } else {
                        to.into_iter()
                            .map(|id| {
                                let session = peers.iter().find(|s| s.read(cx).id() == id).cloned();
                                (id, session)
                            })
                            .collect()
                    };
                if targets.is_empty() {
                    return Err("There are no other sessions in this project.".into());
                }
                let results = targets
                    .into_iter()
                    .map(|(id, session)| {
                        let result = match session {
                            Some(session) => self.deliver_peer_message(
                                &session,
                                &from_label,
                                Some(caller),
                                &message,
                                cx,
                            ),
                            None if id == caller => Err("That is your own session.".into()),
                            None => Err("No such session in this project.".into()),
                        };
                        match result {
                            Ok(delivery) => json!({ "id": id, "result": delivery_name(delivery) }),
                            Err(error) => json!({ "id": id, "result": "error", "error": error }),
                        }
                    })
                    .collect();
                Ok(Value::Array(results))
            }
        }
    }

    /// The sessions of `project_id` that can receive messages, except `caller`.
    fn peer_sessions(&self, project_id: &str, caller: &str, cx: &App) -> Vec<Entity<Session>> {
        self.project_sessions(project_id, cx)
            .into_iter()
            .filter(|s| {
                let s = s.read(cx);
                s.id() != caller && !s.read_only()
            })
            .collect()
    }

    fn peer_entry(&self, session: &Entity<Session>, cx: &App) -> Value {
        let s = session.read(cx);
        let r = &s.record;
        let ticket = self.workflow.tickets.iter().find(|t| t.session_id == r.id);
        let kind = if ticket.is_some() {
            "ticket"
        } else if r.project_master {
            "master"
        } else if r.agent_id.is_some() {
            "agent"
        } else {
            "chat"
        };
        let mut entry = json!({
            "id": r.id,
            "title": r.title,
            "kind": kind,
            "status": match s.status() {
                Status::Idle => "idle",
                Status::Working => "working",
                Status::NeedsInput => "needs_input",
                Status::Error => "error",
            },
            "cwd": r.cwd,
        });
        if let Some(ticket) = ticket {
            entry["stage"] = stage_name(ticket.stage).into();
            entry["branch"] = ticket.branch.clone().into();
            entry["description"] = peers::excerpt(&ticket.prompt, 1000).into();
        }
        if let Some(plan) = session_plan(r) {
            entry["plan"] = peers::excerpt(&plan, 1500).into();
        }
        if let Some(request) = r.items.iter().rev().find_map(|i| match i {
            ChatItem::User { text, .. } | ChatItem::ImplementationRequest { text } => Some(text),
            _ => None,
        }) {
            entry["last_request"] = peers::excerpt(peers::message_body(request), 300).into();
        }
        entry
    }

    /// Delivers `body` to `target` from session `from_id` (or Wisp itself).
    pub(super) fn deliver_peer_message(
        &self,
        target: &Entity<Session>,
        from_label: &str,
        from_id: Option<&str>,
        body: &str,
        cx: &mut Context<Self>,
    ) -> Result<Delivery, String> {
        let message = QueuedMessage {
            text: format!("{}\n{body}", peers::message_header(from_label, from_id)),
            presentation: Some(ChatPresentation::SessionMessage {
                from: from_label.to_string(),
            }),
        };
        let spawn = self.spawn_context(target, cx);
        if !target.read(cx).is_busy()
            && let Err(error) = &spawn
        {
            return Err(error.clone());
        }
        target.update(cx, |s, cx| s.deliver(message, spawn.as_ref().ok(), cx))
    }

    /// Tells the project's Planning and In Progress tickets that `merged`
    /// landed on its target, so they rebase.
    pub(super) fn announce_merge(
        &self,
        merged: &kanban::Ticket,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let target = merged.target.as_deref().unwrap_or("the target branch");
        let body = format!(
            "Ticket \"{}\" was just merged into {target}. Rebase your branch onto {target} now \
(it is already updated locally), resolve any conflicts, re-run relevant checks, then continue \
your current task.",
            merged.title
        );
        let sessions: Vec<_> = rebase_targets(&self.workflow.tickets, merged)
            .filter_map(|t| self.ticket_session(t, cx))
            .collect();
        for session in sessions {
            if session.read(cx).read_only() {
                continue;
            }
            if let Err(error) = self.deliver_peer_message(&session, "Wisp", None, &body, cx) {
                let title = session.read(cx).record.title.clone();
                window
                    .push_notification(format!("Could not ask \"{title}\" to rebase: {error}"), cx);
            }
        }
    }
}

/// The tickets to tell that `merged` landed: the rest of its project's
/// Planning and In Progress tickets.
fn rebase_targets<'a>(
    tickets: &'a [kanban::Ticket],
    merged: &'a kanban::Ticket,
) -> impl Iterator<Item = &'a kanban::Ticket> {
    tickets.iter().filter(|t| {
        t.id != merged.id
            && t.project_id == merged.project_id
            && !t.deletion_pending
            && matches!(t.stage, Stage::Planning | Stage::InProgress)
    })
}

fn delivery_name(delivery: Delivery) -> &'static str {
    match delivery {
        Delivery::DeliveredNow => "delivered_now",
        Delivery::StartedTurn => "started_turn",
        Delivery::Queued => "queued",
    }
}

fn stage_name(stage: Stage) -> &'static str {
    match stage {
        Stage::Todo => "todo",
        Stage::Planning => "planning",
        Stage::InProgress => "in_progress",
        Stage::Merge => "merge",
        Stage::Done => "done",
    }
}

/// The session's proposed or approved plan.
fn session_plan(r: &store::SessionRecord) -> Option<String> {
    if let Some(plan) = &r.final_plan {
        return Some(crate::plan_text::parse(plan, false).display);
    }
    match r.items.get(r.approved_plan_item?)? {
        ChatItem::Plan { input, .. } => input
            .get("plan")
            .and_then(Value::as_str)
            .map(str::to_string),
        ChatItem::Assistant { text, .. } => Some(crate::plan_text::parse(text, false).display),
        _ => None,
    }
    .filter(|plan| !plan.trim().is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::{ProjectRecord, SessionDefaults};

    #[::core::prelude::v1::test]
    fn merge_notice_goes_to_active_tickets_of_the_same_project() {
        let project = ProjectRecord::new("P".into(), "/tmp/p".into());
        let other = ProjectRecord::new("Q".into(), "/tmp/q".into());
        let ticket = |project: &ProjectRecord, title: &str, stage| {
            let mut t = kanban::Ticket::new(
                project,
                title.into(),
                String::new(),
                SessionDefaults::default(),
            );
            t.stage = stage;
            t
        };
        let merged = ticket(&project, "merged", Stage::Done);
        let mut deleting = ticket(&project, "deleting", Stage::InProgress);
        deleting.deletion_pending = true;
        let tickets = vec![
            merged.clone(),
            ticket(&project, "todo", Stage::Todo),
            ticket(&project, "planning", Stage::Planning),
            ticket(&project, "progress", Stage::InProgress),
            ticket(&project, "merging", Stage::Merge),
            ticket(&project, "done", Stage::Done),
            ticket(&other, "elsewhere", Stage::InProgress),
            deleting,
        ];
        let titles: Vec<_> = rebase_targets(&tickets, &merged)
            .map(|t| t.title.as_str())
            .collect();
        assert_eq!(titles, ["planning", "progress"]);
    }

    #[::core::prelude::v1::test]
    fn plan_prefers_the_proposal_then_the_approved_item() {
        let project = ProjectRecord::new("P".into(), "/tmp/p".into());
        let mut r = store::SessionRecord::new(&project, SessionDefaults::default());
        assert_eq!(session_plan(&r), None);
        r.items.push(ChatItem::Plan {
            request_id: "p".into(),
            input: json!({ "plan": "Approved steps" }),
            decision: store::Decision::Allowed,
        });
        r.approved_plan_item = Some(0);
        assert_eq!(session_plan(&r).as_deref(), Some("Approved steps"));
        r.final_plan = Some("Newer proposal".into());
        assert_eq!(session_plan(&r).as_deref(), Some("Newer proposal"));
    }
}
