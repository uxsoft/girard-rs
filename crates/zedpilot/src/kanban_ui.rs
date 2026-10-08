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

#[derive(Clone, Debug, PartialEq, Eq)]
struct ActivityPresentation {
    activity: TicketActivity,
    tooltip: String,
}

impl ActivityPresentation {
    fn render(&self, id: &str, cx: &App) -> AnyElement {
        let self_tooltip = self.tooltip.clone();
        let theme = cx.theme();
        let brand = design::brand(cx);
        let (foreground, background) = match self.activity {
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
            .id(SharedString::from(format!("ticket-activity-{}", id)))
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
                gpui_kit::component::tooltip::Tooltip::new(self_tooltip.clone()).build(window, cx)
            })
            .child(self.activity.label())
            .test_support()
            .into_any_element()
    }
}

#[path = "kanban_board.rs"]
mod board;
pub(super) use board::Board;
use board::{BoardModel, CardAction, CardPresentation, DragTicket};

pub(super) struct PendingBoardMove {
    destination: Stage,
    before: Option<String>,
}

fn deletion_reason(
    workflow_error: bool,
    master: bool,
    project_busy: bool,
    session_idle: bool,
) -> Option<&'static str> {
    if workflow_error {
        Some("Repair the workflow metadata before deleting tickets")
    } else if master {
        Some("Master cannot be deleted")
    } else if project_busy {
        Some("Wait for project Git operations to finish")
    } else if !session_idle {
        Some("Stop the agent and resolve pending input or queued messages before deleting")
    } else {
        None
    }
}

impl Workspace {
    pub(super) fn ticket_activity_badge(&self, ticket: &Ticket, cx: &App) -> AnyElement {
        let session = self.ticket_session(ticket, cx);
        let merge_blocked = matches!(ticket.stage, Stage::InProgress | Stage::Merge)
            && self.project_merge_busy(&ticket.project_id, Some(&ticket.id), cx);
        self.ticket_activity(
            ticket,
            session.as_ref().map(|s| s.read(cx)),
            merge_blocked,
            self.deletion_running(&ticket.project_id),
        )
        .render(&ticket.id, cx)
    }

    fn ticket_activity(
        &self,
        ticket: &Ticket,
        session: Option<&Session>,
        merge_blocked: bool,
        deletion_blocked: bool,
    ) -> ActivityPresentation {
        let session_blocked = session.is_some_and(|s| s.record.workflow_blocked);
        let signals = ActivitySignals {
            operation: self.ticket_operations.contains(&ticket.id)
                || session.is_some_and(|s| s.workflow_running),
            error: self.workflow_error.is_some()
                || ticket.error.is_some()
                || session.is_some_and(|s| s.error().is_some()),
            blocked: merge_blocked
                || deletion_blocked
                || ticket.deletion_pending
                || session_blocked
                || self.workflow_error.is_some(),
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
            } else if ticket.deletion_pending || deletion_blocked {
                "Finish ticket deletion before advancing"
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
        ActivityPresentation { activity, tooltip }
    }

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

    /// Build shared project/session deletion checks once per render,
    /// rather than scanning every ticket and transcript for every sidebar row.
    pub(super) fn refresh_ticket_delete_reasons(&mut self, cx: &App) {
        if self.tickets.is_empty() {
            self.ticket_delete_reasons.clear();
            return;
        }
        let ticket_sessions: std::collections::HashSet<_> = self
            .tickets
            .iter()
            .map(|ticket| ticket.session_id.as_str())
            .collect();
        let masters: std::collections::HashSet<_> = self
            .projects
            .iter()
            .filter_map(|p| p.master_session_id.as_deref())
            .collect();
        let sessions: HashMap<_, _> = self
            .sessions
            .iter()
            .map(|entity| entity.read(cx))
            .filter(|session| ticket_sessions.contains(session.id()))
            .map(|session| {
                (
                    session.id(),
                    (
                        session.deletion_idle(),
                        session.record.project_master || masters.contains(session.id()),
                    ),
                )
            })
            .collect();
        let busy_projects: std::collections::HashSet<_> = self
            .tickets
            .iter()
            .filter(|t| {
                self.ticket_operations.contains(&t.id)
                    || (self.merge_assisting.contains(&t.id)
                        && sessions
                            .get(t.session_id.as_str())
                            .is_some_and(|(idle, _)| !idle))
            })
            .map(|t| t.project_id.as_str())
            .collect();
        self.ticket_delete_reasons = self
            .tickets
            .iter()
            .map(|ticket| {
                let (idle, master) = sessions
                    .get(ticket.session_id.as_str())
                    .copied()
                    .unwrap_or((true, false));
                let reason = deletion_reason(
                    self.workflow_error.is_some(),
                    master || masters.contains(ticket.session_id.as_str()),
                    busy_projects.contains(ticket.project_id.as_str()),
                    idle,
                );
                (ticket.session_id.clone(), reason)
            })
            .collect();
    }

    pub(super) fn render_ticket_delete_reason(&self, ticket: &Ticket) -> Option<&'static str> {
        self.ticket_delete_reasons[&ticket.session_id]
    }

    pub(super) fn ticket_delete_reason(&self, ticket: &Ticket, cx: &App) -> Option<&'static str> {
        let session = self.ticket_session(ticket, cx);
        deletion_reason(
            self.workflow_error.is_some(),
            self.projects
                .iter()
                .any(|p| p.master_session_id.as_deref() == Some(&ticket.session_id))
                || session
                    .as_ref()
                    .is_some_and(|s| self.session_is_master(s.read(cx))),
            self.tickets.iter().any(|t| {
                t.project_id == ticket.project_id
                    && (self.ticket_operations.contains(&t.id)
                        || (self.merge_assisting.contains(&t.id)
                            && self
                                .ticket_session(t, cx)
                                .is_some_and(|s| !s.read(cx).deletion_idle())))
            }),
            session.as_ref().is_none_or(|s| s.read(cx).deletion_idle()),
        )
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

    /// The board's copy of ticket `id`; it may be gone after an await.
    fn ticket_mut(&mut self, id: &str) -> Option<&mut Ticket> {
        let ticket = self.tickets.iter_mut().find(|t| t.id == id);
        if ticket.is_none() {
            tracing::warn!("ticket {id} is no longer on the board");
        }
        ticket
    }

    fn replace_ticket(&mut self, ticket: Ticket) {
        if let Some(t) = self.ticket_mut(&ticket.id) {
            *t = ticket;
        }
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
        self.replace_ticket(ticket.clone());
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
                        this.pending_board_moves.remove(&ticket.id);
                        this.background_tickets.remove(&ticket.id);
                        this.save_board_order(&ticket.project_id, None, window, cx);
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
                this.save_board_order(&saved.0.project_id, None, window, cx);
                window.close_dialog(cx);
                cx.notify();
            },
        ));
        window.open_dialog(cx, move |dialog, _, _| {
            let submit = view.clone();
            dialog
                .title(if editing { "Edit ticket" } else { "New ticket" })
                .w(crate::design::layout_px(640.))
                .child(view.clone())
                // Enter confirms the dialog; save instead of just closing it.
                // The `Saved` subscription closes it once the ticket is stored.
                .on_ok(move |_, window, cx| {
                    submit.update(cx, |dialog, cx| dialog.submit(window, cx));
                    false
                })
        });
    }
    /// Opens the new-ticket dialog for the board on screen, if any.
    pub(crate) fn new_ticket(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(project) = self
            .settings
            .active_board
            .clone()
            .filter(|id| self.project(id).is_some())
        else {
            return;
        };
        if window.has_active_dialog(cx) {
            return;
        }
        self.edit_ticket(&project, None, window, cx);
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
                .w(crate::design::layout_px(440.))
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
    pub(super) fn transition_ticket(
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
        let session = self.ticket_session(&ticket, cx);
        if let Some(reason) = self.move_block_reason(
            &ticket,
            session.as_ref().map(|s| s.read(cx)),
            self.project_merge_busy(&ticket.project_id, Some(id), cx),
            self.deletion_running(&ticket.project_id),
            cx,
        ) {
            window.push_notification(reason, cx);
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
                self.replace_ticket(changed.clone());
                session.update(cx, |s, cx| {
                    s.implement_ticket(changed.execution_mode, &ctx, cx)
                });
                self.activate_workflow_session(session, window, cx);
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
                self.replace_ticket(changed);
                self.start_merge_chat(id, window, cx);
            }
            _ => {}
        }
        if !self.ticket_operations.contains(id) {
            self.finish_board_move(id, window, cx);
        }
        cx.notify();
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
            let Some(t) = self.ticket_mut(id) else {
                return;
            };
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
                self.activate_workflow_session(session, window, cx);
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
        self.replace_ticket(ticket.clone());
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
        mut ticket: Ticket,
        merging: bool,
        needs_agent: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.ticket_operations.remove(&ticket.id);
        if let Some(session) = self.ticket_session(&ticket, cx) {
            ticket.effort = session.read(cx).record.effort.clone();
            if let Err(e) = ticket.save() {
                window.push_notification(format!("Could not save ticket effort: {e:#}"), cx);
            }
        }
        let Some(saved) = self.tickets.iter_mut().find(|t| t.id == ticket.id) else {
            return;
        };
        *saved = ticket.clone();
        self.finish_board_move(&ticket.id, window, cx);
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
        if ticket.stage == Stage::Done {
            self.discard_done_session(&ticket, cx);
            cx.notify();
            return;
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
                        let Some(t) = self.ticket_mut(&ticket.id) else {
                            return;
                        };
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
                        self.activate_workflow_session(session, window, cx);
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
                    let Some(t) = self.ticket_mut(&ticket.id) else {
                        return;
                    };
                    t.initial_sent = true;
                    if let Err(error) = t.save() {
                        window.push_notification(format!("Cannot save send intent: {error:#}"), cx);
                        return;
                    }
                    session.update(cx, |s, cx| s.send(ticket.prompt.clone(), &ctx, cx));
                    self.activate_workflow_session(session, window, cx);
                }
                Err(error) => window.push_notification(error, cx),
            }
        }
        cx.notify();
    }

    /// A finished ticket keeps its card only: stop and forget its chat.
    fn discard_done_session(&mut self, ticket: &Ticket, cx: &mut Context<Self>) {
        if let Some(session) = self.ticket_session(ticket, cx) {
            session.update(cx, |s, cx| s.detach_for_deletion(cx));
            let active = self.active.as_ref() == Some(&session);
            self.sessions.retain(|s| s != &session);
            if active {
                self.open_board(&ticket.project_id, cx);
            }
        }
        self.merge_assisting.remove(&ticket.id);
        self.background_tickets.remove(&ticket.id);
        if self.settings.active_session.as_deref() == Some(&ticket.session_id) {
            self.settings.active_session = None;
            self.save_settings();
        }
        if let Err(error) = store::delete_session(&ticket.session_id) {
            tracing::warn!("Cannot delete finished ticket session: {error:#}");
        }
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
    fn move_block_reason(
        &self,
        ticket: &Ticket,
        session: Option<&Session>,
        merge_busy: bool,
        deleting: bool,
        cx: &App,
    ) -> Option<String> {
        let reason = if self.workflow_error.is_some() {
            "Repair the workflow metadata before moving tickets"
        } else if ticket.deletion_pending || deleting {
            "Finish ticket deletion before moving tickets"
        } else if self.ticket_operations.contains(&ticket.id) {
            "Wait for the ticket operation to finish"
        } else {
            match ticket.stage {
                Stage::Todo
                    if ticket.model.is_none()
                        || !self.hub.read(cx).harness_usable(ticket.harness) =>
                {
                    "Choose an installed harness and a connected provider/model before planning"
                }
                Stage::Planning if !session.is_some_and(|s| s.plan_ready()) => {
                    "A final plan and answers to all questions are required"
                }
                Stage::InProgress if session.is_none() => {
                    "Prepare the ticket session before merging"
                }
                Stage::InProgress
                    if session.is_some_and(|s| {
                        s.is_busy() || s.status() == Status::NeedsInput || !s.queue.is_empty()
                    }) =>
                {
                    "Finish the ticket turn and pending questions before merging"
                }
                Stage::InProgress if merge_busy => "Wait for Master and other merges to finish",
                Stage::Merge | Stage::Done => "This stage advances automatically",
                _ => return None,
            }
        };
        Some(reason.into())
    }

    fn drop_ticket(
        &mut self,
        drag: &DragTicket,
        destination: Stage,
        before: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(ticket) = self
            .tickets
            .iter()
            .find(|ticket| ticket.id == drag.card.id)
            .cloned()
        else {
            return;
        };
        if ticket.deletion_pending
            || self.deletion_running(&ticket.project_id)
            || ticket.project_id != drag.project
            || ticket.stage != drag.card.stage
            || self.workflow_error.is_some()
            || self.ticket_operations.contains(&ticket.id)
        {
            return;
        }
        if ticket.stage == destination {
            self.save_board_order(
                &ticket.project_id,
                Some((&ticket.id, destination, before.as_deref())),
                window,
                cx,
            );
            return;
        }
        if ticket.stage.next() != Some(destination) {
            return;
        }
        self.pending_board_moves.insert(
            ticket.id.clone(),
            PendingBoardMove {
                destination,
                before,
            },
        );
        self.background_tickets.insert(ticket.id.clone());
        self.transition_ticket(&ticket.id, destination, window, cx);
        if !self.ticket_operations.contains(&ticket.id) {
            self.finish_board_move(&ticket.id, window, cx);
            if self
                .tickets
                .iter()
                .any(|t| t.id == ticket.id && t.stage == ticket.stage)
            {
                self.background_tickets.remove(&ticket.id);
            }
        }
    }

    fn save_board_order(
        &mut self,
        project: &str,
        placement: Option<(&str, Stage, Option<&str>)>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let previous = self.board_orders.get(project).cloned().unwrap_or_default();
        let mut order = previous.clone();
        order.reconcile(project, &self.tickets);
        if let Some((id, stage, before)) = placement {
            order.place(id, stage, before);
        }
        if order == previous {
            return;
        }
        match order.save(project) {
            Ok(()) => {
                self.board_orders.insert(project.to_owned(), order);
            }
            Err(error) => {
                // Reconcile successful workflow changes, but do not claim a failed
                // manual reorder was saved. Ticket metadata always owns its stage.
                let mut fallback = previous;
                fallback.reconcile(project, &self.tickets);
                self.board_orders.insert(project.to_owned(), fallback);
                window.push_notification(format!("Cannot save board order: {error:#}"), cx);
            }
        }
        cx.notify();
    }

    fn finish_board_move(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let pending = self.pending_board_moves.remove(id);
        let Some(ticket) = self.tickets.iter().find(|t| t.id == id).cloned() else {
            return;
        };
        let placement = pending
            .as_ref()
            .filter(|p| p.destination == ticket.stage)
            .map(|p| (id, ticket.stage, p.before.as_deref()));
        self.save_board_order(&ticket.project_id, placement, window, cx);
    }

    fn activate_workflow_session(
        &mut self,
        session: Entity<Session>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let background = self.tickets.iter().any(|ticket| {
            ticket.session_id == session.read(cx).id()
                && self.background_tickets.contains(&ticket.id)
        });
        if !background {
            self.activate(session, window, cx);
        }
    }

    pub(super) fn render_board(&mut self, project_id: &str, cx: &mut Context<Self>) -> AnyElement {
        let Some(project) = self.project(project_id) else {
            return div().into_any_element();
        };
        let mut model = BoardModel {
            project: project.id.clone(),
            name: project.name.clone(),
            repository: format!(
                "{} · {}",
                project.remote,
                project.target_branch.as_deref().unwrap_or("default branch")
            ),
            error: self.workflow_error.clone(),
            columns: Default::default(),
        };
        let sessions: HashMap<_, _> = self
            .sessions
            .iter()
            .map(|s| (s.read(cx).id(), s.read(cx)))
            .collect();
        let merge_busy = self.project_merge_busy(project_id, None, cx);
        let deleting = self.deletion_running(project_id);
        let mut cards = HashMap::new();
        for ticket in self.tickets.iter().filter(|t| t.project_id == project_id) {
            let session = sessions.get(ticket.session_id.as_str()).copied();
            let working = self.ticket_operations.contains(&ticket.id);
            let state = if ticket.deletion_pending {
                "Deletion pending"
            } else {
                ""
            };
            let merge_blocked = match ticket.stage {
                Stage::InProgress => merge_busy,
                Stage::Merge => self.project_merge_busy(project_id, Some(&ticket.id), cx),
                _ => false,
            };
            let activity = self.ticket_activity(ticket, session, merge_blocked, deleting);
            let move_blocked = self.move_block_reason(ticket, session, merge_busy, deleting, cx);
            let mut actions = Vec::new();
            let retry = (!ticket.prepared && ticket.stage != Stage::Todo)
                || ticket.stage == Stage::Merge
                || (ticket.stage == Stage::Planning && !ticket.initial_sent);
            if retry {
                actions.push((
                    if ticket.stage == Stage::Merge {
                        CardAction::RetryMerge
                    } else {
                        CardAction::Prepare
                    },
                    working,
                ));
            } else if let Some(next) = ticket.stage.next() {
                actions.push((CardAction::Move(next), move_blocked.is_some()));
            }
            if !working
                && ticket.prepared
                && let Some(session) = session
                && !session.has_process()
                && !session.is_busy()
                && ((ticket.stage == Stage::Planning && !session.plan_ready())
                    || (ticket.stage == Stage::InProgress
                        && Some(session.record.mode.clone())
                            == harnesses::get(ticket.harness).plan_mode()))
            {
                actions.push((
                    if ticket.stage == Stage::Planning {
                        CardAction::ResumePlanning
                    } else {
                        CardAction::ResumeImplementation
                    },
                    false,
                ));
            }
            if ticket.deletion_pending {
                actions.clear();
            }
            let delete_blocked = self.render_ticket_delete_reason(ticket).map(str::to_owned);
            actions.insert(
                0,
                (
                    if ticket.deletion_pending {
                        CardAction::RetryDeletion
                    } else {
                        CardAction::Delete
                    },
                    delete_blocked.is_some(),
                ),
            );
            cards.insert(
                ticket.id.clone(),
                Arc::new(CardPresentation {
                    id: ticket.id.clone(),
                    title: ticket.title.clone(),
                    metadata: format!(
                        "{} · {}",
                        ticket.harness.label(),
                        ticket.model.as_deref().unwrap_or("Choose model")
                    ),
                    stage: ticket.stage,
                    state,
                    activity,
                    error: ticket.error.clone(),
                    working: working || ticket.deletion_pending || deleting,
                    delete_blocked,
                    move_blocked,
                    actions,
                }),
            );
        }
        let order = self.board_orders.entry(project_id.to_owned()).or_default();
        order.reconcile(project_id, &self.tickets);
        for stage in Stage::ALL {
            model.columns[stage.index()] = order
                .column(stage)
                .iter()
                .filter_map(|id| cards.remove(id))
                .collect();
        }
        let board = if let Some(board) = self.board_views.get(project_id) {
            board.update(cx, |board, cx| board.set_model(model, cx));
            board.clone()
        } else {
            let workspace = cx.weak_entity();
            let board = cx.new(|cx| Board::new(model, workspace, cx));
            self.board_views
                .insert(project_id.to_owned(), board.clone());
            board
        };
        board
            .cached(StyleRefinement::default().size_full())
            .into_any_element()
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
        HeadlessAppContext, InputEvent as _,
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
                    effort: None,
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
        if std::env::var_os("WISP_KANBAN_BENCH").is_some() {
            for index in 0..94 {
                let mut ticket = Ticket::new(
                    &project,
                    format!("Benchmark ticket {index}: a longer title to exercise wrapping"),
                    "Plan this task".into(),
                    SessionDefaults::default(),
                );
                if std::env::var("WISP_KANBAN_BENCH").as_deref() == Ok("distributed") {
                    ticket.stage = Stage::ALL[index % Stage::ALL.len()];
                    if ticket.stage != Stage::Todo {
                        ticket.prepared = true;
                        ticket.initial_sent = true;
                        let mut record = SessionRecord::new(&project, ticket.defaults());
                        record.id = ticket.session_id.clone();
                        record.title = ticket.title.clone();
                        record.ticket_stage = Some(ticket.stage);
                        if ticket.stage == Stage::Planning {
                            record.final_plan = Some("Benchmark plan".into());
                        }
                        record.items.push(store::ChatItem::Assistant {
                            presentation: None,
                            text: "Ready".into(),
                        });
                        store::save_session(&record).unwrap();
                    }
                }
                ticket.save().unwrap();
            }
        }
        let mut settings = Settings::default();
        settings.active_board = Some(project.id.clone());
        store::save_settings(&settings).unwrap();
        // Invalid presentation metadata must warn after Root is installed, never
        // prevent the workspace from opening or lock the ticket workflow.
        store::write_atomic(
            &store::data_dir()
                .join("board-order")
                .join(format!("{}.json", project.id)),
            b"{invalid}",
        )
        .unwrap();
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
                cx.update_window(handle.into(), |_, window, cx| {
                    // Startup recovery is exercised above; its toast shadow must
                    // not overlap a card during the pixel-equivalence assertion.
                    window.clear_notifications(cx);
                    workspace.as_ref().unwrap().update(cx, |w, cx| {
                        let verify = |w: &mut Workspace, cx: &mut Context<Workspace>| {
                            w.refresh_ticket_delete_reasons(cx);
                            for ticket in &w.tickets {
                                assert_eq!(w.render_ticket_delete_reason(ticket), w.ticket_delete_reason(ticket, cx),
                                    "rendered deletion availability must match live authorization for {}", ticket.id);
                            }
                        };
                        verify(w, cx);
                        let id = w.tickets[0].id.clone();
                        w.ticket_operations.insert(id.clone());
                        verify(w, cx);
                        w.ticket_operations.remove(&id);
                        let previous_error = w.workflow_error.replace("Test metadata error".into());
                        verify(w, cx);
                        w.workflow_error = previous_error;
                        // Also protect a ticket whose session links to Master.
                        let original_session = w.tickets[0].session_id.clone();
                        w.tickets[0].session_id = w.projects[0].master_session_id.clone().unwrap();
                        verify(w, cx);
                        w.tickets[0].session_id = original_session;
                        verify(w, cx);
                    });
                    window.render_frame(cx);
                })
                .unwrap();
                cx.run_until_parked();
                cx.capture_screenshot(handle.into())
                    .unwrap()
                    .save(output.join(format!("kanban-{appearance}-{width}.png")))
                    .unwrap();
                let preview_stages = if width == 1540. {
                    vec![
                        Stage::Todo,
                        Stage::Planning,
                        Stage::InProgress,
                        Stage::Merge,
                    ]
                } else {
                    vec![Stage::Todo]
                };
                for preview_stage in preview_stages {
                    // Compare the actual dragged view with its stationary source,
                    // including focus styling and all action controls.
                    let (source_bounds, preview_bounds) = cx
                        .update_window(handle.into(), |_, window, cx| {
                            let workspace = workspace.as_ref().unwrap();
                            let id = workspace.read(cx).board_orders[&project.id]
                                .column(preview_stage)[0]
                                .clone();
                            let source = window
                                .find(SharedString::from(format!("ticket-{id}")))
                                .bounds();
                            let start = source.origin + point(px(18.), px(18.));
                            window.dispatch_event(
                                MouseDownEvent {
                                    position: start,
                                    button: MouseButton::Left,
                                    click_count: 1,
                                    modifiers: Default::default(),
                                    first_mouse: false,
                                }
                                .to_platform_input(),
                                cx,
                            );
                            window.render_frame(cx);
                            // Keep the entire preview visible and separate from its
                            // source. On narrow windows the sidebar has enough room;
                            // below the source there may be less than one card height.
                            // Integral travel also preserves the text rasterization phase.
                            let destination = if width == 760. {
                                point(px(20.) - source.size.width - px(12.), px(20.))
                            } else {
                                point(px(20.), px(260.))
                            };
                            for offset in [point(px(20.), px(20.)), destination] {
                                window.dispatch_event(
                                    MouseMoveEvent {
                                        position: start + offset,
                                        pressed_button: Some(MouseButton::Left),
                                        modifiers: Default::default(),
                                    }
                                    .to_platform_input(),
                                    cx,
                                );
                                window.render_frame(cx);
                            }
                            assert!(cx.has_active_drag());
                            let preview = window.find("ticket-preview").bounds();
                            assert_eq!(
                                source.size, preview.size,
                                "Preview must retain source dimensions"
                            );
                            (source, preview)
                        })
                        .unwrap();
                    let screenshot = cx.capture_screenshot(handle.into()).unwrap();
                    screenshot
                        .save(
                            output.join(format!("drag-{appearance}-{width}-{preview_stage:?}.png")),
                        )
                        .unwrap();
                    let scale = screenshot.width() as f32 / width;
                    let crop = |bounds: Bounds<Pixels>| {
                        image::imageops::crop_imm(
                            &screenshot,
                            (f32::from(bounds.origin.x) * scale).round() as u32,
                            (f32::from(bounds.origin.y) * scale).round() as u32,
                            (f32::from(bounds.size.width) * scale).round() as u32,
                            (f32::from(bounds.size.height) * scale).round() as u32,
                        )
                        .to_image()
                    };
                    let source = crop(source_bounds);
                    let preview = crop(preview_bounds);
                    source
                        .save(
                            output
                                .join(format!("source-{appearance}-{width}-{preview_stage:?}.png")),
                        )
                        .unwrap();
                    preview
                        .save(output.join(format!(
                            "preview-{appearance}-{width}-{preview_stage:?}.png"
                        )))
                        .unwrap();
                    // Rounded corners expose whatever is behind the floating card.
                    // Compare the complete card body/border, excluding only those four
                    // corner squares whose pixels include the destination background.
                    let radius = (12. * scale) as u32;
                    assert!(
                        source.enumerate_pixels().all(|(x, y, pixel)| {
                            let corner = (x < radius || x >= source.width() - radius)
                                && (y < radius || y >= source.height() - radius);
                            corner || pixel == preview.get_pixel(x, y)
                        }),
                        "Drag preview pixels differ from the source card"
                    );
                    cx.update_window(handle.into(), |_, window, cx| {
                        window.press("escape", cx);
                        assert!(!cx.has_active_drag());
                        window.render_frame(cx);
                    })
                    .unwrap();
                }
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
                    window.press("escape", cx);
                    assert!(!cx.has_active_drag());
                    window.render_frame(cx);
                    let workspace = workspace.as_ref().unwrap();
                    let ids = workspace.read(cx).board_orders[&project.id]
                        .column(Stage::Todo)
                        .to_vec();
                    let first = window
                        .find(SharedString::from(format!("ticket-{}", ids[0])))
                        .bounds();
                    let second = window
                        .find(SharedString::from(format!("ticket-{}", ids[1])))
                        .bounds();
                    window.drag(
                        second.origin + point(px(18.), px(18.)),
                        first.origin + point(px(18.), px(4.)),
                        cx,
                    );
                    assert_eq!(
                        workspace.read(cx).board_orders[&project.id].column(Stage::Todo)[0],
                        ids[1]
                    );
                    assert_eq!(
                        kanban::order::BoardOrder::load(&project.id).unwrap(),
                        workspace.read(cx).board_orders[&project.id]
                    );
                    assert_eq!(
                        workspace.read(cx).settings.active_board.as_deref(),
                        Some(project.id.as_str())
                    );
                    assert!(workspace.read(cx).active.is_none());
                })
                .unwrap();
                cx.run_until_parked();
                cx.update_window(handle.into(), |_, window, cx| {
                    // Reordering changes retained list geometry. Measure the next
                    // gesture only after its notification has reached the board.
                    window.render_frame(cx);
                    let workspace = workspace.as_ref().unwrap();
                    let before = workspace.read(cx).board_orders[&project.id].clone();
                    let id = before.column(Stage::Todo)[0].clone();
                    let card = window
                        .find(SharedString::from(format!("ticket-{id}")))
                        .bounds();
                    let start = card.origin + point(px(18.), card.size.height * 0.4);
                    // Dropping into the current position does not change order.
                    window.drag(start, start + point(px(32.), px(12.)), cx);
                    assert_eq!(workspace.read(cx).board_orders[&project.id], before);
                    assert!(
                        !window.has_active_dialog(cx),
                        "Reordering must not activate a toolbar button"
                    );
                    // A rejected write leaves the prior manual order visible.
                    let path = store::data_dir()
                        .join("board-order")
                        .join(format!("{}.json", project.id));
                    std::fs::remove_file(&path).unwrap();
                    std::fs::create_dir(&path).unwrap();
                    workspace.update(cx, |w, cx| {
                        w.save_board_order(&project.id, Some((&id, Stage::Todo, None)), window, cx)
                    });
                    assert_eq!(workspace.read(cx).board_orders[&project.id], before);
                    std::fs::remove_dir(&path).unwrap();
                    before.save(&project.id).unwrap();
                })
                .unwrap();
                if width == 1540. {
                    cx.update_window(handle.into(), |_, window, cx| {
                        let workspace = workspace.as_ref().unwrap();
                        let originals = workspace.read(cx).tickets.clone();
                        let progress_id = &workspace.read(cx).board_orders[&project.id]
                            .column(Stage::InProgress)[0];
                        let progress = originals
                            .iter()
                            .find(|t| &t.id == progress_id)
                            .unwrap()
                            .clone();

                        window.render_frame(cx);
                        let from = window
                            .find(SharedString::from(format!("ticket-{}", progress.id)))
                            .bounds()
                            .origin
                            + point(px(18.), px(18.));
                        let to =
                            window.find("column-Merge").bounds().origin + point(px(100.), px(300.));
                        window.drag(from, to, cx);
                        assert_eq!(
                            workspace
                                .read(cx)
                                .tickets
                                .iter()
                                .find(|t| t.id == progress.id)
                                .unwrap()
                                .stage,
                            Stage::InProgress
                        );
                        workspace.update(cx, |w, cx| {
                            for ticket in &mut w.tickets {
                                if ticket.stage == Stage::Merge {
                                    ticket.stage = Stage::Done;
                                }
                            }
                            // Fixed merge target prevents Git discovery; missing test credentials
                            // prevent an agent from starting after the actual transition.
                            w.tickets
                                .iter_mut()
                                .find(|t| t.id == progress.id)
                                .unwrap()
                                .target = Some("main".into());
                            cx.notify();
                        });
                        window.render_frame(cx);
                        window.drag(from, to, cx);
                        assert_eq!(
                            workspace
                                .read(cx)
                                .tickets
                                .iter()
                                .find(|t| t.id == progress.id)
                                .unwrap()
                                .stage,
                            Stage::Merge
                        );
                        assert_eq!(
                            workspace.read(cx).settings.active_board.as_deref(),
                            Some(project.id.as_str())
                        );
                        assert!(workspace.read(cx).active.is_none());
                        assert!(workspace.read(cx).background_tickets.contains(&progress.id));
                        workspace.update(cx, |w, cx| {
                            // Late workflow callbacks must respect navigation intent too.
                            let session = w.ticket_session(&progress, cx).unwrap();
                            w.activate_workflow_session(session.clone(), window, cx);
                            assert!(w.active.is_none());
                            w.background_tickets.remove(&progress.id);
                            w.activate_workflow_session(session.clone(), window, cx);
                            assert_eq!(w.active.as_ref(), Some(&session));
                            w.open_board(&project.id, cx);
                            session.update(cx, |s, cx| {
                                s.record.ticket_stage = Some(Stage::InProgress);
                                s.save();
                                cx.notify();
                            });
                            w.tickets = originals.clone();
                            for ticket in &originals {
                                ticket.save().unwrap();
                            }
                            w.save_board_order(&project.id, None, window, cx);
                            cx.notify();
                        });
                    })
                    .unwrap();
                }
                if width == 760. && appearance == "dark" {
                    cx.update_window(handle.into(), |_, window, cx| {
                        workspace.as_ref().unwrap().update(cx, |w, cx| {
                            let anchor = w
                                .tickets
                                .iter()
                                .find(|t| t.stage == Stage::Planning)
                                .unwrap()
                                .id
                                .clone();
                            let mut prepared = w
                                .tickets
                                .iter()
                                .find(|t| t.stage == Stage::Todo)
                                .unwrap()
                                .clone();
                            let id = prepared.id.clone();
                            w.pending_board_moves.insert(
                                id.clone(),
                                PendingBoardMove {
                                    destination: Stage::Planning,
                                    before: Some(anchor.clone()),
                                },
                            );
                            w.background_tickets.insert(id.clone());
                            w.ticket_operations.insert(id.clone());
                            prepared.prepared = true;
                            prepared.initial_sent = true;
                            prepared.stage = Stage::Planning;
                            prepared.save().unwrap();
                            w.ticket_operation_finished(prepared, false, false, window, cx);
                            assert_eq!(w.board_orders[&project.id].column(Stage::Planning)[0], id);
                            assert!(!w.pending_board_moves.contains_key(&id));
                            assert!(!w.ticket_operations.contains(&id));
                            let session = w
                                .ticket_session(w.tickets.iter().find(|t| t.id == id).unwrap(), cx)
                                .unwrap();
                            w.activate_workflow_session(session, window, cx);
                            assert!(w.active.is_none());
                            assert_eq!(
                                w.settings.active_board.as_deref(),
                                Some(project.id.as_str())
                            );
                        });
                    })
                    .unwrap();
                }
                if std::env::var_os("WISP_KANBAN_BENCH").is_some() {
                    cx.update_window(handle.into(), |_, window, cx| {
                        window.clear_notifications(cx);
                        for streaming in [false, true] {
                        let start = point(px(330.), px(180.));
                        window.dispatch_event(
                            MouseDownEvent {
                                position: start,
                                button: MouseButton::Left,
                                click_count: 1,
                                modifiers: Default::default(),
                                first_mouse: false,
                            }
                            .to_platform_input(),
                            cx,
                        );
                        let session = workspace.as_ref().unwrap().read(cx).sessions.iter()
                            .find(|session| session.read(cx).record.ticket_stage == Some(Stage::Planning)).unwrap().clone();
                        let mut times = Vec::new();
                        for frame in 0..120 {
                            let time = std::time::Instant::now();
                            if streaming {
                                session.update(cx, |session, cx| {
                                    if let Some(store::ChatItem::Assistant { text, .. }) = session.record.items.last_mut() {
                                        text.push_str(" token");
                                    }
                                    cx.notify();
                                });
                            }
                            window.dispatch_event(
                                MouseMoveEvent {
                                    position: start
                                        + point(px(10. + (frame % 50) as f32 * 5.), px(15.)),
                                    pressed_button: Some(MouseButton::Left),
                                    modifiers: Default::default(),
                                }
                                .to_platform_input(),
                                cx,
                            );
                            window.render_frame(cx);
                            times.push(time.elapsed().as_secs_f64() * 1000.);
                        }
                        cx.stop_active_drag(window);
                        times.sort_by(f64::total_cmp);
                        eprintln!(
                            "KANBAN_BENCH {appearance} {width} streaming={streaming}: median={:.2}ms p95={:.2}ms",
                            times[60], times[114]
                        );
                        }
                    })
                    .unwrap();
                }
                if std::env::var_os("WISP_KANBAN_BENCH").is_some() {
                    cx.update_window(handle.into(), |_, window, cx| {
                        window.render_frame(cx);
                        let workspace = workspace.as_ref().unwrap();
                        let board = workspace.read(cx).board_views[&project.id].clone();
                        board.update(cx, |board, cx| board.test_reset_scroll(cx));
                        window.render_frame(cx);
                        let ids = workspace.read(cx).board_orders[&project.id]
                            .column(Stage::Todo)
                            .to_vec();
                        assert!(
                            window
                                .try_find(SharedString::from(format!(
                                    "ticket-{}",
                                    ids.last().unwrap()
                                )))
                                .is_none(),
                            "Offscreen tickets should not be rendered"
                        );
                        let source = window
                            .find(SharedString::from(format!("ticket-{}", ids[0])))
                            .bounds();
                        let column = window.find("column-To Do").bounds();
                        let start = source.origin + point(px(18.), px(18.));
                        window.dispatch_event(
                            MouseDownEvent {
                                position: start,
                                button: MouseButton::Left,
                                click_count: 1,
                                modifiers: Default::default(),
                                first_mouse: false,
                            }
                            .to_platform_input(),
                            cx,
                        );
                        // Start the drag, then hold at the lower list edge.
                        for position in [
                            start + point(px(20.), px(20.)),
                            point(column.left() + px(80.), column.bottom() - px(5.)),
                        ] {
                            window.dispatch_event(
                                MouseMoveEvent {
                                    position,
                                    pressed_button: Some(MouseButton::Left),
                                    modifiers: Default::default(),
                                }
                                .to_platform_input(),
                                cx,
                            );
                            window.render_frame(cx);
                        }
                        let before = board.read(cx).test_scroll_position();
                        for _ in 0..4 {
                            assert!(board.update(cx, |board, cx| board.scroll_step(window, cx)));
                            window.render_frame(cx);
                        }
                        assert!(board.read(cx).test_scroll_position().1[0] > before.1[0]);
                        window.dispatch_event(
                            MouseMoveEvent {
                                position: point(px(width - 3.), px(240.)),
                                pressed_button: Some(MouseButton::Left),
                                modifiers: Default::default(),
                            }
                            .to_platform_input(),
                            cx,
                        );
                        window.render_frame(cx);
                        for _ in 0..4 {
                            assert!(board.update(cx, |board, cx| board.scroll_step(window, cx)));
                            window.render_frame(cx);
                        }
                        assert!(board.read(cx).test_scroll_position().0.x < before.0.x);
                        window.press("escape", cx);
                        let cancelled = board.read(cx).test_scroll_position();
                        assert!(!board.update(cx, |board, cx| board.scroll_step(window, cx)));
                        assert_eq!(board.read(cx).test_scroll_position(), cancelled);
                        board.update(cx, |board, cx| board.test_reset_scroll(cx));
                    })
                    .unwrap();
                }
                // Commit the retained list's scroll reset before measuring a click.
                cx.update_window(handle.into(), |_, _, cx| {
                    let board =
                        workspace.as_ref().unwrap().read(cx).board_views[&project.id].clone();
                    board.update(cx, |board, cx| board.test_reset_scroll(cx));
                })
                .unwrap();
                cx.run_until_parked();
                cx.update_window(handle.into(), |_, window, cx| {
                    window.render_frame(cx);
                    let id = workspace.as_ref().unwrap().read(cx).board_orders[&project.id]
                        .column(Stage::Todo)[0]
                        .clone();
                    assert!(
                        !window.has_active_dialog(cx),
                        "Unexpected dialog before card click at {width} {appearance}"
                    );
                    let card = window
                        .find(SharedString::from(format!("ticket-{id}")))
                        .bounds();
                    window.click_at(
                        SharedString::from(format!("ticket-{id}")),
                        point(px(18.), card.size.height * 0.4),
                        cx,
                    );
                    assert!(
                        window.has_active_dialog(cx),
                        "Clicking a To Do card must open editing"
                    );
                    assert_eq!(
                        window.find("save-ticket").label(),
                        Some("Save"),
                        "Click must edit an existing ticket at {width} {appearance}"
                    );
                    window.close_dialog(cx);
                    // Refresh the dispatch tree after removing the modal layer.
                    window.render_frame(cx);
                    assert_eq!(
                        window
                            .find(SharedString::from(format!("ticket-{id}")))
                            .focused(),
                        Some(true),
                        "Card focus must survive closing its dialog at {width} {appearance}"
                    );
                    window.press("enter", cx);
                    assert!(
                        window.has_active_dialog(cx),
                        "Enter must open the focused ticket"
                    );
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
                cx.update_window(handle.into(), |_, window, cx| {
                    window.close_dialog(cx);
                    workspace.as_ref().unwrap().update(cx, |w, cx| {
                        for (title, waiting, working) in [
                            ("Badge ready preview", false, false),
                            ("Clarify keyboard behavior for very long ticket titles", true, false),
                            ("Prepare the ticket worktree", false, true),
                        ] {
                            let mut ticket = Ticket::new(&project, title.into(), "Preview".into(), SessionDefaults::default());
                            ticket.stage = Stage::Planning;
                            ticket.prepared = true;
                            ticket.initial_sent = true;
                            let mut record = SessionRecord::new(&project, ticket.defaults());
                            record.id = ticket.session_id.clone();
                            record.title = title.into();
                            record.ticket_stage = Some(Stage::Planning);
                            record.final_plan = Some("Add project search with keyboard navigation".into());
                            if waiting {
                                record.items.push(store::ChatItem::Question {
                                    request_id: "preview-question".into(),
                                    input: serde_json::json!({"questions": [{"header": "Keyboard", "question": "Which shortcut should open a ticket?", "options": [{"label": "Enter", "description": "Use the existing shortcut"}]}]}),
                                    answers: vec![None],
                                    decision: store::Decision::Pending,
                                });
                            }
                            let session = cx.new(|cx| Session::new(record, cx));
                            w._subscriptions.extend(Workspace::watch_session(&session, window, cx));
                            w.sessions.push(session);
                            if working { w.ticket_operations.insert(ticket.id.clone()); }
                            w.tickets.push(ticket);
                        }
                        w.board_orders.get_mut(&project.id).unwrap().reconcile(&project.id, &w.tickets);
                        w.open_board(&project.id, cx);
                    });
                    window.render_frame(cx);
                }).unwrap();
                cx.run_until_parked();
                cx.update_window(handle.into(), |_, window, cx| window.render_frame(cx))
                    .unwrap();
                cx.capture_screenshot(handle.into())
                    .unwrap()
                    .save(output.join(format!("badges-{appearance}-{width}.png")))
                    .unwrap();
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
                store::save_settings(&settings).unwrap();
            }
        }
    }
}
