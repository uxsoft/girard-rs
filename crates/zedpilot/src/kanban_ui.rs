use super::*;
use crate::{
    kanban::{self, MergeStep, Stage, Ticket},
    ticket_dialog::{Saved, TicketDialog},
};

#[derive(Clone)]
struct DragTicket {
    id: String,
    title: String,
}
impl Render for DragTicket {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .p_3()
            .rounded_lg()
            .bg(cx.theme().background)
            .border_1()
            .border_color(cx.theme().border)
            .child(self.title.clone())
    }
}
impl Workspace {
    pub(super) fn session_is_master(&self, session: &Session) -> bool {
        session.record.project_master
            || self
                .projects
                .iter()
                .any(|p| p.master_session_id.as_deref() == Some(session.id()))
    }

    fn deletion_running(&self, project: &str) -> bool {
        self.tickets.iter().any(|t| {
            t.project_id == project && t.deletion_pending && self.ticket_operations.contains(&t.id)
        })
    }

    pub(super) fn ticket_delete_reason(&self, ticket: &Ticket, cx: &App) -> Option<&'static str> {
        if self.workflow_error.is_some() {
            return Some("Repair the workflow metadata before deleting tickets");
        }
        if self
            .projects
            .iter()
            .any(|p| p.master_session_id.as_deref() == Some(&ticket.session_id))
            || self
                .ticket_session(ticket, cx)
                .is_some_and(|s| self.session_is_master(s.read(cx)))
        {
            return Some("Master cannot be deleted");
        }
        if self.tickets.iter().any(|t| {
            t.project_id == ticket.project_id
                && (self.ticket_operations.contains(&t.id)
                    || (self.merge_assisting.contains(&t.id)
                        && self
                            .ticket_session(t, cx)
                            .is_some_and(|s| !s.read(cx).deletion_idle())))
        }) {
            return Some("Wait for project Git operations to finish");
        }
        if self
            .ticket_session(ticket, cx)
            .is_some_and(|s| !s.read(cx).deletion_idle())
        {
            return Some(
                "Stop the agent and resolve pending input or queued messages before deleting",
            );
        }
        None
    }

    pub(super) fn delete_ticket(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(ticket) = self.tickets.iter().find(|t| t.id == id).cloned() else {
            return;
        };
        if let Some(reason) = self.ticket_delete_reason(&ticket, cx) {
            window.push_notification(reason, cx);
            return;
        }
        let this = cx.entity().downgrade();
        window.open_alert_dialog(cx, move |dialog, _, _| {
            let this = this.clone();
            let id = ticket.id.clone();
            dialog.title(format!("Delete “{}”?", ticket.title))
                .description(format!("Permanently deletes this ticket, its session and chat history, and all worktree files, including uncommitted, untracked, and ignored files. Deletes local branch {}. This cannot be undone.\n\nWorktree: {}", ticket.branch, ticket.worktree.display()))
                .ok_text(if ticket.deletion_pending { "Retry deletion" } else { "Delete" })
                .ok_variant(ButtonVariant::Danger).show_cancel(true)
                .on_ok(move |_, window, cx| {
                    this.update(cx, |this, cx| this.delete_ticket_now(&id, window, cx)).ok();
                    true
                })
        });
    }

    fn delete_ticket_now(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(mut ticket) = self.tickets.iter().find(|t| t.id == id).cloned() else {
            return;
        };
        if let Some(reason) = self.ticket_delete_reason(&ticket, cx) {
            window.push_notification(reason, cx);
            return;
        }
        let Some(project) = self.project(&ticket.project_id).cloned() else {
            return;
        };
        ticket.deletion_pending = true;
        ticket.error = None;
        if let Err(error) = ticket.save() {
            window.push_notification(format!("Cannot start deletion: {error:#}"), cx);
            return;
        }
        if let Some(session) = self.ticket_session(&ticket, cx) {
            session.update(cx, |s, cx| s.detach_for_deletion(cx));
        }
        *self.tickets.iter_mut().find(|t| t.id == id).unwrap() = ticket.clone();
        self.ticket_operations.insert(id.to_string());
        let task = cx.background_executor().spawn(async move {
            let result = kanban::delete_ticket(&project, &ticket);
            (ticket, result)
        });
        cx.spawn_in(window, async move |this, cx| {
            let (mut ticket, result) = task.await;
            this.update_in(cx, |this, window, cx| {
                this.ticket_operations.remove(&ticket.id);
                match result {
                    Ok(()) => {
                        let active = this
                            .active
                            .as_ref()
                            .is_some_and(|s| s.read(cx).id() == ticket.session_id);
                        this.sessions
                            .retain(|s| s.read(cx).id() != ticket.session_id);
                        this.tickets.retain(|t| t.id != ticket.id);
                        this.ticket_focus.remove(&ticket.id);
                        this.merge_assisting.remove(&ticket.id);
                        if this.settings.active_session.as_deref() == Some(&ticket.session_id) {
                            this.settings.active_session = None;
                        }
                        if active {
                            this.open_board(&ticket.project_id, cx);
                        }
                        this.save_settings();
                    }
                    Err(error) => {
                        let message = format!(
                            "Deletion failed: {error:#}. Retry deletion to finish cleanup."
                        );
                        ticket.error = Some(message.clone());
                        if let Err(save_error) = ticket.save() {
                            window.push_notification(
                                format!("Cannot save deletion error: {save_error:#}"),
                                cx,
                            );
                        }
                        if let Some(saved) = this.tickets.iter_mut().find(|t| t.id == ticket.id) {
                            *saved = ticket;
                        }
                        window.push_notification(message, cx);
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    pub(super) fn prepare_migrated_tickets(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.workflow_error.is_some() {
            return;
        }
        let ids = self
            .tickets
            .iter()
            .filter(|t| {
                !t.deletion_pending
                    && t.stage == Stage::InProgress
                    && !t.prepared
                    && t.base.is_some()
                    && t.error.is_none()
            })
            .map(|t| t.id.clone())
            .collect::<Vec<_>>();
        for id in ids {
            self.run_ticket_operation(&id, false, window, cx);
        }
    }

    pub(super) fn ensure_master(
        &mut self,
        project_id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(project) = self.project(project_id).cloned() else {
            return;
        };
        if project.master_session_id.is_some() {
            return;
        }
        let mut record = SessionRecord::new(&project, self.defaults(cx));
        record.project_master = true;
        record.title = "Master".into();
        if let Err(error) = store::save_session(&record) {
            window.push_notification(format!("Cannot save Master: {error:#}"), cx);
            return;
        }
        let id = record.id.clone();
        let session = cx.new(|cx| Session::new(record, cx));
        self._subscriptions
            .extend(Self::watch_session(&session, window, cx));
        self.sessions.push(session);
        if let Some(p) = self.projects.iter_mut().find(|p| p.id == project_id) {
            p.master_session_id = Some(id);
        }
        self.save_projects();
    }
    pub(super) fn open_board(&mut self, project_id: &str, cx: &mut Context<Self>) {
        self.settings.active_board = Some(project_id.to_string());
        self.active = None;
        self.save_settings();
        cx.notify();
    }
    fn ticket_session(&self, ticket: &Ticket, cx: &App) -> Option<Entity<Session>> {
        self.sessions
            .iter()
            .find(|s| s.read(cx).id() == ticket.session_id)
            .cloned()
    }
    fn edit_ticket(
        &mut self,
        project: &str,
        ticket: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(error) = &self.workflow_error {
            window.push_notification(error.clone(), cx);
            return;
        }
        let Some(project) = self.project(project) else {
            return;
        };
        let editing = ticket.is_some();
        let ticket = ticket
            .and_then(|id| self.tickets.iter().find(|t| t.id == id).cloned())
            .unwrap_or_else(|| {
                let mut defaults = self.defaults(cx);
                if Some(defaults.mode.clone()) == harnesses::get(defaults.harness).plan_mode() {
                    defaults.mode = harnesses::get(defaults.harness).default_mode();
                }
                Ticket::new(project, String::new(), String::new(), defaults)
            });
        if ticket.deletion_pending
            || ticket.stage != Stage::Todo
            || self.ticket_operations.contains(&ticket.id)
        {
            return;
        }
        let view = cx.new(|cx| TicketDialog::new(ticket, editing, self.hub.clone(), window, cx));
        self._subscriptions.push(cx.subscribe_in(
            &view,
            window,
            move |this, _, saved: &Saved, window, cx| {
                if editing
                    && !this.tickets.iter().any(|t| {
                        t.id == saved.0.id && !t.deletion_pending && t.stage == Stage::Todo
                    })
                {
                    window.push_notification("Ticket changed; reopen it before editing.", cx);
                    return;
                }
                if let Err(error) = saved.0.save() {
                    window.push_notification(format!("Could not save ticket: {error:#}"), cx);
                    return;
                }
                if let Some(t) = this.tickets.iter_mut().find(|t| t.id == saved.0.id) {
                    *t = saved.0.clone();
                } else {
                    this.tickets.push(saved.0.clone());
                }
                window.close_dialog(cx);
                cx.notify();
            },
        ));
        window.open_dialog(cx, move |dialog, _, _| {
            dialog
                .title(if editing { "Edit ticket" } else { "New ticket" })
                .w(px(640.))
                .child(view.clone())
        });
    }
    fn repository_settings(
        &mut self,
        project_id: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(project) = self.project(&project_id) else {
            return;
        };
        if self
            .tickets
            .iter()
            .any(|t| t.project_id == project_id && t.stage == Stage::Merge)
        {
            window.push_notification(
                "Finish the active merge before changing repository settings.",
                cx,
            );
            return;
        }
        let branch = cx.new(|cx| {
            InputState::new(window, cx)
                .default_value(project.target_branch.clone().unwrap_or_default())
                .placeholder("Remote default branch")
        });
        let remote = cx.new(|cx| InputState::new(window, cx).default_value(project.remote.clone()));
        let weak = cx.entity().downgrade();
        window.open_dialog(cx, move |dialog, _, _| {
            let branch = branch.clone();
            let remote = remote.clone();
            let weak = weak.clone();
            let id = project_id.clone();
            dialog
                .title("Repository settings")
                .w(px(440.))
                .child(
                    v_flex()
                        .gap_2()
                        .child("Remote")
                        .child(Input::new(&remote))
                        .child("Merge target (blank uses remote default)")
                        .child(Input::new(&branch)),
                )
                .on_ok(move |_, window, cx| {
                    let target = branch.read(cx).value().trim().to_string();
                    let remote = remote.read(cx).value().trim().to_string();
                    if remote.is_empty() || remote.starts_with('-') || target.starts_with('-') {
                        window.push_notification("Enter a valid remote and branch.", cx);
                        return false;
                    }
                    weak.update(cx, |this, cx| {
                        if let Some(p) = this.projects.iter_mut().find(|p| p.id == id) {
                            p.target_branch = (!target.is_empty()).then_some(target.clone());
                            p.remote = remote.clone();
                        }
                        this.save_projects();
                        cx.notify();
                    })
                    .ok();
                    true
                })
        });
    }
    fn open_ticket(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(error) = &self.workflow_error {
            window.push_notification(error.clone(), cx);
            return;
        }
        let Some(ticket) = self.tickets.iter().find(|t| t.id == id).cloned() else {
            return;
        };
        if ticket.deletion_pending || self.deletion_running(&ticket.project_id) {
            return;
        }
        if ticket.stage == Stage::Todo {
            self.edit_ticket(&ticket.project_id, Some(ticket.id), window, cx);
        } else if let Some(session) = self.ticket_session(&ticket, cx) {
            self.activate(session, window, cx);
        }
    }
    fn transition_ticket(
        &mut self,
        id: &str,
        destination: Stage,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(error) = &self.workflow_error {
            window.push_notification(error.clone(), cx);
            return;
        }
        let Some(ticket) = self.tickets.iter().find(|t| t.id == id).cloned() else {
            return;
        };
        if ticket.deletion_pending || self.deletion_running(&ticket.project_id) {
            return;
        }
        if self.ticket_operations.contains(id) || ticket.stage.next() != Some(destination) {
            return;
        }
        let Some(project) = self.project(&ticket.project_id).cloned() else {
            return;
        };
        match destination {
            Stage::Planning => {
                if !self.hub.read(cx).harness_usable(ticket.harness)
                    || ticket.model.is_none()
                    || harnesses::binary(ticket.harness).is_none()
                {
                    window.push_notification("Choose an installed harness and a connected provider/model before planning.",cx);
                    return;
                }
                if let Err(error) = self.hub.read(cx).spawn_context(
                    ticket.harness,
                    &ticket.provider,
                    ticket.model.as_deref(),
                ) {
                    window.push_notification(error, cx);
                    return;
                }
                self.run_ticket_operation(id, false, window, cx);
            }
            Stage::InProgress => {
                let Some(session) = self.ticket_session(&ticket, cx) else {
                    return;
                };
                if !session.read(cx).plan_ready() {
                    window.push_notification("Wait for a final plan and answer all questions before starting implementation.",cx);
                    return;
                }
                let ctx = match self.spawn_context(&session, cx) {
                    Ok(mut ctx) => {
                        ctx.agent_context = None;
                        ctx
                    }
                    Err(error) => {
                        window.push_notification(error, cx);
                        return;
                    }
                };
                let mut changed = ticket;
                changed.stage = Stage::InProgress;
                if let Err(error) = changed.save() {
                    window.push_notification(format!("Cannot save transition: {error:#}"), cx);
                    return;
                }
                *self.tickets.iter_mut().find(|t| t.id == id).unwrap() = changed.clone();
                session.update(cx, |s, cx| {
                    s.implement_ticket(changed.execution_mode, &ctx, cx)
                });
                self.activate(session, window, cx);
            }
            Stage::Merge => {
                let Some(session) = self.ticket_session(&ticket, cx) else {
                    return;
                };
                if session.read(cx).is_busy()
                    || session.read(cx).status() == Status::NeedsInput
                    || !session.read(cx).queue.is_empty()
                {
                    window.push_notification(
                        "Finish the ticket turn and pending questions before merging.",
                        cx,
                    );
                    return;
                }
                if self.project_merge_busy(&project.id, Some(id), cx) {
                    window.push_notification("Wait for Master and other merges to finish.", cx);
                    return;
                }
                let mut changed = ticket;
                changed.stage = Stage::Merge;
                if let Err(error) = changed.save() {
                    window.push_notification(format!("Cannot save transition: {error:#}"), cx);
                    return;
                }
                *self.tickets.iter_mut().find(|t| t.id == id).unwrap() = changed;
                self.start_merge_chat(id, window, cx);
            }
            _ => {}
        }
    }
    fn resume_ticket(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(ticket) = self.tickets.iter().find(|t| t.id == id).cloned() else {
            return;
        };
        if ticket.deletion_pending || self.deletion_running(&ticket.project_id) {
            return;
        }
        let Some(session) = self.ticket_session(&ticket, cx) else {
            return;
        };
        if session.read(cx).is_busy() || session.read(cx).read_only() {
            return;
        }
        let mut ctx = match self.spawn_context(&session, cx) {
            Ok(ctx) => ctx,
            Err(error) => {
                window.push_notification(error, cx);
                return;
            }
        };
        if ticket.stage == Stage::Planning {
            let text = if session
                .read(cx)
                .record
                .items
                .iter()
                .any(|i| matches!(i, store::ChatItem::User { .. }))
            {
                "Continue planning. Resolve remaining questions and produce the complete final plan.".into()
            } else {
                ticket.prompt.clone()
            };
            let t = self.tickets.iter_mut().find(|t| t.id == id).unwrap();
            t.initial_sent = true;
            if let Err(error) = t.save() {
                window.push_notification(format!("Cannot save ticket: {error:#}"), cx);
                return;
            }
            session.update(cx, |s, cx| s.send(text, &ctx, cx));
        } else if ticket.stage == Stage::InProgress && session.read(cx).record.final_plan.is_some()
        {
            ctx.agent_context = None;
            session.update(cx, |s, cx| {
                s.implement_ticket(ticket.execution_mode, &ctx, cx)
            });
        }
        self.activate(session, window, cx);
    }
    fn start_merge_chat(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        if self.workflow_error.is_some() || self.ticket_operations.contains(id) {
            return;
        }
        let Some(ticket) = self.tickets.iter().find(|t| t.id == id).cloned() else {
            return;
        };
        if ticket.deletion_pending || self.deletion_running(&ticket.project_id) {
            return;
        }
        let Some(project) = self.project(&ticket.project_id).cloned() else {
            return;
        };
        let Some(session) = self.ticket_session(&ticket, cx) else {
            return;
        };
        if session.read(cx).is_busy()
            || session.read(cx).status() == Status::NeedsInput
            || !session.read(cx).queue.is_empty()
            || self.project_merge_busy(&project.id, Some(id), cx)
        {
            window.push_notification(
                "Finish the active turns and pending questions before merging.",
                cx,
            );
            return;
        }
        // Once integration has been pushed, retry only the remaining app-owned
        // synchronization/cleanup steps, without asking the agent to edit it.
        if !matches!(ticket.step, MergeStep::Commit | MergeStep::Integrate) {
            self.run_ticket_operation(id, true, window, cx);
            return;
        }
        let prompt = match kanban::merge_prompt(&project, &ticket) {
            Ok(prompt) => prompt,
            Err(error) => {
                window.push_notification(format!("Cannot start merge: {error:#}"), cx);
                return;
            }
        };
        session.update(cx, |s, cx| {
            s.record.ticket_stage = Some(Stage::Merge);
            s.record.workflow_blocked = false;
            s.save();
            cx.notify();
        });
        match self.spawn_context(&session, cx) {
            Ok(ctx) => {
                self.merge_assisting.insert(ticket.id);
                session.update(cx, |s, cx| s.send_merge_instructions(prompt, &ctx, cx));
                self.activate(session, window, cx);
            }
            Err(error) => window.push_notification(error, cx),
        }
    }

    fn project_merge_busy(&self, project: &str, own: Option<&str>, cx: &App) -> bool {
        self.project_sessions(project, cx).iter().any(|s| {
            s.read(cx).record.project_master
                && (s.read(cx).is_busy()
                    || s.read(cx).status() == Status::NeedsInput
                    || !s.read(cx).queue.is_empty())
        }) || self.tickets.iter().any(|t| {
            t.project_id == project && Some(t.id.as_str()) != own && t.stage == Stage::Merge
        })
    }
    fn run_ticket_operation(
        &mut self,
        id: &str,
        merging: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(error) = &self.workflow_error {
            window.push_notification(error.clone(), cx);
            return;
        }
        let Some(mut ticket) = self.tickets.iter().find(|t| t.id == id).cloned() else {
            return;
        };
        if ticket.deletion_pending
            || self.deletion_running(&ticket.project_id)
            || self.ticket_operations.contains(id)
        {
            return;
        }
        let Some(project) = self.project(&ticket.project_id).cloned() else {
            return;
        };
        if merging && self.project_merge_busy(&project.id, Some(id), cx) {
            window.push_notification("Wait for Master and other merges to finish.", cx);
            return;
        }
        ticket.error = None;
        if let Err(error) = ticket.save() {
            window.push_notification(format!("Cannot start operation: {error:#}"), cx);
            return;
        }
        if let Some(s) = self.ticket_session(&ticket, cx) {
            if s.read(cx).is_busy()
                || s.read(cx).status() == Status::NeedsInput
                || !s.read(cx).queue.is_empty()
            {
                window.push_notification("Wait for the session to finish before retrying.", cx);
                return;
            }
            s.update(cx, |s, cx| {
                s.stop(cx);
                s.record.workflow_blocked = !merging;
                s.workflow_running = merging;
                s.save();
                cx.notify();
            });
        }
        if merging {
            for master in self
                .project_sessions(&project.id, cx)
                .into_iter()
                .filter(|s| s.read(cx).record.project_master)
                .collect::<Vec<_>>()
            {
                master.update(cx, |s, cx| {
                    s.stop(cx);
                    s.record.workflow_blocked = true;
                    cx.notify();
                });
            }
        }
        self.ticket_operations.insert(id.to_string());
        *self.tickets.iter_mut().find(|t| t.id == id).unwrap() = ticket.clone();
        let task = cx.background_executor().spawn(async move {
            let result = if merging {
                kanban::merge(&project, &mut ticket)
            } else {
                kanban::prepare(&project, &mut ticket)
            };
            let needs_agent = result.is_err()
                && merging
                && ticket.step == MergeStep::Integrate
                && crate::agents::git(&ticket.worktree, &["rev-parse", "--verify", "MERGE_HEAD"])
                    .is_ok();
            if let Err(error) = result {
                ticket.error = Some(format!("{error:#}"));
            }
            if !merging && ticket.error.is_none() && ticket.stage == Stage::Todo {
                ticket.stage = Stage::Planning;
            }
            if let Err(error) = ticket.save() {
                ticket.error = Some(format!("Cannot save workflow: {error:#}"));
            }
            (ticket, needs_agent)
        });
        cx.spawn_in(window, async move |this, cx| {
            let (ticket, needs_agent) = task.await;
            this.update_in(cx, |this, window, cx| {
                this.ticket_operation_finished(ticket, merging, needs_agent, window, cx);
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    fn ticket_operation_finished(
        &mut self,
        ticket: Ticket,
        merging: bool,
        needs_agent: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.ticket_operations.remove(&ticket.id);
        let Some(saved) = self.tickets.iter_mut().find(|t| t.id == ticket.id) else {
            return;
        };
        *saved = ticket.clone();
        if merging {
            let masters = self
                .project_sessions(&ticket.project_id, cx)
                .into_iter()
                .filter(|s| s.read(cx).record.project_master)
                .collect::<Vec<_>>();
            for master in masters {
                master.update(cx, |s, cx| {
                    s.record.workflow_blocked = false;
                    cx.notify();
                });
            }
        }
        let session = if let Some(session) = self.ticket_session(&ticket, cx) {
            Some(session)
        } else if ticket.prepared && ticket.stage != Stage::Todo {
            let Some(project) = self.project(&ticket.project_id) else {
                return;
            };
            let mut record = SessionRecord::new(project, ticket.defaults());
            record.id = ticket.session_id.clone();
            record.title = ticket.title.clone();
            record.cwd = ticket.worktree.clone();
            record.ticket_stage = Some(ticket.stage);
            if ticket.stage == Stage::Planning {
                record.mode = harnesses::get(ticket.harness)
                    .plan_mode()
                    .unwrap_or_else(|| "plan".into());
            }
            if let Err(error) = store::save_session(&record) {
                window.push_notification(format!("Cannot create ticket session: {error:#}"), cx);
                return;
            }
            let session = cx.new(|cx| Session::new(record, cx));
            self._subscriptions
                .extend(Self::watch_session(&session, window, cx));
            self.sessions.push(session.clone());
            Some(session)
        } else {
            None
        };
        if let Some(session) = &session {
            session.update(cx, |s, cx| {
                s.workflow_running = false;
                s.record.ticket_stage = Some(ticket.stage);
                s.record.workflow_blocked = !ticket.prepared || ticket.stage == Stage::Done;
                s.save();
                cx.notify();
            });
        }
        if let Some(error) = &ticket.error {
            window.push_notification(error.clone(), cx);
            if needs_agent
                && !ticket.conflict_prompt_sent
                && let Some(session) = session
            {
                match self.spawn_context(&session, cx) {
                    Ok(ctx) => {
                        let t = self.tickets.iter_mut().find(|t| t.id == ticket.id).unwrap();
                        // At most one automatic resolution request. Further failures need user feedback.
                        t.conflict_prompt_sent = true;
                        if let Err(error) = t.save() {
                            window.push_notification(
                                format!("Cannot save conflict prompt: {error:#}"),
                                cx,
                            );
                            return;
                        }
                        self.merge_assisting.insert(ticket.id.clone());
                        session.update(cx, |s, cx| {
                            s.send_merge_instructions(
                                format!(
                                    "Resolve this pending merge in this chat. {}",
                                    kanban::MERGE_INSTRUCTIONS
                                ),
                                &ctx,
                                cx,
                            )
                        });
                        self.activate(session, window, cx);
                    }
                    Err(error) => window.push_notification(error, cx),
                }
            }
        } else if ticket.stage == Stage::Planning
            && !ticket.initial_sent
            && let Some(session) = session
        {
            match self.spawn_context(&session, cx) {
                Ok(ctx) => {
                    // Persist intent first; explicit resume avoids duplicating a request after a crash.
                    let t = self.tickets.iter_mut().find(|t| t.id == ticket.id).unwrap();
                    t.initial_sent = true;
                    if let Err(error) = t.save() {
                        window.push_notification(format!("Cannot save send intent: {error:#}"), cx);
                        return;
                    }
                    session.update(cx, |s, cx| s.send(ticket.prompt.clone(), &ctx, cx));
                    self.activate(session, window, cx);
                }
                Err(error) => window.push_notification(error, cx),
            }
        }
        cx.notify();
    }

    pub(super) fn ticket_turn_finished(
        &mut self,
        session: &Entity<Session>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(ticket) = self
            .tickets
            .iter()
            .find(|t| t.session_id == session.read(cx).id())
            .cloned()
        else {
            return;
        };
        if ticket.deletion_pending || ticket.stage != Stage::Merge {
            return;
        }
        // TurnFinished is emitted before Session clears busy; defer to the next UI update.
        let id = ticket.id;
        cx.spawn_in(window, async move |this, cx| {
            cx.background_executor()
                .timer(std::time::Duration::from_millis(50))
                .await;
            this.update_in(cx, |this, window, cx| {
                let session = this
                    .tickets
                    .iter()
                    .find(|t| t.id == id)
                    .and_then(|t| this.ticket_session(t, cx));
                if session.is_some_and(|s| s.read(cx).merge_ready()) {
                    this.merge_assisting.remove(&id);
                    this.run_ticket_operation(&id, true, window, cx);
                }
            })
            .ok();
        })
        .detach();
    }
    pub(super) fn render_board(&mut self, project_id: &str, cx: &mut Context<Self>) -> AnyElement {
        let Some(project) = self.project(project_id).cloned() else {
            return div().into_any_element();
        };
        let theme = cx.theme().clone();
        let settings_id = project.id.clone();
        let header = h_flex()
            .px_4()
            .py_3()
            .gap_2()
            .flex_wrap()
            .border_b_1()
            .border_color(theme.border)
            .child(
                v_flex()
                    .flex_1()
                    .min_w(px(120.))
                    .child(
                        div()
                            .font_semibold()
                            .child(format!("{} · Kanban", project.name)),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(format!(
                                "{} · {}",
                                project.remote,
                                project.target_branch.as_deref().unwrap_or("default branch")
                            )),
                    ),
            )
            .child(
                Button::new("board-settings")
                    .ghost()
                    .small()
                    .label("Repository settings")
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.repository_settings(settings_id.clone(), window, cx)
                    })),
            );
        let mut columns = h_flex().h_full().items_start().gap_3().p_4();
        for stage in Stage::ALL {
            let tickets = self
                .tickets
                .iter()
                .filter(|t| t.project_id == project.id && t.stage == stage)
                .cloned()
                .collect::<Vec<_>>();
            let count = tickets.len();
            let pid = project.id.clone();
            let mut list = v_flex().gap_2();
            if tickets.is_empty() {
                list = list.child(
                    div()
                        .p_3()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(if stage == Stage::Todo {
                            "Add a ticket to prepare work"
                        } else {
                            "No tickets"
                        }),
                );
            }
            for ticket in tickets {
                let session = self.ticket_session(&ticket, cx);
                let working = self.ticket_operations.contains(&ticket.id);
                let state = if working {
                    "Working"
                } else if ticket.error.is_some() {
                    "Needs attention"
                } else if let Some(s) = &session {
                    match s.read(cx).status() {
                        Status::Working => "Working",
                        Status::NeedsInput => "Needs input",
                        Status::Error => "Error",
                        Status::Idle => {
                            if stage == Stage::Planning && s.read(cx).plan_ready() {
                                "Plan ready"
                            } else {
                                "Idle"
                            }
                        }
                    }
                } else {
                    ""
                };
                let id = ticket.id.clone();
                let key_id = id.clone();
                let focus_color = design::brand(cx).accent;
                let focus = self
                    .ticket_focus
                    .entry(id.clone())
                    .or_insert_with(|| cx.focus_handle())
                    .clone();
                let drag = DragTicket {
                    id: id.clone(),
                    title: ticket.title.clone(),
                };
                let mut card = v_flex()
                    .id(SharedString::from(format!("ticket-{}", ticket.id)))
                    .track_focus(&focus)
                    .tab_stop(true)
                    .on_key_down(cx.listener(move |this, event: &KeyDownEvent, window, cx| {
                        if focus.is_focused(window) && event.keystroke.key == "enter" {
                            cx.stop_propagation();
                            this.open_ticket(&key_id, window, cx);
                        }
                    }))
                    .gap_2()
                    .p_3()
                    .rounded_lg()
                    .bg(theme.background)
                    .border_1()
                    .border_color(theme.border)
                    .focus(move |d| d.border_color(focus_color))
                    .cursor_pointer()
                    .child(div().text_sm().font_semibold().child(ticket.title.clone()))
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(format!(
                                "{} · {}",
                                ticket.harness.label(),
                                ticket.model.as_deref().unwrap_or("Choose model")
                            )),
                    )
                    .when(!state.is_empty(), |d| {
                        d.child(
                            div()
                                .text_xs()
                                .text_color(if ticket.error.is_some() {
                                    theme.danger
                                } else {
                                    theme.muted_foreground
                                })
                                .child(state),
                        )
                    })
                    .on_click(
                        cx.listener(move |this, _, window, cx| this.open_ticket(&id, window, cx)),
                    )
                    .on_drag(drag, |drag, _, _, cx| cx.new(|_| drag.clone()));
                if let Some(error) = &ticket.error {
                    card = card.child(
                        div()
                            .text_xs()
                            .text_color(theme.danger)
                            .child(error.clone()),
                    );
                }
                let delete_id = ticket.id.clone();
                let reason = self.ticket_delete_reason(&ticket, cx);
                card = card.child(
                    Button::new(SharedString::from(format!("delete-ticket-{delete_id}")))
                        .ghost()
                        .small()
                        .icon(Icon::new(gpui_kit::assets::IconName::Trash).text_color(theme.danger))
                        .label(if ticket.deletion_pending {
                            "Retry deletion"
                        } else {
                            "Delete"
                        })
                        .disabled(reason.is_some())
                        .tooltip(reason.unwrap_or("Delete ticket and session"))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            cx.stop_propagation();
                            this.delete_ticket(&delete_id, window, cx);
                        })),
                );
                if ticket.deletion_pending {
                    card = card.child(
                        div()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child("Deletion pending"),
                    );
                    list = list.child(card);
                    continue;
                }
                if stage == Stage::Todo {
                    let id = ticket.id.clone();
                    let project_id = ticket.project_id.clone();
                    card = card.child(
                        Button::new(SharedString::from(format!("edit-{id}")))
                            .ghost()
                            .small()
                            .disabled(working)
                            .label("Edit")
                            .on_click(cx.listener(move |this, _, window, cx| {
                                cx.stop_propagation();
                                this.edit_ticket(&project_id, Some(id.clone()), window, cx);
                            })),
                    );
                }
                let retry = (!ticket.prepared && stage != Stage::Todo)
                    || stage == Stage::Merge
                    || (stage == Stage::Planning && !ticket.initial_sent);
                if retry {
                    let id = ticket.id.clone();
                    card = card.child(
                        Button::new(SharedString::from(format!("retry-{id}")))
                            .secondary()
                            .small()
                            .disabled(working)
                            .label(if stage == Stage::Merge {
                                "Retry merge"
                            } else {
                                "Prepare session"
                            })
                            .on_click(cx.listener(move |this, _, window, cx| {
                                cx.stop_propagation();
                                if stage == Stage::Merge {
                                    this.start_merge_chat(&id, window, cx);
                                } else {
                                    this.run_ticket_operation(&id, false, window, cx);
                                }
                            })),
                    );
                } else if let Some(next) = stage.next() {
                    let ready = stage != Stage::Planning
                        || session.as_ref().is_some_and(|s| s.read(cx).plan_ready());
                    let id = ticket.id.clone();
                    card = card.child(
                        Button::new(SharedString::from(format!("move-{id}")))
                            .secondary()
                            .small()
                            .disabled(working || !ready)
                            .tooltip(if ready {
                                "Move ticket to the next stage"
                            } else {
                                "A final plan and answers to all questions are required"
                            })
                            .label(format!("Move to {}", next.label()))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                cx.stop_propagation();
                                this.transition_ticket(&id, next, window, cx);
                            })),
                    );
                }
                if !working
                    && ticket.prepared
                    && session
                        .as_ref()
                        .is_some_and(|s| !s.read(cx).has_process() && !s.read(cx).is_busy())
                    && ((stage == Stage::Planning
                        && !session.as_ref().unwrap().read(cx).plan_ready())
                        || (stage == Stage::InProgress
                            && Some(session.as_ref().unwrap().read(cx).record.mode.clone())
                                == harnesses::get(ticket.harness).plan_mode()))
                {
                    let id = ticket.id.clone();
                    card = card.child(
                        Button::new(SharedString::from(format!("resume-{id}")))
                            .secondary()
                            .small()
                            .label(if stage == Stage::Planning {
                                "Resume planning"
                            } else {
                                "Resume implementation"
                            })
                            .on_click(cx.listener(move |this, _, window, cx| {
                                cx.stop_propagation();
                                this.resume_ticket(&id, window, cx);
                            })),
                    );
                }
                list = list.child(card);
            }
            let column = v_flex()
                .id(SharedString::from(format!("column-{}", stage.label())))
                .w(px(248.))
                .min_w(px(248.))
                .h_full()
                .flex_shrink_0()
                .gap_3()
                .child(
                    h_flex()
                        .flex_shrink_0()
                        .gap_2()
                        .child(div().text_sm().font_semibold().child(stage.label()))
                        .child(
                            div()
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .child(count.to_string()),
                        ),
                )
                .when(stage == Stage::Todo, |column| {
                    let id = project.id.clone();
                    column.child(
                        h_flex().flex_shrink_0().child(
                            Button::new("add-ticket")
                                .primary()
                                .small()
                                .icon(IconName::Plus)
                                .label("New ticket")
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.edit_ticket(&id, None, window, cx)
                                })),
                        ),
                    )
                })
                .child(
                    div()
                        .id(SharedString::from(format!(
                            "column-scroll-{}",
                            stage.label()
                        )))
                        .flex_1()
                        .min_h_0()
                        .overflow_y_scrollbar()
                        .child(list),
                )
                .on_drop(cx.listener(move |this, drag: &DragTicket, window, cx| {
                    if this
                        .tickets
                        .iter()
                        .any(|t| t.id == drag.id && t.project_id == pid)
                    {
                        this.transition_ticket(&drag.id, stage, window, cx);
                    }
                }));
            columns = columns.child(column);
        }
        v_flex().flex_1().min_w_0().h_full().child(header).when_some(self.workflow_error.clone(), |d,error|d.child(div().p_3().text_sm().text_color(theme.danger).child(format!("{error}. Project sessions are locked to preserve existing data. Repair the metadata and restart Wisp.")))).child(div().id("kanban-scroll").flex_1().min_h_0().overflow_x_scrollbar().child(columns)).into_any_element()
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;
    use gpui_kit::{
        HeadlessAppContext,
        component::{Theme, ThemeMode},
        test::TestWindowExt as _,
    };
    use std::{sync::Arc, time::Duration};
    #[::core::prelude::v1::test]
    #[ignore = "requires Vulkan; writes isolated screenshots under target/kanban-ui-test"]
    fn kanban_ui_preview() {
        let output = std::env::current_dir()
            .unwrap()
            .join("../../target/kanban-ui-test");
        std::fs::create_dir_all(&output).unwrap();
        let temp = tempfile::tempdir().unwrap();
        let _data = store::TestDataDir::new(temp.path().join("data"));
        let mut project = ProjectRecord::new("Wisp".into(), temp.path().into());
        project.target_branch = Some("main".into());
        let mut master = SessionRecord::new(&project, SessionDefaults::default());
        master.project_master = true;
        master.title = "Master".into();
        project.master_session_id = Some(master.id.clone());
        store::save_session(&master).unwrap();
        store::save_projects(&[project.clone()]).unwrap();
        for (stage, title) in [
            (Stage::Todo, "Keyboard shortcuts for the board"),
            (Stage::Todo, "Improve repository error messages"),
            (Stage::Planning, "Search conversations across projects"),
            (Stage::InProgress, "Stream tool output in the transcript"),
            (Stage::Merge, "Persist window layout"),
            (Stage::Done, "Support light and dark themes"),
        ] {
            let mut ticket = Ticket::new(
                &project,
                title.into(),
                "Explore the current behavior and prepare a plan for this change.".into(),
                SessionDefaults {
                    harness: HarnessKind::Codex,
                    provider: "chatgpt".into(),
                    model: Some("gpt-5.4".into()),
                    mode: "auto".into(),
                },
            );
            ticket.stage = stage;
            if stage != Stage::Todo {
                ticket.prepared = true;
                ticket.initial_sent = true;
                let mut r = SessionRecord::new(&project, ticket.defaults());
                r.id = ticket.session_id.clone();
                r.title = ticket.title.clone();
                r.ticket_stage = Some(stage);
                r.items.push(store::ChatItem::Assistant {
                    presentation: None,
                    text: "Ready for review.".into(),
                });
                if stage == Stage::Planning {
                    r.final_plan = Some("Add project search with keyboard navigation.".into());
                }
                if stage == Stage::Merge {
                    ticket.error = Some(
                        "Master has uncommitted files. Commit or move them, then retry.".into(),
                    );
                }
                store::save_session(&r).unwrap();
            }
            ticket.save().unwrap();
        }
        let mut settings = Settings::default();
        settings.active_board = Some(project.id.clone());
        store::save_settings(&settings).unwrap();
        for (width, height) in [(1540., 820.), (760., 600.)] {
            for (appearance, mode) in [("light", ThemeMode::Light), ("dark", ThemeMode::Dark)] {
                let mut cx = HeadlessAppContext::with_platform(
                    Arc::new(gpui_wgpu::CosmicTextSystem::new("DejaVu Sans")),
                    Arc::new(crate::assets::Assets),
                    gpui_kit::platform::current_headless_renderer,
                );
                cx.update(|cx| {
                    gpui_kit::init(cx);
                    crate::design::init(cx);
                    Theme::change(mode, None, cx);
                });
                let mut workspace = None;
                let handle = cx
                    .open_window(size(px(width), px(height)), |window, cx| {
                        let view = cx.new(|cx| Workspace::new(window, cx));
                        workspace = Some(view.clone());
                        cx.new(|cx| gpui_kit::base::Root::new(view, window, cx))
                    })
                    .unwrap();
                cx.run_until_parked();
                cx.advance_clock(Duration::from_secs(1));
                cx.run_until_parked();
                cx.update_window(handle.into(), |_, window, cx| window.render_frame(cx))
                    .unwrap();
                cx.run_until_parked();
                cx.capture_screenshot(handle.into())
                    .unwrap()
                    .save(output.join(format!("kanban-{appearance}-{width}.png")))
                    .unwrap();
                cx.update_window(handle.into(), |_, window, cx| {
                    workspace.as_ref().unwrap().update(cx, |w, cx| {
                        let ticket = w
                            .tickets
                            .iter()
                            .find(|t| t.stage == Stage::Planning)
                            .unwrap()
                            .clone();
                        assert!(w.ticket_delete_reason(&ticket, cx).is_none());
                        let master = w
                            .sessions
                            .iter()
                            .find(|s| s.read(cx).record.project_master)
                            .unwrap()
                            .clone();
                        let mut linked_master = ticket.clone();
                        linked_master.session_id = master.read(cx).id().into();
                        assert_eq!(
                            w.ticket_delete_reason(&linked_master, cx),
                            Some("Master cannot be deleted")
                        );
                        w.ticket_operations.insert(ticket.id.clone());
                        assert!(w.ticket_delete_reason(&ticket, cx).is_some());
                        w.ticket_operations.remove(&ticket.id);
                        let session = w.ticket_session(&ticket, cx).unwrap();
                        session.update(cx, |s, _| s.queue.push("queued".into()));
                        assert!(w.ticket_delete_reason(&ticket, cx).is_some());
                        session.update(cx, |s, _| s.queue.clear());
                        // Both entry points resolve to the same confirmation; closing cancels.
                        w.delete_session(session, window, cx);
                    });
                    window.render_frame(cx);
                })
                .unwrap();
                cx.run_until_parked();
                cx.advance_clock(Duration::from_millis(250));
                cx.update_window(handle.into(), |_, window, cx| window.render_frame(cx))
                    .unwrap();
                cx.capture_screenshot(handle.into())
                    .unwrap()
                    .save(output.join(format!("delete-{appearance}-{width}.png")))
                    .unwrap();
                cx.update_window(handle.into(), |_, window, cx| {
                    window.close_dialog(cx);
                    workspace.as_ref().unwrap().update(cx, |w, cx| {
                        let ticket = w
                            .tickets
                            .iter()
                            .find(|t| t.stage == Stage::Planning)
                            .unwrap()
                            .clone();
                        assert!(!ticket.deletion_pending);
                        assert!(w.ticket_session(&ticket, cx).is_some());
                        w.delete_ticket(&ticket.id, window, cx);
                    });
                    window.close_dialog(cx);
                })
                .unwrap();
                cx.update_window(handle.into(), |_, window, cx| {
                    workspace.as_ref().unwrap().update(cx, |w, cx| {
                        let ticket = w
                            .tickets
                            .iter()
                            .find(|t| t.stage == Stage::Todo)
                            .unwrap()
                            .id
                            .clone();
                        w.edit_ticket(&project.id, Some(ticket), window, cx);
                    });
                    window.render_frame(cx);
                })
                .unwrap();
                cx.run_until_parked();
                cx.advance_clock(Duration::from_millis(250));
                cx.update_window(handle.into(), |_, window, cx| window.render_frame(cx))
                    .unwrap();
                cx.capture_screenshot(handle.into())
                    .unwrap()
                    .save(output.join(format!("dialog-{appearance}-{width}.png")))
                    .unwrap();
            }
        }
    }
}
