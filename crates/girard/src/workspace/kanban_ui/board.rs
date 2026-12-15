//! Retained, virtualized board presentation. Workflow mutations live in Workspace.
use super::ticket_drag::{self, Dragging, Spot, TicketDrag};
use super::*;
use crate::agent_picker::{self, AgentPicker, ButtonIcon, CustomPick};
use crate::design::px;
use crate::workspace::project_settings::RepoBranches;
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

mod card;
mod git_line;
mod model;
mod spinners;
mod toolbar;

use card::*;
pub(super) use card::{card_menu, move_tooltip};
use git_line::*;
pub(super) use model::Edges;
pub(super) use model::*;
pub(super) use spinners::{BoardSpinners, SpinnerSlots};
#[cfg(test)]
use toolbar::*;
pub(super) use toolbar::{Steps, current_step};

impl TicketDrag for Board {
    type Target = DropTarget;

    fn dragging(&self) -> &Dragging<DropTarget> {
        &self.drag
    }

    fn dragging_mut(&mut self) -> &mut Dragging<DropTarget> {
        &mut self.drag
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

    fn scroll_velocity(&self, position: Point<Pixels>) -> Point<Pixels> {
        let bounds = self.scroll.bounds();
        if !bounds.contains(&position) {
            return point(px(0.), px(0.));
        }
        let edge = ticket_drag::edge_velocity;
        let x = edge(position.x, bounds.left(), bounds.right());
        let y = self
            .drag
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

    fn scroll_by(&mut self, velocity: Point<Pixels>) {
        if velocity.x != px(0.) {
            self.scroll
                .set_offset(self.scroll.offset() - point(velocity.x, px(0.)));
        }
        if let Some(target) = &self.drag.target {
            self.lists[target.stage.index()].scroll_by(velocity.y);
        }
    }

    fn drop_at(
        &mut self,
        drag: &DragTicket,
        target: DropTarget,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let shown = &self.model.columns[target.stage.index()];
        let before = target
            .before
            .or_else(|| self.filter.landing(target.stage, shown, &drag.card.id));
        self.workspace
            .update(cx, |workspace, cx| {
                workspace.drop_ticket(drag, target.stage, before, window, cx);
            })
            .ok();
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
    drag: Dragging<DropTarget>,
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
            drag: Dragging::default(),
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
}

impl Render for Board {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        crate::perf::count(crate::perf::Counter::BoardRender);
        let _span = crate::perf::span("render_board");
        self.retarget(window, cx);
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
                .drag
                .target
                .as_ref()
                .is_some_and(|target| target.stage == stage && target.blocked.is_none());
            let append = self.drag.target.as_ref().is_some_and(|target| {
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
        v_flex().id("kanban-board").size_full().min_w_0()
            .capture_key_down(ticket_drag::escape_cancels(cx))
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
                .map(|d| ticket_drag::drop_zone(d, cx))
                // A flex row, so the columns keep their content width. Vertical wheel
                // stays with the column lists instead of sliding the board sideways.
                .child(div().id("kanban-scroll").size_full().flex().overflow_x_scroll().restrict_scroll_to_axis()
                    .track_scroll(&self.scroll).child(columns))
                .child(div().debug_selector(|| "board-scrollbar".into()).absolute().inset_0()
                    .horizontal_scrollbar(&self.scroll))
                .when_some(self.drag.blocked(), |d, reason| {
                    d.cursor(CursorStyle::OperationNotAllowed).child(ticket_drag::blocked_toast(reason, &theme))
                }))
    }
}

#[cfg(test)]
pub(super) use tests::card as test_card;

#[cfg(test)]
mod tests;
