//! Answers the Kanban ticket tools: agents see every ticket of their
//! project, add tickets to the Backlog and edit them until they start.
//! Moving tickets through the board is left to the user.

use std::path::{Path, PathBuf};

use futures::{FutureExt as _, channel::oneshot};
use serde_json::{Value, json};

use super::peer_mcp::PeerReply;
use super::*;
use crate::{
    kanban::{
        Stage, Ticket, TicketAttachment,
        attachments::{self as ticket_files, MAX_ATTACHMENTS},
    },
    local_server::ToolCall,
};

/// Finishes a ticket write with the files copied for it, on the main thread.
type Finish = Box<
    dyn FnOnce(
        &mut Workspace,
        Vec<TicketAttachment>,
        &mut Context<Workspace>,
    ) -> Result<Value, String>,
>;

/// What an edit changes of a ticket besides its attachments.
pub(super) struct TicketEdits {
    pub title: Option<String>,
    pub description: Option<String>,
    pub setup: Option<store::AgentSetup>,
}

impl Workspace {
    /// Answers a ticket tool for a session of project `project_id` working
    /// in `cwd`, where the files it attaches must be. Writes that attach
    /// files answer once they're copied, off the main thread.
    pub(super) fn ticket_call(
        &mut self,
        project_id: &str,
        cwd: &Path,
        call: ToolCall,
        cx: &mut Context<Self>,
    ) -> PeerReply {
        let project_id = project_id.to_string();
        match call {
            ToolCall::ListTickets { stages } => {
                PeerReply::Now(Ok(self.list_tickets(&project_id, &stages)))
            }
            ToolCall::CreateTicket {
                title,
                description,
                attachments,
            } => {
                let checked = self
                    .check_ticket_writes(&project_id)
                    .and_then(|()| caller_files(&attachments, cwd));
                let paths = match checked {
                    Ok(paths) => paths,
                    Err(error) => return PeerReply::Now(Err(error)),
                };
                let Some(project) = self.project(&project_id) else {
                    return PeerReply::Now(Err("Your project is no longer open in Girard.".into()));
                };
                let ticket = Ticket::new(project, title, description, self.new_ticket_defaults(cx));
                self.after_import(
                    ticket.id.clone(),
                    paths,
                    Box::new(move |this, added, cx| {
                        this.finish_create(&project_id, ticket, added, cx)
                    }),
                    cx,
                )
            }
            ToolCall::EditTicket {
                id,
                title,
                description,
                add_attachments,
                remove_attachments,
            } => {
                let checked =
                    self.check_edit(&project_id, &id, &add_attachments, &remove_attachments, cwd);
                let paths = match checked {
                    Ok(paths) => paths,
                    Err(error) => return PeerReply::Now(Err(error)),
                };
                self.after_import(
                    id.clone(),
                    paths,
                    Box::new(move |this, added, cx| {
                        this.finish_edit(
                            &project_id,
                            &id,
                            TicketEdits {
                                title,
                                description,
                                setup: None,
                            },
                            &remove_attachments,
                            added,
                            cx,
                        )
                    }),
                    cx,
                )
            }
            ToolCall::List
            | ToolCall::Send { .. }
            | ToolCall::OpenMarkdown { .. }
            | ToolCall::ListSkills
            | ToolCall::SaveSkill { .. }
            | ToolCall::ScheduleWakeup { .. }
            | ToolCall::ListWakeups
            | ToolCall::CancelWakeup { .. }
            | ToolCall::WebSearch { .. }
            | ToolCall::AskUser { .. }
            | ToolCall::PublishHomeBrief(_)
            | ToolCall::Mcp(_)
            | ToolCall::Graph(_)
            | ToolCall::OpenDocument { .. }
            | ToolCall::ReadDocument { .. }
            | ToolCall::Browser(_)
            | ToolCall::Computer(_) => PeerReply::Now(Err("Not a ticket tool.".into())),
        }
    }

    /// Copies `paths` for ticket `id` in the background, then runs `finish`
    /// with them; their copies go again if it fails.
    fn after_import(
        &mut self,
        id: String,
        paths: Vec<PathBuf>,
        finish: Finish,
        cx: &mut Context<Self>,
    ) -> PeerReply {
        if paths.is_empty() {
            return PeerReply::Now(finish(self, Vec::new(), cx));
        }
        let (reply, answer) = oneshot::channel();
        cx.spawn(async move |this, cx| {
            let imported = cx
                .background_executor()
                .spawn(async move { import_files(&id, &paths) })
                .await;
            let result = match imported {
                Err(error) => Err(error),
                Ok(added) => {
                    let copies = ticket_files::copies(&added);
                    let result = this
                        .update(cx, |this, cx| finish(this, added, cx))
                        .unwrap_or_else(|_| Err("Girard is closing.".into()));
                    if result.is_err() {
                        ticket_files::discard(&copies);
                    }
                    result
                }
            };
            reply.send(result).ok();
        })
        .detach();
        PeerReply::Later(
            async move {
                answer
                    .await
                    .unwrap_or_else(|_| Err("The request was cancelled.".into()))
            }
            .boxed(),
        )
    }

    pub(super) fn finish_create(
        &mut self,
        project_id: &str,
        mut ticket: Ticket,
        added: Vec<TicketAttachment>,
        cx: &mut Context<Self>,
    ) -> Result<Value, String> {
        // The board may have closed or the project gone while files copied.
        self.check_ticket_writes(project_id)?;
        if self.project(project_id).is_none() {
            return Err("Your project is no longer open in Girard.".into());
        }
        attach(&mut ticket.attachments, added)?;
        ticket
            .save()
            .map_err(|error| format!("Could not save ticket: {error:#}"))?;
        let entry = ticket_entry(&ticket, true);
        self.workflow.tickets.push(ticket);
        if let Err(error) = self.store_board_order(project_id, None, cx) {
            tracing::warn!("saving board order after an agent added a ticket: {error:#}");
        }
        self.request_issue_sync(project_id, cx);
        cx.notify();
        Ok(entry)
    }

    /// Checks an edit of ticket `id` before any file is copied for it; the
    /// files to attach, without those it already has.
    fn check_edit(
        &self,
        project_id: &str,
        id: &str,
        add: &[String],
        remove: &[String],
        cwd: &Path,
    ) -> Result<Vec<PathBuf>, String> {
        self.check_ticket_writes(project_id)?;
        let ticket = self.editable_ticket(project_id, id)?;
        let mut kept = ticket.attachments.clone();
        for key in remove {
            kept.remove(attachment_index(&kept, key)?);
        }
        if kept.len() + add.len() > MAX_ATTACHMENTS {
            return Err(format!(
                "A ticket can carry up to {MAX_ATTACHMENTS} attachments."
            ));
        }
        let paths = caller_files(add, cwd)?;
        Ok(paths
            .into_iter()
            .filter(|path| !ticket_files::has_source(&kept, path))
            .collect())
    }

    pub(super) fn finish_edit(
        &mut self,
        project_id: &str,
        id: &str,
        edits: TicketEdits,
        remove: &[String],
        added: Vec<TicketAttachment>,
        cx: &mut Context<Self>,
    ) -> Result<Value, String> {
        // Checked again: the ticket may have started while files copied.
        self.check_ticket_writes(project_id)?;
        let mut ticket = self.editable_ticket(project_id, id)?;
        let before = ticket.attachments.clone();
        if let Some(title) = edits.title {
            ticket.title = title;
        }
        if let Some(description) = edits.description {
            ticket.prompt = description;
        }
        if let Some(setup) = edits.setup {
            ticket.setup = setup;
        }
        for key in remove {
            let ix = attachment_index(&ticket.attachments, key)?;
            ticket.attachments.remove(ix);
        }
        attach(&mut ticket.attachments, added)?;
        ticket
            .save()
            .map_err(|error| format!("Could not save ticket: {error:#}"))?;
        // Only what this edit took out: copies an open dialog made stay.
        ticket_files::remove_detached(&before, &ticket.attachments);
        let entry = ticket_entry(&ticket, true);
        if let Some(t) = self.workflow.ticket_mut(id) {
            *t = ticket;
        }
        self.request_issue_sync(project_id, cx);
        cx.notify();
        Ok(entry)
    }

    /// A copy of ticket `id` of the project, if agents may edit it now.
    pub(super) fn editable_ticket(&self, project_id: &str, id: &str) -> Result<Ticket, String> {
        let ticket = self
            .workflow
            .tickets
            .iter()
            .find(|t| t.id == id && t.project_id == project_id && !t.deletion_pending)
            .cloned()
            .ok_or("No such ticket in this project.")?;
        let busy = self.workflow.ticket_operations.contains(&ticket.id);
        match edit_refusal(&ticket, busy) {
            Some(refusal) => Err(refusal),
            None => Ok(ticket),
        }
    }

    /// The project's tickets in `stages` (all when empty), in board order.
    fn list_tickets(&self, project_id: &str, stages: &[Stage]) -> Value {
        let mut order = self
            .workflow
            .board_orders
            .get(project_id)
            .cloned()
            .unwrap_or_default();
        order.reconcile(project_id, &self.workflow.tickets);
        let entries = Stage::ALL
            .into_iter()
            .filter(|stage| stages.is_empty() || stages.contains(stage))
            .flat_map(|stage| order.column(stage).to_vec())
            .filter_map(|id| {
                let ticket = self
                    .workflow
                    .tickets
                    .iter()
                    .find(|t| t.id == id && !t.deletion_pending)?;
                let busy = self.workflow.ticket_operations.contains(&ticket.id);
                Some(ticket_entry(ticket, edit_refusal(ticket, busy).is_none()))
            })
            .collect();
        Value::Array(entries)
    }

    /// Refuses ticket changes while the board cannot take them.
    pub(super) fn check_ticket_writes(&self, project_id: &str) -> Result<(), String> {
        if let Some(error) = &self.workflow.workflow_error {
            return Err(format!("The Kanban board is unavailable: {error}"));
        }
        if self.deletion_running(project_id) {
            return Err("A ticket is being deleted in this project; try again shortly.".into());
        }
        Ok(())
    }
}

/// What the ticket tools show of `ticket`.
fn ticket_entry(ticket: &Ticket, editable: bool) -> Value {
    let mut entry = json!({
        "id": ticket.id,
        "title": ticket.title,
        "stage": ticket.stage.id(),
        "editable": editable,
    });
    if let Some(link) = &ticket.issue {
        entry["issue"] = link.number.into();
    }
    if !ticket.attachments.is_empty() {
        entry["attachments"] = ticket
            .attachments
            .iter()
            .map(|a| json!({ "name": a.name, "path": a.path() }))
            .collect();
    }
    if ticket.remote {
        entry["description"] = crate::text::excerpt(&ticket.prompt, 1000).into();
        entry["started_elsewhere"] = true.into();
    } else if ticket.stage.is_unstarted() {
        entry["description"] = ticket.prompt.clone().into();
    } else {
        entry["description"] = crate::text::excerpt(&ticket.prompt, 1000).into();
        entry["session_id"] = ticket.session_id.clone().into();
        entry["branch"] = ticket.branch.clone().into();
    }
    entry
}

/// The files at `paths`, absolute or relative to `cwd`, which they must lie
/// in: a sandboxed agent can't have Girard copy or read files it can't itself.
/// A file named twice is taken once.
pub(super) fn caller_files(paths: &[String], cwd: &Path) -> Result<Vec<PathBuf>, String> {
    if paths.is_empty() {
        return Ok(Vec::new());
    }
    let root =
        std::fs::canonicalize(cwd).map_err(|_| "Your working directory is gone.".to_string())?;
    let mut files: Vec<PathBuf> = Vec::new();
    for path in paths {
        let resolved = resolve_caller_file(path, cwd, &root)?;
        if !files.contains(&resolved) {
            files.push(resolved);
        }
    }
    Ok(files)
}

/// `path` resolved against `cwd`, if it lies in `root`, the canonical `cwd`.
fn resolve_caller_file(path: &str, cwd: &Path, root: &Path) -> Result<PathBuf, String> {
    let resolved =
        std::fs::canonicalize(cwd.join(path)).map_err(|_| format!("No file at {path}."))?;
    if !resolved.starts_with(root) {
        return Err(format!(
            "{path} is outside your working directory. Use files in your working directory; \
             copy others there first."
        ));
    }
    Ok(resolved)
}

/// Attaches `paths` to ticket `id`, or none of them when one fails.
fn import_files(id: &str, paths: &[PathBuf]) -> Result<Vec<TicketAttachment>, String> {
    let mut added: Vec<TicketAttachment> = Vec::new();
    for path in paths {
        match ticket_files::import_path(id, path) {
            Ok(attachment) => added.push(attachment),
            Err(error) => {
                ticket_files::discard(&ticket_files::copies(&added));
                return Err(format!("Cannot attach {}: {error:#}", path.display()));
            }
        }
    }
    Ok(added)
}

/// Which of `list` `key` names: its name, or its path.
fn attachment_index(list: &[TicketAttachment], key: &str) -> Result<usize, String> {
    list.iter()
        .position(|a| a.name == key || a.path() == Path::new(key))
        .ok_or_else(|| format!("No file named {key:?} is attached."))
}

/// Adds `added` to `list`, past those it already has; their copies go.
fn attach(list: &mut Vec<TicketAttachment>, added: Vec<TicketAttachment>) -> Result<(), String> {
    for attachment in added {
        if list.len() >= MAX_ATTACHMENTS {
            return Err(format!(
                "A ticket can carry up to {MAX_ATTACHMENTS} attachments."
            ));
        }
        let copy = attachment.owned_copy().map(Path::to_path_buf);
        if !ticket_files::push_unique(list, attachment) {
            ticket_files::discard(copy.as_slice());
        }
    }
    Ok(())
}

/// Why an agent may not edit `ticket`; `busy` when a ticket operation runs.
pub(super) fn edit_refusal(ticket: &Ticket, busy: bool) -> Option<String> {
    if ticket.remote {
        return Some(format!(
            "Ticket \"{}\" was started on another computer and can't be changed here.",
            ticket.title
        ));
    }
    if !ticket.stage.is_unstarted() {
        return Some(format!(
            "Ticket \"{}\" is {}; agents can only edit Backlog and To Do tickets. Moving tickets \
through the board is up to the user.",
            ticket.title,
            ticket.stage.label()
        ));
    }
    busy.then(|| format!("Ticket \"{}\" is busy; try again shortly.", ticket.title))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::{AgentSetup, ProjectRecord};

    fn ticket(stage: Stage, prompt: &str) -> Ticket {
        let project = ProjectRecord::new("P".into(), "/tmp/p".into());
        let mut t = Ticket::new(&project, "T".into(), prompt.into(), AgentSetup::default());
        t.stage = stage;
        t
    }

    #[::core::prelude::v1::test]
    fn entries_show_full_to_do_descriptions_and_later_sessions() {
        let long = "x".repeat(1500);
        let todo = ticket_entry(&ticket(Stage::Todo, &long), true);
        assert_eq!(todo["stage"], "todo");
        assert_eq!(todo["editable"], true);
        assert_eq!(todo["description"].as_str().unwrap().len(), 1500);
        assert!(todo.get("session_id").is_none());

        let started = ticket(Stage::InProgress, &long);
        let entry = ticket_entry(&started, false);
        assert_eq!(entry["stage"], "in_progress");
        assert_eq!(entry["description"].as_str().unwrap().chars().count(), 1001);
        assert_eq!(entry["session_id"], started.session_id.as_str());
        assert_eq!(entry["branch"], started.branch.as_str());
        assert!(entry.get("issue").is_none());

        let mut elsewhere = ticket(Stage::Planning, "");
        elsewhere.remote = true;
        elsewhere.issue = Some(crate::kanban::IssueLink {
            number: 12,
            url: String::new(),
            title: "T".into(),
            body: String::new(),
            stage: Stage::Planning,
            closed: false,
        });
        let entry = ticket_entry(&elsewhere, false);
        assert_eq!(entry["issue"], 12);
        assert_eq!(entry["started_elsewhere"], true);
        assert!(entry.get("session_id").is_none());
        assert!(
            edit_refusal(&elsewhere, false)
                .unwrap()
                .contains("another computer")
        );
    }

    #[::core::prelude::v1::test]
    fn only_idle_to_do_tickets_are_editable() {
        assert_eq!(edit_refusal(&ticket(Stage::Todo, ""), false), None);
        assert!(
            edit_refusal(&ticket(Stage::Todo, ""), true)
                .unwrap()
                .contains("busy")
        );
        for stage in [
            Stage::Planning,
            Stage::InProgress,
            Stage::Merge,
            Stage::Done,
        ] {
            let refusal = edit_refusal(&ticket(stage, ""), false).unwrap();
            assert!(
                refusal.contains(stage.label()) && refusal.contains("only edit Backlog and To Do")
            );
        }
    }

    #[::core::prelude::v1::test]
    fn agents_attach_only_files_in_their_working_directory() {
        let dir = tempfile::tempdir().unwrap();
        let _data = crate::store::TestDataDir::new(dir.path().join("data"));
        let cwd = dir.path().join("work");
        std::fs::create_dir_all(cwd.join("logs")).unwrap();
        std::fs::write(cwd.join("logs/crash.log"), "panic").unwrap();
        let outside = dir.path().join("secret.txt");
        std::fs::write(&outside, "key").unwrap();

        let inside = caller_files(&["logs/crash.log".into()], &cwd).unwrap();
        assert_eq!(inside, [cwd.join("logs/crash.log").canonicalize().unwrap()]);
        let absolute = cwd.join("logs/crash.log").display().to_string();
        assert!(caller_files(&[absolute], &cwd).is_ok());
        for path in ["../secret.txt".to_string(), outside.display().to_string()] {
            let error = caller_files(&[path], &cwd).unwrap_err();
            assert!(error.contains("outside your working directory"), "{error}");
        }
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(&outside, cwd.join("link.txt")).unwrap();
            assert!(caller_files(&["link.txt".into()], &cwd).is_err());
        }
        assert!(caller_files(&["missing.txt".into()], &cwd).is_err());

        let mut t = ticket(Stage::Todo, "");
        t.attachments = import_files(&t.id, &inside).unwrap();
        let entry = ticket_entry(&t, true);
        assert_eq!(entry["attachments"][0]["name"], "crash.log");
        assert!(
            Path::new(entry["attachments"][0]["path"].as_str().unwrap())
                .starts_with(ticket_files::files_dir())
        );
        assert!(
            ticket_entry(&ticket(Stage::Todo, ""), true)
                .get("attachments")
                .is_none()
        );
    }

    #[::core::prelude::v1::test]
    fn agent_attachments_are_named_once_and_found_by_name_or_path() {
        let dir = tempfile::tempdir().unwrap();
        let _data = crate::store::TestDataDir::new(dir.path().join("data"));
        let cwd = dir.path().join("work");
        std::fs::create_dir_all(cwd.join("a")).unwrap();
        std::fs::create_dir_all(cwd.join("b")).unwrap();
        std::fs::write(cwd.join("a/notes.txt"), "a").unwrap();
        std::fs::write(cwd.join("b/notes.txt"), "b").unwrap();

        let twice = caller_files(&["a/notes.txt".into(), "./a/notes.txt".into()], &cwd).unwrap();
        assert_eq!(twice.len(), 1, "a file named twice is copied once");

        let t = ticket(Stage::Todo, "");
        let paths = caller_files(&["a/notes.txt".into(), "b/notes.txt".into()], &cwd).unwrap();
        let mut list = Vec::new();
        attach(&mut list, import_files(&t.id, &paths).unwrap()).unwrap();
        let names: Vec<_> = list.iter().map(|a| a.name.as_str()).collect();
        assert_eq!(names, ["notes.txt", "notes (2).txt"]);
        assert_eq!(attachment_index(&list, "notes (2).txt"), Ok(1));
        let path = list[1].path().display().to_string();
        assert_eq!(attachment_index(&list, &path), Ok(1));
        assert!(attachment_index(&list, "other.txt").is_err());

        // The same file again adds nothing and leaves no copy behind.
        let again = import_files(&t.id, &paths[..1]).unwrap();
        let copy = again[0].path().to_path_buf();
        attach(&mut list, again).unwrap();
        assert_eq!(list.len(), 2);
        assert!(!copy.exists());
    }
}
