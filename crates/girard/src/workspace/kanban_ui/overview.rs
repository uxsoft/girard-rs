//! All Boards: every project's board in one, a lane per project and a column
//! per stage. Its cards are the boards' own, drawn as one-line chips.
use super::board::{self, Edges, SpinnerSlots};
use super::*;
use crate::design::px;
use crate::workspace::canvas_panel::canvas_toggle_button;
use std::{
    cell::{Cell, RefCell},
    collections::HashSet,
    rc::Rc,
    time::Instant,
};

type Columns = [Vec<Arc<CardPresentation>>; Stage::ALL.len()];

/// What a lane's gutter counts.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct LaneStats {
    pub counts: [usize; Stage::ALL.len()],
    /// Tickets not yet Done.
    pub open: usize,
    pub done: usize,
    /// Tickets waiting for an answer, ready for a step or failed.
    pub needs_you: usize,
}

impl LaneStats {
    pub(super) fn of(columns: &Columns) -> Self {
        let counts = std::array::from_fn(|index| columns[index].len());
        let done = counts[Stage::Done.index()];
        Self {
            counts,
            open: counts.iter().sum::<usize>() - done,
            done,
            needs_you: columns
                .iter()
                .flatten()
                .filter(|card| needs_you(card.activity.activity))
                .count(),
        }
    }
}

/// Whether a ticket in this state waits for the user.
pub(super) fn needs_you(activity: TicketActivity) -> bool {
    matches!(
        activity,
        TicketActivity::Waiting | TicketActivity::Ready | TicketActivity::Error
    )
}

/// A project's lane: its board, whether it is folded, and what it counts.
#[derive(Clone, PartialEq, Eq)]
pub(super) struct Lane {
    pub board: BoardModel,
    pub collapsed: bool,
    pub stats: LaneStats,
}

#[derive(Clone, Default, PartialEq, Eq)]
pub(super) struct OverviewModel {
    pub lanes: Vec<Lane>,
    /// Each stage's tickets across the projects.
    pub totals: [usize; Stage::ALL.len()],
    pub error: Option<String>,
    pub canvas_open: bool,
}

/// The chips in `after` that moved to a new stage since `before`. Tickets
/// new to their lane, and lanes new to `after`, the first model's among
/// them, are just there.
fn arrivals<'a>(before: &OverviewModel, after: &'a OverviewModel) -> Vec<&'a str> {
    after
        .lanes
        .iter()
        .filter_map(|lane| {
            let previous = before
                .lanes
                .iter()
                .find(|previous| previous.board.project == lane.board.project)?;
            Some(board::arrivals(
                &previous.board.columns,
                &lane.board.columns,
                false,
            ))
        })
        .flatten()
        .collect()
}

/// The chips a cell shows, and how many it hides behind "+N more": the first
/// few, or all of them once the cell is expanded.
pub(super) fn visible(
    cards: &[Arc<CardPresentation>],
    expanded: bool,
) -> (&[Arc<CardPresentation>], usize) {
    let shown = if expanded {
        cards.len()
    } else {
        cards.len().min(design::OVERVIEW_CHIPS)
    };
    (&cards[..shown], cards.len() - shown)
}

/// Where a drop on `lane`'s `stage` cell, in front of `before`, would put the
/// dragged ticket. `None` where it already is; else why it can't go there,
/// if it can't.
pub(super) fn drop_target(
    lane: &BoardModel,
    drag: &DragTicket,
    stage: Stage,
    before: Option<&str>,
) -> Option<Option<String>> {
    if lane.project == drag.project && stage == drag.card.stage {
        let column = &lane.columns[stage.index()];
        let next = column
            .iter()
            .position(|card| card.id == drag.card.id)
            .map(|ix| column.get(ix + 1).map(|card| card.id.as_str()));
        if next == Some(before) {
            return None;
        }
    }
    Some(lane.drop_blocked(drag, stage))
}

/// The ticket a drop in front of the pointer lands before: the first chip
/// whose middle is below it, else the first hidden one (so the ticket lands
/// after what shows), else none, the column's end.
pub(super) fn before_at(
    shown: &[(String, Bounds<Pixels>)],
    hidden: Option<&str>,
    dragged: &str,
    y: Pixels,
) -> Option<String> {
    shown
        .iter()
        .filter(|(id, _)| id != dragged)
        .find(|(_, bounds)| y < bounds.center().y)
        .map(|(id, _)| id.clone())
        .or_else(|| hidden.map(str::to_owned))
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct OverviewTarget {
    /// The lane's project.
    project: String,
    stage: Stage,
    before: Option<String>,
    blocked: Option<String>,
}

/// The stage bar's segment colour for `stage`: greys, then the progress
/// colour, then greens. The accent stays for what needs you, as on the board
/// and in the sidebar; `design::progress` turns green when the accent is blue,
/// so the two never match.
fn stage_tone(stage: Stage, cx: &App) -> Hsla {
    let theme = cx.theme();
    let progress = design::progress(cx).text;
    match stage {
        Stage::Backlog => theme.border,
        Stage::Todo => theme.muted_foreground.opacity(0.5),
        Stage::Planning => progress.opacity(0.45),
        Stage::InProgress => progress,
        Stage::CodeReview => progress.opacity(0.7),
        Stage::Merge => theme.success.opacity(0.55),
        Stage::Done => theme.success,
    }
}

/// A chip's activity mark, in a 12px box.
fn chip_mark(card: &CardPresentation, spinners: Option<&SpinnerSlots>, cx: &App) -> Div {
    let theme = cx.theme();
    let ring = |color: Hsla| {
        div()
            .size(px(8.))
            .rounded_full()
            .border_1()
            .border_color(color)
    };
    let mark = match card.activity.activity {
        TicketActivity::Idle => ring(theme.muted_foreground.opacity(0.6)).into_any_element(),
        TicketActivity::Waiting => ring(design::brand(cx).accent).into_any_element(),
        TicketActivity::Working => {
            let color = design::progress(cx).text;
            match spinners {
                Some(spinners) => spinners.slot(color).into_any_element(),
                None => design::stepped_spinner(color).into_any_element(),
            }
        }
        TicketActivity::Ready | TicketActivity::Done => div()
            .size(px(7.))
            .rounded_full()
            .bg(theme.success)
            .into_any_element(),
        TicketActivity::Error => div()
            .size(px(7.))
            .rounded(px(1.5))
            .bg(theme.danger)
            .into_any_element(),
    };
    div()
        .size(px(12.))
        .flex_shrink_0()
        .flex()
        .items_center()
        .justify_center()
        .child(mark)
}

/// A ticket's chip: its mark and title, on one line. The drag preview draws
/// the same.
fn chip_surface(
    card: &CardPresentation,
    spinners: Option<&SpinnerSlots>,
    cx: &App,
) -> Stateful<Div> {
    let theme = cx.theme();
    h_flex()
        .id(SharedString::from(format!("overview-chip-{}", card.id)))
        .relative()
        .w_full()
        .min_w_0()
        .h(px(design::OVERVIEW_CHIP))
        .flex_shrink_0()
        .gap_1p5()
        .px_2()
        .rounded(px(7.))
        .border_1()
        .border_color(theme.border)
        .bg(theme.background)
        .text_xs()
        .font_medium()
        .text_color(theme.foreground)
        .when(card.remote, |d| d.opacity(0.6))
        .child(chip_mark(card, spinners, cx))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .child(card.title.clone()),
        )
}

struct ChipPreview {
    card: Arc<CardPresentation>,
    width: Pixels,
}

impl Render for ChipPreview {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        chip_surface(&self.card, None, cx).w(self.width)
    }
}

/// Where a cell and its chips were laid out, for drops.
/// A cell's chips as last laid out, by ticket, top first.
type ChipBounds = Rc<RefCell<Vec<(String, Bounds<Pixels>)>>>;

#[derive(Default)]
struct CellBounds {
    cell: Rc<Cell<Bounds<Pixels>>>,
    chips: ChipBounds,
}

pub(crate) struct AllBoards {
    model: OverviewModel,
    workspace: WeakEntity<Workspace>,
    focus: HashMap<String, FocusHandle>,
    /// Each lane's cells, by project, then stage. By project, so bounds from
    /// the last paint never pair with another lane after the lanes change.
    cells: HashMap<String, [CellBounds; Stage::ALL.len()]>,
    /// Cells showing all their chips, by project and stage.
    expanded: HashSet<(String, usize)>,
    /// When each chip that landed in a new stage arrived there, until it
    /// has settled.
    arrived: HashMap<String, Instant>,
    viewport: Rc<Cell<Bounds<Pixels>>>,
    lanes_scroll: ScrollHandle,
    grid_scroll: ScrollHandle,
    target: Option<OverviewTarget>,
    drag: Option<DragTicket>,
    scrolling: bool,
    drag_generation: u64,
    spinner_slots: SpinnerSlots,
    spinners: Entity<board::BoardSpinners>,
    _theme: Subscription,
}

impl AllBoards {
    pub(super) fn new(
        model: OverviewModel,
        workspace: WeakEntity<Workspace>,
        cx: &mut Context<Self>,
    ) -> Self {
        let spinner_slots = SpinnerSlots::default();
        let mut this = Self {
            model: OverviewModel::default(),
            workspace,
            focus: HashMap::new(),
            cells: HashMap::new(),
            expanded: HashSet::new(),
            arrived: HashMap::new(),
            viewport: Rc::default(),
            lanes_scroll: ScrollHandle::new(),
            grid_scroll: ScrollHandle::new(),
            target: None,
            drag: None,
            scrolling: false,
            drag_generation: 0,
            spinner_slots: spinner_slots.clone(),
            spinners: cx.new(|_| board::BoardSpinners::new(spinner_slots)),
            _theme: cx.observe_global::<Theme>(|_, cx| cx.notify()),
        };
        this.set_model(model, false, cx);
        this
    }

    /// The cached view, with its spinners turning over it, fading in from
    /// `opened`. The view is cached, so it fades under an overlay rather than
    /// being faded itself.
    pub(super) fn element(
        view: &Entity<Self>,
        opened: Option<Instant>,
        window: &mut Window,
        cx: &App,
    ) -> AnyElement {
        let fade = opened
            .and_then(|born| crate::motion::surface_fade(born, cx.theme().background, window, cx));
        div()
            .relative()
            .size_full()
            .child(view.clone().cached(StyleRefinement::default().size_full()))
            .child(view.read(cx).spinners.clone())
            .children(fade)
            .into_any_element()
    }

    /// Takes the lanes as they are now. With `animate`, chips that moved
    /// stage since the last model rise in; without, as when the model was
    /// left behind while All Boards was hidden, everything is just there.
    pub(super) fn set_model(
        &mut self,
        model: OverviewModel,
        animate: bool,
        cx: &mut Context<Self>,
    ) {
        if self.model == model {
            return;
        }
        let ids: HashSet<&String> = model
            .lanes
            .iter()
            .flat_map(|lane| lane.board.columns.iter().flatten())
            .map(|card| &card.id)
            .collect();
        self.focus.retain(|id, _| ids.contains(id));
        let arrived = if animate {
            arrivals(&self.model, &model)
        } else {
            Vec::new()
        };
        board::stamp_arrivals(&mut self.arrived, arrived, cx);
        for id in ids {
            self.focus
                .entry(id.clone())
                .or_insert_with(|| cx.focus_handle());
        }
        // Only what the lanes still have: a project removed and added again
        // starts folded back and without stale bounds.
        let projects: HashSet<&String> =
            model.lanes.iter().map(|lane| &lane.board.project).collect();
        self.cells.retain(|project, _| projects.contains(project));
        self.expanded
            .retain(|(project, _)| projects.contains(project));
        for project in projects {
            self.cells
                .entry(project.clone())
                .or_insert_with(|| std::array::from_fn(|_| CellBounds::default()));
        }
        self.model = model;
        cx.notify();
    }

    fn toggle_cell(&mut self, project: &str, stage: Stage, cx: &mut Context<Self>) {
        let key = (project.to_owned(), stage.index());
        if !self.expanded.remove(&key) {
            self.expanded.insert(key);
        }
        cx.notify();
    }

    /// Where the lanes show, under the stage header and inside the view:
    /// cells scrolled out of it can't take a drop.
    fn lanes_bounds(&self) -> Bounds<Pixels> {
        self.lanes_scroll.bounds().intersect(&self.viewport.get())
    }

    fn target_at(&self, drag: &DragTicket, position: Point<Pixels>) -> Option<OverviewTarget> {
        if !self.lanes_bounds().contains(&position) {
            return None;
        }
        let (board, cells, stage) = self.model.lanes.iter().find_map(|lane| {
            let cells = self.cells.get(&lane.board.project)?;
            Stage::ALL
                .into_iter()
                .find(|stage| cells[stage.index()].cell.get().contains(&position))
                .map(|stage| (&lane.board, cells, stage))
        })?;
        let column = &board.columns[stage.index()];
        let shown = cells[stage.index()].chips.borrow();
        let hidden = shown
            .last()
            .and_then(|(last, _)| column.iter().position(|card| card.id == *last))
            .and_then(|ix| column[ix + 1..].iter().find(|card| card.id != drag.card.id))
            .map(|card| card.id.as_str());
        let before = before_at(&shown, hidden, &drag.card.id, position.y);
        let blocked = drop_target(board, drag, stage, before.as_deref())?;
        Some(OverviewTarget {
            project: board.project.clone(),
            stage,
            before,
            blocked,
        })
    }

    fn update_cursor(&self, window: &mut Window, cx: &mut Context<Self>) {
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

    fn drag_moved(&mut self, drag: DragTicket, window: &mut Window, cx: &mut Context<Self>) {
        let target = self.target_at(&drag, window.mouse_position());
        self.drag = Some(drag);
        if target != self.target {
            self.target = target;
            cx.notify();
        }
        self.update_cursor(window, cx);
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
        let bounds = self.lanes_bounds();
        if !bounds.contains(&position) {
            return point(px(0.), px(0.));
        }
        point(
            board::edge_velocity(position.x, bounds.left(), bounds.right()),
            board::edge_velocity(position.y, bounds.top(), bounds.bottom()),
        )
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

    fn scroll_step(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(drag) = self.drag.clone().filter(|_| cx.has_active_drag()) else {
            self.clear_drag(cx);
            return false;
        };
        let velocity = self.scroll_velocity(window.mouse_position());
        if velocity == point(px(0.), px(0.)) {
            self.scrolling = false;
            return false;
        }
        if velocity.x != px(0.) {
            self.grid_scroll
                .set_offset(self.grid_scroll.offset() - point(velocity.x, px(0.)));
        }
        if velocity.y != px(0.) {
            self.lanes_scroll
                .set_offset(self.lanes_scroll.offset() - point(px(0.), velocity.y));
        }
        self.target = self.target_at(&drag, window.mouse_position());
        cx.notify();
        true
    }

    fn render_header(&self, cx: &mut Context<Self>) -> Div {
        let theme = cx.theme();
        let workspace = self.workspace.clone();
        let crumbs = h_flex()
            .flex_1()
            .min_w(px(120.))
            .gap_1()
            .text_sm()
            .child(
                h_flex()
                    .id("all-boards-home")
                    .flex_shrink_0()
                    .h(px(design::COMPACT_CONTROL))
                    .px_1p5()
                    .gap_1p5()
                    .rounded(theme.radius)
                    .cursor_pointer()
                    .font_medium()
                    .text_color(theme.muted_foreground)
                    .hover(|d| d.bg(theme.muted))
                    .child(Icon::new(Lucide::LayoutDashboard).size(px(design::ROW_ICON)))
                    .child("Home")
                    .on_click(move |_, _, cx| {
                        workspace.update(cx, |w, cx| w.open_home(cx)).ok();
                    }),
            )
            .child(
                Icon::new(Lucide::ChevronRight)
                    .xsmall()
                    .text_color(theme.muted_foreground),
            )
            .child(
                div()
                    .min_w_0()
                    .px_1p5()
                    .font_semibold()
                    .truncate()
                    .child("All Boards"),
            );
        design::header_bar(cx)
            .pl_2()
            .pr_2()
            .child(crumbs)
            .when(!self.model.canvas_open, |header| {
                let workspace = self.workspace.clone();
                header.child(canvas_toggle_button(false).on_click(move |_, _, cx| {
                    workspace.update(cx, |w, cx| w.toggle_canvas(cx)).ok();
                }))
            })
    }

    /// The row naming each stage over its column, with its total.
    fn render_columns_header(&self, cx: &App) -> Div {
        let theme = cx.theme();
        let mut row = h_flex()
            .h(px(design::CONTROL))
            .flex_shrink_0()
            .bg(theme.sidebar)
            .border_b_1()
            .border_color(theme.border)
            .child(
                div()
                    .w(px(design::OVERVIEW_GUTTER))
                    .flex_shrink_0()
                    .px_3()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child("Project"),
            );
        for stage in Stage::ALL {
            row = row.child(
                h_flex()
                    .flex_1()
                    .min_w(px(design::OVERVIEW_COLUMN_MIN))
                    .h_full()
                    .gap_1p5()
                    .px_2p5()
                    .border_l_1()
                    .border_color(theme.border)
                    .child(div().text_xs().font_semibold().child(stage.label()))
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(self.model.totals[stage.index()].to_string()),
                    ),
            );
        }
        row
    }

    /// `open` is how far the lane has unfolded, from 0 folded to 1.
    fn render_gutter(&self, lane: &Lane, open: f32, cx: &mut Context<Self>) -> Div {
        let theme = cx.theme().clone();
        let brand = design::brand(cx);
        let project = lane.board.project.clone();
        // Turns with the fold, a quarter turn down once open.
        let chevron = Icon::new(IconName::ChevronRight).rotate(percentage(0.25 * open));
        let toggle = {
            let (workspace, project) = (self.workspace.clone(), project.clone());
            crate::design::compact_button(SharedString::from(format!("lane-toggle-{project}")))
                .ghost()
                .small()
                .icon(chevron)
                .accessibility_label(if lane.collapsed {
                    "Expand lane"
                } else {
                    "Collapse lane"
                })
                .on_click(move |_, _, cx| {
                    cx.stop_propagation();
                    workspace
                        .update(cx, |w, cx| w.toggle_overview_lane(&project, cx))
                        .ok();
                })
        };
        let title = {
            let (workspace, project) = (self.workspace.clone(), project.clone());
            h_flex()
                .id(SharedString::from(format!("lane-open-{project}")))
                .flex_1()
                .min_w_0()
                .gap_2()
                .cursor_pointer()
                .child(crate::workspace::sidebar::project_picture(
                    lane.board.icon.clone(),
                    &lane.board.name,
                    design::OVERVIEW_TILE,
                    px(5.),
                    cx,
                ))
                .child(
                    div()
                        .min_w_0()
                        .text_sm()
                        .font_semibold()
                        .truncate()
                        .child(lane.board.name.clone()),
                )
                .on_click(move |_, _, cx| {
                    workspace
                        .update(cx, |w, cx| w.open_board(&project, cx))
                        .ok();
                })
        };
        let stats = &lane.stats;
        // Folded, the head counts what's open; it fades in as the details
        // below fold away.
        let head = h_flex()
            .gap_1()
            .child(
                h_flex()
                    .flex_1()
                    .min_w_0()
                    .gap_1()
                    .child(toggle)
                    .child(title),
            )
            .when(open < 1., |d| {
                d.child(
                    div()
                        .flex_shrink_0()
                        .pr_2()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .opacity(1. - open)
                        .child(format!("{} open", stats.open)),
                )
            });
        let total: usize = stats.counts.iter().sum();
        let mut bar = h_flex()
            .h(px(4.))
            .w_full()
            .gap(px(1.))
            .rounded(px(2.))
            .overflow_hidden()
            .bg(theme.muted);
        if total > 0 {
            for stage in Stage::ALL {
                let count = stats.counts[stage.index()];
                if count > 0 {
                    bar = bar.child(
                        div()
                            .h_full()
                            .w(relative(count as f32 / total as f32))
                            .bg(stage_tone(stage, cx)),
                    );
                }
            }
        }
        let new_ticket = {
            let (workspace, project) = (self.workspace.clone(), project.clone());
            crate::design::compact_button(SharedString::from(format!("lane-new-{project}")))
                .ghost()
                .small()
                .icon(IconName::Plus)
                .label("New ticket")
                .on_click(move |_, window, cx| {
                    workspace
                        .update(cx, |w, cx| w.edit_ticket(&project, None, window, cx))
                        .ok();
                })
        };
        let gutter = v_flex()
            .w(px(design::OVERVIEW_GUTTER))
            .flex_shrink_0()
            .px_1()
            .py_1()
            .child(head);
        // Below the head the gutter unfolds with the lane's cells, its
        // spacing with it, so the row's height eases between the two.
        let details = v_flex()
            .pt_1p5()
            .pb_1()
            .gap_1p5()
            .child(div().px_2().child(bar))
            .child(
                div()
                    .px_2()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(format!("{} open · {} done", stats.open, stats.done)),
            )
            .when(stats.needs_you > 0, |d| {
                let count = stats.needs_you;
                d.child(
                    h_flex().px_2().child(
                        div()
                            .id(SharedString::from(format!("lane-needs-{project}")))
                            .px_1p5()
                            .py(px(1.))
                            .rounded(px(6.))
                            .bg(brand.accent_soft)
                            .text_color(brand.accent_text)
                            .text_xs()
                            .font_semibold()
                            .child(format!("{count} needs you"))
                            .tooltip(move |window, cx| {
                                gpui_kit::component::tooltip::Tooltip::new(format!(
                                    "{count} {} for you",
                                    if count == 1 {
                                        "ticket waits"
                                    } else {
                                        "tickets wait"
                                    }
                                ))
                                .build(window, cx)
                            }),
                    ),
                )
            })
            .child(h_flex().child(new_ticket));
        gutter.child(crate::motion::unfold(
            SharedString::from(format!("lane-details-{project}")),
            open,
            details.into_any_element(),
        ))
    }

    fn render_chip(
        &self,
        project: &str,
        card: &Arc<CardPresentation>,
        chips: &ChipBounds,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = cx.theme().clone();
        let arrival = self
            .arrived
            .get(&card.id)
            .map_or(1., |born| crate::motion::arrival(*born, window, cx));
        let focus = self.focus[&card.id].clone();
        let width = Rc::new(Cell::new(px(0.)));
        let record = {
            let (chips, width, id) = (chips.clone(), width.clone(), card.id.clone());
            canvas(
                move |bounds, _, _| {
                    width.set(bounds.size.width);
                    chips.borrow_mut().push((id.clone(), bounds));
                },
                |_, _, _, _| {},
            )
            .absolute()
            .size_full()
        };
        let tooltip = format!("{}\n{}", card.title, card.activity.tooltip);
        let (workspace, id) = (self.workspace.clone(), card.id.clone());
        // The focus refinement draws the focused border, so the cached view
        // needn't render again when focus moves.
        let mut surface = chip_surface(card, Some(&self.spinner_slots), cx)
            .track_focus(&focus)
            .tab_stop(true)
            .cursor_pointer()
            .hover(|d| d.bg(theme.muted.opacity(0.5)))
            .focus({
                let color = design::brand(cx).accent;
                move |style| style.border_color(color)
            })
            .tooltip(move |window, cx| {
                gpui_kit::component::tooltip::Tooltip::new(tooltip.clone()).build(window, cx)
            })
            .on_click(move |_, window, cx| {
                workspace
                    .update(cx, |w, cx| w.open_ticket(&id, window, cx))
                    .ok();
            })
            .child(record);
        if !card.working && card.reorder_blocked.is_none() {
            let view = cx.weak_entity();
            let drag = DragTicket {
                project: project.to_owned(),
                card: card.clone(),
            };
            surface = surface.on_drag(drag, move |drag, _, _, cx| {
                let card = drag.card.clone();
                let release = view.clone();
                let generation = view
                    .update(cx, |view, _| {
                        view.drag_generation += 1;
                        view.drag_generation
                    })
                    .unwrap_or_default();
                let width = width.get() + px(2.);
                cx.new(|cx| {
                    cx.on_release(move |_, cx| {
                        cx.defer(move |cx| {
                            release
                                .update(cx, |view, cx| {
                                    if view.drag_generation == generation {
                                        view.clear_drag(cx);
                                    }
                                })
                                .ok();
                        });
                    })
                    .detach();
                    ChipPreview { card, width }
                })
            });
        }
        let insert_before = self.target.as_ref().is_some_and(|target| {
            target.blocked.is_none() && target.before.as_deref() == Some(&card.id)
        });
        #[cfg(test)]
        let surface = surface.test_support();
        crate::motion::arrive(div(), arrival)
            .relative()
            .w_full()
            .child(surface.context_menu(board::card_menu(
                card,
                Edges::default(),
                self.workspace.clone(),
            )))
            .when(insert_before, |d| d.child(insert_line(px(-3.), cx)))
            .into_any_element()
    }

    /// `open` is how far the lane has unfolded, from 0 folded to 1.
    fn render_cell(
        &self,
        lane: &Lane,
        stage: Stage,
        open: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = cx.theme().clone();
        let project = &lane.board.project;
        let bounds = &self.cells[project][stage.index()];
        bounds.chips.borrow_mut().clear();
        let cards = &lane.board.columns[stage.index()];
        let target = self
            .target
            .as_ref()
            .filter(|target| target.project == *project && target.stage == stage);
        let highlight = target.is_some_and(|target| target.blocked.is_none());
        let cell_bounds = bounds.cell.clone();
        let mut cell = v_flex()
            .relative()
            .flex_1()
            .min_w(px(design::OVERVIEW_COLUMN_MIN))
            .p_1p5()
            .gap_1()
            .border_l_1()
            .border_color(theme.border)
            .when(stage == Stage::Backlog, |d| d.bg(theme.sidebar))
            .when(highlight, |d| d.bg(design::brand(cx).accent_soft))
            .child(
                canvas(move |b, _, _| cell_bounds.set(b), |_, _, _, _| {})
                    .absolute()
                    .size_full(),
            );
        // Folded, a cell shows its count over its middle. The count fades in
        // as the chips fold away, and out as they unfold, and takes no room.
        let count = cards.len();
        if open < 1. && count > 0 {
            cell = cell.child(
                div()
                    .absolute()
                    .inset_0()
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .opacity(1. - open)
                    .child(count.to_string()),
            );
        }
        if open <= 0. {
            return cell.into_any_element();
        }
        let id = SharedString::from(format!("lane-cell-{project}-{}", stage.index()));
        if stage == Stage::Done {
            return cell
                .when(count > 0, |d| {
                    let label = div()
                        .px_1()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(format!("{count} done"));
                    d.child(crate::motion::unfold(id, open, label.into_any_element()))
                })
                .into_any_element();
        }
        let expanded = self.expanded.contains(&(project.clone(), stage.index()));
        let hidden = visible(cards, expanded).1;
        let first = cards.len().min(design::OVERVIEW_CHIPS);
        let mut column = v_flex().w_full().gap_1();
        for card in &cards[..first] {
            column = column.child(self.render_chip(project, card, &bounds.chips, window, cx));
        }
        // The chips past the first few unfold under them, and fold away
        // before they go.
        if cards.len() > first {
            let id = SharedString::from(format!("lane-rest-{project}-{}", stage.index()));
            let t = crate::motion::progress(
                id.clone(),
                expanded,
                crate::motion::normal(cx),
                window,
                cx,
            );
            if expanded || t > 0. {
                let mut rest = v_flex().w_full().gap_1();
                for card in &cards[first..] {
                    rest = rest.child(self.render_chip(project, card, &bounds.chips, window, cx));
                }
                column = column.child(crate::motion::unfold(id, t, rest.into_any_element()));
            }
        }
        if target.is_some_and(|t| t.blocked.is_none() && t.before.is_none()) {
            column = column.child(insert_line(px(0.), cx).relative());
        }
        if hidden > 0 || (expanded && cards.len() > design::OVERVIEW_CHIPS) {
            let view = cx.weak_entity();
            let project = project.clone();
            column = column.child(
                h_flex().child(
                    crate::design::compact_button(SharedString::from(format!(
                        "lane-more-{project}-{}",
                        stage.index()
                    )))
                    .ghost()
                    .small()
                    .label(if hidden > 0 {
                        format!("+{hidden} more")
                    } else {
                        "Show less".into()
                    })
                    .on_click(move |_, _, cx| {
                        view.update(cx, |view, cx| view.toggle_cell(&project, stage, cx))
                            .ok();
                    }),
                ),
            );
        }
        cell = cell.child(crate::motion::unfold(id, open, column.into_any_element()));
        cell.into_any_element()
    }
}

/// Where a dropped ticket lands: a 2px accent line, `top` from its host.
fn insert_line(top: Pixels, cx: &App) -> Div {
    div()
        .absolute()
        .top(top)
        .left_0()
        .w_full()
        .h(px(2.))
        .rounded(px(1.))
        .bg(design::brand(cx).accent)
}

impl Render for AllBoards {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if let Some(drag) = self.drag.clone() {
            self.target = self.target_at(&drag, window.mouse_position());
            self.update_cursor(window, cx);
        }
        self.spinner_slots.clear();
        let theme = cx.theme().clone();
        let header = self.render_header(cx);
        let mut lanes = v_flex().w_full();
        for lane in &self.model.lanes {
            // How far the lane has unfolded: its gutter and cells unfold
            // together.
            let open = crate::motion::progress(
                SharedString::from(format!("lane-fold-{}", lane.board.project)),
                !lane.collapsed,
                crate::motion::normal(cx),
                window,
                cx,
            );
            let mut row = h_flex()
                .id(SharedString::from(format!("lane-{}", lane.board.project)))
                .w_full()
                .items_stretch()
                .border_b_1()
                .border_color(theme.border)
                .child(self.render_gutter(lane, open, cx));
            for stage in Stage::ALL {
                row = row.child(self.render_cell(lane, stage, open, window, cx));
            }
            lanes = lanes.child(row);
        }
        let body = if self.model.lanes.is_empty() {
            div()
                .p_4()
                .text_sm()
                .text_color(theme.muted_foreground)
                .child("Add a project to see its board here")
                .into_any_element()
        } else {
            let viewport = self.viewport.clone();
            let can_drop = cx.weak_entity();
            div()
                .id("all-boards-viewport")
                .relative()
                .flex()
                .flex_1()
                .min_h_0()
                .child(
                    canvas(move |b, _, _| viewport.set(b), |_, _, _, _| {})
                        .absolute()
                        .size_full(),
                )
                .on_drag_move(
                    cx.listener(|this, event: &DragMoveEvent<DragTicket>, window, cx| {
                        this.drag_moved(event.drag(cx).clone(), window, cx);
                    }),
                )
                .can_drop(move |value, window, cx| {
                    let Some(drag) = value.downcast_ref::<DragTicket>() else {
                        return false;
                    };
                    can_drop
                        .read_with(cx, |view, _| {
                            view.target_at(drag, window.mouse_position())
                                .is_some_and(|target| target.blocked.is_none())
                        })
                        .unwrap_or(false)
                })
                .on_drop(cx.listener(|this, drag: &DragTicket, window, cx| {
                    let target = this.target_at(drag, window.mouse_position());
                    this.clear_drag(cx);
                    if let Some(target) = target.filter(|target| target.blocked.is_none()) {
                        this.workspace
                            .update(cx, |w, cx| {
                                w.drop_ticket(drag, target.stage, target.before, window, cx)
                            })
                            .ok();
                    }
                }))
                // Sideways the stage header moves with the lanes; up and down
                // only the lanes do.
                .child(
                    div()
                        .id("all-boards-scroll")
                        .size_full()
                        .flex()
                        .overflow_x_scroll()
                        .restrict_scroll_to_axis()
                        .track_scroll(&self.grid_scroll)
                        .child(
                            v_flex()
                                .h_full()
                                .w_full()
                                .min_w(px(design::OVERVIEW_GUTTER
                                    + design::OVERVIEW_COLUMN_MIN * Stage::ALL.len() as f32))
                                .flex_shrink_0()
                                .child(self.render_columns_header(cx))
                                .child(
                                    div()
                                        .id("all-boards-lanes")
                                        .flex_1()
                                        .min_h_0()
                                        .overflow_y_scroll()
                                        .track_scroll(&self.lanes_scroll)
                                        .child(lanes),
                                ),
                        ),
                )
                .child(
                    div()
                        .absolute()
                        .inset_0()
                        .horizontal_scrollbar(&self.grid_scroll),
                )
                // Beside the lanes, under the stage header.
                .child(
                    div()
                        .debug_selector(|| "all-boards-lanes-scrollbar".into())
                        .absolute()
                        .top(px(design::CONTROL))
                        .bottom_0()
                        .left_0()
                        .right_0()
                        .vertical_scrollbar(&self.lanes_scroll),
                )
                .when_some(
                    self.target.as_ref().and_then(|t| t.blocked.clone()),
                    |d, reason| {
                        d.cursor(CursorStyle::OperationNotAllowed)
                            .child(board::blocked_toast(reason, &theme))
                    },
                )
                .into_any_element()
        };
        v_flex()
            .id("all-boards")
            .size_full()
            .min_w_0()
            .capture_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                if event.keystroke.key == "escape" && cx.has_active_drag() {
                    cx.stop_active_drag(window);
                    this.clear_drag(cx);
                    cx.stop_propagation();
                }
            }))
            .child(header)
            .when_some(self.model.error.clone(), |d, error| {
                d.child(
                    div()
                        .mx_4()
                        .mt_3()
                        .px_3()
                        .py_2()
                        .rounded(theme.radius)
                        .border_1()
                        .border_color(theme.danger.opacity(0.5))
                        .bg(theme.danger.opacity(0.08))
                        .text_sm()
                        .text_color(theme.foreground)
                        .child(format!(
                            "{error}. Project sessions are locked to preserve existing data. Repair the metadata and restart Girard."
                        )),
                )
            })
            .child(body)
    }
}

impl Workspace {
    /// Whether All Boards fills the main pane.
    pub(in crate::workspace) fn all_boards_shown(&self) -> bool {
        self.settings.all_boards.open
    }

    pub(crate) fn open_all_boards(&mut self, cx: &mut Context<Self>) {
        if !self.all_boards_shown() {
            self.workflow.overview_opened = Some(crate::motion::now(cx));
        }
        self.settings.all_boards.open = true;
        self.settings.home.open = false;
        self.remote_view = None;
        self.settings.active_board = None;
        self.remember_target(crate::palette::Target::AllBoards);
        self.switch_chat_search(None, cx);
        self.active = None;
        self.save_settings();
        cx.notify();
    }

    /// All Boards' lanes as last built: each project, whether it is folded,
    /// and how many of its tickets wait for you.
    #[cfg(test)]
    pub(in crate::workspace) fn test_overview_lanes(&self, cx: &App) -> Vec<(String, bool, usize)> {
        self.workflow
            .overview
            .as_ref()
            .map_or_else(Vec::new, |view| {
                view.read(cx)
                    .model
                    .lanes
                    .iter()
                    .map(|lane| {
                        (
                            lane.board.project.clone(),
                            lane.collapsed,
                            lane.stats.needs_you,
                        )
                    })
                    .collect()
            })
    }

    /// Folds or unfolds `project_id`'s lane, and remembers it.
    pub(in crate::workspace) fn toggle_overview_lane(
        &mut self,
        project_id: &str,
        cx: &mut Context<Self>,
    ) {
        let collapsed = &mut self.settings.all_boards.collapsed;
        if let Some(ix) = collapsed.iter().position(|id| id == project_id) {
            collapsed.remove(ix);
        } else {
            collapsed.push(project_id.to_owned());
        }
        self.save_settings();
        cx.notify();
    }

    /// How many tickets, across the projects, wait for the user: what the
    /// lanes' pills add up to, worked out the same way, once per revision.
    pub(in crate::workspace) fn needs_you_total(&self, cx: &App) -> usize {
        if let Some((revision, count)) = self.workflow.needs_you.get()
            && revision == self.revision
        {
            return count;
        }
        let sessions = session_map(&self.sessions, cx);
        let mut busy = HashMap::new();
        let count = self
            .workflow
            .tickets
            .iter()
            .filter(|ticket| self.project(&ticket.project_id).is_some())
            .filter(|ticket| {
                let busy = *busy
                    .entry(ticket.project_id.as_str())
                    .or_insert_with(|| self.project_busy(&ticket.project_id, cx));
                needs_you(self.ticket_state(ticket, &sessions, busy).activity.activity)
            })
            .count();
        self.workflow.needs_you.set(Some((self.revision, count)));
        count
    }

    /// The sidebar's All Boards row, under Home.
    pub(in crate::workspace) fn render_all_boards_row(
        &self,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let selected = self.all_boards_shown();
        let brand = design::brand(cx);
        let count = self.needs_you_total(cx);
        h_flex()
            .id("tree-all-boards")
            .h(px(design::CONTROL))
            .flex_shrink_0()
            .w_full()
            .gap_2()
            .px_2()
            .rounded(theme.radius)
            .cursor_pointer()
            .text_sm()
            .when(selected, |d| {
                d.bg(theme.sidebar_accent)
                    .text_color(theme.sidebar_accent_foreground)
                    .font_semibold()
            })
            .when(!selected, |d| {
                d.hover(|d| d.bg(theme.sidebar_accent.opacity(0.5)))
            })
            .child(
                Icon::new(Lucide::Kanban)
                    .size(px(design::ROW_ICON))
                    .text_color(if selected {
                        brand.accent_text
                    } else {
                        theme.muted_foreground
                    }),
            )
            .child(div().flex_1().min_w_0().truncate().child("All Boards"))
            .when(count > 0, |d| {
                d.child(
                    div()
                        .flex_shrink_0()
                        .text_xs()
                        .font_medium()
                        .text_color(theme.muted_foreground)
                        .child(count.to_string()),
                )
            })
            .tooltip(|window, cx| {
                gpui_kit::component::tooltip::Tooltip::new("All Boards")
                    .action(&crate::OpenAllBoards, None)
                    .build(window, cx)
            })
            .on_click(cx.listener(|this, _, _, cx| this.open_all_boards(cx)))
            .test_support()
    }

    pub(in crate::workspace) fn render_all_boards(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        // Shown again after being hidden: what moved meanwhile is just there.
        let animate = !std::mem::take(&mut self.workflow.overview_hidden);
        // Once the fade has run, stop reading the clock for it.
        let fast = crate::motion::tokens(cx).duration_fast;
        if self
            .workflow
            .overview_opened
            .is_some_and(|born| crate::motion::settled_over(born, fast, cx))
        {
            self.workflow.overview_opened = None;
        }
        let opened = self.workflow.overview_opened;
        if self.workflow.overview_revision == Some(self.revision)
            && let Some(view) = &self.workflow.overview
        {
            return AllBoards::element(view, opened, window, cx);
        }
        let projects: Vec<ProjectRecord> = self.sorted_projects().into_iter().cloned().collect();
        let mut model = OverviewModel {
            error: self.workflow.workflow_error.clone(),
            canvas_open: self.settings.canvas_open,
            ..Default::default()
        };
        // One look-up of the sessions for every lane, and only what chips use.
        let app: &App = cx;
        let sessions = session_map(&self.sessions, app);
        for project in &projects {
            let board = self.lane_model(project, &sessions, app);
            let stats = LaneStats::of(&board.columns);
            for (total, count) in model.totals.iter_mut().zip(stats.counts) {
                *total += count;
            }
            model.lanes.push(Lane {
                collapsed: self.settings.all_boards.collapsed.contains(&project.id),
                board,
                stats,
            });
        }
        let needs_you = model.lanes.iter().map(|lane| lane.stats.needs_you).sum();
        self.workflow
            .needs_you
            .set(Some((self.revision, needs_you)));
        self.workflow.overview_revision = Some(self.revision);
        let view = if let Some(view) = &self.workflow.overview {
            view.update(cx, |view, cx| view.set_model(model, animate, cx));
            view.clone()
        } else {
            let workspace = cx.weak_entity();
            let view = cx.new(|cx| AllBoards::new(model, workspace, cx));
            self.workflow.overview = Some(view.clone());
            view
        };
        AllBoards::element(&view, opened, window, cx)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    // The glob import above shadows `#[test]`.
    use std::prelude::v1::test;

    fn card(id: &str, stage: Stage, activity: TicketActivity) -> Arc<CardPresentation> {
        Arc::new(CardPresentation {
            id: id.into(),
            title: id.into(),
            metadata: String::new(),
            stage,
            state: "",
            activity: ActivityPresentation {
                activity,
                tooltip: String::new(),
            },
            age: None,
            error: None,
            working: activity == TicketActivity::Working,
            remote: false,
            delete_blocked: None,
            move_blocked: None,
            skip_blocked: None,
            review_blocked: None,
            retry_blocked: None,
            actions: Vec::new(),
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

    fn lane(project: &str, cards: Vec<Arc<CardPresentation>>) -> BoardModel {
        let mut columns: Columns = Default::default();
        for card in cards {
            columns[card.stage.index()].push(card);
        }
        BoardModel {
            project: project.into(),
            name: project.into(),
            icon: None,
            path: Default::default(),
            remote: String::new(),
            target_branch: None,
            pull_requests: false,
            branch: String::new(),
            local: true,
            settings_blocked: None,
            error: None,
            sync: Default::default(),
            columns,
            canvas_open: false,
            autopilot: None,
        }
    }

    fn drag(project: &str, card: &Arc<CardPresentation>) -> DragTicket {
        DragTicket {
            project: project.into(),
            card: card.clone(),
        }
    }

    #[test]
    fn lane_stats_count_open_done_and_what_needs_you() {
        let board = lane(
            "p",
            vec![
                card("a", Stage::Backlog, TicketActivity::Idle),
                card("b", Stage::Planning, TicketActivity::Waiting),
                card("c", Stage::InProgress, TicketActivity::Working),
                card("d", Stage::InProgress, TicketActivity::Error),
                card("e", Stage::CodeReview, TicketActivity::Ready),
                card("f", Stage::Done, TicketActivity::Done),
            ],
        );
        let stats = LaneStats::of(&board.columns);
        assert_eq!(stats.counts, [1, 0, 1, 2, 1, 0, 1]);
        assert_eq!((stats.open, stats.done, stats.needs_you), (5, 1, 3));
    }

    #[test]
    fn a_cell_shows_four_chips_then_more() {
        let cards: Vec<_> = (0..7)
            .map(|i| card(&i.to_string(), Stage::Todo, TicketActivity::Idle))
            .collect();
        for (n, hidden) in [(0, 0), (4, 0), (7, 3)] {
            let (shown, more) = visible(&cards[..n], false);
            assert_eq!((shown.len(), more), (n - hidden, hidden));
        }
        assert_eq!(visible(&cards, true), (&cards[..], 0));
    }

    #[test]
    fn only_chips_that_move_stage_arrive() {
        let model = |lanes: Vec<BoardModel>| OverviewModel {
            lanes: lanes
                .into_iter()
                .map(|board| Lane {
                    stats: LaneStats::of(&board.columns),
                    board,
                    collapsed: false,
                })
                .collect(),
            ..Default::default()
        };
        let before = model(vec![lane(
            "a",
            vec![
                card("moved", Stage::Todo, TicketActivity::Idle),
                card("stays", Stage::Todo, TicketActivity::Idle),
            ],
        )]);
        assert!(arrivals(&OverviewModel::default(), &before).is_empty());
        let after = model(vec![
            lane(
                "a",
                vec![
                    card("moved", Stage::InProgress, TicketActivity::Working),
                    card("stays", Stage::Todo, TicketActivity::Idle),
                    card("new ticket", Stage::Todo, TicketActivity::Idle),
                ],
            ),
            lane(
                "b",
                vec![card("new lane", Stage::Todo, TicketActivity::Idle)],
            ),
        ]);
        assert_eq!(arrivals(&before, &after), ["moved"]);
    }

    #[test]
    fn drops_follow_the_board_rules() {
        let todo = card("todo", Stage::Todo, TicketActivity::Idle);
        let next = card("next", Stage::Todo, TicketActivity::Idle);
        let working = card("work", Stage::InProgress, TicketActivity::Working);
        let mine = lane("p", vec![todo.clone(), next.clone(), working.clone()]);
        let other = lane("q", Vec::new());
        // Where it already is.
        assert_eq!(
            drop_target(&mine, &drag("p", &todo), Stage::Todo, Some("next")),
            None
        );
        assert_eq!(
            drop_target(&mine, &drag("p", &next), Stage::Todo, None),
            None
        );
        // Reordered within its cell.
        assert_eq!(
            drop_target(&mine, &drag("p", &next), Stage::Todo, Some("todo")),
            Some(None)
        );
        assert_eq!(
            drop_target(&other, &drag("p", &todo), Stage::Planning, None),
            Some(Some("Tickets cannot move between projects".into()))
        );
        assert_eq!(
            drop_target(&mine, &drag("p", &todo), Stage::Planning, None),
            Some(None)
        );
        assert_eq!(
            drop_target(&mine, &drag("p", &todo), Stage::Backlog, None),
            Some(None)
        );
        assert_eq!(
            drop_target(&mine, &drag("p", &todo), Stage::InProgress, None),
            Some(Some("Move tickets to the next workflow stage".into()))
        );
        assert_eq!(
            drop_target(&mine, &drag("p", &working), Stage::CodeReview, None),
            Some(Some("Wait for the ticket operation to finish".into()))
        );
    }

    #[test]
    fn a_drop_lands_before_the_chip_below_the_pointer() {
        let at = |y: f32| Bounds::new(point(px(0.), px(y)), size(px(100.), px(28.)));
        let shown = vec![("a".to_string(), at(0.)), ("b".to_string(), at(32.))];
        assert_eq!(before_at(&shown, None, "x", px(5.)), Some("a".into()));
        assert_eq!(before_at(&shown, None, "x", px(20.)), Some("b".into()));
        assert_eq!(before_at(&shown, None, "x", px(80.)), None);
        assert_eq!(before_at(&shown, Some("c"), "x", px(80.)), Some("c".into()));
        // The dragged chip is skipped.
        assert_eq!(before_at(&shown, None, "a", px(5.)), Some("b".into()));
    }

    #[test]
    fn settings_without_all_boards_still_load() {
        let settings: crate::store::Settings = serde_json::from_str("{}").unwrap();
        assert_eq!(
            settings.all_boards,
            crate::store::AllBoardsSettings::default()
        );
    }
}
