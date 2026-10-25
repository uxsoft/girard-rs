//! Retained, virtualized board presentation. Workflow mutations live in Workspace.
use super::*;
use crate::agent_picker::{self, AgentPicker, ButtonIcon, CustomPick};
use crate::workspace::canvas_panel::canvas_toggle_button;
use std::{
    cell::{Cell, RefCell},
    collections::BTreeMap,
    path::PathBuf,
    rc::Rc,
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum CardAction {
    Delete,
    RetryDeletion,
    Move(Stage),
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
}

impl CardAction {
    fn label(&self) -> String {
        match self {
            Self::Delete => "Delete".into(),
            Self::RetryDeletion => "Retry deletion".into(),
            Self::Move(stage) => format!("Move to {}", stage.label()),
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
        }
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
    pub error: Option<String>,
    pub working: bool,
    /// Another computer runs it: read-only here.
    pub remote: bool,
    pub delete_blocked: Option<String>,
    /// Why it can't move to the next stage.
    pub move_blocked: Option<String>,
    /// Why In Progress can't skip Code Review and move to Merging.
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

/// Each remote's branches, by remote.
type RemoteBranches = BTreeMap<String, Vec<String>>;

#[derive(Clone, PartialEq, Eq)]
pub(super) struct BoardModel {
    pub project: String,
    pub name: String,
    /// The project's folder, where its remotes and branches are looked up.
    pub path: PathBuf,
    pub remote: String,
    pub target_branch: Option<String>,
    /// Tickets merge through pull requests.
    pub pull_requests: bool,
    /// The merge target the header's branch button shows.
    pub branch: String,
    /// Why the repository settings can't change now.
    pub settings_blocked: Option<String>,
    pub error: Option<String>,
    pub sync: SyncPresentation,
    pub columns: [Vec<Arc<CardPresentation>>; 6],
    /// The canvas is shown, for the header's toggle.
    pub canvas_open: bool,
}

impl CardPresentation {
    /// Why the ticket can't move to `stage`, one it may move to.
    fn blocked_to(&self, stage: Stage) -> Option<String> {
        if self.stage.next() == Some(stage) {
            self.move_blocked.clone()
        } else {
            self.skip_blocked.clone()
        }
    }
}

impl BoardModel {
    fn drop_blocked(&self, drag: &DragTicket, stage: Stage) -> Option<String> {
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

struct TicketPreview {
    card: Arc<CardPresentation>,
    size: Size<Pixels>,
    focused: bool,
}

impl Render for TicketPreview {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let surface = card_surface(&self.card, self.focused, None, cx)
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
    cx: &App,
) -> Stateful<Div> {
    let theme = cx.theme();
    let mut surface = v_flex()
        .id(SharedString::from(if workspace.is_some() {
            format!("ticket-{}", card.id)
        } else {
            "ticket-preview".into()
        }))
        .relative()
        .w_full()
        .gap_2()
        .p_3()
        .rounded_lg()
        .bg(theme.background)
        .text_color(theme.foreground)
        .border_1()
        .border_color(if focused {
            design::brand(cx).accent
        } else {
            theme.border
        })
        .when_some(card.agent.as_ref(), |d, agent| {
            d.child(agent_row(&card.id, agent, workspace.clone(), cx))
        })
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
                })
                .child(card.activity.render(&card.id, cx)),
        )
        .when(!card.metadata.is_empty(), |d| {
            d.child(
                div()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(card.metadata.clone()),
            )
        })
        .when_some(card.usage.as_ref(), |d, usage| {
            d.child(usage.label(SharedString::from(format!("ticket-usage-{}", card.id)), cx))
        })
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
        });
    // One row: the workflow actions, the first of them primary, then delete
    // as an icon at the trailing edge.
    let mut actions = h_flex().gap_1().flex_wrap().items_center();
    let mut delete = None;
    let mut primary = true;
    for (index, (action, disabled)) in card.actions.iter().enumerate() {
        let id = card.id.clone();
        let action = action.clone();
        let mut button =
            crate::design::button(SharedString::from(format!("ticket-action-{id}-{index}")))
                .small()
                .disabled(*disabled);
        let is_delete = matches!(action, CardAction::Delete | CardAction::RetryDeletion);
        if is_delete {
            button = button
                .ghost()
                .icon(Icon::new(gpui_kit::assets::IconName::Trash).text_color(theme.danger))
                .accessibility_label(action.label())
                .tooltip(match (&card.delete_blocked, &action) {
                    (Some(reason), _) => reason.clone(),
                    (None, CardAction::RetryDeletion) => "Retry deleting the ticket".into(),
                    (None, _) => "Delete ticket and session".into(),
                });
        } else {
            button = if std::mem::take(&mut primary) {
                button.primary()
            } else {
                button.secondary()
            }
            .label(action.label());
        }
        if let CardAction::Move(stage) = action {
            button = button.tooltip(card.blocked_to(stage).unwrap_or_else(|| {
                if card.stage.next() == Some(stage) {
                    "Move ticket to the next stage".into()
                } else {
                    "Skip code review and merge".into()
                }
            }));
        }
        if let CardAction::RetryReview = action {
            button = button.tooltip(
                card.review_blocked
                    .clone()
                    .unwrap_or_else(|| "Review the ticket's changes again".into()),
            );
        }
        if let CardAction::OpenReview = action {
            button = button.tooltip("Open the reviewer's conversation");
        }
        match action {
            CardAction::RetrySetup => {
                button = button.tooltip("Copy the files and run the worktree setup again")
            }
            CardAction::ContinueWithoutSetup => {
                button = button.tooltip("Start the agent without a finished worktree setup")
            }
            CardAction::StopSetup => button = button.tooltip("Stop the worktree setup script"),
            CardAction::RemoveWithoutTeardown => {
                button = button.tooltip("Remove the worktree without running its teardown")
            }
            _ => {}
        }
        if let CardAction::RetryMerge = action {
            button = button.tooltip(
                card.retry_blocked
                    .clone()
                    .unwrap_or_else(|| "Retry the merge".into()),
            );
        }
        if let Some(workspace) = workspace.clone() {
            button = button.on_click(move |_, window, cx| {
                cx.stop_propagation();
                workspace
                    .update(cx, |workspace, cx| {
                        // Stage moves stay on the board; other actions open the chat.
                        if matches!(
                            action,
                            CardAction::Move(_)
                                | CardAction::Prepare
                                | CardAction::RetryReview
                                | CardAction::RetrySetup
                                | CardAction::StopSetup
                                | CardAction::RemoveWithoutTeardown
                        ) {
                            workspace.workflow.background_tickets.insert(id.clone());
                        } else {
                            workspace.workflow.background_tickets.remove(&id);
                        }
                        match action {
                            CardAction::Delete | CardAction::RetryDeletion => {
                                workspace.delete_ticket(&id, window, cx)
                            }
                            CardAction::Move(stage) => {
                                workspace.transition_ticket(&id, stage, window, cx)
                            }
                            CardAction::Prepare => {
                                workspace.run_ticket_operation(&id, false, window, cx)
                            }
                            CardAction::RetryMerge => workspace.start_merge_chat(&id, window, cx),
                            CardAction::ResumePlanning | CardAction::ResumeImplementation => {
                                workspace.resume_ticket(&id, window, cx)
                            }
                            CardAction::OpenReview => workspace.open_ticket_review(&id, window, cx),
                            CardAction::RetryReview => workspace.start_review(&id, window, cx),
                            CardAction::RetrySetup => {
                                workspace.start_worktree_setup(&id, window, cx)
                            }
                            CardAction::ContinueWithoutSetup => {
                                workspace.continue_without_setup(&id, window, cx)
                            }
                            CardAction::StopSetup => workspace.stop_worktree_setup(&id, cx),
                            CardAction::RemoveWithoutTeardown => {
                                workspace.remove_without_teardown(&id, window, cx)
                            }
                        }
                    })
                    .ok();
            });
        }
        // Stop the parent card from arming a drag, including disabled buttons.
        let button = div()
            .on_mouse_down(MouseButton::Left, |_, _, cx| {
                cx.stop_propagation();
            })
            .child(button);
        if is_delete {
            delete = Some(button);
        } else {
            actions = actions.child(button);
        }
    }
    let pull_request = card.pull_request.clone().map(|(number, url)| {
        div()
            .on_mouse_down(MouseButton::Left, |_, _, cx| {
                cx.stop_propagation();
            })
            .child(
                crate::design::button(SharedString::from(format!("ticket-pr-{}", card.id)))
                    .small()
                    .ghost()
                    .icon(Lucide::GitPullRequest)
                    .label(format!("#{number}"))
                    .accessibility_label(format!("Open pull request #{number}"))
                    .tooltip("Open the pull request on GitHub")
                    .on_click(move |_, _, cx| {
                        cx.stop_propagation();
                        crate::launch::open_url(&url);
                    }),
            )
    });
    surface = surface.child(
        actions
            .child(div().flex_1())
            .children(pull_request)
            .children(delete),
    );
    surface
}

/// The card's agent picker, or in other stages and the drag preview, its
/// button alone.
fn agent_row(
    card_id: &str,
    agent: &CardAgent,
    workspace: Option<WeakEntity<Workspace>>,
    cx: &App,
) -> impl IntoElement {
    let id = SharedString::from(format!("ticket-agent-{card_id}"));
    let live = workspace
        .filter(|_| agent.editable)
        .and_then(|weak| Some((weak.upgrade()?, weak)));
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
        None => agent_picker::button(id, agent.label.clone(), agent.icon.clone())
            .ghost()
            .dropdown_caret(agent.editable)
            .disabled(!agent.editable)
            .when(!agent.editable, |b| {
                b.tooltip("Change the agent while the ticket is in To Do")
            })
            .into_any_element(),
    };
    // Keep the picker from arming a drag; the rest of the row still can.
    h_flex().child(
        div()
            .on_mouse_down(MouseButton::Left, |_, _, cx| {
                cx.stop_propagation();
            })
            .child(picker),
    )
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct DropTarget {
    stage: Stage,
    before: Option<String>,
    blocked: Option<String>,
}

pub(crate) struct Board {
    model: BoardModel,
    workspace: WeakEntity<Workspace>,
    lists: [ListState; 6],
    focus: HashMap<String, FocusHandle>,
    column_bounds: [Rc<Cell<Bounds<Pixels>>>; 6],
    list_bounds: [Rc<Cell<Bounds<Pixels>>>; 6],
    scroll: ScrollHandle,
    target: Option<DropTarget>,
    drag: Option<DragTicket>,
    scrolling: bool,
    drag_generation: u64,
    /// The repository's remotes and their branches, for the settings'
    /// pickers; loaded each time the popover opens.
    remote_branches: Rc<RefCell<Option<RemoteBranches>>>,
    _theme: Subscription,
}

impl Board {
    pub(super) fn new(
        model: BoardModel,
        workspace: WeakEntity<Workspace>,
        cx: &mut Context<Self>,
    ) -> Self {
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
            _theme: cx.observe_global::<Theme>(|_, cx| cx.notify()),
        };
        for column in &mut board.model.columns {
            column.clear();
        }
        board.set_model(model, cx);
        board
    }

    pub(super) fn set_model(&mut self, model: BoardModel, cx: &mut Context<Self>) {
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
        let edge = |p: Pixels, min: Pixels, max: Pixels| {
            if p < min + px(32.) {
                -px(10.)
            } else if p > max - px(32.) {
                px(10.)
            } else {
                px(0.)
            }
        };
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
    pub(super) fn test_scroll_position(&self) -> (Point<Pixels>, [(usize, Pixels); 6]) {
        (
            self.scroll.offset(),
            std::array::from_fn(|index| {
                let top = self.lists[index].logical_scroll_top();
                (top.item_ix, top.offset_in_item)
            }),
        )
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
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let focus = self.focus[&card.id].clone();
        let bounds = Rc::new(Cell::new(Bounds::default()));
        let bounds_capture = bounds.clone();
        let workspace = self.workspace.clone();
        let id = card.id.clone();
        let mut surface = card_surface(
            &card,
            focus.is_focused(window),
            Some(self.workspace.clone()),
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
        if !card.working && !card.remote && self.model.error.is_none() {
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
        div()
            .relative()
            .pb_2()
            .child(surface.context_menu(self.card_menu(&card)))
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

    /// A card's context menu: Flag or Unflag, then its delete action.
    fn card_menu(
        &self,
        card: &CardPresentation,
    ) -> impl Fn(PopupMenu, &mut Window, &mut Context<PopupMenu>) -> PopupMenu + 'static {
        let workspace = self.workspace.clone();
        let (id, flagged) = (card.id.clone(), card.flagged);
        let delete = card.actions.iter().find_map(|(action, disabled)| {
            matches!(action, CardAction::Delete | CardAction::RetryDeletion)
                .then(|| (action.clone(), *disabled))
        });
        move |menu, _, _| {
            let (flag_workspace, flag_id) = (workspace.clone(), id.clone());
            let menu = menu.item(crate::workspace::flags::flag_menu_item(
                flagged,
                move |_, window, cx| {
                    flag_workspace
                        .update(cx, |workspace, cx| {
                            workspace.set_ticket_flagged(&flag_id, !flagged, window, cx)
                        })
                        .ok();
                },
            ));
            let Some((action, disabled)) = delete.clone() else {
                return menu;
            };
            let (workspace, id) = (workspace.clone(), id.clone());
            menu.separator().item(
                PopupMenuItem::new(match action {
                    CardAction::RetryDeletion => "Retry deletion…",
                    _ => "Delete ticket and session…",
                })
                .icon(Icon::new(gpui_kit::assets::IconName::Trash))
                .disabled(disabled)
                .on_click(move |_, window, cx| {
                    workspace
                        .update(cx, |workspace, cx| {
                            workspace.workflow.background_tickets.remove(&id);
                            workspace.delete_ticket(&id, window, cx)
                        })
                        .ok();
                }),
            )
        }
    }
}

impl Board {
    /// The merge target button and its popover: the remote, the branch
    /// tickets merge into and whether through pull requests, each saved as
    /// it's picked.
    fn render_settings(&mut self, cx: &mut Context<Self>) -> Popover {
        let model = &self.model;
        let save = {
            let workspace = self.workspace.clone();
            let project = model.project.clone();
            Rc::new(
                move |remote: &str,
                      target: &str,
                      pull_requests: bool,
                      window: &mut Window,
                      cx: &mut App| {
                    workspace
                        .update(cx, |w, cx| {
                            w.save_repository_settings(
                                &project,
                                remote,
                                target,
                                pull_requests,
                                window,
                                cx,
                            )
                        })
                        .ok();
                },
            )
        };
        let (remote, target, pull_requests) = (
            model.remote.clone(),
            model.target_branch.clone(),
            model.pull_requests,
        );
        let blocked = model.settings_blocked.clone();
        let default_label = match &target {
            Some(_) => "Remote default".to_string(),
            None => format!("{} (default)", model.branch),
        };
        let branches = self.remote_branches.clone();
        let (path, board) = (model.path.clone(), cx.weak_entity());
        Popover::new("board-settings")
            .anchor(Anchor::TopRight)
            .w(crate::design::layout_px(320.))
            .on_open_change({
                let branches = branches.clone();
                move |open, _, cx| {
                    if !*open {
                        return;
                    }
                    let (branches, path, board) = (branches.clone(), path.clone(), board.clone());
                    cx.spawn(async move |cx| {
                        let found = cx
                            .background_executor()
                            .spawn(async move { crate::git::remote_branches(&path) })
                            .await;
                        match found {
                            Ok(found) => *branches.borrow_mut() = Some(found),
                            Err(error) => tracing::warn!("listing remote branches: {error:#}"),
                        }
                        board.update(cx, |_, cx| cx.notify()).ok();
                    })
                    .detach();
                }
            })
            .trigger(
                crate::design::button("board-settings")
                    .ghost()
                    .small()
                    .icon(Lucide::GitBranch)
                    .label(model.branch.clone())
                    .accessibility_label(format!(
                        "Repository settings, merge target {}",
                        model.branch
                    ))
                    .tooltip("Repository settings"),
            )
            .content(move |_, _, cx| {
                let theme = cx.theme().clone();
                let locked = blocked.is_some();
                let found = branches.borrow().clone();
                let row = |label: &'static str, control: AnyElement| {
                    h_flex()
                        .gap_3()
                        .child(
                            div()
                                .w(px(96.))
                                .flex_shrink_0()
                                .text_sm()
                                .text_color(theme.muted_foreground)
                                .child(label),
                        )
                        .child(div().flex_1().min_w_0().child(control))
                };
                let picker = |id: &'static str, icon: Lucide, label: String| {
                    crate::design::compact_button(id)
                        .icon(Icon::new(icon))
                        .label(label)
                        .xsmall()
                        .outline()
                        .w_full()
                        .dropdown_caret(true)
                        .disabled(locked)
                };
                let remotes = picker("settings-remote", Lucide::Cloud, remote.clone())
                    .dropdown_menu({
                        let (found, save, remote) = (found.clone(), save.clone(), remote.clone());
                        move |mut menu, _, _| {
                            let Some(found) = &found else {
                                return menu.item(PopupMenuItem::new("Loading…").disabled(true));
                            };
                            for name in found.keys() {
                                let (save, name) = (save.clone(), name.clone());
                                // Another remote merges into its own default.
                                menu = menu.item(
                                    PopupMenuItem::new(name.clone())
                                        .checked(name == remote)
                                        .on_click(move |_, window, cx| {
                                            save(&name, "", pull_requests, window, cx)
                                        }),
                                );
                            }
                            menu
                        }
                    })
                    .into_any_element();
                let targets = picker(
                    "settings-target",
                    Lucide::GitBranch,
                    target.clone().unwrap_or_else(|| default_label.clone()),
                )
                .dropdown_menu({
                    let (save, remote, target) = (save.clone(), remote.clone(), target.clone());
                    move |menu, _, _| {
                        let default = {
                            let (save, remote) = (save.clone(), remote.clone());
                            PopupMenuItem::new("Remote default")
                                .checked(target.is_none())
                                .on_click(move |_, window, cx| {
                                    save(&remote, "", pull_requests, window, cx)
                                })
                        };
                        let mut menu = menu.item(default).separator();
                        let Some(branches) = found.as_ref().and_then(|f| f.get(&remote)) else {
                            return menu.item(PopupMenuItem::new("Loading…").disabled(true));
                        };
                        for branch in branches {
                            let (save, remote, branch) =
                                (save.clone(), remote.clone(), branch.clone());
                            menu = menu.item(
                                PopupMenuItem::new(branch.clone())
                                    .checked(target.as_deref() == Some(branch.as_str()))
                                    .on_click(move |_, window, cx| {
                                        save(&remote, &branch, pull_requests, window, cx)
                                    }),
                            );
                        }
                        menu
                    }
                })
                .into_any_element();
                let switch = h_flex()
                    .gap_2()
                    .child(
                        crate::design::switch("merge-pull-requests")
                            .checked(pull_requests)
                            .xsmall()
                            .disabled(locked)
                            .on_click({
                                let (save, remote, target) =
                                    (save.clone(), remote.clone(), target.clone());
                                move |checked: &bool, window, cx| {
                                    save(
                                        &remote,
                                        target.as_deref().unwrap_or_default(),
                                        *checked,
                                        window,
                                        cx,
                                    )
                                }
                            }),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child("Squash-merged once checks pass"),
                    )
                    .into_any_element();
                v_flex()
                    .gap_3()
                    .child(row("Remote", remotes))
                    .child(row("Merges into", targets))
                    .child(row("Pull requests", switch))
                    .when_some(blocked.clone(), |d, blocked| {
                        d.child(
                            div()
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .child(blocked),
                        )
                    })
            })
    }

    /// The sync button, whose dot, centered in the icon's circle, tells the
    /// GitHub issue sync's health, and its popover to turn the sync on or off.
    fn render_sync(&mut self, cx: &mut Context<Self>) -> Popover {
        let theme = cx.theme();
        let sync = self.model.sync.clone();
        let dot = sync.on.then(|| {
            let dot = div()
                .id("board-sync-dot")
                .size(px(6.))
                .rounded_full()
                .bg(if sync.failed {
                    theme.danger
                } else {
                    theme.success
                });
            #[cfg(test)]
            let dot = dot.test_support();
            div()
                .absolute()
                .inset_0()
                .flex()
                .items_center()
                .justify_center()
                .child(dot)
        });
        let workspace = self.workspace.clone();
        let project = self.model.project.clone();
        Popover::new("board-sync")
            .anchor(Anchor::TopRight)
            .w(crate::design::layout_px(320.))
            .trigger(
                crate::design::compact_button("board-sync")
                    .small()
                    .ghost()
                    .relative()
                    .icon(if sync.on {
                        Lucide::RefreshCw
                    } else {
                        Lucide::RefreshCwOff
                    })
                    .children(dot)
                    .accessibility_label(sync.status.clone())
                    .tooltip(sync.status.clone()),
            )
            .content(move |_, _, cx| {
                let theme = cx.theme();
                let row = |label: &'static str| {
                    h_flex().gap_3().child(
                        div()
                            .w(px(96.))
                            .flex_shrink_0()
                            .text_sm()
                            .text_color(theme.muted_foreground)
                            .child(label),
                    )
                };
                let health = if !sync.on {
                    theme.muted_foreground
                } else if sync.failed {
                    theme.danger
                } else {
                    theme.success
                };
                v_flex()
                    .gap_3()
                    .child(
                        row("GitHub issues").child(
                            crate::design::switch("sync-issues")
                                .checked(sync.on)
                                .xsmall()
                                .on_click({
                                    let (workspace, project) = (workspace.clone(), project.clone());
                                    move |checked: &bool, _, cx| {
                                        workspace
                                            .update(cx, |w, cx| {
                                                w.set_issue_sync(&project, *checked, cx)
                                            })
                                            .ok();
                                    }
                                }),
                        ),
                    )
                    .child(
                        row("Status")
                            .child(
                                h_flex()
                                    .flex_1()
                                    .min_w_0()
                                    .gap_1p5()
                                    .text_xs()
                                    .text_color(if sync.failed {
                                        theme.danger
                                    } else {
                                        theme.muted_foreground
                                    })
                                    .child(
                                        div()
                                            .flex_shrink_0()
                                            .size(px(7.))
                                            .rounded_full()
                                            .bg(health),
                                    )
                                    .child(div().min_w_0().child(sync.status.clone())),
                            )
                            .child(
                                crate::design::compact_button("sync-now")
                                    .icon(Icon::new(Lucide::RotateCw))
                                    .xsmall()
                                    .ghost()
                                    .tooltip("Sync now")
                                    .disabled(!sync.on || sync.running)
                                    .on_click({
                                        let (workspace, project) =
                                            (workspace.clone(), project.clone());
                                        move |_, _, cx| {
                                            workspace
                                                .update(cx, |w, cx| {
                                                    w.request_issue_sync(&project, cx)
                                                })
                                                .ok();
                                        }
                                    }),
                            ),
                    )
                    .child(div().text_xs().text_color(theme.muted_foreground).child(
                        "Shares the board with your other computers through issues labelled \
                         “girard”. A ticket runs on the computer that starts it.",
                    ))
            })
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
        let theme = cx.theme().clone();
        let header = h_flex()
            .min_h(px(crate::design::HEADER_HEIGHT))
            .px_4()
            .py_2()
            .gap_2()
            .flex_wrap()
            .border_b_1()
            .border_color(theme.border)
            .child(
                div()
                    .flex_1()
                    .min_w(px(120.))
                    .font_semibold()
                    .truncate()
                    .child(format!("{} · Kanban", self.model.name)),
            )
            .child(self.render_settings(cx))
            .child({
                let (workspace, project) = (self.workspace.clone(), self.model.project.clone());
                crate::design::compact_button("board-worktree-setup")
                    .small()
                    .ghost()
                    .icon(Lucide::Wrench)
                    .accessibility_label("Worktree setup")
                    .tooltip("Worktree setup")
                    .on_click(move |_, window, cx| {
                        workspace
                            .update(cx, |w, cx| w.open_worktree_setup(&project, window, cx))
                            .ok();
                    })
            })
            .child(self.render_sync(cx))
            .child({
                let workspace = self.workspace.clone();
                canvas_toggle_button(self.model.canvas_open).on_click(move |_, _, cx| {
                    workspace.update(cx, |w, cx| w.toggle_canvas(cx)).ok();
                })
            });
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
            let mut column = v_flex()
                .id(SharedString::from(format!("column-{}", stage.label())))
                .relative()
                .w(px(design::BOARD_COLUMN))
                .min_w(px(design::BOARD_COLUMN))
                .h_full()
                .flex_shrink_0()
                .gap_3()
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
                        .child(div().text_sm().font_semibold().child(stage.label()))
                        .child(
                            div()
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .child(count.to_string()),
                        ),
                );
            if stage == Stage::Todo {
                let workspace = self.workspace.clone();
                let project = self.model.project.clone();
                column = column.child(
                    h_flex().flex_shrink_0().child(
                        crate::design::button("add-ticket")
                            .primary()
                            .small()
                            .icon(IconName::Plus)
                            .label("New")
                            .child(
                                gpui_kit::component::kbd::Kbd::new(
                                    Keystroke::parse(crate::NEW_TICKET_KEY).unwrap(),
                                )
                                .outline(),
                            )
                            .tooltip("New ticket")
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
                .vertical_scrollbar(&self.lists[index])
                .child(
                    canvas(move |bounds, _, _| list_bounds.set(bounds), |_, _, _, _| {})
                        .absolute()
                        .size_full(),
                )
                .when(count == 0, |d| {
                    d.child(
                        div()
                            .p_3()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(if stage == Stage::Todo {
                                "Add a ticket to prepare work"
                            } else {
                                "No tickets"
                            }),
                    )
                })
                .when(count > 0, |d| {
                    d.child(
                        list(self.lists[index].clone(), move |ix, window, cx| {
                            board
                                .update(cx, |board, cx| {
                                    board.render_card(
                                        board.model.columns[index][ix].clone(),
                                        window,
                                        cx,
                                    )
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
                });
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
            // A notice: tinted with the status color, as in the transcript.
            .when_some(self.model.error.clone(), |d, error| d.child(div().mx_4().mt_3().px_3().py_2()
                .rounded(theme.radius).border_1().border_color(theme.danger.opacity(0.5)).bg(theme.danger.opacity(0.08))
                .text_sm().text_color(theme.foreground)
                .child(format!("{error}. Project sessions are locked to preserve existing data. Repair the metadata and restart Girard."))))
            // A flex row, so the columns keep their content width. Vertical wheel
            // stays with the column lists instead of sliding the board sideways.
            .child(div().id("kanban-scroll").relative().flex().flex_1().min_h_0().overflow_x_scroll().restrict_scroll_to_axis()
                .track_scroll(&self.scroll).horizontal_scrollbar(&self.scroll)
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
                        this.workspace.update(cx, |workspace, cx| {
                            workspace.drop_ticket(drag, target.stage, target.before, window, cx);
                        }).ok();
                    }
                }))
                .child(columns)
                .when_some(self.target.as_ref().and_then(|t| t.blocked.clone()), |d, reason| {
                    d.cursor(CursorStyle::OperationNotAllowed).child(h_flex().absolute().bottom_3().left_4().gap_2().px_3().py_2()
                        .rounded(theme.radius_lg).border_1().border_color(theme.border).bg(theme.popover).shadow_md()
                        .text_xs().text_color(theme.popover_foreground)
                        .child(Icon::new(IconName::CircleAlert).xsmall().text_color(theme.muted_foreground))
                        .child(reason))
                }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn card(id: &str, stage: Stage) -> Arc<CardPresentation> {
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
        })
    }

    fn model(stage: Stage) -> (BoardModel, DragTicket) {
        let card = card("ticket", stage);
        let mut model = BoardModel {
            project: "project".into(),
            name: "Test".into(),
            path: "/repo".into(),
            remote: "origin".into(),
            target_branch: None,
            pull_requests: false,
            branch: "main".into(),
            settings_blocked: None,
            error: None,
            sync: Default::default(),
            columns: Default::default(),
            canvas_open: false,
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
        Arc::make_mut(&mut model.columns[1][0]).working = true;
        assert!(model.drop_blocked(&drag, Stage::Planning).is_some());
        Arc::make_mut(&mut model.columns[1][0]).working = false;
        model.error = Some("Locked".into());
        assert!(model.drop_blocked(&drag, Stage::Planning).is_some());
        model.error = None;
        drag.project = "another-project".into();
        assert!(model.drop_blocked(&drag, Stage::Planning).is_some());
        drag.project = model.project.clone();
        Arc::make_mut(&mut model.columns[1][0]).stage = Stage::InProgress;
        assert!(model.drop_blocked(&drag, Stage::InProgress).is_some());
        model.columns[1].clear();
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
    mod scrolling {
        use super::super::Board;
        use super::{card, model};
        use crate::kanban::Stage;
        use gpui_kit::test::TestWindowExt as _;
        use gpui_kit::{AppContext as _, ScrollDelta, WeakEntity, point, px, size};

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
                let view = cx.new(|cx| Board::new(model, WeakEntity::new_invalid(), cx));
                board = Some(view.clone());
                gpui_kit::base::Root::new(view, window, cx)
            });
            let board = board.unwrap();
            cx.simulate_resize(size(px(700.), px(500.)));
            cx.update(|window, cx| window.render_frame(cx));
            cx.update(|window, cx| {
                assert!(board.read(cx).scroll.max_offset().x > px(0.));
                assert!(board.read(cx).lists[0].max_offset_for_scrollbar().y > px(0.));
                // A vertical wheel scrolls only the column under the pointer.
                let before = board.read(cx).test_scroll_position();
                window.scroll(
                    "column-To Do",
                    ScrollDelta::Pixels(point(px(0.), px(-200.))),
                    cx,
                );
                window.render_frame(cx);
                let after = board.read(cx).test_scroll_position();
                assert!(after.1[0] > before.1[0], "{before:?} -> {after:?}");
                assert_eq!(after.0.x, px(0.));
                // A horizontal wheel scrolls the board.
                window.scroll(
                    "column-Planning",
                    ScrollDelta::Pixels(point(px(-200.), px(0.))),
                    cx,
                );
                window.render_frame(cx);
                assert!(board.read(cx).test_scroll_position().0.x < px(0.));
            });
            cx.simulate_resize(size(px(1900.), px(500.)));
            cx.update(|window, cx| {
                window.render_frame(cx);
                assert_eq!(board.read(cx).scroll.max_offset().x, px(0.));
            });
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
                    let view = cx.new(|cx| Board::new(model, WeakEntity::new_invalid(), cx));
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

            // The sync popover, in the same rows.
            let (mut synced, _) = self::model(Stage::Todo);
            synced.sync.on = true;
            synced.sync.status = "Synced 2 min ago".into();
            let handle = cx
                .open_window(size(px(900.), px(420.)), |window, cx| {
                    let view = cx.new(|cx| Board::new(synced, WeakEntity::new_invalid(), cx));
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
        use super::model;
        use crate::kanban::Stage;
        use gpui_kit::test::TestWindowExt as _;
        use gpui_kit::{AppContext as _, WeakEntity, px, size};

        /// The status dot sits in the middle of the sync icon's circle.
        #[gpui_kit::test]
        fn sync_dot_is_centered_in_its_button(cx: &mut gpui_kit::TestAppContext) {
            cx.update(|cx| {
                gpui_kit::init(cx);
                crate::design::init(cx);
            });
            let (mut model, _) = model(Stage::Todo);
            model.sync.on = true;
            let (_, cx) = cx.add_window_view(|window, cx| {
                let view = cx.new(|cx| Board::new(model, WeakEntity::new_invalid(), cx));
                gpui_kit::base::Root::new(view, window, cx)
            });
            cx.simulate_resize(size(px(1200.), px(500.)));
            cx.update(|window, cx| {
                window.render_frame(cx);
                let button = window.find("board-sync").bounds().center();
                let dot = window.find("board-sync-dot").bounds();
                assert_eq!(dot.size, size(px(6.), px(6.)));
                let dot = dot.center();
                assert!(
                    (button.x - dot.x).abs() <= px(0.5) && (button.y - dot.y).abs() <= px(0.5),
                    "dot {dot:?} vs button {button:?}"
                );
            });
        }
    }
}
