//! What the board shows: its columns of cards, each card's state and
//! actions, and where a dragged ticket would land.

use super::*;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::workspace::kanban_ui) enum CardAction {
    Delete,
    RetryDeletion,
    Move(Stage),
    /// Open the conversation of an agent waiting for an answer.
    Answer,
    Prepare,
    RetryMerge,
    ResumePlanning,
    ResumeImplementation,
    OpenReview,
    RetryReview,
    RetrySetup,
    ContinueWithoutSetup,
    StopSetup,
    /// Remove the worktree without its failed teardown.
    RemoveWithoutTeardown,
    /// Open the processes that stopped the merge or deletion.
    ShowProcesses,
}

impl CardAction {
    pub(in crate::workspace::kanban_ui) fn label(&self) -> String {
        match self {
            Self::Delete => "Delete".into(),
            Self::RetryDeletion => "Retry deletion".into(),
            Self::Move(stage) => format!("Move to {}", stage.label()),
            Self::Answer => "Answer".into(),
            Self::Prepare => "Prepare session".into(),
            Self::RetryMerge => "Retry merge".into(),
            Self::ResumePlanning => "Resume planning".into(),
            Self::ResumeImplementation => "Resume implementation".into(),
            Self::OpenReview => "Open review".into(),
            Self::RetryReview => "Retry review".into(),
            Self::RetrySetup => "Retry setup".into(),
            Self::ContinueWithoutSetup => "Continue anyway".into(),
            Self::StopSetup => "Stop setup".into(),
            Self::RemoveWithoutTeardown => "Remove anyway".into(),
            Self::ShowProcesses => "Show processes".into(),
        }
    }

    /// What the status band's button says: a move names only where it goes.
    pub(in crate::workspace::kanban_ui) fn step_label(&self) -> String {
        match self {
            Self::Move(stage) => format!("{} →", stage.label()),
            _ => self.label(),
        }
    }

    pub(super) fn is_delete(&self) -> bool {
        matches!(self, Self::Delete | Self::RetryDeletion)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::workspace::kanban_ui) struct CardPresentation {
    pub id: String,
    pub title: String,
    pub metadata: String,
    pub stage: Stage,
    pub state: &'static str,
    pub activity: ActivityPresentation,
    /// How long it waits for you, else how long it has been in its stage.
    pub age: Option<String>,
    pub error: Option<String>,
    pub working: bool,
    /// Another computer runs it: read-only here.
    pub remote: bool,
    pub delete_blocked: Option<String>,
    /// Why it can't move to the next stage.
    pub move_blocked: Option<String>,
    /// Why In Progress can't skip Code Review and move to Merging, or a
    /// Backlog ticket can't start planning without queueing.
    pub skip_blocked: Option<String>,
    /// Why Retry review can't run.
    pub review_blocked: Option<String>,
    pub retry_blocked: Option<String>,
    pub actions: Vec<(CardAction, bool)>,
    /// Flagged to come back to.
    pub flagged: bool,
    /// The tokens its sessions used and their estimated cost.
    pub usage: Option<crate::token_usage::UsageLine>,
    /// Its pull request's number and address.
    pub pull_request: Option<(u64, String)>,
    /// Who runs it; `None` for tickets run elsewhere.
    pub agent: Option<CardAgent>,
    /// Its worktree's git status next to its target, while it is started.
    pub git: Option<crate::kanban::GitStatus>,
    /// Its place in autopilot's queue, from 1, while autopilot is on.
    pub queue: Option<usize>,
    /// Autopilot is working on it.
    pub autopilot: bool,
    /// Why it can't be dragged or moved within its column.
    pub reorder_blocked: Option<String>,
    /// How many files are attached to it.
    pub attachments: usize,
}

/// Where a card sits in its column, from its row when the list renders: its
/// menu leaves out moves to where it already is.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(in crate::workspace::kanban_ui) struct Edges {
    pub first: bool,
    pub last: bool,
}

/// What the card's agent picker shows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::workspace::kanban_ui) struct CardAgent {
    pub agent: Option<String>,
    pub custom: CustomPick,
    pub label: SharedString,
    pub icon: ButtonIcon,
    /// In To Do and idle, so the picker can change it.
    pub editable: bool,
}

#[derive(Clone, PartialEq, Eq)]
pub(in crate::workspace::kanban_ui) struct BoardModel {
    pub project: String,
    pub name: String,
    /// The cached PNG of the project's icon.
    pub icon: Option<PathBuf>,
    /// The project's folder, where its remotes and branches are looked up.
    pub path: PathBuf,
    pub remote: String,
    pub target_branch: Option<String>,
    /// Tickets merge through pull requests.
    pub pull_requests: bool,
    /// The merge target the header's branch button shows.
    pub branch: String,
    /// Tickets merge into a local branch.
    pub local: bool,
    /// Why the repository settings can't change now.
    pub settings_blocked: Option<String>,
    pub error: Option<String>,
    pub sync: SyncPresentation,
    pub columns: [Vec<Arc<CardPresentation>>; Stage::ALL.len()],
    /// The canvas is shown, for the header's toggle.
    pub canvas_open: bool,
    /// What autopilot is doing, while it is on.
    pub autopilot: Option<AutopilotStrip>,
}

/// The steps autopilot takes a ticket through, as the toolbar lists them.
pub(in crate::workspace::kanban_ui) const AUTOPILOT_STEPS: [&str; 6] = [
    "Plan",
    "Implement",
    "Review",
    "Fix findings",
    "Merge",
    "Done",
];

/// What the toolbar shows while autopilot is on.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::workspace::kanban_ui) struct AutopilotStrip {
    /// The ticket it works on; `None` while it waits for To Do tickets.
    pub ticket: Option<AutopilotTicket>,
    /// To Do tickets waiting their turn.
    pub queued: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::workspace::kanban_ui) struct AutopilotTicket {
    pub id: String,
    pub title: String,
    /// The step it is on, in [`AUTOPILOT_STEPS`].
    pub step: usize,
    /// How many findings went to the agent, once known.
    pub findings: Option<usize>,
    pub activity: TicketActivity,
}

impl CardPresentation {
    /// The one action the status band offers: what a waiting ticket needs,
    /// else what recovers it, else its next move, else what's left to look at.
    /// A blocked answer or recovery still holds back moving on, so a stuck
    /// ticket never offers only to skip past what's wrong. Nothing once it's
    /// done, and never anything that gives work up without asking.
    pub(super) fn step(&self) -> Option<&CardAction> {
        if self.stage == Stage::Done {
            return None;
        }
        let rank = |action: &CardAction| match action {
            CardAction::Delete | CardAction::RemoveWithoutTeardown => None,
            CardAction::Answer => Some(0),
            CardAction::OpenReview if self.activity.activity == TicketActivity::Waiting => Some(0),
            CardAction::StopSetup
            | CardAction::RetrySetup
            | CardAction::Prepare
            | CardAction::RetryMerge
            | CardAction::RetryReview
            | CardAction::RetryDeletion
            | CardAction::ResumePlanning
            | CardAction::ResumeImplementation => Some(1),
            CardAction::Move(_) => Some(2),
            CardAction::OpenReview
            | CardAction::ContinueWithoutSetup
            | CardAction::ShowProcesses => Some(3),
        };
        let held = self
            .actions
            .iter()
            .any(|(action, _)| rank(action).is_some_and(|rank| rank < 2));
        // Autopilot starts queued tickets itself; the menu still can.
        let queued = self.queue.is_some();
        self.actions
            .iter()
            .filter(|(action, disabled)| {
                !disabled && !((held || queued) && matches!(action, CardAction::Move(_)))
            })
            // Back to the Backlog is never the next step.
            .filter(|(action, _)| *action != CardAction::Move(Stage::Backlog))
            .filter_map(|(action, _)| Some((rank(action)?, action)))
            .min_by_key(|(rank, _)| *rank)
            .map(|(_, action)| action)
    }

    /// Why the band offers no step, when a blocked action says why: the
    /// activity's own tooltip doesn't.
    pub(in crate::workspace::kanban_ui) fn blocked_note(&self) -> Option<String> {
        if self.step().is_some() {
            return None;
        }
        self.actions
            .iter()
            .filter(|(action, disabled)| {
                *disabled
                    && !matches!(
                        action,
                        CardAction::Delete | CardAction::RemoveWithoutTeardown
                    )
            })
            .find_map(|(action, _)| blocked_reason(self, action))
            .filter(|reason| *reason != self.activity.tooltip)
    }

    /// Why the ticket can't move to `stage`, one it may move to.
    pub(super) fn blocked_to(&self, stage: Stage) -> Option<String> {
        if self.stage.next() == Some(stage) {
            self.move_blocked.clone()
        } else if stage == Stage::Backlog {
            self.working
                .then(|| "Wait for the ticket operation to finish".into())
        } else {
            self.skip_blocked.clone()
        }
    }
}

impl BoardModel {
    pub(in crate::workspace::kanban_ui) fn drop_blocked(
        &self,
        drag: &DragTicket,
        stage: Stage,
    ) -> Option<String> {
        let live = self
            .columns
            .iter()
            .flatten()
            .find(|card| card.id == drag.card.id);
        if drag.project != self.project {
            Some("Tickets cannot move between projects".into())
        } else if let Some(card) = live {
            if card.stage != drag.card.stage {
                Some("This ticket changed while dragging".into())
            } else if self.error.is_some() {
                Some("Repair the workflow metadata before moving tickets".into())
            } else if card.remote {
                card.move_blocked.clone()
            } else if card.working {
                Some("Wait for the ticket operation to finish".into())
            } else if card.stage == stage {
                None
            } else if !card.stage.can_move_to(stage) {
                Some("Move tickets to the next workflow stage".into())
            } else {
                card.blocked_to(stage)
            }
        } else {
            Some("This ticket is no longer on the board".into())
        }
    }
}

#[derive(Clone)]
pub(in crate::workspace::kanban_ui) struct DragTicket {
    pub project: String,
    pub card: Arc<CardPresentation>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::workspace::kanban_ui) struct DropTarget {
    pub(super) stage: Stage,
    pub(super) before: Option<String>,
    pub(super) blocked: Option<String>,
}

/// The cards in `after` that landed in a column they weren't in `before`:
/// moved there from another column, or, with `new`, new to the board too.
pub(in crate::workspace::kanban_ui) fn arrivals<'a>(
    before: &[Vec<Arc<CardPresentation>>],
    after: &'a [Vec<Arc<CardPresentation>>],
    new: bool,
) -> Vec<&'a str> {
    let on_board = |id: &str| before.iter().flatten().any(|card| card.id == id);
    before
        .iter()
        .zip(after)
        .filter(|(previous, cards)| previous != cards)
        .flat_map(|(previous, cards)| {
            cards
                .iter()
                .filter(|card| !previous.iter().any(|before| before.id == card.id))
        })
        .map(|card| card.id.as_str())
        .filter(|id| new || on_board(id))
        .collect()
}

/// Lets go of the arrivals that have settled and stamps `ids` as arriving
/// now.
pub(in crate::workspace::kanban_ui) fn stamp_arrivals<'a>(
    arrived: &mut HashMap<String, std::time::Instant>,
    ids: impl IntoIterator<Item = &'a str>,
    cx: &App,
) {
    let now = crate::motion::now(cx);
    arrived.retain(|_, born| !crate::motion::settled(*born, cx));
    for id in ids {
        arrived.insert(id.to_owned(), now);
    }
}

impl Spot for DropTarget {
    fn blocked(&self) -> Option<&String> {
        self.blocked.as_ref()
    }

    fn before(&self) -> Option<&str> {
        self.before.as_deref()
    }
}
