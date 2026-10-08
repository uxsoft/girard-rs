use super::*;
use crate::{
    kanban::{self, MergeStep, Stage, Ticket},
    ticket_dialog::{Saved, TicketDialog},
};

/// Transient presentation state, shared by board cards and ticket conversations.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TicketActivity {
    Idle,
    Waiting,
    Working,
    Ready,
    Error,
    Done,
}

impl TicketActivity {
    fn label(self) -> &'static str {
        match self {
            Self::Idle => "Idle",
            Self::Waiting => "Waiting for input",
            Self::Working => "In progress",
            Self::Ready => "Ready",
            Self::Error => "Error",
            Self::Done => "Done",
        }
    }
}

#[derive(Default)]
struct ActivitySignals {
    operation: bool,
    pending_action: bool,
    busy: bool,
    error: bool,
    needs_input: bool,
    plan_ready: bool,
    merge_ready: bool,
    session_present: bool,
    queued: bool,
    blocked: bool,
}

impl ActivitySignals {
    fn from_session(session: Option<&Session>) -> Self {
        use store::{ChatItem, Decision};
        Self {
            pending_action: session.is_some_and(|s| {
                s.record.items.iter().any(|item| {
                    matches!(
                        item,
                        ChatItem::Question {
                            decision: Decision::Pending,
                            ..
                        } | ChatItem::Permission {
                            decision: Decision::Pending,
                            ..
                        }
                    )
                })
            }),
            busy: session.is_some_and(|s| s.is_busy()),
            error: session.is_some_and(|s| s.error().is_some()),
            needs_input: session.is_some_and(|s| s.status() == Status::NeedsInput),
            plan_ready: session.is_some_and(|s| s.plan_ready()),
            merge_ready: session.is_some_and(|s| s.merge_ready()),
            session_present: session.is_some(),
            queued: session.is_some_and(|s| !s.queue.is_empty()),
            ..Default::default()
        }
    }
}

fn resolve_activity(stage: Stage, prepared: bool, s: &ActivitySignals) -> TicketActivity {
    // Native plan approval holds a busy harness open, but is precisely the
    // point at which the board can advance it into implementation.
    let planning_ready = stage == Stage::Planning && s.plan_ready && !s.queued;
    if stage == Stage::Done {
        TicketActivity::Done
    } else if s.operation {
        TicketActivity::Working
    } else if s.pending_action {
        TicketActivity::Waiting
    } else if s.busy && !s.needs_input && !planning_ready {
        TicketActivity::Working
    } else if s.error {
        TicketActivity::Error
    } else if !s.blocked
        && !s.queued
        && s.session_present
        && prepared
        && match stage {
            Stage::Planning => planning_ready,
            Stage::InProgress => !s.needs_input,
            Stage::Merge => s.merge_ready,
            _ => false,
        }
    {
        TicketActivity::Ready
    } else if s.needs_input {
        TicketActivity::Waiting
    } else {
        TicketActivity::Idle
    }
}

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
    pub(super) fn ticket_activity_badge(&self, ticket: &Ticket, cx: &App) -> AnyElement {
        let session = self.ticket_session(ticket, cx);
        let session = session.as_ref().map(|s| s.read(cx));
        let merge_blocked = matches!(ticket.stage, Stage::InProgress | Stage::Merge)
            && self.project_merge_busy(&ticket.project_id, Some(&ticket.id), cx);
        let session_blocked = session.is_some_and(|s| s.record.workflow_blocked);
        let signals = ActivitySignals {
            operation: self.ticket_operations.contains(&ticket.id)
                || session.is_some_and(|s| s.workflow_running),
            error: self.workflow_error.is_some()
                || ticket.error.is_some()
                || session.is_some_and(|s| s.error().is_some()),
            blocked: merge_blocked || session_blocked || self.workflow_error.is_some(),
            ..ActivitySignals::from_session(session)
        };
        let activity = resolve_activity(ticket.stage, ticket.prepared, &signals);
        let tooltip = match activity {
            TicketActivity::Waiting => "Waiting for user input".to_string(),
            TicketActivity::Ready => format!(
                "Ready for {}",
                match ticket.stage {
                    Stage::Planning => "In Progress",
                    Stage::InProgress => "Merge",
                    Stage::Merge => "final integration and Done",
                    _ => unreachable!(),
                }
            ),
            TicketActivity::Idle => (if ticket.stage == Stage::Todo {
                "Work has not started"
            } else if session.is_none() {
                "Ticket session is unavailable"
            } else if signals.queued {
                "Queued messages must finish before advancing"
            } else if merge_blocked {
                "Waiting for Master or another merge to finish"
            } else if session_blocked || !ticket.prepared {
                "Ticket session must be prepared before advancing"
            } else if ticket.stage == Stage::Planning {
                "A final plan and answers to all questions are required"
            } else if ticket.stage == Stage::Merge {
                "Merge preparation is not yet complete"
            } else {
                "No work is running"
            })
            .to_string(),
            TicketActivity::Error => self
                .workflow_error
                .as_ref()
                .or(ticket.error.as_ref())
                .cloned()
                .or_else(|| session.and_then(|s| s.error()).map(str::to_owned))
                .unwrap_or_else(|| "Session failed; see the conversation for details".into()),
            TicketActivity::Working => "Work is in progress".into(),
            TicketActivity::Done => "Ticket is complete".into(),
        };
        let theme = cx.theme();
        let brand = design::brand(cx);
        let (foreground, background) = match activity {
            TicketActivity::Idle => (theme.muted_foreground, theme.secondary),
            TicketActivity::Waiting | TicketActivity::Working => {
                (brand.accent_text, brand.accent_soft)
            }
            TicketActivity::Ready | TicketActivity::Done => {
                (theme.success, theme.success.opacity(0.08))
            }
            TicketActivity::Error => (theme.danger, theme.danger.opacity(0.08)),
        };
        div()
            .id(SharedString::from(format!("ticket-activity-{}", ticket.id)))
            .flex_shrink_0()
            .px_2()
            .py_1()
            .rounded(px(6.))
            .text_xs()
            .font_semibold()
            .whitespace_nowrap()
            .text_color(foreground)
            .bg(background)
            .tooltip(move |window, cx| {
                gpui_kit::component::tooltip::Tooltip::new(tooltip.clone()).build(window, cx)
            })
            .child(activity.label())
            .test_support()
            .into_any_element()
    }

    pub(super) fn prepare_migrated_tickets(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.workflow_error.is_some() {
            return;
        }
        let ids = self
            .tickets
            .iter()
            .filter(|t| {
                t.stage == Stage::InProgress && !t.prepared && t.base.is_some() && t.error.is_none()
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
        if ticket.stage != Stage::Todo || self.ticket_operations.contains(&ticket.id) {
            return;
        }
        let view = cx.new(|cx| TicketDialog::new(ticket, editing, self.hub.clone(), window, cx));
        self._subscriptions.push(cx.subscribe_in(
            &view,
            window,
            |this, _, saved: &Saved, window, cx| {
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
                session.update(cx, |s, cx| s.send(prompt, &ctx, cx));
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
        if self.ticket_operations.contains(id) {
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
                            s.send(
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
        if ticket.stage != Stage::Merge {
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
                    .child(
                        h_flex()
                            .justify_end()
                            .child(self.ticket_activity_badge(&ticket, cx)),
                    )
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

#[cfg(test)]
mod activity_tests {
    use super::{ActivitySignals, TicketActivity, resolve_activity};
    use crate::{
        kanban::Stage,
        session::Session,
        store::{self, ProjectRecord, SessionDefaults, SessionRecord},
    };
    use gpui_kit::{AppContext as _, TestAppContext};

    #[gpui_kit::test]
    fn ticket_activity_tracks_session_requests(cx: &mut TestAppContext) {
        use store::{ChatItem, Decision};
        let project = ProjectRecord::new("Preview".into(), "/tmp".into());
        let mut record = SessionRecord::new(&project, SessionDefaults::default());
        record.ticket_stage = Some(Stage::Planning);
        record.final_plan = Some("Approved implementation outline".into());
        let session = cx.new(|cx| Session::new(record, cx));
        session.update(cx, |s, _| {
            let activity = |s: &Session| {
                resolve_activity(
                    Stage::Planning,
                    true,
                    &ActivitySignals::from_session(Some(s)),
                )
            };
            assert_eq!(activity(s), TicketActivity::Ready);
            s.record.items.push(ChatItem::Plan {
                request_id: "plan".into(),
                input: serde_json::json!({}),
                decision: Decision::Pending,
            });
            assert_eq!(activity(s), TicketActivity::Ready);
            for request in [
                ChatItem::Question {
                    request_id: "question".into(),
                    input: serde_json::json!({}),
                    answers: vec![],
                    decision: Decision::Pending,
                },
                ChatItem::Permission {
                    request_id: "permission".into(),
                    tool_name: "shell".into(),
                    input: serde_json::json!({}),
                    reason: None,
                    suggestions: serde_json::json!([]),
                    decision: Decision::Pending,
                },
            ] {
                s.record.items.push(request);
                assert_eq!(activity(s), TicketActivity::Waiting);
                s.record.items.pop();
                assert_eq!(activity(s), TicketActivity::Ready);
            }
            s.record.items.clear();
            s.queue.push("One more requirement".into());
            assert_eq!(activity(s), TicketActivity::Idle);
            s.queue.clear();
            assert_eq!(activity(s), TicketActivity::Ready);
        });
    }

    #[test]
    fn ticket_activity_readiness_and_precedence() {
        use TicketActivity::*;
        let mut s = ActivitySignals::default();
        assert_eq!(resolve_activity(Stage::Todo, false, &s), Idle);
        assert_eq!(resolve_activity(Stage::InProgress, true, &s), Idle);
        s.session_present = true;
        assert_eq!(resolve_activity(Stage::InProgress, false, &s), Idle);
        assert_eq!(resolve_activity(Stage::InProgress, true, &s), Ready);
        assert_eq!(resolve_activity(Stage::Planning, true, &s), Idle);
        s.plan_ready = true;
        assert_eq!(resolve_activity(Stage::Planning, true, &s), Ready);
        s.busy = true;
        s.needs_input = true; // Native plan approval holds the harness open.
        assert_eq!(resolve_activity(Stage::Planning, true, &s), Ready);
        s.pending_action = true; // A question or permission supersedes the plan.
        assert_eq!(resolve_activity(Stage::Planning, true, &s), Waiting);
        s.error = true;
        assert_eq!(resolve_activity(Stage::Planning, true, &s), Waiting);
        s.operation = true; // An active retry supersedes stale errors/input.
        assert_eq!(resolve_activity(Stage::Planning, true, &s), Working);
        assert_eq!(resolve_activity(Stage::Done, true, &s), Done);
        s.operation = false;
        s.pending_action = false;
        assert_eq!(resolve_activity(Stage::Planning, true, &s), Error);
        s.plan_ready = false;
        // A harness held open for a plan decision is not executing work.
        assert_eq!(resolve_activity(Stage::Planning, true, &s), Error);
        s.needs_input = false;
        assert_eq!(resolve_activity(Stage::Planning, true, &s), Working);
        s.needs_input = true;
        s.busy = false;
        assert_eq!(resolve_activity(Stage::Planning, true, &s), Error);
        s.error = false;
        assert_eq!(resolve_activity(Stage::Planning, true, &s), Waiting);
        s.busy = true;
        assert_eq!(resolve_activity(Stage::Planning, true, &s), Waiting);
        assert_eq!(resolve_activity(Stage::InProgress, true, &s), Waiting);
    }

    #[test]
    fn ticket_activity_blockers_and_merge_readiness() {
        use TicketActivity::*;
        for stage in [Stage::Planning, Stage::InProgress, Stage::Merge] {
            let mut s = ActivitySignals {
                session_present: true,
                plan_ready: true,
                merge_ready: true,
                ..Default::default()
            };
            assert_eq!(resolve_activity(stage, true, &s), Ready);
            s.queued = true;
            assert_eq!(resolve_activity(stage, true, &s), Idle);
            s.queued = false;
            s.blocked = true; // Master, another merge, or session preparation.
            assert_eq!(resolve_activity(stage, true, &s), Idle);
            s.error = true; // Includes global workflow failures.
            assert_eq!(resolve_activity(stage, true, &s), Error);
            s.operation = true;
            assert_eq!(resolve_activity(stage, true, &s), Working);
        }
        let s = ActivitySignals {
            session_present: true,
            ..Default::default()
        };
        assert_eq!(resolve_activity(Stage::Merge, true, &s), Idle);
        assert_eq!(resolve_activity(Stage::Todo, true, &s), Idle);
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
            (
                Stage::Planning,
                "Clarify keyboard behavior for very long ticket titles",
            ),
            (Stage::Planning, "Prepare the ticket worktree"),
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
                store::save_settings(&settings).unwrap();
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
                        view.update(cx, |w, cx| {
                            for ticket in w.tickets.clone() {
                                if ticket.title == "Prepare the ticket worktree" {
                                    w.ticket_operations.insert(ticket.id.clone());
                                }
                                if ticket.title.starts_with("Clarify keyboard") {
                                    w.ticket_session(&ticket, cx).unwrap().update(cx, |s, cx| {
                                        s.record.items.push(store::ChatItem::Question {
                                            request_id: "preview-question".into(),
                                            input: serde_json::json!({"questions": [{"header": "Keyboard", "question": "Which shortcut should open a ticket?", "options": [{"label": "Enter", "description": "Use the existing shortcut"}]}]}),
                                            answers: vec![None],
                                            decision: store::Decision::Pending,
                                        });
                                        cx.notify();
                                    });
                                }
                            }
                        });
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
                if width > 1000. {
                    cx.update_window(handle.into(), |_, window, cx| {
                        let view = workspace.as_ref().unwrap();
                        let ticket = view
                            .read(cx)
                            .tickets
                            .iter()
                            .find(|t| t.title == "Search conversations across projects")
                            .unwrap()
                            .clone();
                        let badge_id = SharedString::from(format!("ticket-activity-{}", ticket.id));
                        // The noninteractive badge must bubble clicks to its card.
                        window.click(badge_id.clone(), cx);
                        assert_eq!(
                            view.read(cx).active.as_ref().unwrap().read(cx).id(),
                            ticket.session_id
                        );
                        view.update(cx, |w, cx| w.open_board(&project.id, cx));
                        window.render_frame(cx);
                        // Dragging from the badge still reaches the card's drag handler.
                        // Drop on its own column to avoid starting any agent work.
                        let from = window.find(badge_id).bounds().center();
                        window.drag(from, from + point(px(-20.), px(40.)), cx);
                        assert_eq!(
                            view.read(cx)
                                .tickets
                                .iter()
                                .find(|t| t.id == ticket.id)
                                .unwrap()
                                .stage,
                            Stage::Planning
                        );
                        view.update(cx, |w, cx| w.open_board(&project.id, cx));
                        window.render_frame(cx);
                        view.read(cx).ticket_focus[&ticket.id]
                            .clone()
                            .focus(window, cx);
                        window.press("enter", cx);
                        assert_eq!(
                            view.read(cx).active.as_ref().unwrap().read(cx).id(),
                            ticket.session_id
                        );
                    })
                    .unwrap();
                }
                // Capture the same live resolver in the conversation header for
                // every session-backed card, including the long waiting label.
                let ids = cx.update(|cx| {
                    workspace
                        .as_ref()
                        .unwrap()
                        .read(cx)
                        .tickets
                        .iter()
                        .filter(|t| t.stage != Stage::Todo)
                        .map(|t| t.id.clone())
                        .collect::<Vec<_>>()
                });
                for (index, id) in ids.iter().enumerate() {
                    cx.update_window(handle.into(), |_, window, cx| {
                        workspace
                            .as_ref()
                            .unwrap()
                            .update(cx, |w, cx| w.open_ticket(id, window, cx));
                        window.render_frame(cx);
                    })
                    .unwrap();
                    cx.run_until_parked();
                    cx.update_window(handle.into(), |_, window, cx| window.render_frame(cx))
                        .unwrap();
                    cx.capture_screenshot(handle.into())
                        .unwrap()
                        .save(
                            output.join(format!("ticket-header-{appearance}-{width}-{index}.png")),
                        )
                        .unwrap();
                }
                cx.update_window(handle.into(), |_, window, cx| {
                    workspace.as_ref().unwrap().update(cx, |w, cx| {
                        let ticket = w
                            .tickets
                            .iter()
                            .find(|t| t.stage == Stage::Todo)
                            .unwrap()
                            .id
                            .clone();
                        w.open_board(&project.id, cx);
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
