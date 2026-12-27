//! The remote calls added in protocol 1.4 (docs/remote-control.md): a
//! device adds, edits and deletes tickets, answers a code review's
//! checklist, switches a session's model or mode, and sends pictures with a
//! message. Since 1.6 it also presses a row's buttons. Each goes through the
//! same checks as the desktop's own buttons, and none of it reaches
//! settings, MCP servers or secrets.

use futures::channel::oneshot;
use remote_protocol::rpc::{self, Answer, ErrorCode, ImageUpload, Reply};

use super::kanban_ui::{MoveOrigin, ReviewDecided};
use super::peer_tickets::{TicketEdits, edit_refusal};
use super::remote_peer::{RemoteReply, refuse};
use super::*;
use crate::{
    kanban::{
        Stage, Ticket, TicketAttachment,
        attachments::{self as ticket_files, MAX_ATTACHMENTS},
    },
    remote::{
        RemoteDevice, RemoteResult,
        mapping::{self, RowAction},
    },
    session::{ContainerAction, SetupAction},
    store::{ChatItem, Decision, RemoteMark, ReviewItem, SavedAttachment, SavedImage},
};

/// A check's outcome, or the error answering the call.
type Checked<T> = Result<T, (ErrorCode, String)>;

/// Most pictures one call carries.
pub(super) const MAX_IMAGES: usize = 4;
/// Largest picture a device may send.
pub(super) const MAX_IMAGE_BYTES: usize = 6 * 1024 * 1024;
/// Largest picture a device may fetch.
const MAX_FETCH_BYTES: u64 = 8 * 1024 * 1024;
const MAX_TITLE: usize = 500;
const MAX_DESCRIPTION: usize = 100_000;
const MAX_FINDINGS: usize = 200;
const MAX_FINDING: usize = 20_000;

/// What finishes a call once its pictures are saved, on the main thread.
type AfterImages =
    Box<dyn FnOnce(&mut Workspace, Vec<SavedImage>, &mut Context<Workspace>) -> RemoteResult>;

/// The type of the picture at `path`, by its extension.
fn image_mime(path: &std::path::Path) -> &'static str {
    match path
        .extension()
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase)
        .as_deref()
    {
        Some("jpg" | "jpeg") => "image/jpeg",
        Some("gif") => "image/gif",
        Some("webp") => "image/webp",
        _ => "image/png",
    }
}

/// Checks pictures before any is saved.
fn check_images(images: &[ImageUpload]) -> Checked<()> {
    if images.len() > MAX_IMAGES {
        return Err((
            ErrorCode::Invalid,
            format!("Send at most {MAX_IMAGES} pictures at a time."),
        ));
    }
    for image in images {
        if !matches!(image.mime.as_str(), "image/jpeg" | "image/png") {
            return Err((ErrorCode::Invalid, "Send pictures as JPEG or PNG.".into()));
        }
        if image.data.len() > MAX_IMAGE_BYTES {
            return Err((
                ErrorCode::Invalid,
                format!(
                    "A picture is larger than {}.",
                    crate::text::human_bytes(MAX_IMAGE_BYTES as u64)
                ),
            ));
        }
    }
    Ok(())
}

/// Saves pictures where chat keeps them, as a pasted one is: by the format
/// their bytes are in rather than the one declared, in a size models take.
fn save_images(images: &[ImageUpload]) -> Result<Vec<SavedImage>, String> {
    images
        .iter()
        .map(|image| {
            crate::attachments::prepare_image(&image.data)
                .map_err(|error| format!("Cannot read a picture: {error:#}"))
        })
        .collect()
}

/// Saved pictures as a ticket's attachments.
fn photos(saved: Vec<SavedImage>) -> Vec<TicketAttachment> {
    saved
        .into_iter()
        .map(|image| {
            let mut attachment = ticket_files::pasted(SavedAttachment::Image(image));
            attachment.name = attachment.name.replace("Pasted image", "Photo");
            attachment
        })
        .collect()
}

/// A title as typed, trimmed, or why it can't be one.
fn check_title(title: &str) -> Checked<String> {
    let title = title.trim();
    if title.is_empty() {
        return Err((ErrorCode::Invalid, "Give the ticket a title.".into()));
    }
    if title.len() > MAX_TITLE {
        return Err((ErrorCode::Invalid, "The title is too long.".into()));
    }
    Ok(title.to_string())
}

fn check_description(description: &str) -> Checked<String> {
    if description.len() > MAX_DESCRIPTION {
        return Err((ErrorCode::Invalid, "The description is too long.".into()));
    }
    Ok(description.trim().to_string())
}

impl Workspace {
    /// Presses button `action` of row `ix`, if the row still offers it.
    pub(super) fn remote_item_act(
        &mut self,
        device: &RemoteDevice,
        session_id: &str,
        ix: usize,
        action: &str,
        cx: &mut Context<Self>,
    ) -> RemoteResult {
        // Not `remote_target`: a failed setup itself makes its conversation
        // read-only. `row_actions` leaves out what that rules out.
        let Some(session) = self.session_by_id(session_id, cx) else {
            return refuse(ErrorCode::NotFound, "There's no such session.");
        };
        let title = session.read(cx).record.title.clone();
        session.update(cx, |s, cx| s.ensure_transcript(cx));
        let offered = mapping::row_actions(session.read(cx));
        let Some(action) = RowAction::from_id(action)
            .filter(|action| offered.get(&ix).is_some_and(|row| row.contains(action)))
        else {
            return refuse(ErrorCode::Conflict, "That's no longer possible.");
        };
        // The card outlives its ticket's state: nothing happens while the
        // ticket is being deleted, nor without a worktree to go on in.
        if matches!(action, RowAction::SetupRetry | RowAction::SetupContinue)
            && !self
                .workflow
                .ticket_of_session(session_id)
                .is_some_and(|t| {
                    !t.prepared
                        && !t.deletion_pending
                        && !self.workflow.ticket_operations.contains(&t.id)
                        && (action == RowAction::SetupRetry || t.worktree.join(".git").exists())
                })
        {
            return refuse(ErrorCode::Conflict, "That's no longer possible.");
        }
        // These start the agent: say why it can't, which the desktop would
        // show in a notification of its own.
        if !matches!(
            action,
            RowAction::SetupRetry | RowAction::SetupContinue | RowAction::ContainerCancel
        ) {
            self.fill_missing_model(cx);
            self.spawn_context(&session, cx)
                .map_err(|error| (ErrorCode::Unavailable, error))?;
        }
        session.update(cx, |s, cx| match action {
            RowAction::SetupRetry => s.request_setup_action(SetupAction::Retry, cx),
            RowAction::SetupContinue => s.request_setup_action(SetupAction::Continue, cx),
            RowAction::ContainerRetry => s.container_action(ContainerAction::Retry, cx),
            RowAction::ContainerCancel => s.container_action(ContainerAction::Cancel, cx),
            RowAction::Retry => cx.emit(SessionEvent::RetryTurn),
            RowAction::Compact => s.compact_and_continue(cx),
            RowAction::NewConversation => s.start_new_conversation(cx),
        });
        let what = format!("Pressed {}", action.label());
        self.remote_log(device, &what, &title, Some(session_id), None, cx);
        Ok(Reply::Done)
    }

    /// Saves `images` off the main thread, then runs `finish` with them.
    fn after_images(
        &mut self,
        images: Vec<ImageUpload>,
        finish: AfterImages,
        cx: &mut Context<Self>,
    ) -> RemoteReply {
        if images.is_empty() {
            return RemoteReply::Now(finish(self, Vec::new(), cx));
        }
        let (reply, answer) = oneshot::channel();
        cx.spawn(async move |this, cx| {
            let saved = cx
                .background_executor()
                .spawn(async move { save_images(&images) })
                .await;
            let result = match saved {
                Err(error) => Err((ErrorCode::Invalid, error)),
                Ok(saved) => this
                    .update(cx, |this, cx| finish(this, saved, cx))
                    .unwrap_or_else(|_| refuse(ErrorCode::Unavailable, "Girard is closing.")),
            };
            reply.send(result).ok();
        })
        .detach();
        RemoteReply::Later(answer)
    }

    // MARK: Messages

    /// `session.send`, with the pictures it carries.
    pub(super) fn remote_send_with_images(
        &mut self,
        device: RemoteDevice,
        session_id: String,
        text: String,
        images: Vec<ImageUpload>,
        cx: &mut Context<Self>,
    ) -> RemoteReply {
        if let Err(error) = check_images(&images) {
            return RemoteReply::Now(Err(error));
        }
        if let Err(error) = self.remote_target(&session_id, cx) {
            return RemoteReply::Now(Err(error));
        }
        self.after_images(
            images,
            Box::new(move |this, saved, cx| {
                let attachments = saved.into_iter().map(SavedAttachment::Image).collect();
                this.remote_send(&device, &session_id, &text, attachments, cx)
            }),
            cx,
        )
    }

    // MARK: Code review

    /// Answers the review checklist at item `ix` of `session`: the findings
    /// as the device left them, sent to the ticket's agent or dismissed.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn remote_review(
        &mut self,
        device: &RemoteDevice,
        session: &Entity<Session>,
        title: &str,
        session_id: &str,
        request_id: &str,
        ix: usize,
        answer: Answer,
        cx: &mut Context<Self>,
    ) -> RemoteResult {
        let Answer::Review { findings, send } = answer else {
            return refuse(ErrorCode::Invalid, "That answer doesn't fit this card.");
        };
        match session.read(cx).record.items.get(ix) {
            Some(ChatItem::ReviewFindings {
                decision: Decision::Pending,
                ..
            }) => {}
            Some(ChatItem::ReviewFindings { .. }) => {
                return refuse(ErrorCode::Conflict, "This review was already answered.");
            }
            _ => return refuse(ErrorCode::NotFound, "There's no such card."),
        }
        if findings.len() > MAX_FINDINGS || findings.iter().any(|f| f.text.len() > MAX_FINDING) {
            return refuse(ErrorCode::Invalid, "The findings are too long.");
        }
        let items: Vec<ReviewItem> = findings
            .into_iter()
            .map(|f| ReviewItem {
                checked: f.checked,
                text: f.text.trim().to_string(),
                severity: f
                    .severity
                    .filter(|s| matches!(s.as_str(), "high" | "medium" | "low")),
            })
            .collect();
        let checked = items
            .iter()
            .filter(|f| f.checked && !f.text.is_empty())
            .count();
        let ReviewDecided { sent, unsaved } = self
            .decide_review(session, ix, Some(items), send, cx)
            .map_err(|error| (ErrorCode::Unavailable, error))?;
        // The answer stands all the same, so the device isn't told it failed.
        if let Some(error) = unsaved {
            tracing::warn!("answering a code review from a device: {error}");
        }
        let mark = RemoteMark {
            device: device.name.clone(),
            at: chrono::Utc::now(),
        };
        session.update(cx, |s, cx| {
            s.record.remote_marks.insert(request_id.to_string(), mark);
            s.save();
            cx.notify();
        });
        let what = if sent {
            format!(
                "Sent {} to the agent",
                crate::text::count(checked, "review finding", "review findings")
            )
        } else {
            "Dismissed a code review".into()
        };
        self.remote_log(device, &what, title, Some(session_id), None, cx);
        Ok(Reply::Done)
    }

    // MARK: Tickets

    /// A ticket devices can see.
    fn remote_find_ticket(&self, ticket_id: &str) -> Checked<Ticket> {
        self.workflow
            .tickets
            .iter()
            .find(|t| t.id == ticket_id && !t.deletion_pending)
            .cloned()
            .ok_or((ErrorCode::NotFound, "There's no such ticket.".into()))
    }

    /// `ticket.create`: a new ticket in the Backlog, or queued in To Do.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn remote_ticket_create(
        &mut self,
        device: RemoteDevice,
        project_id: String,
        title: String,
        description: Option<String>,
        stage: rpc::Stage,
        images: Vec<ImageUpload>,
        setup: Option<rpc::TicketSetup>,
        cx: &mut Context<Self>,
    ) -> RemoteReply {
        let checked = (|| {
            let title = check_title(&title)?;
            let description = check_description(description.as_deref().unwrap_or(""))?;
            let stage = match stage {
                rpc::Stage::Backlog => Stage::Backlog,
                rpc::Stage::Todo => Stage::Todo,
                _ => {
                    return Err((
                        ErrorCode::Invalid,
                        "New tickets go to the Backlog or To Do.".to_string(),
                    ));
                }
            };
            check_images(&images)?;
            self.check_ticket_writes(&project_id)
                .map_err(|error| (ErrorCode::Unavailable, error))?;
            let project = self
                .project(&project_id)
                .ok_or((ErrorCode::NotFound, "There's no such project.".to_string()))?;
            // Only this ticket: the desktop's next one starts as before.
            let mut agent = self.new_ticket_defaults(cx);
            if let Some(setup) = &setup {
                agent = self.remote_apply_setup(agent, setup, cx)?;
            }
            let ticket = Ticket::new(project, title, description, agent);
            Ok((ticket, stage))
        })();
        let (ticket, stage) = match checked {
            Ok(checked) => checked,
            Err(error) => return RemoteReply::Now(Err(error)),
        };
        self.after_images(
            images,
            Box::new(move |this, saved, cx| {
                let id = ticket.id.clone();
                let title = ticket.title.clone();
                this.finish_create(&project_id, ticket, photos(saved), cx)
                    .map_err(|error| (ErrorCode::Unavailable, error))?;
                let notice = (stage == Stage::Todo)
                    .then(|| {
                        this.move_ticket(&id, Stage::Todo, MoveOrigin::Remote, cx)
                            .err()
                    })
                    .flatten();
                this.remote_log(&device, "Added a ticket", &title, None, Some(&id), cx);
                let ticket = this.remote_find_ticket(&id)?;
                Ok(Reply::Ticket {
                    ticket: this.remote_ticket(&ticket, cx),
                    notice,
                })
            }),
            cx,
        )
    }

    /// `ticket.get`: what a ticket asks for, and what can be done with it.
    pub(super) fn remote_ticket_get(&self, ticket_id: &str, cx: &App) -> RemoteResult {
        let ticket = self.remote_find_ticket(ticket_id)?;
        let busy = self.workflow.ticket_operations.contains(&ticket.id);
        Ok(Reply::TicketDetail(rpc::TicketDetail {
            ticket: self.remote_ticket(&ticket, cx),
            description: ticket.prompt.clone(),
            attachments: ticket
                .attachments
                .iter()
                .map(|a| rpc::AttachmentInfo {
                    name: a.name.clone(),
                    image: matches!(a.file, SavedAttachment::Image(_)),
                })
                .collect(),
            editable: self.workflow.workflow_error.is_none()
                && edit_refusal(&ticket, busy).is_none(),
            delete_block: self.ticket_delete_reason(&ticket, cx).map(str::to_string),
        }))
    }

    /// `ticket.attachment`: one of a ticket's pictures, read off the main
    /// thread.
    pub(super) fn remote_ticket_attachment(
        &self,
        ticket_id: &str,
        name: &str,
        cx: &mut Context<Self>,
    ) -> RemoteReply {
        let ticket = match self.remote_find_ticket(ticket_id) {
            Ok(ticket) => ticket,
            Err(error) => return RemoteReply::Now(Err(error)),
        };
        let Some(attachment) = ticket.attachments.iter().find(|a| a.name == name) else {
            return RemoteReply::Now(refuse(ErrorCode::NotFound, "There's no such attachment."));
        };
        let SavedAttachment::Image(image) = &attachment.file else {
            return RemoteReply::Now(refuse(
                ErrorCode::Forbidden,
                "Only pictures can be opened on a device.",
            ));
        };
        let (path, name) = (image.path.clone(), attachment.name.clone());
        let (reply, answer) = oneshot::channel();
        cx.background_executor()
            .spawn(async move {
                let result = match std::fs::metadata(&path) {
                    Ok(meta) if meta.len() > MAX_FETCH_BYTES => {
                        refuse(ErrorCode::Unavailable, "The picture is too large to send.")
                    }
                    Ok(_) => match std::fs::read(&path) {
                        Ok(data) => Ok(Reply::File {
                            mime: image_mime(&path).into(),
                            name,
                            data,
                        }),
                        Err(error) => refuse(
                            ErrorCode::Unavailable,
                            format!("Cannot read the picture: {error}"),
                        ),
                    },
                    Err(_) => refuse(ErrorCode::NotFound, "The picture is gone."),
                };
                reply.send(result).ok();
            })
            .detach();
        RemoteReply::Later(answer)
    }

    /// `ticket.edit`: changes a Backlog or To Do ticket.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn remote_ticket_edit(
        &mut self,
        device: RemoteDevice,
        ticket_id: String,
        title: Option<String>,
        description: Option<String>,
        add_images: Vec<ImageUpload>,
        remove: Vec<String>,
        setup: Option<rpc::TicketSetup>,
        cx: &mut Context<Self>,
    ) -> RemoteReply {
        let checked = (|| {
            let title = title.as_deref().map(check_title).transpose()?;
            let description = description.as_deref().map(check_description).transpose()?;
            check_images(&add_images)?;
            let ticket = self.remote_find_ticket(&ticket_id)?;
            self.check_ticket_writes(&ticket.project_id)
                .map_err(|error| (ErrorCode::Unavailable, error))?;
            let ticket = self
                .editable_ticket(&ticket.project_id, &ticket.id)
                .map_err(|error| (ErrorCode::Conflict, error))?;
            // A name given twice is the same file.
            let mut names: Vec<String> = Vec::new();
            for name in remove {
                if !ticket.attachments.iter().any(|a| a.name == name) {
                    return Err((
                        ErrorCode::NotFound,
                        format!("No file named “{name}” is attached."),
                    ));
                }
                if !names.contains(&name) {
                    names.push(name);
                }
            }
            let kept = ticket
                .attachments
                .iter()
                .filter(|a| !names.contains(&a.name))
                .count();
            if kept + add_images.len() > MAX_ATTACHMENTS {
                return Err((
                    ErrorCode::Invalid,
                    format!("A ticket can carry up to {MAX_ATTACHMENTS} attachments."),
                ));
            }
            let setup = setup
                .map(|setup| self.remote_apply_setup(ticket.setup, &setup, cx))
                .transpose()?;
            let edits = TicketEdits {
                title,
                description,
                setup,
            };
            Ok((ticket.project_id, edits, names))
        })();
        let (project_id, edits, remove) = match checked {
            Ok(checked) => checked,
            Err(error) => return RemoteReply::Now(Err(error)),
        };
        self.after_images(
            add_images,
            Box::new(move |this, saved, cx| {
                this.finish_edit(&project_id, &ticket_id, edits, &remove, photos(saved), cx)
                    .map_err(|error| (ErrorCode::Conflict, error))?;
                let ticket = this.remote_find_ticket(&ticket_id)?;
                this.remote_log(
                    &device,
                    "Edited a ticket",
                    &ticket.title,
                    None,
                    Some(&ticket_id),
                    cx,
                );
                Ok(Reply::Ticket {
                    ticket: this.remote_ticket(&ticket, cx),
                    notice: None,
                })
            }),
            cx,
        )
    }

    /// `ticket.delete`: answered once the ticket is gone, or its deletion
    /// failed.
    pub(super) fn remote_ticket_delete(
        &mut self,
        device: RemoteDevice,
        ticket_id: &str,
        cx: &mut Context<Self>,
    ) -> RemoteReply {
        let ticket = match self.remote_find_ticket(ticket_id) {
            Ok(ticket) => ticket,
            Err(error) => return RemoteReply::Now(Err(error)),
        };
        if let Some(reason) = self.ticket_delete_reason(&ticket, cx) {
            return RemoteReply::Now(refuse(ErrorCode::Conflict, reason));
        }
        let (refusals, task) = self.start_ticket_deletion(std::slice::from_ref(&ticket.id), cx);
        let Some(task) = task else {
            return RemoteReply::Now(refuse(ErrorCode::Conflict, refusals.join(" ")));
        };
        let (reply, answer) = oneshot::channel();
        let title = ticket.title;
        let id = ticket.id;
        cx.spawn(async move |this, cx| {
            let results = task.await;
            let result = this
                .update(cx, |this, cx| {
                    let mut error = None;
                    for (ticket, result) in results {
                        let outcome = this.finish_ticket_deletion(ticket, result, cx);
                        for note in outcome.notes {
                            tracing::warn!("deleting a ticket from a device: {note}");
                        }
                        error = error.or(outcome.error);
                    }
                    cx.notify();
                    let what = match &error {
                        None => "Deleted a ticket",
                        Some(_) => "Couldn't delete a ticket",
                    };
                    this.remote_log(&device, what, &title, None, Some(&id), cx);
                    match error {
                        None => Ok(Reply::Done),
                        Some(error) => Err((ErrorCode::Unavailable, error)),
                    }
                })
                .unwrap_or_else(|_| refuse(ErrorCode::Unavailable, "Girard is closing."));
            reply.send(result).ok();
        })
        .detach();
        RemoteReply::Later(answer)
    }

    // MARK: Session controls

    /// Why `session`'s model can't change, and why its mode can't.
    fn remote_locks(&self, session: &Session, cx: &App) -> (Option<String>, Option<String>) {
        let setup = &session.record.setup;
        let model = setup.agent.as_deref().map(|id| {
            let name = crate::agents::try_hub(cx)
                .and_then(|hub| hub.read(cx).config(id).map(|c| c.name.clone()))
                .unwrap_or_else(|| id.to_string());
            format!("Set by agent “{name}”")
        });
        let mode = (session.record.ticket == Some(crate::session::TicketPhase::Planning))
            .then(|| "Planning keeps plan mode".to_string());
        (model, mode)
    }

    fn remote_models(&self, session: &Session, cx: &App) -> Vec<rpc::ModelOption> {
        self.remote_harness_models(session.record.setup.harness, cx)
    }

    /// The models `harness` can use.
    pub(super) fn remote_harness_models(
        &self,
        harness: agent_core::HarnessKind,
        cx: &App,
    ) -> Vec<rpc::ModelOption> {
        self.hub
            .read(cx)
            .models_for(harness)
            .iter()
            .map(|choice| rpc::ModelOption {
                provider: choice.provider_id.clone(),
                provider_name: choice.provider_name.clone(),
                id: choice.model.id.clone(),
                name: choice.model.display_name().to_string(),
            })
            .collect()
    }

    /// The modes `session` could be in with `provider`'s `model`.
    fn remote_modes(
        &self,
        session: &Session,
        provider: &str,
        model: Option<&str>,
        cx: &App,
    ) -> Vec<rpc::ModeOption> {
        let unsupported = self.hub.read(cx).unsupported_modes(provider, model);
        harnesses::modes_for(session.record.setup.harness, &unsupported)
            .into_iter()
            .map(|m| rpc::ModeOption {
                id: m.id,
                label: m.label,
                description: m.description,
            })
            .collect()
    }

    /// `session.options`: the models and modes the session's pickers offer.
    pub(super) fn remote_session_options(&self, session_id: &str, cx: &App) -> RemoteResult {
        let (session, _) = self.remote_target(session_id, cx)?;
        let s = session.read(cx);
        let (model_locked, mode_locked) = self.remote_locks(s, cx);
        let setup = &s.record.setup;
        Ok(Reply::SessionOptions(rpc::SessionOptions {
            models: self.remote_models(s, cx),
            model: setup.model.clone().map(|id| rpc::ModelRef {
                provider: setup.provider.clone(),
                id,
            }),
            modes: self.remote_modes(s, &setup.provider, setup.model.as_deref(), cx),
            mode: setup.mode.clone(),
            model_locked,
            mode_locked,
            approve_modes: Self::remote_approve_modes(s)
                .into_iter()
                .map(|m| rpc::ModeOption {
                    id: m.id,
                    label: m.label,
                    description: m.description,
                })
                .collect(),
            approve_mode: self.remote_approve_mode(s),
        }))
    }

    /// The modes `session`'s plan can be approved in, most autonomous first.
    pub(super) fn remote_approve_modes(session: &Session) -> Vec<agent_core::ModeInfo> {
        harnesses::approve_modes(session.record.setup.harness, &session.unsupported_modes)
    }

    /// The approve mode a device offers first: the ticket's execution mode
    /// while it plans, otherwise the most autonomous.
    fn remote_approve_mode(&self, session: &Session) -> Option<String> {
        let modes = Self::remote_approve_modes(session);
        let ticket_mode = (session.record.ticket == Some(crate::session::TicketPhase::Planning))
            .then(|| self.workflow.ticket_of_session(session.id()))
            .flatten()
            .map(|ticket| &ticket.setup.mode)
            .filter(|mode| modes.iter().any(|m| &m.id == *mode));
        ticket_mode
            .cloned()
            .or_else(|| modes.first().map(|m| m.id.clone()))
    }

    /// `session.configure`: switches the model or mode, as the pickers do.
    pub(super) fn remote_session_configure(
        &mut self,
        device: &RemoteDevice,
        session_id: &str,
        model: Option<rpc::ModelRef>,
        mode: Option<String>,
        cx: &mut Context<Self>,
    ) -> RemoteResult {
        let (session, title) = self.remote_target(session_id, cx)?;
        let (model_locked, mode_locked) = self.remote_locks(session.read(cx), cx);
        // Everything is checked before anything changes.
        let model = match model {
            None => None,
            Some(_) if model_locked.is_some() => {
                return refuse(ErrorCode::Forbidden, model_locked.unwrap_or_default());
            }
            Some(model) => {
                let Some(choice) = self
                    .remote_models(session.read(cx), cx)
                    .into_iter()
                    .find(|m| m.provider == model.provider && m.id == model.id)
                else {
                    return refuse(ErrorCode::Invalid, "There's no such model.");
                };
                Some(choice)
            }
        };
        let mode = match mode {
            None => None,
            // It's in that mode already; a new model may not take it, though.
            Some(mode)
                if session.read(cx).record.setup.mode == mode
                    && (model.is_none() || mode_locked.is_some()) =>
            {
                None
            }
            Some(_) if mode_locked.is_some() => {
                return refuse(ErrorCode::Forbidden, mode_locked.unwrap_or_default());
            }
            Some(mode) => {
                let s = session.read(cx);
                let setup = &s.record.setup;
                // The mode has to suit the model it will run with.
                let (provider, id) = match &model {
                    Some(choice) => (choice.provider.as_str(), Some(choice.id.as_str())),
                    None => (setup.provider.as_str(), setup.model.as_deref()),
                };
                let Some(option) = self
                    .remote_modes(s, provider, id, cx)
                    .into_iter()
                    .find(|m| m.id == mode)
                else {
                    return refuse(ErrorCode::Invalid, "The model has no such mode.");
                };
                (option.id != setup.mode).then_some(option)
            }
        };
        if let Some(choice) = model {
            self.set_session_model(
                &session,
                ModelKey {
                    provider: choice.provider.clone().into(),
                    model: choice.id.clone().into(),
                },
                cx,
            );
            let label = format!(
                "Set model to {} ({}) from {}",
                choice.name, choice.provider_name, device.name
            );
            session.update(cx, |s, cx| s.info(label, cx));
            self.remote_log(
                device,
                &format!("Set model to {}", choice.name),
                &title,
                Some(session_id),
                None,
                cx,
            );
        }
        if let Some(option) = mode {
            session.update(cx, |s, cx| s.set_mode(option.id.clone(), cx));
            self.remote_log(
                device,
                &format!("Set mode to {}", option.label),
                &title,
                Some(session_id),
                None,
                cx,
            );
        }
        cx.notify();
        Ok(Reply::Done)
    }
}
