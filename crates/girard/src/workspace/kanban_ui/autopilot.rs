//! Autopilot: a project's board carries its To Do tickets to Done by itself,
//! one at a time, top first. It makes the moves the user would: it starts
//! planning, moves a finished implementation to Code Review, sends every
//! finding to the agent, and moves the fixed ticket to Merging. Plans,
//! questions and anything that went wrong still wait for the user.
//!
//! On a board with several tickets started, it finishes before it starts:
//! it works on the most finished one, the rightmost column's top card, until
//! that is Done, so tickets never pile up waiting to merge.
use super::*;

/// The stage, and review state, a ticket's agent last finished a turn in.
/// Only a turn finished in the current state counts as that step done.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::workspace) struct TurnMark {
    pub stage: Stage,
    pub review: Option<ReviewStatus>,
}

impl TurnMark {
    pub fn of(ticket: &Ticket) -> Self {
        Self {
            stage: ticket.stage,
            review: ticket.review.as_ref().map(|r| r.status),
        }
    }
}

/// What autopilot sees of one ticket.
#[derive(Clone, Debug)]
pub(super) struct TicketState {
    pub id: String,
    pub stage: Stage,
    /// A ticket operation (preparing, merging) or board move runs.
    pub operation: bool,
    /// Its agent is between turns, with no question or queued message.
    pub idle: bool,
    /// Needs the user: an error, a failed turn, or an agent to resume.
    pub stuck: bool,
    pub review: Option<ReviewStatus>,
    /// Findings wait in its chat for a decision.
    pub findings_pending: bool,
    /// Its agent finished a turn since the ticket reached its current state.
    pub finished_here: bool,
}

impl TicketState {
    /// Whether autopilot is working on it: started, or starting.
    fn active(&self) -> bool {
        match self.stage {
            Stage::Planning | Stage::InProgress | Stage::CodeReview | Stage::Merge => true,
            Stage::Todo => self.operation,
            Stage::Backlog | Stage::Done => false,
        }
    }
}

/// A project's board as autopilot sees it, most finished first: the columns
/// right to left, each top down.
#[derive(Clone, Debug, Default)]
pub(super) struct Snapshot {
    pub on: bool,
    /// A code review agent is chosen; without one, review is skipped.
    pub reviewer: bool,
    pub tickets: Vec<TicketState>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Action {
    Start(String),
    Move(String, Stage),
    SendFindings(String),
}

/// The ticket autopilot works on: of those started, the most finished
/// (the rightmost column's top card), so a full board drains towards Done
/// before anything new starts.
pub(super) fn focus(snapshot: &Snapshot) -> Option<&TicketState> {
    snapshot.tickets.iter().find(|t| t.active())
}

/// The move to make now, if any. Only the [`focus`] ticket moves, as its
/// steps finish; the top To Do ticket starts once none is started.
pub(super) fn decide(snapshot: &Snapshot) -> Vec<Action> {
    if !snapshot.on {
        return Vec::new();
    }
    let Some(ticket) = focus(snapshot) else {
        return snapshot
            .tickets
            .iter()
            .find(|t| t.stage == Stage::Todo)
            .map(|next| Action::Start(next.id.clone()))
            .into_iter()
            .collect();
    };
    if ticket.operation || ticket.stuck || !ticket.idle {
        return Vec::new();
    }
    let id = ticket.id.clone();
    let action = match (ticket.stage, ticket.review) {
        (Stage::InProgress, _) if ticket.finished_here => Action::Move(
            id,
            if snapshot.reviewer {
                Stage::CodeReview
            } else {
                Stage::Merge
            },
        ),
        (Stage::CodeReview, Some(ReviewStatus::Findings)) if ticket.findings_pending => {
            Action::SendFindings(id)
        }
        (Stage::CodeReview, Some(ReviewStatus::Sent)) if ticket.finished_here => {
            Action::Move(id, Stage::Merge)
        }
        (Stage::CodeReview, Some(ReviewStatus::Dismissed)) => Action::Move(id, Stage::Merge),
        // A review that never started, with no reviewer to retry it.
        (Stage::CodeReview, None) if !snapshot.reviewer => Action::Move(id, Stage::Merge),
        _ => return Vec::new(),
    };
    vec![action]
}

impl Workspace {
    /// Turns `project`'s autopilot on or off. Turning it on counts the
    /// agents already between turns as done with their step.
    pub(in crate::workspace) fn set_autopilot(
        &mut self,
        project: &str,
        on: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(record) = self.projects.iter_mut().find(|p| p.id == project) else {
            return;
        };
        if record.autopilot == on {
            return;
        }
        record.autopilot = on;
        self.save_projects();
        if on {
            let idle: Vec<(String, TurnMark)> = self
                .workflow
                .tickets
                .iter()
                .filter(|t| t.project_id == project && !t.remote)
                .filter(|t| {
                    self.ticket_session(t, cx)
                        .is_some_and(|s| session_idle(s.read(cx)))
                })
                .map(|t| (t.id.clone(), TurnMark::of(t)))
                .collect();
            self.workflow.autopilot_turns.extend(idle);
            self.schedule_autopilot(project, window, cx);
        }
        cx.notify();
    }

    /// Records that `ticket`'s agent finished a turn where it is now.
    pub(in crate::workspace) fn note_ticket_turn(&mut self, ticket: &Ticket) {
        self.workflow
            .autopilot_turns
            .insert(ticket.id.clone(), TurnMark::of(ticket));
    }

    /// Lets `project`'s autopilot look at its board once the current update
    /// settles: sessions clear `busy` only after their events.
    pub(in crate::workspace) fn schedule_autopilot(
        &mut self,
        project: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.project(project).is_some_and(|p| p.autopilot) {
            return;
        }
        let project = project.to_owned();
        cx.spawn_in(window, async move |this, cx| {
            cx.background_executor()
                .timer(std::time::Duration::from_millis(50))
                .await;
            this.update_in(cx, |this, window, cx| {
                this.run_autopilot(&project, window, cx)
            })
            .ok();
        })
        .detach();
    }

    pub(in crate::workspace) fn run_autopilot(
        &mut self,
        project: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // Reviews decide on what the ticket's chat holds: read it first.
        let reviewing: Vec<_> = self
            .workflow
            .tickets
            .iter()
            .filter(|t| t.project_id == project && t.stage == Stage::CodeReview)
            .filter_map(|t| self.ticket_session(t, cx))
            .collect();
        for session in reviewing {
            session.update(cx, |s, cx| s.ensure_transcript(cx));
        }
        for action in decide(&self.autopilot_snapshot(project, cx)) {
            match action {
                Action::Start(id) => {
                    self.workflow.background_tickets.insert(id.clone());
                    self.transition_ticket(&id, Stage::Planning, window, cx);
                    let started = self.workflow.ticket_operations.contains(&id)
                        || self
                            .workflow
                            .tickets
                            .iter()
                            .any(|t| t.id == id && !t.stage.is_unstarted());
                    if !started {
                        self.workflow.background_tickets.remove(&id);
                        let title = self
                            .workflow
                            .tickets
                            .iter()
                            .find(|t| t.id == id)
                            .map(|t| t.title.clone())
                            .unwrap_or_default();
                        self.set_autopilot(project, false, window, cx);
                        window.push_notification(
                            format!("Autopilot paused: “{title}” couldn't start."),
                            cx,
                        );
                    }
                }
                Action::Move(id, stage) => {
                    // Blocked for now (an Orchestrator or another merge at
                    // work): the next look tries again, without a notice
                    // each time.
                    let Some(ticket) = self.workflow.tickets.iter().find(|t| t.id == id) else {
                        continue;
                    };
                    let session = self.ticket_session(ticket, cx);
                    let blocked = self.move_block_reason(
                        ticket,
                        stage,
                        session.as_ref().map(|s| s.read(cx)),
                        self.project_merge_busy(project, Some(&id), cx),
                        self.deletion_running(project),
                        cx,
                    );
                    if blocked.is_some() {
                        continue;
                    }
                    self.workflow.background_tickets.insert(id.clone());
                    self.transition_ticket(&id, stage, window, cx);
                }
                Action::SendFindings(id) => {
                    let session = self
                        .workflow
                        .tickets
                        .iter()
                        .find(|t| t.id == id)
                        .and_then(|t| self.ticket_session(t, cx));
                    let Some(session) = session else {
                        continue;
                    };
                    if let Some(item) = session.read(cx).pending_review() {
                        self.review_decided(&session, item, true, window, cx);
                    }
                }
            }
        }
    }

    pub(super) fn autopilot_snapshot(&self, project: &str, cx: &App) -> Snapshot {
        let Some(record) = self.project(project) else {
            return Snapshot::default();
        };
        let order = self.workflow.board_orders.get(project);
        let position = |ticket: &Ticket| {
            order
                .and_then(|o| {
                    o.column(ticket.stage)
                        .iter()
                        .position(|id| *id == ticket.id)
                })
                .unwrap_or(usize::MAX)
        };
        let mut tickets: Vec<&Ticket> = self
            .workflow
            .tickets
            .iter()
            .filter(|t| t.project_id == project && !t.remote && !t.deletion_pending)
            .collect();
        tickets.sort_by_key(|t| (std::cmp::Reverse(t.stage.index()), position(t)));
        Snapshot {
            on: record.autopilot && self.workflow.workflow_error.is_none(),
            reviewer: crate::code_review::reviewer(cx).is_ok(),
            tickets: tickets
                .into_iter()
                .map(|ticket| {
                    let session = self.ticket_session(ticket, cx);
                    let session = session.as_ref().map(|s| s.read(cx));
                    TicketState {
                        id: ticket.id.clone(),
                        stage: ticket.stage,
                        operation: self.workflow.ticket_operations.contains(&ticket.id)
                            || self.workflow.pending_board_moves.contains_key(&ticket.id),
                        idle: session.is_some_and(session_idle),
                        stuck: ticket.error.is_some()
                            || session.is_some_and(|s| {
                                s.status() == Status::Error || resumable(ticket, s)
                            }),
                        review: ticket.review.as_ref().map(|r| r.status),
                        findings_pending: session
                            .is_some_and(|s| s.record.items.flags().pending_review),
                        finished_here: self.workflow.autopilot_turns.get(&ticket.id)
                            == Some(&TurnMark::of(ticket)),
                    }
                })
                .collect(),
        }
    }
}

/// Where `ticket` is among the steps autopilot's strip lists.
pub(super) fn step(ticket: &Ticket) -> usize {
    match ticket.stage {
        Stage::Backlog | Stage::Todo | Stage::Planning => 0,
        Stage::InProgress => 1,
        Stage::CodeReview => match ticket.review.as_ref().map(|r| r.status) {
            Some(ReviewStatus::Findings | ReviewStatus::Sent | ReviewStatus::Dismissed) => 3,
            _ => 2,
        },
        Stage::Merge => 4,
        Stage::Done => 5,
    }
}

impl Workspace {
    /// How many findings of `ticket`'s review its agent got or will get.
    pub(super) fn sent_findings(&self, ticket: &Ticket, cx: &App) -> Option<usize> {
        let review = ticket.review.as_ref()?;
        if let Some((_, items)) = &review.held {
            return Some(items.len());
        }
        let session = self.ticket_session(ticket, cx)?;
        let items = &session.read(cx).record.items;
        // An unloaded transcript stays on disk for the board's sake.
        if !items.is_loaded() {
            return None;
        }
        items.iter().rev().find_map(|item| match item {
            store::ChatItem::ReviewFindings { findings, .. } => {
                Some(findings.iter().filter(|f| f.checked).count())
            }
            _ => None,
        })
    }
}

/// Between turns, with nothing asked or queued.
fn session_idle(session: &Session) -> bool {
    !session.is_busy() && session.status() != Status::NeedsInput && session.queue.is_empty()
}

#[cfg(test)]
mod tests {
    use super::{Action, ReviewStatus, Snapshot, Stage, TicketState, decide};

    fn ticket(id: &str, stage: Stage) -> TicketState {
        TicketState {
            id: id.into(),
            stage,
            operation: false,
            idle: true,
            stuck: false,
            review: None,
            findings_pending: false,
            finished_here: false,
        }
    }

    fn board(tickets: Vec<TicketState>) -> Snapshot {
        Snapshot {
            on: true,
            reviewer: true,
            tickets,
        }
    }

    fn start(id: &str) -> Vec<Action> {
        vec![Action::Start(id.into())]
    }

    fn to(id: &str, stage: Stage) -> Vec<Action> {
        vec![Action::Move(id.into(), stage)]
    }

    #[test]
    fn starts_the_top_to_do_ticket_only_when_none_is_started() {
        let queue = vec![
            ticket("b", Stage::Backlog),
            ticket("t1", Stage::Todo),
            ticket("t2", Stage::Todo),
        ];
        assert_eq!(decide(&board(queue.clone())), start("t1"));
        let mut off = board(queue.clone());
        off.on = false;
        assert!(decide(&off).is_empty());
        // The Backlog never starts, and Done tickets don't hold the queue.
        assert!(decide(&board(vec![ticket("b", Stage::Backlog)])).is_empty());
        let mut done = queue.clone();
        done.push(ticket("d", Stage::Done));
        assert_eq!(decide(&board(done)), start("t1"));
        for stage in [
            Stage::Planning,
            Stage::InProgress,
            Stage::CodeReview,
            Stage::Merge,
        ] {
            let mut busy = queue.clone();
            busy.push(ticket("a", stage));
            assert!(
                !decide(&board(busy)).contains(&Action::Start("t1".into())),
                "{stage:?}"
            );
        }
        // Still in To Do while it prepares.
        let mut preparing = queue;
        preparing[1].operation = true;
        assert!(decide(&board(preparing)).is_empty());
    }

    #[test]
    fn finishes_the_most_finished_ticket_first() {
        let done_review = TicketState {
            review: Some(ReviewStatus::Dismissed),
            ..ticket("r", Stage::CodeReview)
        };
        let implemented = |id: &str| TicketState {
            finished_here: true,
            ..ticket(id, Stage::InProgress)
        };
        // Snapshots list the rightmost column first, each top down.
        assert_eq!(
            decide(&board(vec![
                done_review.clone(),
                implemented("p"),
                ticket("t", Stage::Todo)
            ])),
            to("r", Stage::Merge)
        );
        // The top card of its column goes first.
        assert_eq!(
            decide(&board(vec![implemented("p1"), implemented("p2")])),
            to("p1", Stage::CodeReview)
        );
        // A merge in progress, or a ticket waiting for the user, holds the
        // ones behind it.
        let merging = TicketState {
            idle: false,
            ..ticket("m", Stage::Merge)
        };
        assert!(decide(&board(vec![merging, done_review.clone(), implemented("p")])).is_empty());
        let asking = TicketState {
            stuck: true,
            ..done_review
        };
        assert!(decide(&board(vec![asking, implemented("p")])).is_empty());
        let planning = ticket("a", Stage::Planning);
        assert!(decide(&board(vec![planning, ticket("t", Stage::Todo)])).is_empty());
    }

    #[test]
    fn planning_waits_for_the_user() {
        let mut planning = ticket("a", Stage::Planning);
        planning.finished_here = true;
        assert!(decide(&board(vec![planning, ticket("t", Stage::Todo)])).is_empty());
    }

    #[test]
    fn a_finished_implementation_goes_to_review_or_merging() {
        let mut working = ticket("a", Stage::InProgress);
        assert!(decide(&board(vec![working.clone()])).is_empty());
        working.finished_here = true;
        assert_eq!(
            decide(&board(vec![working.clone()])),
            to("a", Stage::CodeReview)
        );
        let mut unreviewed = board(vec![working.clone()]);
        unreviewed.reviewer = false;
        assert_eq!(decide(&unreviewed), to("a", Stage::Merge));
        for blocked in [
            TicketState {
                idle: false,
                ..working.clone()
            },
            TicketState {
                stuck: true,
                ..working.clone()
            },
            TicketState {
                operation: true,
                ..working
            },
        ] {
            assert!(decide(&board(vec![blocked])).is_empty());
        }
    }

    #[test]
    fn findings_go_to_the_agent_and_the_fix_to_merging() {
        let review = |status, pending, finished| TicketState {
            review: Some(status),
            findings_pending: pending,
            finished_here: finished,
            ..ticket("a", Stage::CodeReview)
        };
        assert!(decide(&board(vec![review(ReviewStatus::Running, false, true)])).is_empty());
        assert!(decide(&board(vec![review(ReviewStatus::Failed, false, true)])).is_empty());
        // Held until the agent's turn ends.
        assert!(decide(&board(vec![review(ReviewStatus::Findings, false, true)])).is_empty());
        assert_eq!(
            decide(&board(vec![review(ReviewStatus::Findings, true, false)])),
            vec![Action::SendFindings("a".into())]
        );
        assert!(decide(&board(vec![review(ReviewStatus::Sent, false, false)])).is_empty());
        assert_eq!(
            decide(&board(vec![review(ReviewStatus::Sent, false, true)])),
            to("a", Stage::Merge)
        );
        assert_eq!(
            decide(&board(vec![review(ReviewStatus::Dismissed, false, false)])),
            to("a", Stage::Merge)
        );
        let mut missing = board(vec![ticket("a", Stage::CodeReview)]);
        assert!(decide(&missing).is_empty());
        missing.reviewer = false;
        assert_eq!(decide(&missing), to("a", Stage::Merge));
    }

    #[test]
    fn merging_advances_by_itself() {
        let mut merge = ticket("a", Stage::Merge);
        merge.finished_here = true;
        assert!(decide(&board(vec![merge, ticket("t", Stage::Todo)])).is_empty());
    }
}
