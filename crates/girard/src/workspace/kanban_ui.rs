use super::*;
use crate::design::px;
use crate::{
    agent_picker::{self, CustomPick},
    kanban::{self, MergeStep, ReviewStatus, Stage, Ticket, WorkflowFields},
    ticket_dialog::{Saved, TicketDialog},
};

/// Whether the card's picker may change the ticket's agent: like the ticket
/// form, only in To Do, and not while an operation runs.
fn ticket_agent_editable(ticket: &Ticket, working: bool) -> bool {
    ticket.stage.is_unstarted() && !ticket.remote && !ticket.deletion_pending && !working
}

/// Whether `ticket`'s agent stopped before its stage's work began, so it
/// must be resumed: planning without a plan, or implementing still in the
/// planning mode.
fn resumable(ticket: &Ticket, session: &Session) -> bool {
    ticket.prepared
        && !session.has_process()
        && !session.is_busy()
        && ((ticket.stage == Stage::Planning && !session.plan_ready())
            || (ticket.stage == Stage::InProgress
                && harnesses::get(ticket.setup.harness).is_plan_mode(&session.record.setup.mode)))
}

/// What a ticket card's picker chose.
pub(in crate::workspace) enum AgentChoice {
    Agent(Option<String>),
    Custom(CustomPick),
}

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
        Self {
            pending_action: session.is_some_and(Session::has_pending_action),
            // Background work keeps it working, unless its turn failed.
            busy: session.is_some_and(|s| s.is_busy() || s.status() == Status::Working),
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
            Stage::InProgress | Stage::CodeReview => !s.needs_input,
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

/// The badge of a ticket whose code review holds it, from the review and its
/// reviewer's session rather than the ticket's.
fn review_activity(
    ticket: &Ticket,
    reviewer: Option<&Session>,
    operation: bool,
) -> Option<ActivityPresentation> {
    if ticket.stage != Stage::CodeReview || ticket.remote || ticket.deletion_pending {
        return None;
    }
    let review = ticket.review.as_ref()?;
    let (activity, tooltip) = match review.status {
        ReviewStatus::Running if !operation && review::reviewer_idle(reviewer) => (
            TicketActivity::Error,
            "The reviewer stopped without returning findings; retry the review",
        ),
        ReviewStatus::Running => {
            let s = ActivitySignals::from_session(reviewer);
            if s.pending_action || s.needs_input {
                (TicketActivity::Waiting, "The reviewer is waiting for input")
            } else {
                (TicketActivity::Working, "Code review is in progress")
            }
        }
        ReviewStatus::Findings => (
            TicketActivity::Waiting,
            "Choose which review findings to send to the agent",
        ),
        ReviewStatus::Failed => {
            return Some(ActivityPresentation {
                activity: TicketActivity::Error,
                tooltip: review
                    .error
                    .clone()
                    .unwrap_or_else(|| "The code review failed".into()),
            });
        }
        ReviewStatus::Sent | ReviewStatus::Dismissed => return None,
    };
    Some(ActivityPresentation {
        activity,
        tooltip: tooltip.into(),
    })
}

/// What decides the workflow actions a ticket's card offers.
#[derive(Clone, Debug)]
struct ActionSignals {
    stage: Stage,
    /// Its session must be prepared again, or its merge retried.
    retry: bool,
    /// A ticket operation runs.
    working: bool,
    setting_up: bool,
    /// Its started worktree waits for a setup that isn't running.
    setup_stalled: bool,
    setup_failed: bool,
    move_blocked: bool,
    skip_blocked: bool,
    retry_blocked: bool,
    /// The review can run again, and whether that's blocked for now.
    retry_review: Option<bool>,
    review_status: Option<ReviewStatus>,
    /// Its reviewer's conversation exists.
    reviewer: bool,
    /// Its agent stopped before finishing planning or starting to implement.
    resumable: bool,
    deletion_pending: bool,
    teardown_failed: bool,
    processes_running: bool,
    /// Its agent or review waits for the user.
    waiting: bool,
    /// A ticket of its project is being deleted, which stops conversations
    /// from opening.
    deleting: bool,
    delete_blocked: bool,
}

/// The card's actions in menu order, each with whether it's disabled. Its
/// status band picks one with [`CardPresentation::step`].
fn card_actions(s: &ActionSignals) -> Vec<(CardAction, bool)> {
    let mut actions = Vec::new();
    if s.setting_up {
        actions.push((CardAction::StopSetup, false));
    } else if s.setup_stalled {
        actions.push((CardAction::RetrySetup, s.working));
        if s.setup_failed {
            actions.push((CardAction::ContinueWithoutSetup, s.working));
        }
    } else if s.retry {
        actions.push(if s.stage == Stage::Merge {
            (CardAction::RetryMerge, s.retry_blocked)
        } else {
            (CardAction::Prepare, s.working)
        });
    } else if let Some(next) = s.stage.next() {
        actions.push((CardAction::Move(next), s.move_blocked));
        if let Some(skip) = s.stage.skip() {
            actions.push((CardAction::Move(skip), s.skip_blocked));
        }
        if s.stage == Stage::Todo {
            actions.push((CardAction::Move(Stage::Backlog), s.working));
        }
    }
    if s.stage == Stage::CodeReview && !s.retry {
        match (s.retry_review, s.review_status) {
            (Some(blocked), _) => actions.push((CardAction::RetryReview, blocked)),
            (None, Some(ReviewStatus::Running | ReviewStatus::Findings)) => {
                actions.push((CardAction::OpenReview, !s.reviewer))
            }
            _ => {}
        }
    }
    if s.resumable {
        actions.push((
            if s.stage == Stage::Planning {
                CardAction::ResumePlanning
            } else {
                CardAction::ResumeImplementation
            },
            false,
        ));
    }
    if s.deletion_pending {
        actions.clear();
    }
    // A merge's retry waits for the merge's agent, which may be asking.
    let recovering = s.setting_up || s.setup_stalled || (s.retry && s.stage != Stage::Merge);
    if s.waiting
        && !s.deletion_pending
        && !recovering
        && !actions.iter().any(|(a, _)| *a == CardAction::OpenReview)
    {
        actions.insert(0, (CardAction::Answer, s.deleting));
    }
    if !s.working && s.teardown_failed {
        actions.push((CardAction::RemoveWithoutTeardown, false));
    }
    if !s.working && s.processes_running {
        actions.push((CardAction::ShowProcesses, false));
    }
    actions.insert(
        0,
        (
            if s.deletion_pending {
                CardAction::RetryDeletion
            } else {
                CardAction::Delete
            },
            s.delete_blocked,
        ),
    );
    actions
}

/// Why Retry merge cannot run now, if anything is still running.
fn retry_merge_block_reason(
    working: bool,
    session: Option<&Session>,
    merge_blocked: bool,
) -> Option<&'static str> {
    if working {
        Some("Wait for the ticket operation to finish")
    } else if session.is_some_and(|s| {
        s.is_busy() || s.status() == Status::NeedsInput || !s.queue.is_empty() || s.workflow_running
    }) {
        Some("Wait for the merge to finish")
    } else if merge_blocked {
        Some("Wait for the Orchestrator and other merges to finish")
    } else {
        None
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct ActivityPresentation {
    activity: TicketActivity,
    tooltip: String,
}

impl ActivityPresentation {
    /// The activity's text colour and soft fill.
    fn colors(&self, cx: &App) -> (Hsla, Hsla) {
        let theme = cx.theme();
        let brand = design::brand(cx);
        match self.activity {
            TicketActivity::Idle => (theme.muted_foreground, theme.secondary),
            TicketActivity::Waiting => (brand.accent_text, brand.accent_soft),
            TicketActivity::Working => {
                let progress = design::progress(cx);
                (progress.text, progress.soft)
            }
            TicketActivity::Ready | TicketActivity::Done => {
                (theme.success, theme.success.opacity(0.08))
            }
            TicketActivity::Error => (theme.danger, theme.danger.opacity(0.08)),
        }
    }

    fn render(&self, id: &str, cx: &App) -> AnyElement {
        let self_tooltip = self.tooltip.clone();
        let (foreground, background) = self.colors(cx);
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

    /// `card`'s status band: the mark, the word and its age, whose tooltip
    /// adds why the ticket can't move on, then the card's next `step`.
    /// A queued ticket shows its place in autopilot's queue. On the board, an
    /// In progress spinner leaves its place to the board's `spinners`;
    /// elsewhere it stays still.
    fn band(
        &self,
        card: &CardPresentation,
        step: Option<AnyElement>,
        spinners: Option<&board::SpinnerSlots>,
        cx: &App,
    ) -> Div {
        let (id, queue) = (&card.id, card.queue);
        let theme = cx.theme();
        let (foreground, background) = self.colors(cx);
        let background = if self.activity == TicketActivity::Idle {
            theme.muted
        } else {
            background
        };
        let tooltip = match card.blocked_note() {
            Some(blocked) => format!("{}\n{blocked}", self.tooltip),
            None => self.tooltip.clone(),
        };
        let dot = crate::design::dot(7.);
        let mark = match self.activity {
            TicketActivity::Idle if queue.is_some() => div()
                .min_w(px(18.))
                .h(px(18.))
                .px_1()
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(5.))
                .bg(theme.background)
                .text_color(theme.foreground)
                .font_family(theme.mono_font_family.clone())
                .font_medium()
                .child(queue.unwrap_or_default().to_string())
                .into_any_element(),
            TicketActivity::Idle => Icon::new(Lucide::Minus).xsmall().into_any_element(),
            TicketActivity::Waiting => dot
                .border_1()
                .border_color(design::brand(cx).accent)
                .into_any_element(),
            // The board is cached: its spinners turn in a view over it.
            TicketActivity::Working => match spinners {
                Some(spinners) => spinners.slot(foreground).into_any_element(),
                None => design::stepped_spinner(foreground).into_any_element(),
            },
            TicketActivity::Ready | TicketActivity::Done => {
                Icon::new(Lucide::Check).xsmall().into_any_element()
            }
            TicketActivity::Error => dot.bg(theme.danger).into_any_element(),
        };
        h_flex()
            .h(px(design::CONTROL))
            .flex_shrink_0()
            .gap_1p5()
            .pl_3()
            .pr_1()
            // Inside the card's corners, which are outside its 1px border.
            .rounded_tl(theme.radius_lg - px(1.))
            .rounded_tr(theme.radius_lg - px(1.))
            .bg(background)
            .text_xs()
            .font_semibold()
            .text_color(foreground)
            .child(
                h_flex()
                    .id(SharedString::from(format!("ticket-activity-{id}")))
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .gap_1p5()
                    .child(
                        div()
                            .min_w(px(12.))
                            .h(px(12.))
                            .flex_shrink_0()
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(mark),
                    )
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .child(match (self.activity, queue) {
                                (TicketActivity::Idle, Some(1)) => "Up next",
                                (TicketActivity::Idle, Some(_)) => "Queued",
                                (activity, _) => activity.label(),
                            }),
                    )
                    .children(card.age.as_ref().map(|age| {
                        div()
                            .flex_shrink_0()
                            .font_normal()
                            .child(format!("· {age}"))
                    }))
                    .tooltip(design::multiline_tooltip(tooltip)),
            )
            .children(step.map(|step| div().flex_shrink_0().child(step)))
    }
}

mod board;
pub(super) use board::Board;
use board::{BoardModel, CardAction, CardAgent, CardPresentation, DragTicket};
pub(super) use overview::AllBoards;

/// What the header's sync button shows about the GitHub issue sync.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct SyncPresentation {
    pub on: bool,
    pub status: String,
    /// The last sync failed.
    pub failed: bool,
    pub running: bool,
    /// The project has no remote to sync through.
    pub local: bool,
}

/// Why a project's repository settings can't change now.
const SETTINGS_BLOCKED: &str = "Finish the active merge before changing repository settings.";

/// Why merges and repository settings wait while a remote's URL changes.
const REMOTE_CHANGING: &str = "Wait for the remote's new URL to be checked.";

/// Why a ticket can't be deleted while its worktree is set up.
const SETUP_RUNNING: &str = "Stop the worktree setup before deleting the ticket";

/// Why a ticket another computer started can't be worked on here.
pub(super) const REMOTE_TICKET: &str = "Started on another computer";

pub(super) struct PendingBoardMove {
    destination: Stage,
    before: Option<String>,
}

fn deletion_reason(
    workflow_error: bool,
    orchestrator: bool,
    project_busy: bool,
    session_idle: bool,
) -> Option<&'static str> {
    if workflow_error {
        Some("Repair the workflow metadata before deleting tickets")
    } else if orchestrator {
        Some("Orchestrator cannot be deleted")
    } else if project_busy {
        Some("Wait for project Git operations to finish")
    } else if !session_idle {
        Some("Stop the agent and resolve pending input or queued messages before deleting")
    } else {
        None
    }
}

impl Workspace {
    /// The board's copy of ticket `id`; it may be gone after an await.
    /// Changes ticket `id` with `edit` and saves it. A ticket that can't be
    /// saved goes back to what it was, and the user is told it `what`
    /// couldn't be done; `None` then, and when the ticket is gone.
    pub(in crate::workspace) fn change_ticket(
        &mut self,
        id: &str,
        what: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
        edit: impl FnOnce(&mut Ticket),
    ) -> Option<&mut Ticket> {
        let ticket = self.ticket_mut(id)?;
        let before = ticket.clone();
        edit(ticket);
        if let Err(error) = ticket.save() {
            *ticket = before;
            crate::notices::report_failure(window, what, &error, cx);
            return None;
        }
        self.workflow.ticket_mut(id)
    }

    pub(in crate::workspace) fn ticket_mut(&mut self, id: &str) -> Option<&mut Ticket> {
        let ticket = self.workflow.ticket_mut(id);
        if ticket.is_none() {
            tracing::warn!("ticket {id} is no longer on the board");
        }
        ticket
    }

    /// Puts `ticket` on the board, keeping the board's flag: copies taken
    /// before an await don't know of flags set since.
    pub(in crate::workspace) fn replace_ticket(&mut self, mut ticket: Ticket) {
        if let Some(t) = self.ticket_mut(&ticket.id) {
            if super::flags::keep_flag(t, &mut ticket)
                && let Err(error) = ticket.save()
            {
                tracing::warn!("Cannot save ticket {}'s flag: {error:#}", ticket.id);
            }
            *t = ticket;
        }
    }

    fn ticket_activity(
        &self,
        ticket: &Ticket,
        session: Option<&Session>,
        reviewer: Option<&Session>,
        merge_blocked: bool,
        deletion_blocked: bool,
    ) -> ActivityPresentation {
        if let Some(presentation) = review_activity(
            ticket,
            reviewer,
            self.workflow.ticket_operations.contains(&ticket.id),
        ) {
            return presentation;
        }
        let session_blocked = session.is_some_and(|s| s.record.workflow_blocked);
        let signals = ActivitySignals {
            operation: self.workflow.ticket_operations.contains(&ticket.id)
                || self.setup_running(&ticket.id)
                || session.is_some_and(|s| s.workflow_running),
            error: self.workflow.workflow_error.is_some()
                || ticket.error.is_some()
                || session.is_some_and(|s| s.error().is_some()),
            blocked: merge_blocked
                || deletion_blocked
                || ticket.deletion_pending
                || session_blocked
                || self.workflow.workflow_error.is_some(),
            ..ActivitySignals::from_session(session)
        };
        let activity = resolve_activity(ticket.stage, ticket.prepared, &signals);
        let tooltip = match activity {
            TicketActivity::Waiting => "Waiting for user input".to_string(),
            TicketActivity::Ready => format!(
                "Ready for {}",
                match ticket.stage {
                    Stage::Planning => "In Progress",
                    Stage::InProgress | Stage::CodeReview => "Merging",
                    Stage::Merge => "final integration and Done",
                    _ => "the next stage",
                }
            ),
            TicketActivity::Idle => (if ticket.remote {
                REMOTE_TICKET
            } else if ticket.stage.is_unstarted() {
                "Work has not started"
            } else if session.is_none() {
                "Ticket session is unavailable"
            } else if ticket.deletion_pending || deletion_blocked {
                "Finish ticket deletion before advancing"
            } else if signals.queued {
                "Queued messages must finish before advancing"
            } else if merge_blocked {
                "Waiting for the Orchestrator or another merge to finish"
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
                .workflow
                .workflow_error
                .as_ref()
                .or(ticket.error.as_ref())
                .cloned()
                .or_else(|| session.and_then(|s| s.error()).map(str::to_owned))
                .unwrap_or_else(|| "Session failed; see the conversation for details".into()),
            TicketActivity::Working if self.setup_running(&ticket.id) => {
                "Running the worktree setup".into()
            }
            TicketActivity::Working => "Work is in progress".into(),
            TicketActivity::Done => "Ticket is complete".into(),
        };
        ActivityPresentation { activity, tooltip }
    }

    /// The card's agent picker: changeable while the ticket waits in To Do.
    fn card_agent(&self, ticket: &Ticket, working: bool, cx: &App) -> CardAgent {
        let custom = CustomPick::of(&ticket.setup);
        let agents = crate::agents::try_hub(cx);
        let (label, icon) = agent_picker::label_for(
            ticket.setup.agent.as_deref(),
            agents.as_ref().map(|hub| hub.read(cx)),
            Some((&custom, self.hub.read(cx))),
            "No agent",
        );
        CardAgent {
            agent: ticket.setup.agent.clone(),
            custom,
            label,
            icon,
            editable: self.workflow.workflow_error.is_none()
                && ticket_agent_editable(ticket, working),
        }
    }

    pub(super) fn render_board(&mut self, project_id: &str, cx: &mut Context<Self>) -> AnyElement {
        if self.project(project_id).is_none() {
            return div().into_any_element();
        }
        // The timer reads the shown board's statuses; a board shown first
        // shouldn't wait for it.
        if self.workflow.git_status_read.insert(project_id.to_owned()) {
            self.refresh_git_status(project_id, cx);
        }
        // Cards change only with what the workspace notifies for; redraws for
        // streaming and spinners reuse the board as it is.
        if self.workflow.board_revisions.get(project_id) == Some(&self.revision)
            && let Some(board) = self.workflow.board_views.get(project_id)
        {
            return Board::element(board, cx);
        }
        let Some(model) = self.board_model(project_id, cx) else {
            return div().into_any_element();
        };
        self.workflow
            .board_revisions
            .insert(project_id.to_owned(), self.revision);
        let board = if let Some(board) = self.workflow.board_views.get(project_id) {
            board.update(cx, |board, cx| board.set_model(model, cx));
            board.clone()
        } else {
            let (workspace, header) = (cx.weak_entity(), self.header.clone());
            let board = cx.new(|cx| Board::new(model, workspace, header, cx));
            self.workflow
                .board_views
                .insert(project_id.to_owned(), board.clone());
            board
        };
        Board::element(&board, cx)
    }

    /// `project_id`'s board as its cards show it: each ticket's activity,
    /// blocks and actions, in the board's order.
    fn board_model(&mut self, project_id: &str, cx: &mut Context<Self>) -> Option<BoardModel> {
        let project = self.project(project_id).cloned()?;
        let local = self.repository_local(&project, cx);
        let mut model = BoardModel {
            project: project.id.clone(),
            name: project.name.clone(),
            icon: self.project_icon(&project.id),
            path: project.path.clone(),
            remote: project.remote.clone(),
            target_branch: project.target_branch.clone(),
            pull_requests: project.pull_requests,
            branch: self.branch_label(&project, cx),
            local,
            settings_blocked: self.settings_block_reason(project_id).map(Into::into),
            error: self.workflow.workflow_error.clone(),
            sync: SyncPresentation {
                local,
                ..self.workflow.issue_sync.status(&project)
            },
            columns: Default::default(),
            canvas_open: self.settings.ui.canvas_open,
            autopilot: None,
        };
        let sessions = session_map(&self.sessions, cx);
        self.fill_board(&mut model, &project, &sessions, Detail::Board, cx);
        Some(model)
    }

    /// `project`'s lane on All Boards: its cards, for chips, without what
    /// only the board's header shows.
    fn lane_model(
        &mut self,
        project: &ProjectRecord,
        sessions: &SessionMap,
        cx: &App,
    ) -> BoardModel {
        let mut model = BoardModel {
            project: project.id.clone(),
            name: project.name.clone(),
            icon: self.project_icon(&project.id),
            path: project.path.clone(),
            remote: project.remote.clone(),
            target_branch: project.target_branch.clone(),
            pull_requests: project.pull_requests,
            branch: String::new(),
            local: true,
            settings_blocked: None,
            error: self.workflow.workflow_error.clone(),
            sync: Default::default(),
            columns: Default::default(),
            canvas_open: self.settings.ui.canvas_open,
            autopilot: None,
        };
        self.fill_board(&mut model, project, sessions, Detail::Chips, cx);
        model
    }

    /// What holds up `project_id`'s merges and moves, read once per board.
    fn project_busy(&self, project_id: &str, cx: &App) -> ProjectBusy {
        // A remote being pointed elsewhere holds up merges alike.
        let orchestrator = self.project_orchestrator_busy(project_id, cx)
            || self.workflow.remote_changes.contains(project_id);
        ProjectBusy {
            orchestrator,
            merge: orchestrator || self.other_merge_running(project_id, None),
            deleting: self.deletion_running(project_id),
        }
    }

    /// `ticket`'s conversations and its activity, as its card shows it.
    fn ticket_state<'a>(
        &self,
        ticket: &Ticket,
        sessions: &SessionMap<'a>,
        busy: ProjectBusy,
    ) -> TicketState<'a> {
        let session = sessions.get(ticket.session_id.as_str()).copied();
        let merge_blocked = match ticket.stage {
            Stage::InProgress | Stage::CodeReview => busy.merge,
            Stage::Merge => {
                busy.orchestrator || self.other_merge_running(&ticket.project_id, Some(&ticket.id))
            }
            _ => false,
        };
        let reviewer = ticket
            .review
            .as_ref()
            .and_then(|r| sessions.get(r.session_id.as_str()).copied());
        let activity =
            self.ticket_activity(ticket, session, reviewer, merge_blocked, busy.deleting);
        TicketState {
            session,
            reviewer,
            merge_blocked,
            activity,
        }
    }

    /// Fills `model`'s columns with `project`'s cards, in the board's order;
    /// for chips, without what only cards draw.
    fn fill_board(
        &mut self,
        model: &mut BoardModel,
        project: &ProjectRecord,
        sessions: &SessionMap,
        detail: Detail,
        cx: &App,
    ) {
        let project_id = project.id.as_str();
        let full = detail == Detail::Board;
        let busy = self.project_busy(project_id, cx);
        let (merge_busy, deleting) = (busy.merge, busy.deleting);
        let prices = full.then(providers::api_cost::loaded_prices).flatten();
        let mut cards = HashMap::new();
        for ticket in self
            .workflow
            .tickets
            .iter()
            .filter(|t| t.project_id == project_id)
        {
            let TicketState {
                session,
                reviewer,
                merge_blocked,
                activity,
            } = self.ticket_state(ticket, sessions, busy);
            let age = full
                .then(|| card_age(ticket, activity.activity, session, reviewer))
                .flatten();
            let working = self.workflow.ticket_operations.contains(&ticket.id);
            let setting_up = self.setup_running(&ticket.id);
            let state = if ticket.deletion_pending {
                "Deletion pending"
            } else if setting_up {
                "Setting up worktree…"
            } else if kanban::waiting_for_checks(ticket)
                && (working || self.workflow.checks.waiting(&ticket.id))
            {
                "Waiting for the pull request's required checks"
            } else {
                ""
            };
            let move_blocked = ticket.stage.next().and_then(|next| {
                self.move_block_reason(ticket, next, session, merge_busy, deleting, cx)
            });
            // In Progress may skip the optional Code Review, and a Backlog
            // ticket start without queueing.
            let skip_blocked = ticket.stage.skip().and_then(|skip| {
                self.move_block_reason(ticket, skip, session, merge_busy, deleting, cx)
            });
            if ticket.remote {
                // Another computer runs it; only its issue is here.
                cards.insert(
                    ticket.id.clone(),
                    Arc::new(CardPresentation {
                        id: ticket.id.clone(),
                        title: ticket.title.clone(),
                        metadata: [issue_sync::issue_prefix(ticket), Some(REMOTE_TICKET.into())]
                            .into_iter()
                            .flatten()
                            .collect::<Vec<_>>()
                            .join(" · "),
                        stage: ticket.stage,
                        state: "",
                        activity,
                        age,
                        error: None,
                        working: false,
                        remote: true,
                        delete_blocked: None,
                        move_blocked: Some(REMOTE_TICKET.into()),
                        skip_blocked: Some(REMOTE_TICKET.into()),
                        review_blocked: None,
                        retry_blocked: None,
                        actions: Vec::new(),
                        flagged: ticket.flagged,
                        usage: None,
                        pull_request: None,
                        agent: None,
                        git: None,
                        queue: None,
                        autopilot: false,
                        reorder_blocked: self.reorder_block_reason(ticket).map(str::to_owned),
                        attachments: 0,
                    }),
                );
                continue;
            }
            let retry = (!ticket.prepared && !ticket.stage.is_unstarted())
                || ticket.stage == Stage::Merge
                || (ticket.stage == Stage::Planning && !ticket.initial_sent);
            let retry_blocked = (ticket.stage == Stage::Merge)
                .then(|| retry_merge_block_reason(working, session, merge_blocked))
                .flatten();
            let review_status = ticket.review.as_ref().map(|r| r.status);
            let review_blocked = (ticket.stage == Stage::CodeReview
                && (matches!(review_status, None | Some(ReviewStatus::Failed))
                    || (review_status == Some(ReviewStatus::Running)
                        && !working
                        && review::reviewer_idle(reviewer))))
            .then(|| {
                if working {
                    Some("Wait for the ticket operation to finish")
                } else {
                    self.review_block_reason(cx)
                }
            })
            .map(|reason| reason.map(str::to_owned));
            let delete_blocked = if setting_up {
                Some(SETUP_RUNNING.to_owned())
            } else {
                self.render_ticket_delete_reason(ticket).map(str::to_owned)
            };
            let actions = card_actions(&ActionSignals {
                stage: ticket.stage,
                retry,
                working,
                setting_up,
                setup_stalled: worktree_setup::setup_stalled(ticket)
                    && !ticket.stage.is_unstarted(),
                setup_failed: ticket
                    .worktree_setup
                    .as_ref()
                    .is_some_and(|s| s.status == store::SetupStatus::Failed),
                move_blocked: move_blocked.is_some(),
                skip_blocked: skip_blocked.is_some(),
                retry_blocked: retry_blocked.is_some(),
                retry_review: review_blocked.as_ref().map(Option::is_some),
                review_status,
                reviewer: reviewer.is_some(),
                resumable: !working && session.is_some_and(|session| resumable(ticket, session)),
                deletion_pending: ticket.deletion_pending,
                teardown_failed: worktree_setup::teardown_failed(ticket),
                processes_running: worktree_setup::processes_running(ticket),
                waiting: activity.activity == TicketActivity::Waiting,
                deleting,
                delete_blocked: delete_blocked.is_some(),
            });
            cards.insert(
                ticket.id.clone(),
                Arc::new(CardPresentation {
                    id: ticket.id.clone(),
                    title: ticket.title.clone(),
                    metadata: issue_sync::issue_prefix(ticket).unwrap_or_default(),
                    stage: ticket.stage,
                    state,
                    activity,
                    age,
                    error: ticket.error.clone().or_else(|| {
                        ticket
                            .review
                            .as_ref()
                            .filter(|r| r.status == ReviewStatus::Failed)
                            .and_then(|r| r.error.clone())
                    }),
                    working: working || setting_up || ticket.deletion_pending || deleting,
                    remote: false,
                    delete_blocked,
                    move_blocked,
                    skip_blocked,
                    review_blocked: review_blocked.flatten(),
                    retry_blocked: retry_blocked.map(Into::into),
                    actions,
                    flagged: ticket.flagged,
                    usage: full
                        .then(|| {
                            crate::token_usage::ticket_summary(&ticket.usage, prices.as_deref())
                        })
                        .flatten(),
                    pull_request: ticket
                        .pull_request
                        .as_ref()
                        .map(|pr| (pr.number, pr.url.clone())),
                    agent: full.then(|| self.card_agent(ticket, working, cx)),
                    git: (full && git_status::git_status_due(ticket))
                        .then(|| self.workflow.git_status.get(&ticket.id).cloned())
                        .flatten(),
                    queue: None,
                    autopilot: false,
                    reorder_blocked: self.reorder_block_reason(ticket).map(str::to_owned),
                    attachments: ticket.attachments.len(),
                }),
            );
        }
        // Autopilot's ticket: the most finished one, which it advances.
        let current = (full && project.autopilot)
            .then(|| self.autopilot_focus(project_id))
            .flatten()
            .map(|ticket| board::AutopilotTicket {
                id: ticket.id.clone(),
                title: ticket.title.clone(),
                step: autopilot::step(ticket),
                findings: self.sent_findings(ticket, cx),
                activity: match cards.get(&ticket.id).map(|card| card.activity.activity) {
                    // A ready plan waits for the user's approval.
                    Some(TicketActivity::Ready) if ticket.stage == Stage::Planning => {
                        TicketActivity::Waiting
                    }
                    activity => activity.unwrap_or(TicketActivity::Working),
                },
            });
        if let Some(current) = &current
            && let Some(card) = cards.get_mut(&current.id)
        {
            Arc::make_mut(card).autopilot = true;
        }
        let order = self
            .workflow
            .board_orders
            .entry(project_id.to_owned())
            .or_default();
        order.reconcile(project_id, &self.workflow.tickets);
        for stage in Stage::ALL {
            model.columns[stage.index()] = order
                .column(stage)
                .iter()
                .filter_map(|id| cards.remove(id))
                .collect();
        }
        if full && project.autopilot {
            let mut queued = 0;
            for card in &mut model.columns[Stage::Todo.index()] {
                if !card.autopilot && !card.remote {
                    queued += 1;
                    Arc::make_mut(card).queue = Some(queued);
                }
            }
            model.autopilot = Some(board::AutopilotStrip {
                ticket: current,
                queued,
            });
        }
    }
}

/// The age in a card's band: since what waits for you asked, since it was
/// done, or else since it entered its stage.
fn card_age(
    ticket: &Ticket,
    activity: TicketActivity,
    session: Option<&Session>,
    reviewer: Option<&Session>,
) -> Option<String> {
    let asked = (activity == TicketActivity::Waiting)
        .then(|| {
            [session, reviewer]
                .into_iter()
                .flatten()
                .find(|s| s.status() == Status::NeedsInput)
        })
        .flatten()
        .map(|s| s.record.updated_at);
    let since = asked.or_else(|| ticket.entered_stage())?;
    Some(if ticket.stage == Stage::Done {
        crate::text::ended_ago(since)
    } else {
        crate::text::ago(since)
    })
}

/// How much of each card a board model fills in: all of it for a board, or
/// only what All Boards' chips, menus and drops use.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Detail {
    Board,
    Chips,
}

/// The sessions by id, looked up once for every ticket on a board or more.
type SessionMap<'a> = HashMap<&'a str, &'a Session>;

fn session_map<'a>(sessions: &[Entity<Session>], cx: &'a App) -> SessionMap<'a> {
    sessions
        .iter()
        .map(|s| (s.read(cx).id(), s.read(cx)))
        .collect()
}

/// What holds up a project's merges and moves.
#[derive(Clone, Copy)]
struct ProjectBusy {
    /// The Orchestrator is working.
    orchestrator: bool,
    /// The Orchestrator, or a ticket's merge, is working.
    merge: bool,
    deleting: bool,
}

/// A ticket's conversation and code review, and the activity they make.
struct TicketState<'a> {
    session: Option<&'a Session>,
    reviewer: Option<&'a Session>,
    merge_blocked: bool,
    activity: ActivityPresentation,
}

#[cfg(test)]
mod activity_tests;
pub(super) mod autopilot;
mod deletion;
mod filter;
mod git_status;
mod navigation;
mod operations;
mod ordering;
mod overview;
mod pull_requests;
pub(super) mod resource_meter;
mod review;
pub(super) mod review_link;
#[cfg(all(test, target_os = "linux"))]
mod tests;
mod ticket_drag;
mod ticket_strip;
mod transitions;
pub(in crate::workspace) use review::ReviewDecided;
pub(in crate::workspace) use transitions::MoveOrigin;
pub(super) mod usage;
pub(super) mod worktree_setup;

#[derive(Default)]
pub(super) struct WorkflowState {
    pub(super) tickets: Vec<crate::kanban::Ticket>,
    pub(super) workflow_error: Option<String>,
    pub(super) board_views: HashMap<String, Entity<Board>>,
    /// All Boards, and the workspace revision its model was last built at.
    pub(super) overview: Option<Entity<AllBoards>>,
    pub(super) overview_revision: Option<u64>,
    /// When All Boards was last opened from elsewhere, which it fades in
    /// from; `None` until then, so the first draw is just there.
    pub(super) overview_opened: Option<std::time::Instant>,
    /// Whether the main pane has shown something else since All Boards was
    /// last drawn, so its model may have been left behind.
    pub(super) overview_hidden: bool,
    /// The tickets waiting for the user across projects, and the workspace
    /// revision that count is for.
    pub(super) needs_you: std::cell::Cell<Option<(u64, usize)>>,
    /// The workspace revision each board's model was last built at.
    pub(super) board_revisions: HashMap<String, u64>,
    /// Shared render-only permission results. Actions still validate live state.
    pub(super) ticket_delete_reasons: HashMap<String, Option<&'static str>>,
    pub(super) board_orders: HashMap<String, crate::kanban::order::BoardOrder>,
    pub(super) pending_board_moves: HashMap<String, PendingBoardMove>,
    pub(super) background_tickets: std::collections::HashSet<String>,
    pub(super) ticket_operations: std::collections::HashSet<String>,
    pub(super) merge_assisting: std::collections::HashSet<String>,
    /// Projects whose remote is being pointed at another URL.
    pub(super) remote_changes: std::collections::HashSet<String>,
    /// Merging tickets waiting for their pull request's required checks.
    pub(super) checks: pull_requests::ChecksWait,
    pub(super) issue_sync: issue_sync::IssueSync,
    /// Where each project's tickets merge, once looked up; `None` while
    /// looking.
    pub(super) repositories: HashMap<String, Option<crate::kanban::Destination>>,
    /// Worktree setups running, by ticket.
    pub(super) setup_runs: HashMap<String, worktree_setup::SetupRun>,
    /// Each started ticket's git status next to its target, by ticket.
    pub(super) git_status: HashMap<String, kanban::GitStatus>,
    /// Projects whose statuses are being read, and whether to read them
    /// again after.
    pub(super) git_status_runs: HashMap<String, bool>,
    /// Projects whose statuses were read since Girard started.
    pub(super) git_status_read: std::collections::HashSet<String>,
    /// Where each ticket's agent last finished a turn, for autopilot.
    pub(super) autopilot_turns: HashMap<String, autopilot::TurnMark>,
    /// Why each project's autopilot last switched itself off, until it is
    /// switched again.
    pub(super) autopilot_paused: HashMap<String, String>,
}

impl WorkflowState {
    /// Ticket `id`, if it is on the board.
    pub(super) fn ticket(&self, id: &str) -> Option<&Ticket> {
        self.tickets.iter().find(|t| t.id == id)
    }

    /// [`Self::ticket`], to change.
    pub(super) fn ticket_mut(&mut self, id: &str) -> Option<&mut Ticket> {
        self.tickets.iter_mut().find(|t| t.id == id)
    }

    /// The ticket session `session_id` works on, if any.
    pub(super) fn ticket_of_session(&self, session_id: &str) -> Option<&Ticket> {
        self.tickets.iter().find(|t| t.session_id == session_id)
    }

    /// [`Self::ticket_of_session`], to change.
    pub(super) fn ticket_of_session_mut(&mut self, session_id: &str) -> Option<&mut Ticket> {
        self.tickets.iter_mut().find(|t| t.session_id == session_id)
    }
}
