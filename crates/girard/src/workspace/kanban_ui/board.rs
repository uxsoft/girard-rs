//! Retained, virtualized board presentation. Workflow mutations live in Workspace.
use super::*;
use crate::agent_picker::{self, AgentPicker, ButtonIcon, CustomPick};
use crate::design::px;
use crate::workspace::{
    main_header::{
        MainHeader, Room, crumb, crumb_separator, crumb_title, crumbs, tool, tool_divider, toolbar,
        toolbar_gap, toolbar_note,
    },
    sidebar,
};
use std::{
    cell::{Cell, RefCell},
    path::PathBuf,
    rc::Rc,
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum CardAction {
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
    pub(super) fn label(&self) -> String {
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
    pub(super) fn step_label(&self) -> String {
        match self {
            Self::Move(stage) => format!("{} →", stage.label()),
            _ => self.label(),
        }
    }

    fn is_delete(&self) -> bool {
        matches!(self, Self::Delete | Self::RetryDeletion)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct CardPresentation {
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
pub(super) struct Edges {
    pub first: bool,
    pub last: bool,
}

/// What the card's agent picker shows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct CardAgent {
    pub agent: Option<String>,
    pub custom: CustomPick,
    pub label: SharedString,
    pub icon: ButtonIcon,
    /// In To Do and idle, so the picker can change it.
    pub editable: bool,
}

use crate::workspace::project_settings::RepoBranches;

#[derive(Clone, PartialEq, Eq)]
pub(super) struct BoardModel {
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
pub(super) const AUTOPILOT_STEPS: [&str; 6] = [
    "Plan",
    "Implement",
    "Review",
    "Fix findings",
    "Merge",
    "Done",
];

/// What the toolbar shows while autopilot is on.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct AutopilotStrip {
    /// The ticket it works on; `None` while it waits for To Do tickets.
    pub ticket: Option<AutopilotTicket>,
    /// To Do tickets waiting their turn.
    pub queued: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct AutopilotTicket {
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
    fn step(&self) -> Option<&CardAction> {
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
    pub(super) fn blocked_note(&self) -> Option<String> {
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
    fn blocked_to(&self, stage: Stage) -> Option<String> {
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
    pub(super) fn drop_blocked(&self, drag: &DragTicket, stage: Stage) -> Option<String> {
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
pub(super) struct DragTicket {
    pub project: String,
    pub card: Arc<CardPresentation>,
}

/// An In progress spinner's place on screen, as the board last laid it out.
#[derive(Clone, Copy, Debug, PartialEq)]
struct SpinnerSlot {
    bounds: Bounds<Pixels>,
    /// The part of it that shows, inside its column and the board.
    clip: Bounds<Pixels>,
    color: Hsla,
}

/// Where the board's visible cards want a spinner. The board's render empties
/// it and its cards' marks fill it as they're laid out, so it stays as is
/// while the cached board is reused.
#[derive(Clone, Default)]
pub(super) struct SpinnerSlots(Rc<RefCell<Vec<SpinnerSlot>>>);

impl SpinnerSlots {
    /// Forgets the places, before the view records them again.
    pub(super) fn clear(&self) {
        self.0.borrow_mut().clear();
    }

    /// A spinner's empty place, recorded when it shows.
    pub(super) fn slot(&self, color: Hsla) -> impl IntoElement {
        let slots = self.0.clone();
        canvas(
            move |bounds, window, _| {
                let clip = window.content_mask().bounds.intersect(&bounds);
                if !clip.is_empty() {
                    slots.borrow_mut().push(SpinnerSlot {
                        bounds,
                        clip,
                        color,
                    });
                }
            },
            |_, _, _, _| {},
        )
        .size_full()
    }
}

/// Turns the board's In progress spinners over it. A view beside the cached
/// board rather than in it, so turning them redraws only this, not the board.
pub(super) struct BoardSpinners {
    slots: SpinnerSlots,
    ticker: design::SpinTicker,
}

impl BoardSpinners {
    pub(super) fn new(slots: SpinnerSlots) -> Self {
        Self {
            slots,
            ticker: design::SpinTicker::default(),
        }
    }
}

impl Render for BoardSpinners {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let slots = self.slots.0.clone();
        let this = cx.weak_entity();
        // Read once the board is laid out, which may have moved them.
        div().absolute().inset_0().child(
            canvas(
                move |_, window, cx| {
                    let slots = slots.borrow().clone();
                    this.update(cx, |this, cx| this.ticker.spin(!slots.is_empty(), cx))
                        .ok();
                    slots
                        .into_iter()
                        .map(|slot| {
                            let mut spinner = div()
                                .size(slot.bounds.size.width)
                                .flex()
                                .items_center()
                                .justify_center()
                                .child(design::stepped_spinner(slot.color))
                                .into_any_element();
                            window.with_content_mask(
                                Some(ContentMask { bounds: slot.clip }),
                                |window| {
                                    spinner.prepaint_as_root(
                                        slot.bounds.origin,
                                        slot.bounds.size.map(AvailableSpace::Definite),
                                        window,
                                        cx,
                                    )
                                },
                            );
                            (slot.clip, spinner)
                        })
                        .collect::<Vec<_>>()
                },
                |_, spinners, window, cx| {
                    for (clip, mut spinner) in spinners {
                        window.with_content_mask(Some(ContentMask { bounds: clip }), |window| {
                            spinner.paint(window, cx)
                        });
                    }
                },
            )
            .size_full(),
        )
    }
}

struct TicketPreview {
    card: Arc<CardPresentation>,
    size: Size<Pixels>,
    focused: bool,
}

impl Render for TicketPreview {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let surface = card_surface(&self.card, self.focused, None, None, Edges::default(), cx)
            .w(self.size.width)
            .h(self.size.height);
        #[cfg(test)]
        let surface = surface.test_support();
        surface
    }
}

// Both presentations use precisely the same element tree and theme tokens.
// Inert preview actions keep their normal visual state, including disabled fills.
fn card_surface(
    card: &CardPresentation,
    focused: bool,
    workspace: Option<WeakEntity<Workspace>>,
    spinners: Option<&SpinnerSlots>,
    edges: Edges,
    cx: &App,
) -> Stateful<Div> {
    let theme = cx.theme();
    v_flex()
        .id(SharedString::from(if workspace.is_some() {
            format!("ticket-{}", card.id)
        } else {
            "ticket-preview".into()
        }))
        .relative()
        .w_full()
        .rounded(theme.radius_lg)
        .bg(theme.background)
        .text_color(theme.foreground)
        .border_1()
        .border_color(if focused {
            design::brand(cx).accent
        } else if card.autopilot {
            design::brand(cx).accent.opacity(0.55)
        } else {
            theme.border
        })
        .child(
            card.activity
                .band(card, step_button(card, workspace.clone(), cx), spinners, cx),
        )
        .child(
            v_flex()
                .gap_2()
                .p_3()
                .child(
                    h_flex()
                        .items_start()
                        .gap_2()
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .text_sm()
                                .font_semibold()
                                .line_clamp(2)
                                .child(card.title.clone()),
                        )
                        .when(card.flagged, |d| {
                            d.child(crate::workspace::flags::flag_mark(
                                format!("ticket-flag-{}", card.id),
                                cx,
                            ))
                        }),
                )
                .when_some(
                    card.git.as_ref().and_then(|git| git_row(&card.id, git, cx)),
                    |d, row| d.child(row),
                )
                .when(!card.state.is_empty(), |d| {
                    d.child(
                        div()
                            .text_xs()
                            .text_color(if card.error.is_some() {
                                theme.danger
                            } else {
                                theme.muted_foreground
                            })
                            .child(card.state),
                    )
                })
                .when_some(card.error.clone(), |d, error| {
                    d.child(div().text_xs().text_color(theme.danger).child(error))
                })
                .child(meta_row(card, workspace, edges, cx)),
        )
}

/// Keeps a control from arming the parent card's drag, even when disabled.
fn without_drag(control: impl IntoElement) -> Div {
    div()
        .on_mouse_down(MouseButton::Left, |_, _, cx| {
            cx.stop_propagation();
        })
        .child(control)
}

/// The band's button for the card's next step, if it has one.
fn step_button(
    card: &CardPresentation,
    workspace: Option<WeakEntity<Workspace>>,
    cx: &App,
) -> Option<AnyElement> {
    let action = card.step()?.clone();
    let mut button =
        design::band_button(SharedString::from(format!("ticket-step-{}", card.id)), cx)
            .label(action.step_label())
            .accessibility_label(action.label());
    if let Some(tooltip) = action_tooltip(card, &action) {
        button = button.tooltip(tooltip);
    }
    if let Some(workspace) = workspace {
        let id = card.id.clone();
        button = button.on_click(move |_, window, cx| {
            cx.stop_propagation();
            workspace
                .update(cx, |workspace, cx| {
                    run_card_action(workspace, &id, &action, window, cx)
                })
                .ok();
        });
    }
    Some(without_drag(button).into_any_element())
}

/// What moving a ticket at `from` to `to` does, as the board's and the
/// conversation's buttons explain it.
pub(super) fn move_tooltip(from: Stage, to: Stage) -> &'static str {
    match to {
        _ if from.next() == Some(to) => "Move ticket to the next stage",
        Stage::Backlog => "Take the ticket out of the queue",
        Stage::Planning => "Start planning without queueing",
        _ => "Skip code review and merge",
    }
}

/// What the button or menu item of `action`, which is enabled, explains.
fn action_tooltip(card: &CardPresentation, action: &CardAction) -> Option<String> {
    Some(match action {
        CardAction::Move(stage) => move_tooltip(card.stage, *stage).into(),
        CardAction::Answer => "Open the conversation to answer the agent".into(),
        CardAction::RetryReview => "Review the ticket's changes again".into(),
        CardAction::OpenReview => "Open the reviewer's conversation".into(),
        CardAction::RetrySetup => "Copy the files and run the worktree setup again".into(),
        CardAction::ContinueWithoutSetup => {
            "Start the agent without a finished worktree setup".into()
        }
        CardAction::StopSetup => "Stop the worktree setup script".into(),
        CardAction::RemoveWithoutTeardown => {
            "Remove the worktree without running its teardown".into()
        }
        CardAction::ShowProcesses => "See and end what still runs in the worktree".into(),
        CardAction::RetryMerge => "Retry the merge".into(),
        _ => return None,
    })
}

/// Why `action`, which is disabled, can't run.
fn blocked_reason(card: &CardPresentation, action: &CardAction) -> Option<String> {
    match action {
        CardAction::Move(stage) => card.blocked_to(*stage),
        CardAction::RetryReview => card.review_blocked.clone(),
        CardAction::RetryMerge => card.retry_blocked.clone(),
        CardAction::Delete | CardAction::RetryDeletion => card.delete_blocked.clone(),
        CardAction::Answer => Some("Wait for the ticket deletion to finish".into()),
        CardAction::OpenReview => Some("The reviewer's conversation is gone".into()),
        _ => None,
    }
}

fn run_card_action(
    workspace: &mut Workspace,
    id: &str,
    action: &CardAction,
    window: &mut Window,
    cx: &mut Context<Workspace>,
) {
    // Stage moves stay on the board; other actions open the chat.
    if matches!(
        action,
        CardAction::Move(_)
            | CardAction::Prepare
            | CardAction::RetryReview
            | CardAction::RetrySetup
            | CardAction::StopSetup
            | CardAction::RemoveWithoutTeardown
            | CardAction::ShowProcesses
    ) {
        workspace.workflow.background_tickets.insert(id.to_owned());
    } else {
        workspace.workflow.background_tickets.remove(id);
    }
    match action {
        CardAction::Delete | CardAction::RetryDeletion => workspace.delete_ticket(id, window, cx),
        CardAction::Move(stage) => workspace.transition_ticket(id, *stage, window, cx),
        CardAction::Prepare => workspace.run_ticket_operation(id, false, window, cx),
        CardAction::RetryMerge => workspace.start_merge_chat(id, window, cx),
        CardAction::ResumePlanning | CardAction::ResumeImplementation => {
            workspace.resume_ticket(id, window, cx)
        }
        CardAction::Answer => workspace.open_ticket(id, window, cx),
        CardAction::OpenReview => workspace.open_ticket_review(id, window, cx),
        CardAction::RetryReview => workspace.start_review(id, window, cx),
        CardAction::RetrySetup => workspace.start_worktree_setup(id, window, cx),
        CardAction::ContinueWithoutSetup => workspace.continue_without_setup(id, window, cx),
        CardAction::StopSetup => workspace.stop_worktree_setup(id, cx),
        CardAction::RemoveWithoutTeardown => workspace.remove_without_teardown(id, window, cx),
        CardAction::ShowProcesses => workspace.show_ticket_processes(id, cx),
    }
}

/// An action in a card's menu: whether it's disabled, and why.
type MenuEntry = (CardAction, bool, Option<String>);

#[derive(Debug, PartialEq, Eq)]
struct MenuEntries {
    /// The workflow actions the band doesn't offer.
    others: Vec<MenuEntry>,
    delete: Option<MenuEntry>,
}

fn menu_entries(card: &CardPresentation) -> MenuEntries {
    let step = card.step();
    let (delete, others): (Vec<_>, Vec<_>) = card
        .actions
        .iter()
        .filter(|(action, _)| Some(action) != step)
        .map(|(action, disabled)| {
            let reason = disabled.then(|| blocked_reason(card, action)).flatten();
            (action.clone(), *disabled, reason)
        })
        .partition(|(action, ..)| action.is_delete());
    MenuEntries {
        others,
        delete: delete.into_iter().next(),
    }
}

/// Its menu's moves within the column, and why they can't run.
#[derive(Debug, PartialEq, Eq)]
struct ReorderEntries {
    top: bool,
    bottom: bool,
    blocked: Option<String>,
}

/// A move to where the card already is, or of another computer's ticket, is
/// left out; one that can't run now says why.
fn reorder_entries(card: &CardPresentation, edges: Edges) -> ReorderEntries {
    ReorderEntries {
        top: !card.remote && !edges.first,
        bottom: !card.remote && !edges.last,
        blocked: card.reorder_blocked.clone(),
    }
}

/// A card's menu, from its ⋯ button or a right-click: the workflow actions the
/// band doesn't offer, Move to top or bottom of its column, Flag or Unflag,
/// then its delete action. A disabled item that has a reason ends in a muted
/// info icon whose tooltip says why.
pub(super) fn card_menu(
    card: &CardPresentation,
    edges: Edges,
    workspace: WeakEntity<Workspace>,
) -> impl Fn(PopupMenu, &mut Window, &mut Context<PopupMenu>) -> PopupMenu + 'static {
    let (id, flagged) = (card.id.clone(), card.flagged);
    let reorder = reorder_entries(card, edges);
    let MenuEntries { others, delete } = menu_entries(card);
    move |mut menu, _, cx| {
        let item = |action: CardAction, item: PopupMenuItem| {
            let (workspace, id) = (workspace.clone(), id.clone());
            item.on_click(move |_, window, cx| {
                workspace
                    .update(cx, |workspace, cx| {
                        run_card_action(workspace, &id, &action, window, cx)
                    })
                    .ok();
            })
        };
        for (action, disabled, reason) in &others {
            let entry = match reason {
                Some(reason) => blocked_item(action.label().into(), reason.into()),
                None => PopupMenuItem::new(action.label()).disabled(*disabled),
            };
            menu = menu.item(item(action.clone(), entry));
        }
        if !others.is_empty() {
            menu = menu.separator();
        }
        for (top, shown, label, icon) in [
            (true, reorder.top, "Move to top", Lucide::ArrowUpToLine),
            (
                false,
                reorder.bottom,
                "Move to bottom",
                Lucide::ArrowDownToLine,
            ),
        ] {
            if !shown {
                continue;
            }
            let (workspace, id) = (workspace.clone(), id.clone());
            let item = match &reorder.blocked {
                Some(reason) => blocked_item(label.into(), reason.into()),
                None => PopupMenuItem::new(label),
            }
            .icon(Icon::new(icon));
            menu = menu.item(item.on_click(move |_, window, cx| {
                workspace
                    .update(cx, |workspace, cx| {
                        workspace.move_ticket_to_edge(&id, top, window, cx)
                    })
                    .ok();
            }));
        }
        let (flag_workspace, flag_id) = (workspace.clone(), id.clone());
        menu = menu.item(crate::workspace::flags::flag_menu_item(
            flagged,
            move |_, window, cx| {
                flag_workspace
                    .update(cx, |workspace, cx| {
                        workspace.set_ticket_flagged(&flag_id, !flagged, window, cx)
                    })
                    .ok();
            },
        ));
        // Read as the menu opens: the worktree comes and goes.
        let checkout = workspace
            .read_with(cx, |workspace, _| workspace.ticket_checkout(&id))
            .ok()
            .flatten();
        if checkout.is_some() || delete.is_some() {
            menu = menu.separator();
        }
        if let Some(checkout) = checkout {
            menu = checkout.add_to(menu);
        }
        let Some((action, disabled, reason)) = delete.clone() else {
            return menu;
        };
        menu.item(item(
            action.clone(),
            crate::design::danger_menu_item(
                delete_item_label(&action),
                disabled,
                reason.map(SharedString::from),
                cx,
            ),
        ))
    }
}

/// A disabled card menu item whose info icon gives `reason` on hover.
fn blocked_item(label: SharedString, reason: SharedString) -> PopupMenuItem {
    PopupMenuItem::element(move |_, cx| {
        crate::design::blocked_menu_row(label.clone(), reason.clone(), cx)
    })
    .disabled(true)
}

/// The card menu's last item: Delete, whether the ticket is Done and goes at
/// once or asks first, or Retry deletion… once a deletion failed.
fn delete_item_label(action: &CardAction) -> &'static str {
    match action {
        CardAction::RetryDeletion => "Retry deletion…",
        _ => "Delete",
    }
}

/// The card's last row: who runs it, its issue and pull request, then its
/// usage and menu at the trailing edge.
fn meta_row(
    card: &CardPresentation,
    workspace: Option<WeakEntity<Workspace>>,
    edges: Edges,
    cx: &App,
) -> impl IntoElement {
    let theme = cx.theme();
    let id = &card.id;
    let more = crate::design::compact_button(SharedString::from(format!("ticket-menu-{id}")))
        .size(px(20.))
        .min_w(px(20.))
        .ghost()
        .icon(Lucide::Ellipsis)
        .accessibility_label("More actions")
        .tooltip("More actions");
    let more = match workspace.clone() {
        Some(workspace) => more
            .dropdown_menu_with_anchor(Anchor::TopRight, card_menu(card, edges, workspace))
            .into_any_element(),
        None => more.into_any_element(),
    };
    let pull_request = card.pull_request.clone().map(|(number, url)| {
        without_drag(
            crate::design::compact_button(SharedString::from(format!("ticket-pr-{id}")))
                .h(px(20.))
                .px_1()
                .ml(px(-2.))
                .ghost()
                .text_color(theme.muted_foreground)
                .label(format!("PR #{number}"))
                .accessibility_label(format!("Open pull request #{number}"))
                .tooltip("Open the pull request on GitHub")
                .on_click(move |_, _, cx| {
                    cx.stop_propagation();
                    crate::launch::open_url(&url);
                }),
        )
        .flex_shrink_0()
    });
    let metadata = (!card.metadata.is_empty()).then(|| {
        // Only a remote ticket's is long.
        let (text, tooltip) = (card.metadata.clone(), card.metadata.clone());
        div()
            .id(SharedString::from(format!("ticket-metadata-{id}")))
            .min_w_0()
            .when(card.remote, |d| {
                d.truncate().tooltip(move |window, cx| {
                    gpui_kit::component::tooltip::Tooltip::new(tooltip.clone()).build(window, cx)
                })
            })
            .when(!card.remote, |d| d.flex_shrink_0())
            .child(text)
    });
    // The trailing part takes a line of its own when the row can't hold both.
    h_flex()
        .flex_wrap()
        .gap_x_1p5()
        .items_center()
        .text_xs()
        .text_color(theme.muted_foreground)
        .child(
            h_flex()
                .min_w_0()
                .max_w_full()
                .min_h(px(20.))
                .gap_1p5()
                .when_some(card.agent.as_ref(), |d, agent| {
                    d.child(agent_label(id, agent, workspace, cx))
                })
                .when_some(metadata, |d, metadata| {
                    d.when(card.agent.is_some(), |d| {
                        d.child(div().flex_shrink_0().child("·"))
                    })
                    .child(metadata)
                })
                .when_some(pull_request, |d, pull_request| {
                    d.child(div().flex_shrink_0().child("·"))
                        .child(pull_request)
                })
                .when(card.attachments > 0, |d| {
                    let count = card.attachments;
                    let after = card.agent.is_some()
                        || !card.metadata.is_empty()
                        || card.pull_request.is_some();
                    d.when(after, |d| d.child(div().flex_shrink_0().child("·")))
                        .child(attachment_count(id, count))
                }),
        )
        .child(
            h_flex()
                .ml_auto()
                .min_h(px(20.))
                .gap_1p5()
                .when_some(card.usage.as_ref(), |d, usage| {
                    d.child(
                        usage.compact_label(SharedString::from(format!("ticket-usage-{id}")), cx),
                    )
                })
                .child(without_drag(more)),
        )
}

/// Leaves a long agent name room for the usage and menu beside it.
const AGENT_MAX_WIDTH: f32 = 160.;

/// A paperclip and how many files the card's ticket carries.
fn attachment_count(id: &str, count: usize) -> impl IntoElement {
    let text = match count {
        1 => "1 attachment".to_string(),
        n => format!("{n} attachments"),
    };
    h_flex()
        .id(SharedString::from(format!("ticket-attachments-{id}")))
        .flex_shrink_0()
        .gap_0p5()
        .child(Icon::new(Lucide::Paperclip).xsmall())
        .child(count.to_string())
        .tooltip(move |window, cx| {
            gpui_kit::component::tooltip::Tooltip::new(text.clone()).build(window, cx)
        })
}

/// Who runs the ticket: the card's picker in To Do, where the drag preview
/// shows its button alone, and otherwise plain text.
fn agent_label(
    card_id: &str,
    agent: &CardAgent,
    workspace: Option<WeakEntity<Workspace>>,
    cx: &App,
) -> AnyElement {
    let id = SharedString::from(format!("ticket-agent-{card_id}"));
    if !agent.editable {
        return h_flex()
            .id(id)
            .min_w_0()
            .max_w(px(AGENT_MAX_WIDTH))
            .gap_1()
            .child(agent_picker::choice_icon(agent.icon.clone(), px(14.)))
            .child(div().min_w_0().truncate().child(agent.label.clone()))
            .tooltip(|window, cx| {
                gpui_kit::component::tooltip::Tooltip::new(
                    "Change the agent while the ticket is in To Do",
                )
                .build(window, cx)
            })
            .into_any_element();
    }
    let live = workspace.and_then(|weak| Some((weak.upgrade()?, weak)));
    let picker = match live {
        Some((entity, weak)) => {
            let ticket = card_id.to_string();
            AgentPicker::new(
                id,
                agent.agent.clone(),
                crate::agents::try_hub(cx).as_ref(),
                cx,
            )
            .custom(entity.read(cx).hub.clone(), agent.custom.clone())
            .ghost()
            .compact()
            .on_select({
                let (weak, ticket) = (weak.clone(), ticket.clone());
                move |id, window, cx| {
                    weak.update(cx, |this, cx| {
                        this.set_ticket_agent(&ticket, AgentChoice::Agent(id), window, cx)
                    })
                    .ok();
                }
            })
            .on_custom(move |pick, window, cx| {
                weak.update(cx, |this, cx| {
                    this.set_ticket_agent(&ticket, AgentChoice::Custom(pick.clone()), window, cx)
                })
                .ok();
            })
            .into_any_element()
        }
        // The drag preview looks like the live picker.
        None => agent_picker::compact_button(id, agent.label.clone(), agent.icon.clone())
            .ghost()
            .dropdown_caret(true)
            .into_any_element(),
    };
    // Keep the picker from arming a drag; the rest of the row still can.
    // Out by the button's padding, so its icon lines up with the title.
    without_drag(picker)
        .min_w_0()
        .max_w(px(AGENT_MAX_WIDTH))
        .ml(px(-4.))
        .into_any_element()
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct DropTarget {
    stage: Stage,
    before: Option<String>,
    blocked: Option<String>,
}

/// The cards in `after` that landed in a column they weren't in `before`:
/// moved there from another column, or, with `new`, new to the board too.
pub(super) fn arrivals<'a>(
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
pub(super) fn stamp_arrivals<'a>(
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

pub(crate) struct Board {
    model: BoardModel,
    workspace: WeakEntity<Workspace>,
    lists: [ListState; Stage::ALL.len()],
    focus: HashMap<String, FocusHandle>,
    column_bounds: [Rc<Cell<Bounds<Pixels>>>; Stage::ALL.len()],
    list_bounds: [Rc<Cell<Bounds<Pixels>>>; Stage::ALL.len()],
    scroll: ScrollHandle,
    target: Option<DropTarget>,
    drag: Option<DragTicket>,
    scrolling: bool,
    drag_generation: u64,
    /// The repository's remotes and their branches, for the settings'
    /// pickers; loaded each time the popover opens.
    remote_branches: Rc<RefCell<Option<RepoBranches>>>,
    /// Cards that just landed in their column, and when: they fade in.
    arrived: HashMap<String, std::time::Instant>,
    /// What the header's filter leaves of the columns in `model`.
    pub(super) filter: filter::Filter,
    header: MainHeader,
    /// Where its visible cards want a spinner, and the view that turns them.
    spinner_slots: SpinnerSlots,
    spinners: Entity<BoardSpinners>,
    #[cfg(test)]
    renders: usize,
    _theme: Subscription,
    _room: Subscription,
}

impl Board {
    /// Forgets the cards' heights, after the interface zoomed.
    pub(in crate::workspace) fn remeasure(&self) {
        for list in &self.lists {
            list.remeasure();
        }
    }

    pub(super) fn new(
        model: BoardModel,
        workspace: WeakEntity<Workspace>,
        header: MainHeader,
        cx: &mut Context<Self>,
    ) -> Self {
        let room = cx.observe(header.room_entity(), |_, _, cx| cx.notify());
        let spinner_slots = SpinnerSlots::default();
        let mut board = Self {
            model: model.clone(),
            workspace,
            lists: std::array::from_fn(|_| ListState::new(0, ListAlignment::Top, px(160.))),
            focus: HashMap::new(),
            column_bounds: std::array::from_fn(|_| Rc::default()),
            list_bounds: std::array::from_fn(|_| Rc::default()),
            scroll: ScrollHandle::new(),
            target: None,
            drag: None,
            scrolling: false,
            drag_generation: 0,
            remote_branches: Rc::default(),
            arrived: HashMap::new(),
            filter: Default::default(),
            header,
            spinner_slots: spinner_slots.clone(),
            spinners: cx.new(|_| BoardSpinners::new(spinner_slots)),
            #[cfg(test)]
            renders: 0,
            _theme: cx.observe_global::<Theme>(|_, cx| cx.notify()),
            _room: room,
        };
        for column in &mut board.model.columns {
            column.clear();
        }
        board.set_model(model, cx);
        // The board's first cards are just there.
        board.arrived.clear();
        board
    }

    /// The cached board, with its spinners turning over it.
    pub(super) fn element(board: &Entity<Self>, cx: &App) -> AnyElement {
        div()
            .relative()
            .size_full()
            .child(board.clone().cached(StyleRefinement::default().size_full()))
            .child(board.read(cx).spinners.clone())
            .into_any_element()
    }

    pub(super) fn set_model(&mut self, mut model: BoardModel, cx: &mut Context<Self>) {
        let all = std::mem::take(&mut model.columns);
        if self.filter.all != all {
            // A new card rises in on its board too.
            stamp_arrivals(
                &mut self.arrived,
                arrivals(&self.filter.all, &all, true),
                cx,
            );
            self.filter.all = all;
            // The header counts them all.
            cx.notify();
        }
        model.columns = self.filter.visible();
        self.show(model, cx);
    }

    /// Shows the columns the filter leaves now.
    pub(super) fn show_matches(&mut self, cx: &mut Context<Self>) {
        let model = BoardModel {
            columns: self.filter.visible(),
            ..self.model.clone()
        };
        self.show(model, cx);
    }

    fn show(&mut self, model: BoardModel, cx: &mut Context<Self>) {
        if self.model == model {
            return;
        }
        for (index, cards) in model.columns.iter().enumerate() {
            let previous = &self.model.columns[index];
            if previous == cards {
                continue;
            }
            for card in cards {
                self.focus
                    .entry(card.id.clone())
                    .or_insert_with(|| cx.focus_handle());
            }
            // Keep unchanged rows measured; preserve the visible ticket as anchor.
            let top = self.lists[index].logical_scroll_top();
            let anchor = previous.get(top.item_ix).map(|card| card.id.clone());
            let prefix = previous
                .iter()
                .zip(cards)
                .take_while(|(a, b)| a == b)
                .count();
            let suffix = previous[prefix..]
                .iter()
                .rev()
                .zip(cards[prefix..].iter().rev())
                .take_while(|(a, b)| a == b)
                .count();
            self.lists[index].splice_focusable(
                prefix..previous.len() - suffix,
                cards[prefix..cards.len() - suffix]
                    .iter()
                    .map(|card| Some(self.focus[&card.id].clone())),
            );
            if let Some(ix) = anchor.and_then(|id| cards.iter().position(|card| card.id == id)) {
                self.lists[index].scroll_to(ListOffset {
                    item_ix: ix,
                    offset_in_item: top.offset_in_item,
                });
            }
        }
        let ids: std::collections::HashSet<_> = model
            .columns
            .iter()
            .flatten()
            .map(|card| &card.id)
            .collect();
        self.focus.retain(|id, _| ids.contains(id));
        self.model = model;
        cx.notify();
    }

    fn target_at(&self, drag: &DragTicket, position: Point<Pixels>) -> Option<DropTarget> {
        if !self.scroll.bounds().contains(&position) {
            return None;
        }
        let stage = Stage::ALL
            .into_iter()
            .find(|stage| self.column_bounds[stage.index()].get().contains(&position))?;
        let blocked = self.model.drop_blocked(drag, stage);
        let index = stage.index();
        // Iteration starts at the visible row; only measured visible/overdraw rows
        // participate. Blank space below the list appends, headers prepend.
        let cards = &self.model.columns[index];
        let mut before = None;
        if position.y < self.list_bounds[index].get().top() {
            before = cards
                .iter()
                .find(|card| card.id != drag.card.id)
                .map(|card| card.id.clone());
        } else {
            for (ix, card) in cards
                .iter()
                .enumerate()
                .skip(self.lists[index].logical_scroll_top().item_ix)
            {
                let Some(bounds) = self.lists[index].bounds_for_item(ix) else {
                    break;
                };
                if position.y < bounds.center().y && card.id != drag.card.id {
                    before = Some(card.id.clone());
                    break;
                }
            }
        }
        Some(DropTarget {
            stage,
            before,
            blocked,
        })
    }

    fn drag_moved(&mut self, drag: DragTicket, window: &mut Window, cx: &mut Context<Self>) {
        let target = self.target_at(&drag, window.mouse_position());
        self.drag = Some(drag);
        let cursor = if target
            .as_ref()
            .is_some_and(|target| target.blocked.is_none())
        {
            CursorStyle::ClosedHand
        } else {
            CursorStyle::OperationNotAllowed
        };
        if cx.active_drag_cursor_style() != Some(cursor) {
            cx.set_active_drag_cursor_style(cursor, window);
        }
        if target != self.target {
            self.target = target;
            cx.notify();
        }
        if !self.scrolling && self.scroll_velocity(window.mouse_position()) != point(px(0.), px(0.))
        {
            self.scrolling = true;
            self.scroll_frame(window, cx);
        }
    }

    fn clear_drag(&mut self, cx: &mut Context<Self>) {
        self.drag = None;
        self.target = None;
        self.scrolling = false;
        cx.notify();
    }

    fn scroll_velocity(&self, position: Point<Pixels>) -> Point<Pixels> {
        let bounds = self.scroll.bounds();
        if !bounds.contains(&position) {
            return point(px(0.), px(0.));
        }
        let edge = edge_velocity;
        let x = edge(position.x, bounds.left(), bounds.right());
        let y = self
            .target
            .as_ref()
            .map(|target| {
                let bounds = self.list_bounds[target.stage.index()].get();
                if bounds.contains(&position) {
                    edge(position.y, bounds.top(), bounds.bottom())
                } else {
                    px(0.)
                }
            })
            .unwrap_or(px(0.));
        point(x, y)
    }

    fn scroll_frame(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let generation = self.drag_generation;
        cx.on_next_frame(window, move |this, window, cx| {
            if this.drag_generation == generation && this.scroll_step(window, cx) {
                this.scroll_frame(window, cx);
            }
        });
        cx.notify();
    }

    pub(super) fn scroll_step(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if !cx.has_active_drag() || self.drag.is_none() {
            self.clear_drag(cx);
            return false;
        }
        let velocity = self.scroll_velocity(window.mouse_position());
        if velocity == point(px(0.), px(0.)) {
            self.scrolling = false;
            return false;
        }
        if velocity.x != px(0.) {
            self.scroll
                .set_offset(self.scroll.offset() - point(velocity.x, px(0.)));
        }
        if let Some(target) = &self.target {
            self.lists[target.stage.index()].scroll_by(velocity.y);
        }
        self.target = self.target_at(self.drag.as_ref().unwrap(), window.mouse_position());
        cx.notify();
        true
    }

    #[cfg(test)]
    pub(super) fn test_model(&self) -> &BoardModel {
        &self.model
    }

    #[cfg(test)]
    pub(super) fn test_scroll_position(
        &self,
    ) -> (Point<Pixels>, [(usize, Pixels); Stage::ALL.len()]) {
        (
            self.scroll.offset(),
            std::array::from_fn(|index| {
                let top = self.lists[index].logical_scroll_top();
                (top.item_ix, top.offset_in_item)
            }),
        )
    }

    #[cfg(test)]
    pub(super) fn test_scroll_board(&mut self, x: Pixels, cx: &mut Context<Self>) {
        self.scroll.set_offset(point(-x, px(0.)));
        cx.notify();
    }

    #[cfg(test)]
    pub(super) fn test_reset_scroll(&mut self, cx: &mut Context<Self>) {
        self.scroll.set_offset(point(px(0.), px(0.)));
        for list in &self.lists {
            list.scroll_to(ListOffset {
                item_ix: 0,
                offset_in_item: px(0.),
            });
        }
        cx.notify();
    }

    fn render_card(
        &self,
        card: Arc<CardPresentation>,
        edges: Edges,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let arrival = self
            .arrived
            .get(&card.id)
            .map_or(1., |born| crate::motion::arrival(*born, window, cx));
        let focus = self.focus[&card.id].clone();
        let bounds = Rc::new(Cell::new(Bounds::default()));
        let bounds_capture = bounds.clone();
        let workspace = self.workspace.clone();
        let id = card.id.clone();
        let mut surface = card_surface(
            &card,
            focus.is_focused(window),
            Some(self.workspace.clone()),
            Some(&self.spinner_slots),
            edges,
            cx,
        )
        .track_focus(&focus)
        .tab_stop(true)
        .cursor_pointer()
        .focus({
            let color = design::brand(cx).accent;
            move |style| style.border_color(color)
        })
        .on_click(move |_, window, cx| {
            workspace
                .update(cx, |workspace, cx| workspace.open_ticket(&id, window, cx))
                .ok();
        })
        .child(
            canvas(
                move |bounds, _, _| bounds_capture.set(bounds),
                |_, _, _, _| {},
            )
            .absolute()
            .size_full(),
        );
        if !card.working && card.reorder_blocked.is_none() {
            let board = cx.weak_entity();
            let drag = DragTicket {
                project: self.model.project.clone(),
                card: card.clone(),
            };
            surface = surface.on_drag(drag, move |drag, _, window, cx| {
                let snapshot = drag.card.clone();
                // The measurement canvas fills the padding box, excluding the 1px border.
                let size = bounds.get().size + size(px(2.), px(2.));
                let focused = focus.is_focused(window);
                let release = board.clone();
                let generation = board
                    .update(cx, |board, _| {
                        board.drag_generation += 1;
                        board.drag_generation
                    })
                    .unwrap_or_default();
                cx.new(|cx| {
                    cx.on_release(move |_, cx| {
                        cx.defer(move |cx| {
                            release
                                .update(cx, |board, cx| {
                                    if board.drag_generation == generation {
                                        board.clear_drag(cx);
                                    }
                                })
                                .ok();
                        });
                    })
                    .detach();
                    TicketPreview {
                        card: snapshot,
                        size,
                        focused,
                    }
                })
            });
        }
        let insert_before = self.target.as_ref().is_some_and(|target| {
            target.blocked.is_none() && target.before.as_deref() == Some(&card.id)
        });
        #[cfg(test)]
        let surface = surface.test_support().track_focus(&self.focus[&card.id]);
        crate::motion::arrive(div(), arrival)
            .relative()
            .pb_2()
            .child(surface.context_menu(card_menu(&card, edges, self.workspace.clone())))
            .when(insert_before, |d| {
                d.child(
                    div()
                        .absolute()
                        .top_0()
                        .left_0()
                        .w_full()
                        .h(px(2.))
                        .bg(design::brand(cx).accent),
                )
            })
            .into_any_element()
    }
}

impl Board {
    /// The merge target button and its popover: the remote, the branch
    /// tickets merge into and whether through pull requests, each saved as
    /// it's picked.
    fn render_settings(&mut self, labels: bool, cx: &mut Context<Self>) -> Popover {
        use crate::workspace::project_settings::{
            RepositoryRows, load_repository_branches, repository_rows,
        };
        let model = &self.model;
        let rows = RepositoryRows {
            workspace: self.workspace.clone(),
            project: model.project.clone(),
            remote: model.remote.clone(),
            target: model.target_branch.clone(),
            pull_requests: model.pull_requests,
            branch: model.branch.clone(),
            local: model.local,
            blocked: model.settings_blocked.clone(),
            branches: None,
        };
        let branches = self.remote_branches.clone();
        let (path, board) = (model.path.clone(), cx.weak_entity());
        let (workspace, project) = (self.workspace.clone(), model.project.clone());
        Popover::new("board-settings")
            .anchor(Anchor::TopLeft)
            .w(crate::design::layout_px(320.))
            .on_open_change({
                let branches = branches.clone();
                move |open, _, cx| {
                    if *open {
                        load_repository_branches(path.clone(), branches.clone(), board.clone(), cx);
                        workspace
                            .update(cx, |w, cx| w.refresh_repository(&project, cx))
                            .ok();
                    }
                }
            })
            .trigger(
                tool(
                    "board-settings",
                    Lucide::GitBranch,
                    short_branch(&model.branch),
                    labels,
                )
                .accessibility_label(format!(
                    "Repository settings, merge target {}",
                    model.branch
                ))
                .tooltip(format!(
                    "Repository settings · merges into {}",
                    model.branch
                )),
            )
            .content(move |_, _, cx| {
                let branches = branches.borrow().clone();
                repository_rows(
                    RepositoryRows {
                        branches,
                        ..rows.clone()
                    },
                    cx,
                )
            })
    }

    /// Manual or Autopilot: who moves the board's tickets on. Icons without
    /// `labels`, in a narrow pane.
    fn render_mode(&self, labels: bool, cx: &mut Context<Self>) -> Div {
        let on = self.model.autopilot.is_some();
        let segment = |autopilot: bool, cx: &mut Context<Self>| {
            let (workspace, project) = (self.workspace.clone(), self.model.project.clone());
            design::segment(
                if autopilot {
                    "board-mode-autopilot"
                } else {
                    "board-mode-manual"
                },
                on == autopilot,
                cx,
            )
            .tooltip(if autopilot {
                "Autopilot: works through To Do one ticket at a time"
            } else {
                "Manual: you move tickets between columns"
            })
            .on_click(move |_, window, cx| {
                workspace
                    .update(cx, |w, cx| w.set_autopilot(&project, autopilot, window, cx))
                    .ok();
            })
        };
        let brand = design::brand(cx);
        let named =
            |button: gpui_kit::component::button::Button, icon: Lucide, name: &'static str| {
                if labels {
                    button.label(name)
                } else {
                    button
                        .child(Icon::new(icon).size(px(14.)))
                        .accessibility_label(name)
                }
            };
        let manual = named(segment(false, cx), Lucide::Hand, "Manual");
        let autopilot = segment(true, cx).when(on, |b| {
            b.text_color(brand.accent_text).when(labels, |b| {
                b.child(div().size(px(7.)).rounded_full().bg(brand.accent))
            })
        });
        let autopilot = named(autopilot, Lucide::Bot, "Autopilot");
        design::segmented(cx).child(manual).child(autopilot)
    }

    /// What the board can do, then what autopilot is doing.
    fn render_toolbar(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Div {
        let room = self.header.room(cx);
        let autopilot = self.model.autopilot.clone();
        // The ticket autopilot works on takes the labels' place.
        let labels = match &autopilot {
            Some(strip) if strip.ticket.is_some() => room >= Room::Wide,
            _ => room.labels(),
        };
        let working = matches!(&autopilot, Some(strip) if strip.ticket.is_some());
        let board = cx.weak_entity();
        let row = toolbar(cx)
            .relative()
            .child(
                canvas(
                    move |bounds, _, cx| {
                        if let Some(board) = board.upgrade() {
                            Self::fit_filter(&board, bounds.size.width, working, cx);
                        }
                    },
                    |_, _, _, _| {},
                )
                .absolute()
                .size_full(),
            )
            .child(self.render_mode(room > Room::Narrow, cx))
            .child(tool_divider(cx))
            .child(self.render_settings(labels, cx))
            .child({
                let (workspace, project) = (self.workspace.clone(), self.model.project.clone());
                tool(
                    "board-worktree-setup",
                    Lucide::Wrench,
                    "Worktree setup",
                    labels,
                )
                .tooltip("Worktree setup")
                .on_click(move |_, window, cx| {
                    workspace
                        .update(cx, |w, cx| w.open_worktree_setup(&project, window, cx))
                        .ok();
                })
            })
            .child(self.render_sync(labels, cx))
            .child({
                let path = self.model.path.clone();
                tool("board-folder", IconName::FolderOpen, "Folder", labels)
                    .accessibility_label("Open folder")
                    .tooltip("Open folder")
                    .on_click(move |_, _, _| crate::launch::open_url(&path))
            })
            .child(tool_divider(cx))
            .child(self.render_filter(window, cx))
            .child(toolbar_gap());
        match autopilot {
            Some(strip) => row.children(self.render_autopilot(&strip, room, cx)),
            None => row,
        }
    }

    /// The toolbar's end while autopilot is on: the ticket it works on, the
    /// step it is at, with every step and the queue on hover, and the way to
    /// its conversation.
    fn render_autopilot(
        &self,
        strip: &AutopilotStrip,
        room: Room,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let theme = cx.theme();
        let brand = design::brand(cx);
        let tile = div()
            .size(px(24.))
            .flex_shrink_0()
            .flex()
            .items_center()
            .justify_center()
            .rounded(theme.radius)
            .bg(brand.accent_soft)
            .child(
                Icon::new(Lucide::Bot)
                    .xsmall()
                    .text_color(brand.accent_text),
            );
        let roomy = room > Room::Narrow;
        let mut row = Vec::new();
        if roomy {
            row.push(tile.into_any_element());
        }
        let Some(ticket) = &strip.ticket else {
            row.push(
                toolbar_note("Waiting for tickets: move them from Backlog to To Do", cx)
                    .into_any_element(),
            );
            return row;
        };
        if roomy {
            row.push(
                div()
                    .min_w_0()
                    .max_w(px(280.))
                    .px_1()
                    .truncate()
                    .text_sm()
                    .font_medium()
                    .child(ticket.title.clone())
                    .into_any_element(),
            );
        }
        row.push(
            current_step(
                "autopilot-step",
                Steps {
                    step: Some(ticket.step),
                    findings: ticket.findings,
                    activity: ticket.activity,
                },
                room,
                Some(format!("{} queued in To Do", strip.queued).into()),
                cx,
            )
            .into_any_element(),
        );
        // Waiting for an answer, or stuck on an error: both need you.
        let waiting = matches!(
            ticket.activity,
            TicketActivity::Waiting | TicketActivity::Error
        );
        let (workspace, id) = (self.workspace.clone(), ticket.id.clone());
        let button = design::compact_button("autopilot-open")
            .flex_shrink_0()
            .accessibility_label("Open conversation")
            .map(|button| {
                if roomy {
                    button.px_2().label("Open conversation")
                } else {
                    button
                        .small()
                        .icon(Lucide::MessageSquare)
                        .tooltip("Open conversation")
                }
            })
            .on_click(move |_, window, cx| {
                workspace
                    .update(cx, |w, cx| w.open_ticket(&id, window, cx))
                    .ok();
            });
        row.push(if waiting {
            button.primary().into_any_element()
        } else {
            button.secondary().into_any_element()
        });
        row
    }

    /// The sync button, whose cloud tells the GitHub issue sync's state, and
    /// its popover to turn the sync on or off.
    fn render_sync(&mut self, labels: bool, cx: &mut Context<Self>) -> Popover {
        let sync = self.model.sync.clone();
        let (icon, color, label) = sync_mark(&sync, cx.theme());
        let workspace = self.workspace.clone();
        let project = self.model.project.clone();
        Popover::new("board-sync")
            .anchor(Anchor::TopLeft)
            .w(crate::design::layout_px(320.))
            .trigger(
                tool(
                    "board-sync",
                    Icon::new(icon).text_color(color),
                    label,
                    labels,
                )
                .accessibility_label(sync.status.clone())
                .tooltip(sync.status.clone()),
            )
            .content(move |_, _, cx| {
                crate::workspace::project_settings::sync_rows(
                    workspace.clone(),
                    project.clone(),
                    sync.clone(),
                    cx,
                )
            })
    }
}

/// Where a ticket is among [`AUTOPILOT_STEPS`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Steps {
    /// The current one: none before work starts, past the last once done.
    pub step: Option<usize>,
    /// How many findings went to the agent, once known.
    pub findings: Option<usize>,
    pub activity: TicketActivity,
}

impl Steps {
    fn label(&self, ix: usize) -> SharedString {
        match (ix, self.findings) {
            (3, Some(1)) => "Fix 1 finding".into(),
            (3, Some(n)) if n > 0 => format!("Fix {n} findings").into(),
            _ => AUTOPILOT_STEPS[ix].into(),
        }
    }

    /// Step `ix` as a chip: checked once done, tinted with what the ticket
    /// is doing while it's current, else muted.
    fn chip(&self, ix: usize, suffixed: bool, cx: &App) -> Div {
        let theme = cx.theme();
        let brand = design::brand(cx);
        let label = self.label(ix);
        let chip = h_flex()
            .h(px(24.))
            .px_2()
            .gap_1()
            .rounded(theme.radius)
            .text_xs()
            .font_medium();
        if self.step.is_some_and(|step| ix < step) {
            chip.text_color(theme.foreground)
                .child(Icon::new(Lucide::Check).xsmall().text_color(theme.success))
                .child(label)
        } else if self.step == Some(ix) {
            let dot = div().size(px(7.)).flex_shrink_0().rounded_full();
            let (mark, suffix) = match self.activity {
                TicketActivity::Waiting => (
                    design::waiting_ring(cx).into_any_element(),
                    " · waiting for you",
                ),
                TicketActivity::Error => (dot.bg(theme.danger).into_any_element(), " · needs you"),
                _ => (Icon::new(Lucide::Loader).xsmall().into_any_element(), ""),
            };
            chip.bg(brand.accent_soft)
                .text_color(brand.accent_text)
                .font_semibold()
                .min_w_0()
                .child(mark)
                .child(div().min_w_0().truncate().child(if suffixed {
                    format!("{label}{suffix}").into()
                } else {
                    label
                }))
        } else {
            chip.text_color(theme.muted_foreground).child(label)
        }
    }

    /// All of them, joined by short lines.
    pub fn line(&self, cx: &App) -> Div {
        let theme = cx.theme();
        let mut steps = h_flex().flex_shrink_0();
        for ix in 0..AUTOPILOT_STEPS.len() {
            if ix > 0 {
                steps = steps.child(div().w(px(18.)).h(px(1.)).bg(
                    if self.step.is_some_and(|step| ix <= step) {
                        theme.muted_foreground.opacity(0.5)
                    } else {
                        theme.border
                    },
                ));
            }
            steps = steps.child(self.chip(ix, true, cx));
        }
        steps
    }
}

/// Only the step `steps` is at, with all of them on hover, then `note`. What
/// the ticket waits for goes with them where tools are icons. Before
/// work starts that's the first step, and once it's done the last.
pub(super) fn current_step(
    id: &'static str,
    steps: Steps,
    room: Room,
    note: Option<SharedString>,
    cx: &App,
) -> Stateful<Div> {
    let shown = steps.step.unwrap_or(0).min(AUTOPILOT_STEPS.len() - 1);
    div()
        .id(id)
        .flex_shrink_0()
        .child(steps.chip(shown, room.labels(), cx))
        .tooltip(move |window, cx| {
            let note = note.clone();
            gpui_kit::component::tooltip::Tooltip::element(move |_, cx| {
                v_flex()
                    .gap_1()
                    .child(steps.line(cx))
                    .children(note.clone().map(|note| {
                        div()
                            .px_2()
                            .text_xs()
                            .text_color(cx.theme().muted_foreground)
                            .child(note)
                    }))
            })
            .build(window, cx)
        })
}

/// `branch` for the toolbar, whose other tools need room too; its tooltip has
/// all of it.
fn short_branch(branch: &str) -> String {
    const MOST: usize = 28;
    if branch.chars().count() <= MOST {
        return branch.into();
    }
    let start: String = branch.chars().take(MOST - 1).collect();
    format!("{start}…")
}

/// The issue sync's cloud and its color: checked when synced, alert when the
/// last sync failed, turning arrows while one runs, struck through when off;
/// and the word for it.
fn sync_mark(sync: &SyncPresentation, theme: &Theme) -> (Lucide, Hsla, &'static str) {
    if !sync.on {
        (Lucide::CloudOff, theme.muted_foreground, "Sync off")
    } else if sync.running {
        (Lucide::CloudSync, theme.muted_foreground, "Syncing")
    } else if sync.failed {
        (Lucide::CloudAlert, theme.danger, "Sync failed")
    } else {
        (Lucide::CloudCheck, theme.success, "Synced")
    }
}

impl Render for Board {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        crate::perf::count(crate::perf::Counter::BoardRender);
        let _span = crate::perf::span("render_board");
        if let Some(drag) = &self.drag {
            self.target = self.target_at(drag, window.mouse_position());
            let cursor = if self
                .target
                .as_ref()
                .is_some_and(|target| target.blocked.is_none())
            {
                CursorStyle::ClosedHand
            } else {
                CursorStyle::OperationNotAllowed
            };
            if cx.active_drag_cursor_style() != Some(cursor) {
                cx.set_active_drag_cursor_style(cursor, window);
            }
        }
        #[cfg(test)]
        {
            self.renders += 1;
        }
        // Its cards record their spinners again as they're laid out.
        self.spinner_slots.clear();
        let theme = cx.theme().clone();
        let header = self.header.band(
            crumbs()
                .child(crumb(
                    Some(sidebar::project_picture(
                        self.model.icon.clone(),
                        &self.model.name,
                        design::ROW_ICON,
                        px(3.),
                        cx,
                    )),
                    self.model.name.clone(),
                    cx,
                ))
                .child(crumb_separator(cx))
                .child(crumb_title("Kanban")),
            self.model.canvas_open,
            cx,
        );
        let toolbar = self.render_toolbar(window, cx);
        // Sized to its columns so the horizontal scroll container measures their width.
        let mut columns = h_flex()
            .h_full()
            .min_w_full()
            .flex_shrink_0()
            .items_start()
            .gap_3()
            .p_4();
        for stage in Stage::ALL {
            let index = stage.index();
            let count = self.model.columns[index].len();
            let total = self.filter.all[index].len();
            let filtered = self.filter.active();
            let bounds = self.column_bounds[index].clone();
            let list_bounds = self.list_bounds[index].clone();
            let board = cx.weak_entity();
            let highlight = self
                .target
                .as_ref()
                .is_some_and(|target| target.stage == stage && target.blocked.is_none());
            let append = self.target.as_ref().is_some_and(|target| {
                target.stage == stage && target.blocked.is_none() && target.before.is_none()
            });
            let backlog = stage == Stage::Backlog;
            let mut column = v_flex()
                .id(SharedString::from(format!("column-{}", stage.label())))
                .relative()
                .w(px(design::BOARD_COLUMN))
                .min_w(px(design::BOARD_COLUMN))
                .h_full()
                .flex_shrink_0()
                .gap_3()
                // Set apart from the columns autopilot works through: a fill
                // outset like the drop highlight's, and a wider gap after it.
                .when(backlog, |d| {
                    d.mr_3().child(
                        div()
                            .absolute()
                            .top(px(-6.))
                            .bottom(px(-6.))
                            .left(px(-6.))
                            .right(px(-6.))
                            .rounded_lg()
                            .bg(theme.sidebar),
                    )
                })
                // Outset into the column gap so the fill clears the title and cards,
                // which stay aligned; painted first, behind them.
                .when(highlight, |d| {
                    d.child(
                        div()
                            .absolute()
                            .top(px(-6.))
                            .bottom(px(-6.))
                            .left(px(-6.))
                            .right(px(-6.))
                            .rounded_lg()
                            .bg(design::brand(cx).accent_soft),
                    )
                })
                .child(
                    canvas(
                        move |bounds_value, _, _| bounds.set(bounds_value),
                        |_, _, _, _| {},
                    )
                    .absolute()
                    .size_full(),
                )
                .child(
                    h_flex()
                        .h(px(design::CONTROL))
                        .flex_shrink_0()
                        .gap_2()
                        .when(backlog, |d| {
                            d.child(
                                Icon::new(Lucide::Inbox)
                                    .xsmall()
                                    .text_color(theme.muted_foreground),
                            )
                        })
                        .child(div().text_sm().font_semibold().child(stage.label()))
                        .child(div().text_xs().text_color(theme.muted_foreground).child(
                            if filtered && total > 0 {
                                format!("{count} of {total}")
                            } else {
                                count.to_string()
                            },
                        )),
                );
            if backlog {
                let workspace = self.workspace.clone();
                let project = self.model.project.clone();
                column = column.child(
                    h_flex().flex_shrink_0().child(
                        crate::design::button("add-ticket")
                            .primary()
                            .small()
                            .icon(IconName::Plus)
                            .label("New")
                            .tooltip("New ticket with a prompt")
                            .on_click(move |_, window, cx| {
                                workspace
                                    .update(cx, |workspace, cx| {
                                        workspace.edit_ticket(&project, None, window, cx)
                                    })
                                    .ok();
                            }),
                    ),
                );
            } else {
                column = column.child(div().h(px(design::CONTROL)).flex_shrink_0());
            }
            let content = div()
                .id(SharedString::from(format!(
                    "column-scroll-{}",
                    stage.label()
                )))
                .relative()
                .flex_1()
                .min_h_0()
                .w_full()
                .child(
                    canvas(move |bounds, _, _| list_bounds.set(bounds), |_, _, _, _| {})
                        .absolute()
                        .size_full(),
                )
                .when(count == 0 && total > 0, |d| {
                    d.child(
                        div()
                            .p_3()
                            .text_center()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .rounded(theme.radius_lg)
                            .border_1()
                            .border_dashed()
                            .border_color(theme.input)
                            .child("Nothing matches here"),
                    )
                })
                .when(total == 0, |d| {
                    d.child(
                        div()
                            .p_3()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(match stage {
                                Stage::Backlog => "Add a ticket to prepare work",
                                Stage::Todo if self.model.autopilot.is_some() => {
                                    "Move tickets here for autopilot to work through"
                                }
                                Stage::Todo => "Move tickets here to queue them",
                                _ => "No tickets",
                            }),
                    )
                })
                .when(count > 0, |d| {
                    d.child(
                        list(self.lists[index].clone(), move |ix, window, cx| {
                            board
                                .update(cx, |board, cx| {
                                    let card = board.model.columns[index][ix].clone();
                                    // In the whole column, as its menu's moves.
                                    let all = &board.filter.all[index];
                                    let is = |other: Option<&Arc<CardPresentation>>| {
                                        other.is_some_and(|other| other.id == card.id)
                                    };
                                    let edges = Edges {
                                        first: is(all.first()),
                                        last: is(all.last()),
                                    };
                                    board.render_card(card, edges, window, cx)
                                })
                                .unwrap_or_else(|_| div().into_any_element())
                        })
                        .size_full(),
                    )
                })
                .when(append, |d| {
                    let y = count
                        .checked_sub(1)
                        .and_then(|ix| self.lists[index].bounds_for_item(ix))
                        .map(|bounds| {
                            bounds.bottom() - self.list_bounds[index].get().top() - px(8.)
                        })
                        .unwrap_or(px(0.));
                    d.child(
                        div()
                            .absolute()
                            .top(y.max(px(0.)))
                            .left_0()
                            .w_full()
                            .h(px(2.))
                            .bg(design::brand(cx).accent),
                    )
                })
                // The bar overlays its host, so on the list it covered the cards'
                // right edge. Hang the 16px bar in the 12px column gap instead,
                // with its thumb (4px in from the bar's end) centred there.
                .child(
                    div()
                        .id(SharedString::from(format!(
                            "column-scrollbar-{}",
                            stage.label()
                        )))
                        .debug_selector(move || format!("column-scrollbar-{}", stage.label()))
                        .absolute()
                        .top_0()
                        .bottom_0()
                        .right(px(-13.))
                        .w(px(16.))
                        .vertical_scrollbar(&self.lists[index]),
                );
            let column = column.child(content);
            #[cfg(test)]
            let column = column.test_support();
            columns = columns.child(column);
        }
        let can_drop = cx.weak_entity();
        v_flex().id("kanban-board").size_full().min_w_0()
            .capture_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                if event.keystroke.key == "escape" && cx.has_active_drag() {
                    cx.stop_active_drag(window);
                    this.clear_drag(cx);
                    cx.stop_propagation();
                }
            }))
            .child(header)
            .child(toolbar)
            // A notice: tinted with the status color, as in the transcript.
            .when_some(self.model.error.clone(), |d, error| d.child(div().mx_4().mt_3().px_3().py_2()
                .rounded(theme.radius).border_1().border_color(theme.danger.opacity(0.5)).bg(theme.danger.opacity(0.08))
                .text_sm().text_color(theme.foreground)
                .child(format!("{error}. Project sessions are locked to preserve existing data. Repair the metadata and restart Girard."))))
            // A scrolling div offsets all its children, absolute ones too, so the
            // bar and the blocked notice sit beside the scroll area, not in it.
            .child(div().id("kanban-viewport").relative().flex().flex_1().min_h_0()
                .on_drag_move(cx.listener(|this, event: &DragMoveEvent<DragTicket>, window, cx| {
                    this.drag_moved(event.drag(cx).clone(), window, cx);
                }))
                .can_drop(move |value, window, cx| {
                    let Some(drag) = value.downcast_ref::<DragTicket>() else { return false; };
                    can_drop.read_with(cx, |board, _| board.target_at(drag, window.mouse_position())
                        .is_some_and(|target| target.blocked.is_none())).unwrap_or(false)
                })
                .on_drop(cx.listener(|this, drag: &DragTicket, window, cx| {
                    let target = this.target_at(drag, window.mouse_position());
                    this.clear_drag(cx);
                    if let Some(target) = target.filter(|target| target.blocked.is_none()) {
                        let shown = &this.model.columns[target.stage.index()];
                        let before = target.before
                            .or_else(|| this.filter.landing(target.stage, shown, &drag.card.id));
                        this.workspace.update(cx, |workspace, cx| {
                            workspace.drop_ticket(drag, target.stage, before, window, cx);
                        }).ok();
                    }
                }))
                // A flex row, so the columns keep their content width. Vertical wheel
                // stays with the column lists instead of sliding the board sideways.
                .child(div().id("kanban-scroll").size_full().flex().overflow_x_scroll().restrict_scroll_to_axis()
                    .track_scroll(&self.scroll).child(columns))
                .child(div().debug_selector(|| "board-scrollbar".into()).absolute().inset_0()
                    .horizontal_scrollbar(&self.scroll))
                .when_some(self.target.as_ref().and_then(|t| t.blocked.clone()), |d, reason| {
                    d.cursor(CursorStyle::OperationNotAllowed).child(blocked_toast(reason, &theme))
                }))
    }
}

/// How fast a drag scrolls near an edge: towards it within 32px of `min` or
/// `max`, else not at all.
pub(super) fn edge_velocity(p: Pixels, min: Pixels, max: Pixels) -> Pixels {
    if p < min + px(32.) {
        -px(10.)
    } else if p > max - px(32.) {
        px(10.)
    } else {
        px(0.)
    }
}

/// Why the dragged ticket can't drop where the pointer is, at the bottom left
/// of the view it drags over.
pub(super) fn blocked_toast(reason: String, theme: &Theme) -> Div {
    h_flex()
        .absolute()
        .bottom_3()
        .left_4()
        .gap_2()
        .px_3()
        .py_2()
        .rounded(theme.radius_lg)
        .border_1()
        .border_color(theme.border)
        .bg(theme.popover)
        .shadow_md()
        .text_xs()
        .text_color(theme.popover_foreground)
        .child(
            Icon::new(IconName::CircleAlert)
                .xsmall()
                .text_color(theme.muted_foreground),
        )
        .child(reason)
}

/// How a part of a card's git line is coloured.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Tone {
    Muted,
    Added,
    Removed,
    Warning,
}

/// The card's git line, `↑3 ↓5 · +120 −40 · 2 uncommitted · Conflicts with
/// main`, as parts with their tones; what is zero is left out.
fn git_parts(git: &crate::kanban::GitStatus) -> Vec<(String, Tone)> {
    let mut groups: Vec<Vec<(String, Tone)>> = Vec::new();
    let mut group = |parts: Vec<Option<(String, Tone)>>| {
        let parts: Vec<_> = parts.into_iter().flatten().collect();
        if !parts.is_empty() {
            groups.push(parts);
        }
    };
    group(vec![
        (git.ahead > 0).then(|| (format!("↑{}", git.ahead), Tone::Muted)),
        (git.behind > 0).then(|| (format!("↓{}", git.behind), Tone::Muted)),
    ]);
    group(vec![
        (git.added > 0).then(|| (format!("+{}", git.added), Tone::Added)),
        (git.removed > 0).then(|| (format!("\u{2212}{}", git.removed), Tone::Removed)),
    ]);
    group(vec![(git.uncommitted > 0).then(|| {
        (format!("{} uncommitted", git.uncommitted), Tone::Muted)
    })]);
    group(vec![git.conflicts.as_ref().filter(|c| !c.is_empty()).map(
        |_| (format!("Conflicts with {}", git.target), Tone::Warning),
    )]);
    let mut parts = Vec::new();
    for (index, group) in groups.into_iter().enumerate() {
        if index > 0 {
            parts.push(("·".to_string(), Tone::Muted));
        }
        parts.extend(group);
    }
    parts
}

/// What the card's git line counts, in words.
fn git_tooltip(git: &crate::kanban::GitStatus) -> String {
    let fetched = if git.fetched { ", as last fetched" } else { "" };
    let mut lines = vec![format!("Compared with {}{fetched}", git.target)];
    if git.ahead > 0 {
        let commits = crate::text::count(git.ahead, "commit", "commits");
        lines.push(format!("↑ {commits} to merge"));
    }
    if git.behind > 0 {
        let commits = crate::text::count(git.behind, "commit", "commits");
        lines.push(format!("↓ {commits} on {} not merged in yet", git.target));
    }
    if git.added > 0 || git.removed > 0 {
        lines.push(format!(
            "+{} \u{2212}{} lines since the branch started, uncommitted edits included",
            git.added, git.removed
        ));
    }
    if git.uncommitted > 0 {
        let files = crate::text::count(git.uncommitted, "file", "files");
        lines.push(format!("{files} not committed"));
    }
    match &git.conflicts {
        Some(files) if !files.is_empty() => lines.push(format!(
            "Merging {} in would conflict in {}",
            git.target,
            files.join(", ")
        )),
        Some(_) => {}
        None => lines.push("Whether merging would conflict is unknown".into()),
    }
    lines.join("\n")
}

/// The card's git line with its tooltip; `None` when there is nothing to
/// say.
fn git_row(card_id: &str, git: &crate::kanban::GitStatus, cx: &App) -> Option<Stateful<Div>> {
    let parts = git_parts(git);
    if parts.is_empty() {
        return None;
    }
    let theme = cx.theme();
    let tooltip = git_tooltip(git);
    Some(
        h_flex()
            .id(SharedString::from(format!("ticket-git-{card_id}")))
            .flex_wrap()
            .gap_x_1()
            .min_w_0()
            .text_xs()
            .text_color(theme.muted_foreground)
            .children(parts.into_iter().map(|(text, tone)| {
                let color = match tone {
                    Tone::Muted => theme.muted_foreground,
                    Tone::Added => theme.success,
                    Tone::Removed => theme.danger,
                    Tone::Warning => theme.warning,
                };
                h_flex()
                    .flex_none()
                    .gap_0p5()
                    .whitespace_nowrap()
                    .text_color(color)
                    .when(tone == Tone::Warning, |d| {
                        d.child(
                            Icon::new(gpui_kit::assets::IconName::TriangleAlert)
                                .xsmall()
                                .text_color(color),
                        )
                    })
                    .child(text)
            }))
            .tooltip(design::multiline_tooltip(tooltip)),
    )
}

#[cfg(test)]
pub(super) use tests::card as test_card;

#[cfg(test)]
mod tests {
    use super::*;

    /// A header whose meter shows nothing and samples nothing.
    fn test_header(cx: &mut App) -> MainHeader {
        MainHeader::fixed(Default::default(), cx)
    }

    #[::core::prelude::v1::test]
    fn only_long_branches_are_shortened() {
        assert_eq!(short_branch("origin/master"), "origin/master");
        assert_eq!(short_branch(&"é".repeat(28)), "é".repeat(28));
        assert_eq!(
            short_branch(&"é".repeat(29)),
            format!("{}…", "é".repeat(27))
        );
    }

    #[::core::prelude::v1::test]
    fn git_parts_leave_out_zeros_and_name_conflicts() {
        let text = |git: &crate::kanban::GitStatus| {
            git_parts(git)
                .into_iter()
                .map(|(text, _)| text)
                .collect::<Vec<_>>()
                .join(" ")
        };
        let mut git = crate::kanban::GitStatus::default();
        git.target = "origin/main".into();
        git.fetched = true;
        git.conflicts = Some(Vec::new());
        assert!(git_parts(&git).is_empty());
        git.behind = 5;
        git.removed = 40;
        assert_eq!(text(&git), "↓5 · \u{2212}40");
        git.ahead = 3;
        git.added = 120;
        git.uncommitted = 2;
        git.conflicts = Some(vec!["file.txt".into()]);
        assert_eq!(
            text(&git),
            "↑3 ↓5 · +120 \u{2212}40 · 2 uncommitted · Conflicts with origin/main"
        );
        let tones: Vec<_> = git_parts(&git).into_iter().map(|(_, tone)| tone).collect();
        assert_eq!(tones[3], Tone::Added);
        assert_eq!(tones[4], Tone::Removed);
        assert_eq!(tones.last(), Some(&Tone::Warning));
        let tooltip = git_tooltip(&git);
        assert!(tooltip.starts_with("Compared with origin/main, as last fetched\n"));
        assert!(tooltip.contains("↓ 5 commits on origin/main not merged in yet"));
        assert!(tooltip.ends_with("Merging origin/main in would conflict in file.txt"));
        git.conflicts = None;
        git.fetched = false;
        assert!(git_tooltip(&git).starts_with("Compared with origin/main\n"));
        assert!(git_tooltip(&git).ends_with("is unknown"));
    }

    pub(in super::super) fn card(id: &str, stage: Stage) -> Arc<CardPresentation> {
        Arc::new(CardPresentation {
            id: id.into(),
            title: "Example".into(),
            metadata: "Codex".into(),
            stage,
            state: "",
            activity: ActivityPresentation {
                activity: TicketActivity::Idle,
                tooltip: "No work is running".into(),
            },
            age: None,
            error: None,
            working: false,
            remote: false,
            delete_blocked: None,
            move_blocked: None,
            skip_blocked: None,
            review_blocked: None,
            retry_blocked: None,
            actions: vec![],
            flagged: false,
            usage: None,
            pull_request: None,
            agent: None,
            git: None,
            queue: None,
            autopilot: false,
            reorder_blocked: None,
            attachments: 0,
        })
    }

    fn step_of(
        stage: Stage,
        activity: TicketActivity,
        actions: Vec<(CardAction, bool)>,
    ) -> Option<CardAction> {
        let mut presented = (*card("ticket", stage)).clone();
        presented.activity.activity = activity;
        presented.actions = actions;
        presented.step().cloned()
    }

    #[::core::prelude::v1::test]
    fn the_band_offers_one_next_step() {
        use CardAction::*;
        use TicketActivity::*;
        let delete = (Delete, false);
        assert_eq!(
            step_of(
                Stage::Todo,
                Idle,
                vec![delete.clone(), (Move(Stage::Planning), false)]
            ),
            Some(Move(Stage::Planning))
        );
        // A waiting agent comes before moving on.
        assert_eq!(
            step_of(
                Stage::Planning,
                Waiting,
                vec![
                    delete.clone(),
                    (Answer, false),
                    (Move(Stage::InProgress), true)
                ]
            ),
            Some(Answer)
        );
        // Findings wait in the review, though the move comes first.
        let findings = vec![
            delete.clone(),
            (Move(Stage::Merge), false),
            (OpenReview, false),
        ];
        assert_eq!(
            step_of(Stage::CodeReview, Waiting, findings.clone()),
            Some(OpenReview)
        );
        assert_eq!(
            step_of(Stage::CodeReview, Ready, findings),
            Some(Move(Stage::Merge))
        );
        // A running review is still worth opening while its move is blocked.
        assert_eq!(
            step_of(
                Stage::CodeReview,
                Working,
                vec![
                    delete.clone(),
                    (Move(Stage::Merge), true),
                    (OpenReview, false)
                ]
            ),
            Some(OpenReview)
        );
        // Blocked actions are skipped, and plain delete is never offered.
        assert_eq!(
            step_of(
                Stage::InProgress,
                Working,
                vec![
                    delete.clone(),
                    (Move(Stage::CodeReview), true),
                    (Move(Stage::Merge), true)
                ]
            ),
            None
        );
        // Only the skip is open once the ticket has been reviewed.
        assert_eq!(
            step_of(
                Stage::InProgress,
                Ready,
                vec![
                    delete.clone(),
                    (Move(Stage::CodeReview), true),
                    (Move(Stage::Merge), false)
                ]
            ),
            Some(Move(Stage::Merge))
        );
        assert_eq!(
            step_of(Stage::Done, Done, vec![delete, (OpenReview, false)]),
            None
        );
    }

    #[::core::prelude::v1::test]
    fn recovering_comes_before_moving_on() {
        use CardAction::*;
        use TicketActivity::*;
        let delete = (Delete, false);
        // A failed or stalled review doesn't offer to merge unreviewed code.
        assert_eq!(
            step_of(
                Stage::CodeReview,
                Error,
                vec![
                    delete.clone(),
                    (Move(Stage::Merge), false),
                    (RetryReview, false)
                ]
            ),
            Some(RetryReview)
        );
        // Nor while the retry is blocked.
        assert_eq!(
            step_of(
                Stage::CodeReview,
                Error,
                vec![
                    delete.clone(),
                    (Move(Stage::Merge), false),
                    (RetryReview, true)
                ]
            ),
            None
        );
        // A session stopped in plan mode has implemented nothing to review.
        assert_eq!(
            step_of(
                Stage::InProgress,
                Idle,
                vec![
                    delete.clone(),
                    (Move(Stage::CodeReview), false),
                    (Move(Stage::Merge), false),
                    (ResumeImplementation, false)
                ]
            ),
            Some(ResumeImplementation)
        );
        // Findings that can't be opened don't offer to merge past them.
        assert_eq!(
            step_of(
                Stage::CodeReview,
                Waiting,
                vec![delete, (Move(Stage::Merge), false), (OpenReview, true)]
            ),
            None
        );
    }

    #[::core::prelude::v1::test]
    fn the_band_retries_a_deletion_and_never_skips_a_teardown() {
        use CardAction::*;
        use TicketActivity::*;
        assert_eq!(
            step_of(
                Stage::InProgress,
                Error,
                vec![(RetryDeletion, false), (RemoveWithoutTeardown, false)]
            ),
            Some(RetryDeletion)
        );
        assert_eq!(
            step_of(
                Stage::InProgress,
                Error,
                vec![(RetryDeletion, true), (RemoveWithoutTeardown, false)]
            ),
            None
        );
        assert_eq!(
            step_of(
                Stage::Merge,
                Error,
                vec![
                    (Delete, false),
                    (RetryMerge, false),
                    (RemoveWithoutTeardown, false)
                ]
            ),
            Some(RetryMerge)
        );
    }

    #[::core::prelude::v1::test]
    fn the_band_only_explains_a_missing_step() {
        use CardAction::*;
        use TicketActivity::*;
        let presented = |stage, activity, actions, change: fn(&mut CardPresentation)| {
            let mut card = (*card("ticket", stage)).clone();
            card.activity.activity = activity;
            card.actions = actions;
            change(&mut card);
            card
        };
        // A failed merge's retry is open: "advances automatically" says nothing.
        let merge = presented(Stage::Merge, Error, vec![(RetryMerge, false)], |c| {
            c.move_blocked = Some("This stage advances automatically".into());
        });
        assert_eq!(merge.blocked_note(), None);
        // The skip is open: that the ticket has been reviewed doesn't matter.
        let reviewed = presented(
            Stage::InProgress,
            Ready,
            vec![(Move(Stage::CodeReview), true), (Move(Stage::Merge), false)],
            |c| c.move_blocked = Some("This ticket has already been reviewed".into()),
        );
        assert_eq!(reviewed.blocked_note(), None);
        let blocked = presented(
            Stage::Todo,
            Idle,
            vec![(Move(Stage::Planning), true)],
            |c| {
                c.move_blocked = Some("Choose a model".into());
            },
        );
        assert_eq!(blocked.blocked_note().as_deref(), Some("Choose a model"));
        // Nor does it say what the activity already says.
        let same = presented(
            Stage::Todo,
            Idle,
            vec![(Move(Stage::Planning), true)],
            |c| {
                c.move_blocked = Some(c.activity.tooltip.clone());
            },
        );
        assert_eq!(same.blocked_note(), None);
        // A blocked delete isn't why nothing is offered.
        let done = presented(Stage::Done, Done, vec![(Delete, true)], |c| {
            c.delete_blocked = Some("Busy".into());
        });
        assert_eq!(done.blocked_note(), None);
        // Findings that can't be opened say so.
        let gone = presented(
            Stage::CodeReview,
            Waiting,
            vec![(Move(Stage::Merge), false), (OpenReview, true)],
            |_| {},
        );
        assert_eq!(
            gone.blocked_note().as_deref(),
            Some("The reviewer's conversation is gone")
        );
    }

    #[::core::prelude::v1::test]
    fn the_menu_lists_what_the_band_does_not_with_reasons() {
        use CardAction::*;
        use TicketActivity::*;
        let mut presented = (*card("ticket", Stage::InProgress)).clone();
        presented.activity.activity = Ready;
        presented.skip_blocked = Some("Wait for other merges".into());
        presented.delete_blocked = Some("Busy".into());
        presented.actions = vec![
            (Delete, true),
            (Move(Stage::CodeReview), false),
            (Move(Stage::Merge), true),
            (ShowProcesses, false),
        ];
        assert_eq!(presented.step(), Some(&Move(Stage::CodeReview)));
        assert_eq!(
            menu_entries(&presented),
            MenuEntries {
                others: vec![
                    (
                        Move(Stage::Merge),
                        true,
                        Some("Wait for other merges".into())
                    ),
                    (ShowProcesses, false, None),
                ],
                delete: Some((Delete, true, Some("Busy".into()))),
            }
        );

        assert_eq!(delete_item_label(&Delete), "Delete");
        assert_eq!(delete_item_label(&RetryDeletion), "Retry deletion…");

        // A retried deletion is the band's, and "Remove anyway" stays here.
        presented.actions = vec![(RetryDeletion, false), (RemoveWithoutTeardown, false)];
        assert_eq!(
            menu_entries(&presented),
            MenuEntries {
                others: vec![(RemoveWithoutTeardown, false, None)],
                delete: None,
            }
        );

        // Deleting elsewhere blocks answering, and the menu says so.
        presented.activity.activity = Waiting;
        presented.actions = vec![(Delete, false), (Answer, true)];
        assert_eq!(presented.step(), None);
        assert_eq!(
            menu_entries(&presented).others,
            vec![(
                Answer,
                true,
                Some("Wait for the ticket deletion to finish".into())
            )]
        );
    }

    #[::core::prelude::v1::test]
    fn the_menu_moves_a_card_only_where_it_is_not() {
        let mut presented = (*card("ticket", Stage::Todo)).clone();
        let at = |first, last| Edges { first, last };
        let entries = |card: &CardPresentation, edges| {
            let ReorderEntries {
                top,
                bottom,
                blocked,
            } = reorder_entries(card, edges);
            (top, bottom, blocked)
        };
        assert_eq!(entries(&presented, at(false, false)), (true, true, None));
        assert_eq!(entries(&presented, at(true, false)), (false, true, None));
        assert_eq!(entries(&presented, at(false, true)), (true, false, None));
        // Alone in its column, it has nowhere to go.
        assert_eq!(entries(&presented, at(true, true)), (false, false, None));

        // A blocked move stays, disabled, and says why.
        presented.reorder_blocked = Some("Wait for the ticket operation to finish".into());
        assert_eq!(
            entries(&presented, at(true, false)),
            (
                false,
                true,
                Some("Wait for the ticket operation to finish".into())
            )
        );

        // Another computer's ticket keeps its place without offering moves.
        presented.remote = true;
        presented.reorder_blocked = Some(REMOTE_TICKET.into());
        let ReorderEntries { top, bottom, .. } = reorder_entries(&presented, at(false, false));
        assert!(!top && !bottom);
    }

    #[::core::prelude::v1::test]
    fn a_move_names_only_where_it_goes_on_the_band() {
        let action = CardAction::Move(Stage::CodeReview);
        assert_eq!(action.step_label(), "Code Review →");
        assert_eq!(action.label(), "Move to Code Review");
        assert_eq!(CardAction::RetryMerge.step_label(), "Retry merge");
    }

    fn model(stage: Stage) -> (BoardModel, DragTicket) {
        let card = card("ticket", stage);
        let mut model = BoardModel {
            project: "project".into(),
            name: "Test".into(),
            icon: None,
            path: "/repo".into(),
            remote: "origin".into(),
            target_branch: None,
            pull_requests: false,
            branch: "main".into(),
            local: false,
            settings_blocked: None,
            error: None,
            sync: Default::default(),
            columns: Default::default(),
            canvas_open: false,
            autopilot: None,
        };
        model.columns[stage.index()].push(card.clone());
        (
            model,
            DragTicket {
                project: "project".into(),
                card,
            },
        )
    }

    #[::core::prelude::v1::test]
    fn drops_only_reorder_or_follow_the_workflow() {
        for source in Stage::ALL {
            let (model, drag) = model(source);
            for destination in Stage::ALL {
                assert_eq!(
                    model.drop_blocked(&drag, destination).is_none(),
                    source == destination || source.can_move_to(destination)
                );
            }
        }
    }

    #[::core::prelude::v1::test]
    fn in_progress_may_skip_code_review_unless_blocked() {
        let (mut model, drag) = model(Stage::InProgress);
        assert!(model.drop_blocked(&drag, Stage::CodeReview).is_none());
        assert!(model.drop_blocked(&drag, Stage::Merge).is_none());
        let card = Arc::make_mut(&mut model.columns[Stage::InProgress.index()][0]);
        card.move_blocked = Some("Choose a code review agent".into());
        assert!(model.drop_blocked(&drag, Stage::CodeReview).is_some());
        assert!(model.drop_blocked(&drag, Stage::Merge).is_none());
        let card = Arc::make_mut(&mut model.columns[Stage::InProgress.index()][0]);
        card.skip_blocked = Some("Wait for other merges".into());
        assert!(model.drop_blocked(&drag, Stage::Merge).is_some());
        let (model, drag) = self::model(Stage::CodeReview);
        assert!(model.drop_blocked(&drag, Stage::InProgress).is_some());
        assert!(model.drop_blocked(&drag, Stage::Merge).is_none());
    }

    #[::core::prelude::v1::test]
    fn stale_locked_cross_project_and_unready_drops_are_rejected() {
        let (mut model, mut drag) = model(Stage::Planning);
        let live = &mut model.columns[Stage::Planning.index()][0];
        Arc::make_mut(live).move_blocked = Some("Answer pending questions".into());
        assert!(model.drop_blocked(&drag, Stage::InProgress).is_some());
        assert!(model.drop_blocked(&drag, Stage::Planning).is_none());
        Arc::make_mut(&mut model.columns[Stage::Planning.index()][0]).working = true;
        assert!(model.drop_blocked(&drag, Stage::Planning).is_some());
        Arc::make_mut(&mut model.columns[Stage::Planning.index()][0]).working = false;
        model.error = Some("Locked".into());
        assert!(model.drop_blocked(&drag, Stage::Planning).is_some());
        model.error = None;
        drag.project = "another-project".into();
        assert!(model.drop_blocked(&drag, Stage::Planning).is_some());
        drag.project = model.project.clone();
        Arc::make_mut(&mut model.columns[Stage::Planning.index()][0]).stage = Stage::InProgress;
        assert!(model.drop_blocked(&drag, Stage::InProgress).is_some());
        model.columns[Stage::Planning.index()].clear();
        assert!(model.drop_blocked(&drag, Stage::Planning).is_some());
    }

    #[::core::prelude::v1::test]
    fn tickets_run_elsewhere_stay_put() {
        let (mut model, drag) = model(Stage::Planning);
        let card = Arc::make_mut(&mut model.columns[Stage::Planning.index()][0]);
        card.remote = true;
        card.move_blocked = Some("Started on another computer".into());
        for stage in [Stage::Planning, Stage::InProgress] {
            assert_eq!(
                model.drop_blocked(&drag, stage).as_deref(),
                Some("Started on another computer")
            );
        }
    }

    // A separate module: the glob import above shadows `#[test]`.
    mod arrivals {
        use super::super::Board;
        use super::{card, model, test_header};
        use crate::kanban::Stage;
        use gpui_kit::{AppContext as _, WeakEntity};
        use std::time::Duration;

        /// A card fades in where it lands, but not the board's first cards.
        #[gpui_kit::test]
        fn cards_arrive_in_the_column_they_move_to(cx: &mut gpui_kit::TestAppContext) {
            cx.update(|cx| {
                gpui_kit::init(cx);
                crate::design::init(cx);
            });
            let (model, _) = model(Stage::Todo);
            let board = cx.new(|cx| {
                let meter = test_header(cx);
                Board::new(model.clone(), WeakEntity::new_invalid(), meter, cx)
            });
            board.read_with(cx, |board, _| assert!(board.arrived.is_empty()));

            let mut moved = model.clone();
            moved.columns[Stage::Todo.index()].clear();
            moved.columns[Stage::Planning.index()] = vec![card("ticket", Stage::Planning)];
            board.update(cx, |board, cx| board.set_model(moved.clone(), cx));
            board.read_with(cx, |board, _| {
                assert_eq!(board.arrived.keys().collect::<Vec<_>>(), ["ticket"]);
            });

            cx.executor().advance_clock(Duration::from_millis(500));
            let mut added = moved;
            added.columns[Stage::Todo.index()] = vec![card("other", Stage::Todo)];
            board.update(cx, |board, cx| board.set_model(added, cx));
            board.read_with(cx, |board, _| {
                assert_eq!(
                    board.arrived.keys().collect::<Vec<_>>(),
                    ["other"],
                    "a settled card is let go"
                );
            });
        }
    }

    // A separate module: the glob import above shadows `#[test]`.
    mod scrolling {
        use super::super::{Board, TicketActivity};
        use super::{card, model, test_header};
        use crate::kanban::Stage;
        use gpui_kit::test::TestWindowExt as _;
        use gpui_kit::{AppContext as _, ScrollDelta, WeakEntity, point, px, size};
        use std::{cell::Cell, rc::Rc, sync::Arc};

        /// Shows the board as the workspace does, or another view in its place.
        struct Shell {
            board: gpui_kit::Entity<Board>,
            shown: bool,
        }

        impl gpui_kit::Render for Shell {
            fn render(
                &mut self,
                _: &mut gpui_kit::Window,
                cx: &mut gpui_kit::Context<Self>,
            ) -> impl gpui_kit::IntoElement {
                use gpui_kit::{ParentElement as _, Styled as _, prelude::FluentBuilder as _};
                gpui_kit::div()
                    .size_full()
                    .when(self.shown, |d| d.child(Board::element(&self.board, cx)))
            }
        }

        /// The board is cached, and its spinners turn in a view over it: only
        /// visible ones, only while it's drawn, and without redrawing it.
        #[gpui_kit::test]
        fn spinners_turn_over_the_board_without_redrawing_it(cx: &mut gpui_kit::TestAppContext) {
            cx.update(|cx| {
                gpui_kit::init(cx);
                crate::design::init(cx);
            });
            let with_card = |stage: Stage, activity| {
                let (mut model, _) = model(Stage::InProgress);
                let mut card = (*card("ticket", stage)).clone();
                card.activity.activity = activity;
                model.columns[Stage::InProgress.index()].clear();
                model.columns[stage.index()] = vec![Arc::new(card)];
                model
            };
            let working = with_card(Stage::InProgress, TicketActivity::Working);
            let mut shell = None;
            let (_, cx) = cx.add_window_view(|window, cx| {
                let board = cx
                    .new(|cx| Board::new(working, WeakEntity::new_invalid(), test_header(cx), cx));
                let view = cx.new(|_| Shell { board, shown: true });
                shell = Some(view.clone());
                gpui_kit::base::Root::new(view, window, cx)
            });
            let shell = shell.unwrap();
            let board = cx.update(|_, cx| shell.read(cx).board.clone());
            let spinners = cx.update(|_, cx| board.read(cx).spinners.clone());
            cx.simulate_resize(size(px(1900.), px(500.)));
            cx.update(|window, cx| window.render_frame(cx));
            let recorded = cx.update(|_, cx| board.read(cx).spinner_slots.clone());
            let slots = || recorded.0.borrow().clone();
            let slot = slots();
            assert_eq!(slot.len(), 1);
            let column =
                cx.update(|_, cx| board.read(cx).column_bounds[Stage::InProgress.index()].get());
            assert!(
                column.contains(&slot[0].bounds.center()),
                "{slot:?} in {column:?}"
            );
            let armed = |cx: &mut gpui_kit::VisualTestContext| {
                cx.update(|_, cx| spinners.read(cx).ticker.armed())
            };
            assert!(armed(cx));

            let redraws = Rc::new(Cell::new(0));
            let _observe = cx.update(|_, cx| {
                let redraws = redraws.clone();
                cx.observe(&spinners, move |_, _| redraws.set(redraws.get() + 1))
            });
            let renders = cx.update(|_, cx| board.read(cx).renders);
            let step = |cx: &mut gpui_kit::VisualTestContext, steps| {
                for _ in 0..steps {
                    cx.executor().advance_clock(crate::design::SPINNER_STEP);
                    cx.run_until_parked();
                    // A frame as the app draws one: `render_frame` refreshes,
                    // which would redraw the cached board too.
                    cx.update(|window, cx| window.draw(cx).clear(cx));
                }
            };
            step(cx, 3);
            assert!(redraws.get() >= 3, "they turn: {}", redraws.get());
            assert_eq!(
                cx.update(|_, cx| board.read(cx).renders),
                renders,
                "the board stays"
            );

            // Hidden behind another view, they stop until it's back.
            let show = |cx: &mut gpui_kit::VisualTestContext, shown| {
                cx.update(|_, cx| {
                    shell.update(cx, |shell, cx| {
                        shell.shown = shown;
                        cx.notify();
                    })
                });
                cx.update(|window, cx| window.render_frame(cx));
            };
            show(cx, false);
            step(cx, 2);
            assert!(!armed(cx));
            let before = redraws.get();
            step(cx, 3);
            assert_eq!(redraws.get(), before, "nothing turns while hidden");
            show(cx, true);
            assert!(armed(cx));

            // Scrolled out of sight, a working card doesn't keep them turning.
            cx.simulate_resize(size(px(700.), px(500.)));
            let done = with_card(Stage::Done, TicketActivity::Working);
            cx.update(|_, cx| board.update(cx, |board, cx| board.set_model(done, cx)));
            cx.update(|window, cx| window.render_frame(cx));
            step(cx, 2);
            assert!(slots().is_empty());
            assert!(!armed(cx));

            // Nor once it's idle.
            cx.simulate_resize(size(px(1900.), px(500.)));
            let idle = with_card(Stage::InProgress, TicketActivity::Idle);
            cx.update(|_, cx| board.update(cx, |board, cx| board.set_model(idle, cx)));
            cx.update(|window, cx| window.render_frame(cx));
            step(cx, 2);
            assert!(slots().is_empty());
            assert!(!armed(cx));
        }

        /// The regression: the columns row was stretched to the viewport, so the
        /// board never measured overflow and couldn't scroll sideways.
        #[gpui_kit::test]
        fn narrow_board_scrolls_sideways_and_long_columns_scroll_down(
            cx: &mut gpui_kit::TestAppContext,
        ) {
            cx.update(|cx| {
                gpui_kit::init(cx);
                crate::design::init(cx);
            });
            let (mut model, _) = model(Stage::Todo);
            model.columns[Stage::Todo.index()] = (0..30)
                .map(|ix| card(&format!("ticket-{ix}"), Stage::Todo))
                .collect();
            let mut board = None;
            let (_, cx) = cx.add_window_view(|window, cx| {
                let view =
                    cx.new(|cx| Board::new(model, WeakEntity::new_invalid(), test_header(cx), cx));
                board = Some(view.clone());
                gpui_kit::base::Root::new(view, window, cx)
            });
            let board = board.unwrap();
            cx.simulate_resize(size(px(700.), px(500.)));
            cx.update(|window, cx| window.render_frame(cx));
            cx.update(|window, cx| {
                assert!(board.read(cx).scroll.max_offset().x > px(0.));
                assert!(
                    board.read(cx).lists[Stage::Todo.index()]
                        .max_offset_for_scrollbar()
                        .y
                        > px(0.)
                );
                // A vertical wheel scrolls only the column under the pointer.
                let before = board.read(cx).test_scroll_position();
                window.scroll(
                    "column-To Do",
                    ScrollDelta::Pixels(point(px(0.), px(-200.))),
                    cx,
                );
                window.render_frame(cx);
                let after = board.read(cx).test_scroll_position();
                assert!(
                    after.1[Stage::Todo.index()] > before.1[Stage::Todo.index()],
                    "{before:?} -> {after:?}"
                );
                assert_eq!(after.0.x, px(0.));
            });
            let bar = cx.debug_bounds("board-scrollbar").unwrap();
            assert_eq!(bar, cx.update(|_, cx| board.read(cx).scroll.bounds()));
            cx.update(|window, cx| {
                // A horizontal wheel scrolls the board.
                window.scroll(
                    "column-Backlog",
                    ScrollDelta::Pixels(point(px(-200.), px(0.))),
                    cx,
                );
                window.render_frame(cx);
                assert!(board.read(cx).test_scroll_position().0.x < px(0.));
            });
            // The regression: the bar was a child of the scrolled row, so it slid
            // away with the columns.
            assert_eq!(cx.debug_bounds("board-scrollbar").unwrap(), bar);
            // Wide enough for all seven columns.
            cx.simulate_resize(size(px(2100.), px(500.)));
            cx.update(|window, cx| {
                window.render_frame(cx);
                assert_eq!(board.read(cx).scroll.max_offset().x, px(0.));
            });
        }

        /// The regression: the column scrollbar overlaid the list, so its thumb
        /// sat on the cards' right edge. It now hangs in the column gap.
        #[gpui_kit::test]
        fn column_scrollbar_sits_in_the_gap_beside_the_cards(cx: &mut gpui_kit::TestAppContext) {
            cx.update(|cx| {
                gpui_kit::init(cx);
                crate::design::init(cx);
            });
            let (mut model, _) = model(Stage::Todo);
            model.columns[Stage::Todo.index()] = (0..30)
                .map(|ix| card(&format!("ticket-{ix}"), Stage::Todo))
                .collect();
            let mut board = None;
            let (_, cx) = cx.add_window_view(|window, cx| {
                let view =
                    cx.new(|cx| Board::new(model, WeakEntity::new_invalid(), test_header(cx), cx));
                board = Some(view.clone());
                gpui_kit::base::Root::new(view, window, cx)
            });
            let board = board.unwrap();
            cx.simulate_resize(size(px(1900.), px(500.)));
            cx.update(|window, cx| window.render_frame(cx));
            let bar = cx.debug_bounds("column-scrollbar-To Do").unwrap();
            let (column, next) = cx.update(|_, cx| {
                let board = board.read(cx);
                (
                    board.column_bounds[Stage::Todo.index()].get(),
                    board.column_bounds[Stage::Planning.index()].get(),
                )
            });
            // The thumb sits 4px in from the bar's end, 6-8px wide: past the
            // cards and short of the next column.
            assert!(
                bar.right() - px(12.) >= column.right(),
                "{bar:?} vs {column:?}"
            );
            assert!(bar.right() - px(4.) <= next.left(), "{bar:?} vs {next:?}");
        }
    }

    #[::core::prelude::v1::test]
    #[ignore = "requires Vulkan; writes isolated screenshots under target/resource-meter-ui-test"]
    fn resource_meter_ui_preview() {
        use super::super::resource_meter::{AgentRow, Reading};
        use crate::assets::Assets;
        use gpui_kit::component::{Theme, ThemeMode};
        use gpui_kit::test::TestWindowExt as _;
        use gpui_kit::{AppContext as _, HeadlessAppContext, WeakEntity, px, size};
        use std::sync::Arc;

        const MB: u64 = 1 << 20;
        let output = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/resource-meter-ui-test");
        std::fs::create_dir_all(&output).unwrap();
        let row =
            |id: &str, title: &str, detail: &str, working, cpu, memory, shares: (f32, f32)| {
                AgentRow {
                    id: id.into(),
                    title: title.to_string().into(),
                    detail: detail.to_string().into(),
                    working,
                    cpu: Some(cpu),
                    memory,
                    cpu_share: shares.0,
                    memory_share: shares.1,
                }
            };
        let reading = Reading {
            working: 3,
            agents_cpu: Some(15.5),
            machine_cpu: Some(38.),
            agents_memory: 3 * 1024 * MB,
            memory_used: 18 * 1024 * MB,
            memory_total: 32 * 1024 * MB,
            rows: vec![
                row(
                    "a",
                    "Kanban resource meter",
                    "Working · girard · Claude Code",
                    true,
                    9.4,
                    1270 * MB,
                    (1., 1.),
                ),
                row(
                    "b",
                    "Fix PR sync retries",
                    "Working · girard · Codex",
                    true,
                    4.1,
                    820 * MB,
                    (0.44, 0.64),
                ),
                row(
                    "c",
                    "Migrate auth to OAuth",
                    "Working · infra · Copilot CLI · container",
                    true,
                    2.,
                    610 * MB,
                    (0.22, 0.48),
                ),
                row(
                    "d",
                    "Release notes v0.1.13",
                    "Idle · girard · Claude Code",
                    false,
                    0.,
                    340 * MB,
                    (0., 0.26),
                ),
            ],
        };
        for (appearance, mode) in [("light", ThemeMode::Light), ("dark", ThemeMode::Dark)] {
            let mut cx = HeadlessAppContext::with_platform(
                Arc::new(gpui_wgpu::CosmicTextSystem::new("DejaVu Sans")),
                Arc::new(Assets),
                gpui_kit::platform::current_headless_renderer,
            );
            cx.update(|cx| {
                gpui_kit::init(cx);
                crate::design::init(cx);
                Theme::change(mode, None, cx);
            });
            let (model, _) = model(Stage::Todo);
            let reading = reading.clone();
            let handle = cx
                .open_window(size(px(1100.), px(460.)), |window, cx| {
                    let header = MainHeader::fixed(reading, cx);
                    let view =
                        cx.new(|cx| Board::new(model, WeakEntity::new_invalid(), header, cx));
                    cx.new(|cx| gpui_kit::base::Root::new(view, window, cx))
                })
                .unwrap();
            let settle = |cx: &mut HeadlessAppContext| {
                for _ in 0..4 {
                    cx.run_until_parked();
                    cx.advance_clock(std::time::Duration::from_millis(200));
                    cx.update_window(handle.into(), |_, window, cx| window.render_frame(cx))
                        .unwrap();
                }
            };
            settle(&mut cx);
            cx.capture_screenshot(handle.into())
                .unwrap()
                .save(output.join(format!("header-{appearance}.png")))
                .unwrap();
            cx.update_window(handle.into(), |_, window, cx| {
                window.click("board-resources", cx)
            })
            .unwrap();
            settle(&mut cx);
            cx.capture_screenshot(handle.into())
                .unwrap()
                .save(output.join(format!("popover-{appearance}.png")))
                .unwrap();
        }
    }

    #[::core::prelude::v1::test]
    #[ignore = "requires Vulkan; writes isolated screenshots under target/repository-settings-ui-test"]
    fn repository_settings_ui_preview() {
        use crate::assets::Assets;
        use gpui_kit::component::{Theme, ThemeMode};
        use gpui_kit::test::TestWindowExt as _;
        use gpui_kit::{AppContext as _, HeadlessAppContext, WeakEntity, px, size};
        use std::sync::Arc;

        let output = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/repository-settings-ui-test");
        std::fs::create_dir_all(&output).unwrap();
        let repo = tempfile::tempdir().unwrap();
        let git = |args: &[&str]| crate::git::git(repo.path(), args).unwrap();
        git(&["init", "-q"]);
        git(&[
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@t",
            "commit",
            "-q",
            "--allow-empty",
            "-m",
            "start",
        ]);
        git(&["remote", "add", "origin", "https://example.com/girard.git"]);
        git(&[
            "remote",
            "add",
            "upstream",
            "https://example.com/upstream.git",
        ]);
        for branch in ["main", "release/2.0", "next"] {
            git(&[
                "update-ref",
                &format!("refs/remotes/origin/{branch}"),
                "HEAD",
            ]);
        }
        for (appearance, mode) in [("light", ThemeMode::Light), ("dark", ThemeMode::Dark)] {
            let mut cx = HeadlessAppContext::with_platform(
                Arc::new(gpui_wgpu::CosmicTextSystem::new("DejaVu Sans")),
                Arc::new(Assets),
                gpui_kit::platform::current_headless_renderer,
            );
            cx.update(|cx| {
                gpui_kit::init(cx);
                crate::design::init(cx);
                Theme::change(mode, None, cx);
            });
            let (mut model, _) = model(Stage::Todo);
            model.path = repo.path().to_path_buf();
            model.pull_requests = true;
            let handle = cx
                .open_window(size(px(900.), px(420.)), |window, cx| {
                    let view = cx.new(|cx| {
                        Board::new(model, WeakEntity::new_invalid(), test_header(cx), cx)
                    });
                    cx.new(|cx| gpui_kit::base::Root::new(view, window, cx))
                })
                .unwrap();
            let settle = |cx: &mut HeadlessAppContext| {
                for _ in 0..4 {
                    cx.run_until_parked();
                    cx.advance_clock(std::time::Duration::from_millis(200));
                    cx.update_window(handle.into(), |_, window, cx| window.render_frame(cx))
                        .unwrap();
                }
            };
            settle(&mut cx);
            cx.update_window(handle.into(), |_, window, cx| {
                window.click("board-settings", cx)
            })
            .unwrap();
            settle(&mut cx);
            cx.capture_screenshot(handle.into())
                .unwrap()
                .save(output.join(format!("settings-{appearance}.png")))
                .unwrap();
            // The branches come from the remote's refs.
            cx.update_window(handle.into(), |_, window, cx| {
                window.click("settings-target", cx)
            })
            .unwrap();
            settle(&mut cx);
            cx.capture_screenshot(handle.into())
                .unwrap()
                .save(output.join(format!("settings-branches-{appearance}.png")))
                .unwrap();

            // Without a remote: None, local branches and no pull requests.
            let (mut local, _) = self::model(Stage::Todo);
            local.path = repo.path().to_path_buf();
            local.remote = String::new();
            local.local = true;
            local.pull_requests = true;
            let handle = cx
                .open_window(size(px(900.), px(420.)), |window, cx| {
                    let view = cx.new(|cx| {
                        Board::new(local, WeakEntity::new_invalid(), test_header(cx), cx)
                    });
                    cx.new(|cx| gpui_kit::base::Root::new(view, window, cx))
                })
                .unwrap();
            let settle = |cx: &mut HeadlessAppContext| {
                for _ in 0..4 {
                    cx.run_until_parked();
                    cx.advance_clock(std::time::Duration::from_millis(200));
                    cx.update_window(handle.into(), |_, window, cx| window.render_frame(cx))
                        .unwrap();
                }
            };
            settle(&mut cx);
            cx.update_window(handle.into(), |_, window, cx| {
                window.click("board-settings", cx)
            })
            .unwrap();
            settle(&mut cx);
            cx.capture_screenshot(handle.into())
                .unwrap()
                .save(output.join(format!("settings-local-{appearance}.png")))
                .unwrap();
            cx.update_window(handle.into(), |_, window, cx| {
                window.click("settings-remote", cx)
            })
            .unwrap();
            settle(&mut cx);
            cx.capture_screenshot(handle.into())
                .unwrap()
                .save(output.join(format!("settings-local-remotes-{appearance}.png")))
                .unwrap();

            // The sync popover, in the same rows.
            let (mut synced, _) = self::model(Stage::Todo);
            synced.sync.on = true;
            synced.sync.status = "Synced 2 min ago".into();
            let handle = cx
                .open_window(size(px(900.), px(420.)), |window, cx| {
                    let view = cx.new(|cx| {
                        Board::new(synced, WeakEntity::new_invalid(), test_header(cx), cx)
                    });
                    cx.new(|cx| gpui_kit::base::Root::new(view, window, cx))
                })
                .unwrap();
            for _ in 0..2 {
                cx.run_until_parked();
                cx.update_window(handle.into(), |_, window, cx| window.render_frame(cx))
                    .unwrap();
            }
            cx.update_window(handle.into(), |_, window, cx| {
                window.click("board-sync", cx)
            })
            .unwrap();
            for _ in 0..4 {
                cx.run_until_parked();
                cx.advance_clock(std::time::Duration::from_millis(200));
                cx.update_window(handle.into(), |_, window, cx| window.render_frame(cx))
                    .unwrap();
            }
            cx.capture_screenshot(handle.into())
                .unwrap()
                .save(output.join(format!("sync-{appearance}.png")))
                .unwrap();
        }
    }

    mod header {
        use super::super::Board;
        use super::{model, test_header};
        use crate::kanban::Stage;
        use gpui_kit::test::TestWindowExt as _;
        use gpui_kit::{AppContext as _, WeakEntity, px, size};

        /// The cloud's shape and color tell the sync's state, so no dot is
        /// drawn over it.
        #[gpui_kit::test]
        fn sync_mark_tells_the_state(cx: &mut gpui_kit::TestAppContext) {
            use super::super::{SyncPresentation, sync_mark};
            use gpui_kit::assets::IconName as Lucide;
            use gpui_kit::component::ActiveTheme as _;
            cx.update(|cx| {
                gpui_kit::init(cx);
                crate::design::init(cx);
                let theme = cx.theme();
                let sync = |on, running, failed| SyncPresentation {
                    on,
                    running,
                    failed,
                    ..Default::default()
                };
                for (state, icon, color) in [
                    (
                        sync(false, false, false),
                        Lucide::CloudOff,
                        theme.muted_foreground,
                    ),
                    (
                        sync(false, false, true),
                        Lucide::CloudOff,
                        theme.muted_foreground,
                    ),
                    (
                        sync(true, true, false),
                        Lucide::CloudSync,
                        theme.muted_foreground,
                    ),
                    (sync(true, false, true), Lucide::CloudAlert, theme.danger),
                    (sync(true, false, false), Lucide::CloudCheck, theme.success),
                ] {
                    let (shown, tint, _) = sync_mark(&state, theme);
                    assert_eq!((shown, tint), (icon, color));
                }
            });
        }

        /// The header's controls sit on the middle line of the band, the
        /// tools on the toolbar's.
        #[gpui_kit::test]
        fn header_controls_are_centered_in_the_band(cx: &mut gpui_kit::TestAppContext) {
            cx.update(|cx| {
                gpui_kit::init(cx);
                crate::design::init(cx);
            });
            let (mut model, _) = model(Stage::Todo);
            model.sync.on = true;
            let (_, cx) = cx.add_window_view(|window, cx| {
                let view =
                    cx.new(|cx| Board::new(model, WeakEntity::new_invalid(), test_header(cx), cx));
                gpui_kit::base::Root::new(view, window, cx)
            });
            cx.simulate_resize(size(px(1200.), px(500.)));
            cx.update(|window, cx| {
                window.render_frame(cx);
                let band = crate::design::HEADER_HEIGHT / 2.;
                let tools = crate::design::HEADER_HEIGHT + crate::design::TOOLBAR_HEIGHT / 2.;
                for (id, middle) in [
                    ("board-resources", px(band)),
                    ("canvas-toggle", px(band)),
                    ("board-settings", px(tools)),
                    ("board-worktree-setup", px(tools)),
                    ("board-sync", px(tools)),
                    ("board-folder", px(tools)),
                ] {
                    let bounds = window.find(id).bounds();
                    assert_eq!(
                        bounds.size.height,
                        px(crate::design::COMPACT_CONTROL),
                        "{id}"
                    );
                    assert!(
                        (bounds.center().y - middle).abs() <= px(0.5),
                        "{id} at {bounds:?}"
                    );
                }
            });
        }
    }
}
