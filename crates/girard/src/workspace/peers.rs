//! Answers the session messaging server: which sessions share a project,
//! and delivering messages between them. The MCP Servers tools are answered
//! in `peer_mcp`.

use futures::{FutureExt as _, StreamExt as _, channel::oneshot};
use serde_json::{Value, json};
use std::fs::File;
use std::path::Path;

use super::peer_mcp::PeerReply;
use super::*;
use crate::{
    local_server::{self, LocalServer, Sender, ToolCall, ToolRequest},
    session::{Delivery, QueuedMessage},
    store::{ChatItem, ChatPresentation},
};

impl Workspace {
    /// Starts the server and the loop handing its requests to the workspace.
    pub(super) fn start_peers(cx: &mut Context<Self>) -> Option<LocalServer> {
        let (tx, mut rx) = futures::channel::mpsc::unbounded::<ToolRequest>();
        let server = match LocalServer::start(tx, crate::girard_tools::shared(cx)) {
            Ok(server) => server,
            Err(err) => {
                tracing::error!("session messaging server failed to start: {err:#}");
                return None;
            }
        };
        cx.spawn(async move |this, cx| {
            while let Some(ToolRequest {
                caller,
                call,
                patient,
                reply,
            }) = rx.next().await
            {
                let result = this
                    .update(cx, |this, cx| this.peer_call(&caller, call, patient, cx))
                    .unwrap_or_else(|_| PeerReply::Now(Err("Girard is closing.".into())));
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

    /// Answers session `caller`'s `call`; `patient` when it runs as an MCP
    /// task, so a card may wait for the user much longer.
    pub(super) fn peer_call(
        &mut self,
        caller: &str,
        call: ToolCall,
        patient: bool,
        cx: &mut Context<Self>,
    ) -> PeerReply {
        let Some(caller_session) = self.session_by_id(caller, cx) else {
            return PeerReply::Now(Err("Your session is no longer open in Girard.".into()));
        };
        match call {
            ToolCall::Mcp(call) => self.mcp_call(&caller_session, call, patient, cx),
            ToolCall::Graph(call) => self.graph_call(&caller_session, call, patient, cx),
            ToolCall::Computer(call) => self.computer_call(&caller_session, call, patient, cx),
            ToolCall::Browser(call) => self.browser_call(&caller_session, call, cx),
            ToolCall::AskUser { questions } => {
                self.question_call(&caller_session, questions, patient, cx)
            }
            ToolCall::WebSearch { query, max_results } => {
                PeerReply::Later(crate::search_tool::search_call(
                    crate::search_tool::provider(cx),
                    query,
                    max_results,
                ))
            }
            // Writes that attach files answer once they're copied.
            ToolCall::ListTickets { .. }
            | ToolCall::CreateTicket { .. }
            | ToolCall::EditTicket { .. } => match project_of(&caller_session, cx) {
                Ok(project_id) => {
                    let cwd = caller_session.read(cx).record.cwd.clone();
                    self.ticket_call(&project_id, &cwd, call, cx)
                }
                Err(error) => PeerReply::Now(Err(error)),
            },
            ToolCall::OpenDocument { path } => {
                self.document_call(&caller_session, path, DocumentUse::Open, cx)
            }
            ToolCall::ReadDocument {
                path,
                offset,
                max_chars,
            } => {
                let page = DocumentUse::Read { offset, max_chars };
                self.document_call(&caller_session, path, page, cx)
            }
            call => PeerReply::Now(self.peer_call_now(&caller_session, caller, call, cx)),
        }
    }

    /// Reads an Office document for `caller` off the main thread, and shows
    /// it in the caller's canvas when it asked to open it. A sandboxed agent
    /// gets only files in its working directory, as the answer tells what is
    /// in them.
    fn document_call(
        &mut self,
        caller: &Entity<Session>,
        path: String,
        purpose: DocumentUse,
        cx: &mut Context<Self>,
    ) -> PeerReply {
        let sandboxed = self.is_sandboxed(caller, cx);
        let record = &caller.read(cx).record;
        let canvas = super::canvas_panel::session_canvas_scope(record);
        let cwd = record.cwd.clone();
        let opens = matches!(purpose, DocumentUse::Open);
        // The answer is made there too, and the document dropped: a workbook
        // may have millions of cells.
        let read = cx.background_executor().spawn(async move {
            let (path, document) = if sandboxed {
                let (path, file) = open_caller_file(&path, &cwd)?;
                let document = crate::office::load_file(&path, file);
                (path, document)
            } else {
                let path = document_path(&path, &cwd)?;
                let document = crate::office::load(&path);
                (path, document)
            };
            let document = document.map_err(|e| e.to_string())?;
            let kind = document.kind().name();
            let answer = match purpose {
                DocumentUse::Open => json!({
                    "opened": path,
                    "kind": kind,
                    "summary": document.summary(),
                }),
                DocumentUse::Read { offset, max_chars } => {
                    let page = document.text(offset, max_chars);
                    json!({
                        "path": path,
                        "kind": kind,
                        "text": page.text,
                        "next_offset": page.next_offset,
                    })
                }
            };
            Ok::<_, String>((path, answer))
        });
        if !opens {
            return PeerReply::Later(async move { Ok(read.await?.1) }.boxed());
        }
        let (tx, rx) = oneshot::channel();
        cx.spawn(async move |this, cx| {
            let result = match read.await {
                Err(e) => Err(e),
                // The harness gave up on the call.
                Ok(_) if tx.is_canceled() => return,
                Ok((path, mut answer)) => this
                    .update(cx, |this, cx| {
                        answer["visible"] = this.open_markdown(canvas, path, cx).into();
                        answer
                    })
                    .map_err(|_| "Girard is closing.".to_string()),
            };
            tx.send(result).ok();
        })
        .detach();
        PeerReply::Later(
            async move {
                rx.await
                    .unwrap_or_else(|_| Err("Girard is closing.".into()))
            }
            .boxed(),
        )
    }

    fn peer_call_now(
        &mut self,
        caller_session: &Entity<Session>,
        caller: &str,
        call: ToolCall,
        cx: &mut Context<Self>,
    ) -> Result<Value, String> {
        match call {
            ToolCall::PublishHomeBrief(brief) => {
                let automation = caller_session
                    .read(cx)
                    .record
                    .automation_id()
                    .map(str::to_owned);
                if automation.is_none() || automation != self.settings.home.automation_id {
                    return Err("Only the Home brief automation publishes to Home.".into());
                }
                let events = brief.events.len();
                let needs_you = brief.needs_you.len();
                self.home
                    .update(cx, |home, cx| home.publish(brief, cx))
                    .map_err(|e| format!("Couldn't save the brief: {e:#}"))?;
                Ok(json!({ "published": true, "events": events, "needs_you": needs_you }))
            }
            ToolCall::ScheduleWakeup { .. }
            | ToolCall::ListWakeups
            | ToolCall::CancelWakeup { .. } => self.wakeup_call(caller_session, call, cx),
            // Each project has a canvas of its own.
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
            ToolCall::List | ToolCall::Send { .. } => {
                self.intercom_call(caller_session, caller, call, cx)
            }
            // Answered in `peer_call`.
            ToolCall::Mcp(_)
            | ToolCall::Graph(_)
            | ToolCall::Computer(_)
            | ToolCall::Browser(_)
            | ToolCall::WebSearch { .. }
            | ToolCall::AskUser { .. }
            | ToolCall::ListTickets { .. }
            | ToolCall::CreateTicket { .. }
            | ToolCall::EditTicket { .. }
            | ToolCall::OpenDocument { .. }
            | ToolCall::ReadDocument { .. } => {
                Err("This tool is not available to your session.".into())
            }
        }
    }

    /// Shows an `ask_user` call's questions in the caller's question card
    /// and answers once the user has, or the question closed, the
    /// harness gave up on the call, or it waited too long.
    fn question_call(
        &mut self,
        caller: &Entity<Session>,
        questions: Value,
        patient: bool,
        cx: &mut Context<Self>,
    ) -> PeerReply {
        let request_id = format!("ask-{}", uuid::Uuid::new_v4().simple());
        let answer = match caller.update(cx, |s, cx| {
            s.ask_tool_question(request_id.clone(), questions, cx)
        }) {
            Ok(answer) => answer,
            Err(err) => return PeerReply::Now(Err(err)),
        };
        let (gone, abandoned) = oneshot::channel::<()>();
        let session = caller.downgrade();
        cx.spawn(async move |_, cx| {
            let timer = cx
                .background_executor()
                .timer(local_server::decision_timeout(patient));
            let expired = matches!(
                futures::future::select(abandoned, timer).await,
                futures::future::Either::Right(_)
            );
            session
                .update(cx, |s, cx| s.end_tool_question(&request_id, expired, cx))
                .ok();
        })
        .detach();
        PeerReply::Later(
            async move {
                // Dropped with this future when the call ends, answered or
                // not; an unanswered question then ends too.
                let _gone = gone;
                answer
                    .await
                    .unwrap_or_else(|_| Err("The question closed without an answer.".into()))
            }
            .boxed(),
        )
    }

    /// Lets the session that created skill `name` use it: its agent's
    /// narrowed list of skills gains it, until the user turns it off.
    fn allow_created_skill(
        &mut self,
        caller_session: &Entity<Session>,
        name: &str,
        cx: &mut Context<Self>,
    ) {
        if let Some(id) = caller_session.read(cx).record.setup.agent.clone()
            && let Err(error) = crate::agents::change(cx, || crate::agents::allow_skill(&id, name))
        {
            tracing::warn!("Cannot allow skill {name} for agent {id}: {error:#}");
        }
    }

    /// Agent Intercom: the other sessions of the caller's project.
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
        let caller = match from {
            Sender::Session { id, .. } => id,
            Sender::Girard | Sender::Wakeup | Sender::Automation { .. } | Sender::Remote { .. } => {
                ""
            }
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
            return Err("There are no other sessions in this project.".into());
        }
        let results = targets
            .into_iter()
            .map(|(id, session)| {
                let result = match session {
                    Some(session) => self.deliver_peer_message(&session, from, message, cx),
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
        let ticket = self.workflow.ticket_of_session(&r.id);
        let kind = if ticket.is_some() {
            "ticket"
        } else if r.is_orchestrator() {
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
            entry["description"] = crate::text::excerpt(&ticket.prompt, 1000).into();
        }
        if let Some(plan) = session_plan(r) {
            entry["plan"] = crate::text::excerpt(&plan, 1500).into();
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
        self.deliver_peer_message_with(target, from, body, Vec::new(), cx)
    }

    /// [`Self::deliver_peer_message`] with pictures or files attached.
    pub(super) fn deliver_peer_message_with(
        &self,
        target: &Entity<Session>,
        from: Sender,
        body: &str,
        attachments: Vec<crate::store::SavedAttachment>,
        cx: &mut Context<Self>,
    ) -> Result<Delivery, String> {
        let mut message = peer_message(from, body);
        message.attachments = attachments;
        let spawn = self.spawn_context(target, cx);
        if !target.read(cx).is_busy()
            && let Err(error) = &spawn
        {
            return Err(error.clone());
        }
        target.update(cx, |s, cx| s.deliver(message, spawn.as_ref().ok(), cx))
    }
}

/// The project of a session calling the project tools.
fn project_of(session: &Entity<Session>, cx: &App) -> Result<String, String> {
    session
        .read(cx)
        .record
        .project_id
        .clone()
        .ok_or_else(|| "Your session does not belong to a project.".into())
}

/// `body` as delivered from `from`: headed for the agent, labelled in the chat.
pub(super) fn peer_message(from: Sender, body: &str) -> QueuedMessage {
    QueuedMessage {
        text: format!("{}\n{body}", local_server::message_header(from)),
        presentation: Some(match from {
            Sender::Wakeup => ChatPresentation::WakeupCall,
            Sender::Automation { name } => ChatPresentation::AutomationRun {
                name: name.to_string(),
            },
            Sender::Remote { device } => ChatPresentation::RemoteDevice {
                device: device.to_string(),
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
        .map(|text| crate::text::excerpt(local_server::message_body(text), 300))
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

/// What an agent reads an Office document for.
enum DocumentUse {
    Open,
    Read { offset: usize, max_chars: usize },
}

/// The document `path` names, resolved against `cwd`.
fn document_path(path: &str, cwd: &Path) -> Result<PathBuf, String> {
    let resolved =
        crate::markdown::local_path(path, cwd).ok_or("`path` must be a file path, not a URL.")?;
    // Keep one tab per file however the agent spells its path.
    std::fs::canonicalize(&resolved).map_err(|_| format!("No file at {}.", resolved.display()))
}

/// Opens the file `path` names for a sandboxed agent: only one in `cwd`. The
/// agent can change that folder while this looks, so what was checked is what
/// is opened, and read from here on.
fn open_caller_file(path: &str, cwd: &Path) -> Result<(PathBuf, File), String> {
    let mut files = super::peer_tickets::caller_files(&[path.to_string()], cwd)?;
    let missing = || format!("No file at {path}.");
    let resolved = files.pop().ok_or_else(missing)?;
    let root = std::fs::canonicalize(cwd).map_err(|_| missing())?;
    let within = resolved.strip_prefix(&root).map_err(|_| missing())?;
    let file = open_beneath(&root, within)
        .map_err(|e| format!("Couldn't open the file at {path}: {e}"))?;
    Ok((resolved, file))
}

/// Opens `path` in the folder `root`, one name at a time and through no
/// links, so nothing put in its way since leads elsewhere.
#[cfg(unix)]
fn open_beneath(root: &Path, path: &Path) -> std::io::Result<File> {
    use std::os::fd::{AsRawFd as _, FromRawFd as _};
    use std::os::unix::ffi::OsStrExt as _;

    let mut opened = File::open(root)?;
    let mut parts = path.components().peekable();
    while let Some(part) = parts.next() {
        let std::path::Component::Normal(name) = part else {
            return Err(std::io::ErrorKind::InvalidInput.into());
        };
        let name = std::ffi::CString::new(name.as_bytes())?;
        // Without waiting on a pipe.
        let mut flags = libc::O_RDONLY | libc::O_NOFOLLOW | libc::O_CLOEXEC | libc::O_NONBLOCK;
        if parts.peek().is_some() {
            flags |= libc::O_DIRECTORY;
        }
        // SAFETY: the folder is open and the name ends in a NUL for the call,
        // and the new descriptor is owned by nothing else.
        opened = unsafe {
            let fd = libc::openat(opened.as_raw_fd(), name.as_ptr(), flags);
            if fd < 0 {
                return Err(std::io::Error::last_os_error());
            }
            File::from_raw_fd(fd)
        };
    }
    Ok(opened)
}

/// Sandboxes need Linux or macOS (`containers::unsupported_reason`).
#[cfg(not(unix))]
fn open_beneath(_: &Path, _: &Path) -> std::io::Result<File> {
    Err(std::io::ErrorKind::Unsupported.into())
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
    fn sandboxed_agents_read_documents_only_in_their_folder() {
        let dir = tempfile::tempdir().unwrap();
        let cwd = dir.path().join("work");
        std::fs::create_dir(&cwd).unwrap();
        let (inside, outside) = (cwd.join("a.docx"), dir.path().join("b.docx"));
        std::fs::write(&inside, "a").unwrap();
        std::fs::write(&outside, "b").unwrap();
        let inside = inside.canonicalize().unwrap();
        let outside = outside.canonicalize().unwrap();
        assert_eq!(document_path("a.docx", &cwd), Ok(inside.clone()));
        assert!(document_path("gone.docx", &cwd).is_err());
        #[cfg(unix)]
        {
            use std::io::Read as _;
            let (path, mut file) = open_caller_file("a.docx", &cwd).unwrap();
            let mut text = String::new();
            file.read_to_string(&mut text).unwrap();
            assert_eq!((path, text.as_str()), (inside, "a"));
            std::os::unix::fs::symlink(&outside, cwd.join("link.docx")).unwrap();
            assert!(open_caller_file("link.docx", &cwd).is_err());
        }
        for path in ["../b.docx", outside.to_str().unwrap()] {
            assert!(open_caller_file(path, &cwd).is_err(), "{path}");
            assert_eq!(document_path(path, &cwd), Ok(outside.clone()));
        }
        assert!(open_caller_file("gone.docx", &cwd).is_err());
    }

    /// As when the agent swaps a file or a folder for a link once its path
    /// was checked.
    #[cfg(unix)]
    #[::core::prelude::v1::test]
    fn a_link_put_in_the_way_is_not_followed() {
        use std::os::unix::fs::symlink;
        let dir = tempfile::tempdir().unwrap();
        let (root, outside) = (dir.path().join("work"), dir.path().join("outside"));
        std::fs::create_dir_all(root.join("sub")).unwrap();
        std::fs::create_dir(&outside).unwrap();
        std::fs::write(root.join("sub/a.docx"), "a").unwrap();
        std::fs::write(outside.join("a.docx"), "b").unwrap();
        assert!(open_beneath(&root, Path::new("sub/a.docx")).is_ok());
        assert!(open_beneath(&root, Path::new("../outside/a.docx")).is_err());
        symlink(outside.join("a.docx"), root.join("file.docx")).unwrap();
        assert!(open_beneath(&root, Path::new("file.docx")).is_err());
        std::fs::rename(root.join("sub"), root.join("was")).unwrap();
        symlink(&outside, root.join("sub")).unwrap();
        assert!(open_beneath(&root, Path::new("sub/a.docx")).is_err());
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
