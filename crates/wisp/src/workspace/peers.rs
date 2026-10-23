//! Answers the session messaging server: which sessions share a project,
//! and delivering messages between them. Assistants are answered in
//! `peer_assistants`, the MCP Servers tools in `peer_mcp`.

use futures::StreamExt as _;
use serde_json::{Value, json};

use super::peer_mcp::PeerReply;
use super::*;
use crate::{
    kanban::{self, Stage},
    local_server::{self, LocalServer, Scope, Sender, ToolCall, ToolRequest},
    session::{Delivery, QueuedMessage},
    store::{ChatItem, ChatPresentation},
};

impl Workspace {
    /// Starts the server and the loop handing its requests to the workspace.
    pub(super) fn start_peers(cx: &mut Context<Self>) -> Option<LocalServer> {
        let (tx, mut rx) = futures::channel::mpsc::unbounded::<ToolRequest>();
        let server = match LocalServer::start(tx, crate::wisp_tools::shared(cx)) {
            Ok(server) => server,
            Err(err) => {
                tracing::error!("session messaging server failed to start: {err:#}");
                return None;
            }
        };
        cx.spawn(async move |this, cx| {
            while let Some(ToolRequest {
                caller,
                scope,
                call,
                reply,
            }) = rx.next().await
            {
                let result = this
                    .update(cx, |this, cx| this.peer_call(&caller, scope, call, cx))
                    .unwrap_or_else(|_| PeerReply::Now(Err("Wisp is closing.".into())));
                match result {
                    PeerReply::Now(result) => {
                        reply.send(result).ok();
                    }
                    // Answered once the user or a probe has, unless the
                    // harness gives up on the call first; dropping the
                    // future then tells whoever waits on it.
                    PeerReply::Later(answer) => cx
                        .background_executor()
                        .spawn(async move {
                            let mut reply = reply;
                            let outcome =
                                match futures::future::select(reply.cancellation(), answer).await {
                                    futures::future::Either::Left(_) => None,
                                    futures::future::Either::Right((result, _)) => Some(result),
                                };
                            if let Some(result) = outcome {
                                reply.send(result).ok();
                            }
                        })
                        .detach(),
                }
            }
        })
        .detach();
        Some(server)
    }

    fn peer_call(
        &mut self,
        caller: &str,
        scope: Scope,
        call: ToolCall,
        cx: &mut Context<Self>,
    ) -> PeerReply {
        let Some(caller_session) = self.session_by_id(caller, cx) else {
            return PeerReply::Now(Err("Your session is no longer open in Wisp.".into()));
        };
        let assistant = caller_session.read(cx).record.assistant_id.is_some();
        match (scope, assistant) {
            (Scope::Assistants, true) | (Scope::Project, false) => {}
            _ => {
                return PeerReply::Now(Err("This tool is not available to your session.".into()));
            }
        }
        match call {
            ToolCall::Mcp(call) => self.mcp_call(&caller_session, call, cx),
            ToolCall::WebSearch { query, max_results } => {
                PeerReply::Later(crate::search_tool::search_call(
                    crate::search_tool::provider(cx),
                    query,
                    max_results,
                ))
            }
            call => PeerReply::Now(self.peer_call_now(&caller_session, caller, scope, call, cx)),
        }
    }

    fn peer_call_now(
        &mut self,
        caller_session: &Entity<Session>,
        caller: &str,
        scope: Scope,
        call: ToolCall,
        cx: &mut Context<Self>,
    ) -> Result<Value, String> {
        match call {
            ToolCall::ScheduleWakeup { .. }
            | ToolCall::ListWakeups
            | ToolCall::CancelWakeup { .. } => self.wakeup_call(caller_session, call, cx),
            // Projects and assistants each have a canvas of their own.
            ToolCall::OpenMarkdown { path } => {
                let caller_record = &caller_session.read(cx).record;
                let path = markdown_file(&path, &caller_record.cwd)?;
                let canvas = super::canvas_panel::session_canvas_scope(caller_record);
                let visible = self.open_markdown(canvas, path.clone(), cx);
                Ok(json!({ "opened": path, "visible": visible }))
            }
            // Global skills are the same for every session.
            ToolCall::ListSkills => {
                let hub = crate::skills::hub(cx);
                hub.update(cx, |hub, cx| hub.reload(cx));
                let skills = hub.read(cx).skills();
                Ok(Value::Array(
                    skills
                        .iter()
                        .map(|s| {
                            json!({
                                "name": s.name,
                                "description": s.description,
                                "enabled": s.enabled,
                                "path": s.path,
                                "files": s.files,
                            })
                        })
                        .collect(),
                ))
            }
            ToolCall::SaveSkill {
                name,
                description,
                body,
                files,
            } => {
                let existed = crate::skills::exists(&name);
                let current = crate::skills::get(&name);
                let rewrite = description.is_some() || body.is_some();
                let (path, written, removed) = crate::skills::change(cx, || {
                    let path = if rewrite {
                        let (description, body) = match (current, description, body) {
                            (Some(s), d, b) => (d.unwrap_or(s.description), b.unwrap_or(s.body)),
                            (None, Some(d), Some(b)) => (d, b),
                            (None, ..) => anyhow::bail!(
                                "A new skill needs both a `description` and a `body`."
                            ),
                        };
                        crate::skills::save(&name, &description, &body)?
                    } else {
                        anyhow::ensure!(
                            existed,
                            "There is no skill named {name}. Give its `description` and `body` \
                             to create it."
                        );
                        crate::skills::dir().join(&name).join("SKILL.md")
                    };
                    let (written, removed) = if files.is_empty() {
                        (0, 0)
                    } else {
                        crate::skills::save_files(&name, &files)?
                    };
                    Ok((path, written, removed))
                })
                .map_err(|e| format!("{e:#}"))?;
                let created = !existed && crate::skills::exists(&name);
                if created {
                    self.allow_created_skill(caller_session, &name, cx);
                }
                let enabled = crate::skills::get(&name).is_some_and(|s| s.enabled);
                Ok(json!({
                    "saved": name,
                    "path": path,
                    "created": created,
                    "files_written": written,
                    "files_removed": removed,
                    "enabled": enabled,
                }))
            }
            ToolCall::List | ToolCall::Send { .. } if scope == Scope::Assistants => {
                self.assistant_call(caller_session, call, cx)
            }
            ToolCall::List | ToolCall::Send { .. } => {
                self.intercom_call(caller_session, caller, call, cx)
            }
            ToolCall::ListTickets { .. }
            | ToolCall::CreateTicket { .. }
            | ToolCall::EditTicket { .. } => {
                let project_id = project_of(caller_session, cx)?;
                self.ticket_call(&project_id, call, cx)
            }
            // Answered later, in `peer_call`.
            ToolCall::Mcp(_) | ToolCall::WebSearch { .. } => {
                Err("This tool is not available to your session.".into())
            }
        }
    }

    /// Agent Intercom: the other sessions of the caller's project.
    /// Lets the session that created skill `name` use it: its assistant's or
    /// agent's narrowed list of skills gains it, until the user turns it off.
    fn allow_created_skill(
        &mut self,
        caller_session: &Entity<Session>,
        name: &str,
        cx: &mut Context<Self>,
    ) {
        let record = &caller_session.read(cx).record;
        if let Some(id) = record.assistant_id.clone() {
            self.assistants
                .update(cx, |hub, cx| hub.allow_skill(&id, name.to_string(), cx));
        } else if let Some(id) = record.setup.agent.clone()
            && let Err(error) = crate::agents::change(cx, || crate::agents::allow_skill(&id, name))
        {
            tracing::warn!("Cannot allow skill {name} for agent {id}: {error:#}");
        }
    }

    fn intercom_call(
        &mut self,
        caller_session: &Entity<Session>,
        caller: &str,
        call: ToolCall,
        cx: &mut Context<Self>,
    ) -> Result<Value, String> {
        let project_id = project_of(caller_session, cx)?;
        let from_label = caller_session.read(cx).record.title.clone();
        let peers = self.peer_sessions(&project_id, caller, cx);
        match call {
            ToolCall::Send { to, message } => {
                let from = Sender::Session {
                    name: &from_label,
                    id: caller,
                };
                self.send_to_peers(&peers, to, from, &message, cx)
            }
            _ => Ok(Value::Array(
                peers.iter().map(|s| self.peer_entry(s, cx)).collect(),
            )),
        }
    }

    /// Delivers `message` to the sessions of `peers` that `to` names, or to
    /// all of them for "all", with a result per target.
    pub(super) fn send_to_peers(
        &self,
        peers: &[Entity<Session>],
        to: Vec<String>,
        from: Sender,
        message: &str,
        cx: &mut Context<Self>,
    ) -> Result<Value, String> {
        let (caller, assistants) = match from {
            Sender::Session { id, .. } => (id, false),
            Sender::Assistant { id, .. } => (id, true),
            Sender::Wisp | Sender::Wakeup | Sender::Automation { .. } => ("", false),
        };
        let targets: Vec<(String, Option<Entity<Session>>)> = if to.iter().any(|id| id == "all") {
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
            return Err(if assistants {
                "There are no other assistants."
            } else {
                "There are no other sessions in this project."
            }
            .into());
        }
        let results = targets
            .into_iter()
            .map(|(id, session)| {
                let result = match session {
                    Some(session) if assistants => {
                        self.deliver_to_assistant(&session, from, message, cx)
                    }
                    Some(session) => self.deliver_peer_message(&session, from, message, cx),
                    None if id == caller && assistants => Err("That is you.".into()),
                    None if id == caller => Err("That is your own session.".into()),
                    None if assistants => Err("No such assistant.".into()),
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
        } else if r.project_orchestrator {
            "orchestrator"
        } else {
            "chat"
        };
        let mut entry = json!({
            "id": r.id,
            "title": r.title,
            "kind": kind,
            "status": status_name(s.status()),
            "cwd": r.cwd,
        });
        if let Some(ticket) = ticket {
            entry["stage"] = ticket.stage.id().into();
            entry["branch"] = ticket.branch.clone().into();
            entry["description"] = local_server::excerpt(&ticket.prompt, 1000).into();
        }
        if let Some(plan) = session_plan(r) {
            entry["plan"] = local_server::excerpt(&plan, 1500).into();
        }
        if let Some(request) = last_request(r) {
            entry["last_request"] = request.into();
        }
        entry
    }

    /// Delivers `body` to `target` from `from`.
    pub(super) fn deliver_peer_message(
        &self,
        target: &Entity<Session>,
        from: Sender,
        body: &str,
        cx: &mut Context<Self>,
    ) -> Result<Delivery, String> {
        let message = peer_message(from, body);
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
            if let Err(error) = self.deliver_peer_message(&session, Sender::Wisp, &body, cx) {
                let title = session.read(cx).record.title.clone();
                window
                    .push_notification(format!("Could not ask \"{title}\" to rebase: {error}"), cx);
            }
        }
    }
}

/// The tickets to tell that `merged` landed: the rest of its project's
/// Planning, In Progress and Code Review tickets.
fn rebase_targets<'a>(
    tickets: &'a [kanban::Ticket],
    merged: &'a kanban::Ticket,
) -> impl Iterator<Item = &'a kanban::Ticket> {
    tickets.iter().filter(|t| {
        t.id != merged.id
            && t.project_id == merged.project_id
            && !t.deletion_pending
            && !t.remote
            && matches!(
                t.stage,
                Stage::Planning | Stage::InProgress | Stage::CodeReview
            )
    })
}

/// `body` as delivered from `from`: headed for the agent, labelled in the chat.
/// The project of a session calling the project tools.
fn project_of(session: &Entity<Session>, cx: &App) -> Result<String, String> {
    session
        .read(cx)
        .record
        .project_id
        .clone()
        .ok_or_else(|| "Your session does not belong to a project.".into())
}

pub(super) fn peer_message(from: Sender, body: &str) -> QueuedMessage {
    QueuedMessage {
        text: format!("{}\n{body}", local_server::message_header(from)),
        presentation: Some(match from {
            Sender::Wakeup => ChatPresentation::WakeupCall,
            Sender::Automation { name } => ChatPresentation::AutomationRun {
                name: name.to_string(),
            },
            from => ChatPresentation::SessionMessage {
                from: from.name().to_string(),
            },
        }),
        attachments: Vec::new(),
    }
}

pub(super) fn status_name(status: Status) -> &'static str {
    match status {
        Status::Idle => "idle",
        Status::Working => "working",
        Status::NeedsInput => "needs_input",
        Status::Error => "error",
    }
}

/// The session's latest request, shortened, without a message header.
pub(super) fn last_request(r: &store::SessionRecord) -> Option<String> {
    r.items
        .last_request()
        .map(|text| local_server::excerpt(local_server::message_body(text), 300))
}

fn delivery_name(delivery: Delivery) -> &'static str {
    match delivery {
        Delivery::DeliveredNow => "delivered_now",
        Delivery::StartedTurn => "started_turn",
        Delivery::Queued => "queued",
    }
}

/// The session's proposed or approved plan.
fn session_plan(r: &store::SessionRecord) -> Option<String> {
    if let Some(plan) = &r.final_plan {
        return Some(crate::plan_text::parse(plan, false).display);
    }
    match r.items.approved_plan(r.approved_plan_item?)? {
        ChatItem::Plan { input, .. } => input
            .get("plan")
            .and_then(Value::as_str)
            .map(str::to_string),
        ChatItem::Assistant { text, .. } => Some(crate::plan_text::parse(text, false).display),
        _ => None,
    }
    .filter(|plan| !plan.trim().is_empty())
}

/// The readable file `path` names, resolved against `cwd`.
fn markdown_file(path: &str, cwd: &std::path::Path) -> Result<PathBuf, String> {
    let resolved =
        crate::markdown::local_path(path, cwd).ok_or("`path` must be a file path, not a URL.")?;
    let meta =
        std::fs::metadata(&resolved).map_err(|_| format!("No file at {}.", resolved.display()))?;
    if !meta.is_file() {
        return Err(format!("{} is not a file.", resolved.display()));
    }
    if meta.len() > crate::canvas::markdown_viewer::MAX_FILE_BYTES {
        return Err(format!("{} is larger than 5 MB.", resolved.display()));
    }
    // Keep one tab per file however the agent spells its path.
    Ok(std::fs::canonicalize(&resolved).unwrap_or(resolved))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::{AgentSetup, ProjectRecord};

    #[::core::prelude::v1::test]
    fn merge_notice_goes_to_active_tickets_of_the_same_project() {
        let project = ProjectRecord::new("P".into(), "/tmp/p".into());
        let other = ProjectRecord::new("Q".into(), "/tmp/q".into());
        let ticket = |project: &ProjectRecord, title: &str, stage| {
            let mut t =
                kanban::Ticket::new(project, title.into(), String::new(), AgentSetup::default());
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
        let mut r = store::SessionRecord::new(&project, AgentSetup::default());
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
