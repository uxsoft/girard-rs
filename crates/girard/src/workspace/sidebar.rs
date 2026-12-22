use super::flags;

use crate::design::px;

mod menus;
mod model;
mod rail;
mod remote_tree;
mod rows;

use super::*;

use gpui_kit::component::button::Button;
use model::*;
use rail::*;
use rows::*;

pub(super) use model::{RowPlace, Summary, finished_unseen};
pub(super) use rail::project_picture;
#[cfg(test)]
pub(super) use rail::rail_menu_tickers;
pub(super) use rows::{place_row, review_badge, status_mark};

/// How much further in a code review's row starts than its ticket's.
const NESTED_INDENT: f32 = 12.;

/// How wide a row's project name may grow where its age goes, so the
/// session's own title keeps the room.
const TAG_MAX_WIDTH: f32 = 88.;

/// The side of a project row's fold button.
const TREE_FOLD: f32 = 20.;

/// The space before and after a project row's fold button.
const TREE_GAP: f32 = 4.;

/// How much further an unfolded project's rows start than its own, so their
/// icons line up with its picture.
const TREE_INDENT: f32 = TREE_FOLD + 2. * TREE_GAP - 8.;

/// The payload a sidebar edge drag carries; the handle itself is the
/// affordance, so it draws nothing.
#[derive(Clone)]
pub(super) struct SidebarResize;

impl Render for SidebarResize {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        Empty
    }
}

/// The sidebar as a view of its own, so the workspace can reuse its last
/// drawing: it redraws when the workspace notifies (which session summaries
/// gate) and while it shows a working session's spinner, every
/// [`design::SPINNER_STEP`].
pub(super) struct SidebarView {
    workspace: WeakEntity<Workspace>,
    /// Turns the spinners while any shows.
    ticker: design::SpinTicker,
    _observe: Subscription,
}

impl SidebarView {
    pub(super) fn new(workspace: &Entity<Workspace>, cx: &mut Context<Self>) -> Self {
        Self {
            workspace: workspace.downgrade(),
            ticker: design::SpinTicker::default(),
            _observe: cx.observe(workspace, |_, _, cx| cx.notify()),
        }
    }
}

impl Render for SidebarView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        crate::perf::count(crate::perf::Counter::SidebarRender);
        let _span = crate::perf::span("render_sidebar");
        let Some(workspace) = self.workspace.upgrade() else {
            return Empty.into_any_element();
        };
        let (sidebar, spinning) = workspace.update(cx, |this, cx| {
            this.sidebar_spinning = false;
            let sidebar = this.render_sidebar(window, cx);
            (sidebar, this.sidebar_spinning)
        });
        self.ticker.spin(spinning, cx);
        sidebar
    }
}

/// Which of a fold's hidden rows to draw at its progress `t`: none folded,
/// all unfolded, and while it moves only the first [`Unfolding::ROWS`], as
/// each frame builds them again; the rest show once it settles.
struct Unfolding {
    t: f32,
    drawn: usize,
}

impl Unfolding {
    /// More rows than the panel shows below a fold.
    const ROWS: usize = 12;

    fn new(t: f32) -> Self {
        Self { t, drawn: 0 }
    }

    /// Whether to draw the next hidden row.
    fn draws(&mut self) -> bool {
        if self.t >= 1. {
            return true;
        }
        self.drawn += 1;
        self.t > 0. && self.drawn <= Self::ROWS
    }
}

/// Where a sidebar drag to `pointer` px lands.
fn sidebar_landing(pointer: f32) -> resize_band::Landing {
    resize_band::Landing::of(
        pointer,
        (design::SIDEBAR_RAIL + design::SIDEBAR_MIN_WIDTH) / 2.,
        design::SIDEBAR_MIN_WIDTH,
        design::SIDEBAR_MAX_WIDTH,
    )
}

impl Workspace {
    /// The project of what is open: the board shown, or the open session's.
    pub(super) fn open_project(&self, cx: &App) -> Option<String> {
        self.settings.ui.active_board.clone().or_else(|| {
            let record = &self.active.as_ref()?.read(cx).record;
            record.project_id.clone()
        })
    }

    /// Whether what is open is an automation or the skills sync chat.
    pub(super) fn automation_open(&self, cx: &App) -> bool {
        self.settings.ui.active_board.is_none()
            && self.active.as_ref().is_some_and(|session| {
                let record = &session.read(cx).record;
                record.automation_id().is_some() || record.is_skills_sync()
            })
    }

    /// Whether the tree lists `project_id`'s sessions.
    fn project_unfolded(&self, project_id: &str) -> bool {
        self.settings
            .ui
            .sidebar_unfolded
            .iter()
            .any(|id| id == project_id)
    }

    /// Has the tree list `project_id`'s sessions; the caller saves.
    pub(super) fn unfold_project(&mut self, project_id: &str) {
        if !self.project_unfolded(project_id) {
            self.settings
                .ui
                .sidebar_unfolded
                .push(project_id.to_string());
        }
    }

    /// Folds `project_id` away in the tree, or unfolds it, without opening
    /// anything.
    fn toggle_project_fold(&mut self, project_id: &str, cx: &mut Context<Self>) {
        if self.project_unfolded(project_id) {
            self.settings
                .ui
                .sidebar_unfolded
                .retain(|id| id != project_id);
        } else {
            self.unfold_project(project_id);
        }
        self.save_settings();
        cx.notify();
    }

    /// What the search field asks for, lower case; empty without a search.
    pub(super) fn sidebar_query(&self, cx: &App) -> String {
        self.sidebar_search.read(cx).value().trim().to_lowercase()
    }

    /// Ends the search, back to the composer.
    fn clear_sidebar_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.end_sidebar_search(window, cx);
        self.composer.update(cx, |c, cx| c.focus(window, cx));
        cx.notify();
    }

    /// Empties the search field, so the tree shows again.
    pub(super) fn end_sidebar_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.sidebar_search.read(cx).value().is_empty() {
            self.sidebar_search
                .update(cx, |input, cx| input.set_value("", window, cx));
        }
    }

    /// Goes to `project_id` as the palette does: what it last showed, or its
    /// board, unfolded in the tree.
    pub(super) fn go_to_project(
        &mut self,
        project_id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let last = self
            .settings
            .ui
            .project_last_session
            .get(project_id)
            .and_then(|session| self.session_by_id(session, cx));
        self.unfold_project(project_id);
        match last {
            Some(session) => self.activate(session, window, cx),
            None => self.open_board(project_id, cx),
        }
    }

    /// Lists every automation in the tree, opening a collapsed sidebar and
    /// ending a search to show them; Automations has no screen of its own, so
    /// the main pane stays.
    pub(super) fn show_automations(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.end_sidebar_search(window, cx);
        self.settings.ui.automations_unfolded = true;
        self.settings.ui.sidebar_collapsed = false;
        self.save_settings();
        cx.notify();
    }

    /// Unfolds the project of `session`, which opens, in the tree, and has
    /// the project and the palette remember it. An automation shows in its fold, folded or
    /// not.
    pub(super) fn follow_session_into_tree(&mut self, session: &Entity<Session>, cx: &App) {
        let record = &session.read(cx).record;
        if record.automation_id().is_some() || record.is_skills_sync() {
            return;
        }
        let Some(project) = record.project_id.clone() else {
            return;
        };
        // A code review goes with its ticket, so the ticket is what the
        // project reopens.
        if record.review_of().is_none() {
            self.settings
                .ui
                .project_last_session
                .insert(project.clone(), record.id.clone());
        }
        self.unfold_project(&project);
        // The palette offers the projects you were last in first.
        self.remember_target(crate::palette::Target::Project(project));
    }

    /// The chat to open once automation `id`'s is deleted: the next one the
    /// sidebar lists, else the one before it.
    pub(super) fn automation_after(&self, id: &str, cx: &App) -> Option<Entity<Session>> {
        let rows: Vec<AutomationRow> = self.automation_groups(None, cx).into_rows().collect();
        let at = rows.iter().position(|row| row.id == id);
        let (after, before) = match at {
            Some(ix) => (&rows[ix + 1..], &rows[..ix]),
            None => (&rows[..], &rows[..0]),
        };
        after
            .iter()
            .chain(before.iter().rev())
            .find_map(|row| row.session.clone())
    }

    /// Opens something in place of the session just deleted, without taking
    /// a project's memory anywhere you didn't go: its `project` reopens what
    /// it last showed; failing that, the project last in view.
    pub(super) fn open_after_deleting(
        &mut self,
        project: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(project) = project.filter(|p| self.project(p).is_some()) {
            self.go_to_project(&project, window, cx);
            return;
        }
        let project = self
            .projects
            .iter()
            .min_by_key(|p| {
                let key = crate::palette::Target::Project(p.id.clone()).key();
                let recent = self
                    .settings
                    .ui
                    .recent_targets
                    .iter()
                    .position(|k| *k == key);
                (recent.unwrap_or(usize::MAX), p.name.to_lowercase())
            })
            .map(|p| p.id.clone());
        if let Some(project) = project {
            self.go_to_project(&project, window, cx);
        }
    }

    /// The width the sidebar takes in the row. It goes to its width at once
    /// as the sidebar expands, and to the rail once a collapse has slid
    /// away, so the main pane lays out once per slide rather than each frame.
    pub(super) fn slot_sidebar(&mut self) -> f32 {
        self.sidebar_slot = if !self.settings.ui.sidebar_collapsed {
            self.sidebar_closing_from = None;
            self.sidebar_width()
        } else if self.sidebar_reveal > 0. {
            self.sidebar_closing_from.unwrap_or(self.sidebar_width())
        } else {
            self.sidebar_closing_from = None;
            design::SIDEBAR_RAIL
        };
        self.sidebar_slot
    }

    /// Where the sidebar ends, mid-slide included: the tree's edge as it
    /// slides over the rail.
    fn sidebar_edge(&self) -> f32 {
        (self.tree_width() * self.sidebar_reveal).max(design::SIDEBAR_RAIL)
    }

    /// The tree's width, which holds while it slides.
    fn tree_width(&self) -> f32 {
        self.sidebar_closing_from.unwrap_or(self.sidebar_width())
    }

    pub(super) fn sidebar_width(&self) -> f32 {
        self.settings
            .ui
            .sidebar_width
            .unwrap_or(design::SIDEBAR_WIDTH)
            .clamp(design::SIDEBAR_MIN_WIDTH, design::SIDEBAR_MAX_WIDTH)
    }

    /// Follows an edge drag to `pointer` px from the sidebar's left edge, `y`
    /// px down the row. Past the snap point the sidebar holds its minimum
    /// width until the drag ends; a sidebar already on the rail just stays
    /// there.
    pub(super) fn resize_sidebar(
        &mut self,
        pointer: f32,
        y: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if cx.active_drag_cursor_style() != Some(CursorStyle::ResizeLeftRight) {
            cx.set_active_drag_cursor_style(CursorStyle::ResizeLeftRight, window);
        }
        let width_before = self
            .panel_drag
            .as_ref()
            .map_or(self.settings.ui.sidebar_width, |drag| drag.width_before);
        let landing = sidebar_landing(pointer);
        let on_rail = self.settings.ui.sidebar_collapsed;
        match landing.width() {
            Some(width) => {
                self.settings.ui.sidebar_collapsed = false;
                self.settings.ui.sidebar_width = Some(width);
            }
            None if on_rail => {}
            None => self.settings.ui.sidebar_width = Some(design::SIDEBAR_MIN_WIDTH),
        }
        let pending = landing.width().is_none() && !on_rail;
        self.panel_drag = Some(resize_band::PanelDrag {
            edge: resize_band::DraggedEdge::Sidebar,
            size: pointer.max(design::SIDEBAR_RAIL),
            y,
            readout: (landing.width().is_some() || pending)
                .then(|| landing.readout("Release to collapse")),
            pending,
            width_before,
        });
        cx.notify();
    }

    /// Ends a sidebar edge drag, collapsing to the rail if it was let go past
    /// the snap point, and saves the outcome.
    pub(super) fn finish_sidebar_drag(&mut self, cx: &mut Context<Self>) {
        if let Some(drag) = self.panel_drag.take()
            && drag.pending
        {
            self.sidebar_closing_from = Some(self.sidebar_width());
            self.settings.ui.sidebar_collapsed = true;
            self.settings.ui.sidebar_width = drag.width_before;
        }
        self.save_settings();
        cx.notify();
    }

    /// Whether letting go of a sidebar edge drag now collapses the sidebar.
    fn sidebar_collapse_pending(&self) -> bool {
        self.panel_drag
            .as_ref()
            .is_some_and(|drag| drag.pending && drag.edge == resize_band::DraggedEdge::Sidebar)
    }

    fn reset_sidebar_width(&mut self, cx: &mut Context<Self>) {
        self.settings.ui.sidebar_width = None;
        self.save_settings();
        cx.notify();
    }

    /// The draggable trailing edge, rail included; a double-click restores
    /// the default width. It sits over the main pane as well, so the workspace
    /// draws it after that.
    pub(super) fn sidebar_resize_handle(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let workspace = cx.entity().downgrade();
        let collapsed = self.settings.ui.sidebar_collapsed;
        // It rides the edge as the sidebar slides.
        let width = self.sidebar_edge();
        resize_band::resize_band(
            "sidebar-resize",
            px(width - 1.),
            SidebarResize,
            if collapsed {
                "Drag to open\nClick the toggle to expand"
            } else {
                "Drag to resize\nDouble-click to reset"
            },
            self.sidebar_collapse_pending(),
            move |cx| {
                workspace
                    .update(cx, |this, cx| this.reset_sidebar_width(cx))
                    .ok();
            },
        )
    }

    fn sidebar_toggle(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let collapsed = self.settings.ui.sidebar_collapsed;
        crate::design::compact_button("sidebar-toggle")
            .icon(if collapsed {
                IconName::PanelLeftOpen
            } else {
                IconName::PanelLeftClose
            })
            .small()
            .ghost()
            .accessibility_label(if collapsed {
                "Expand sidebar"
            } else {
                "Collapse sidebar"
            })
            .tooltip_with_action(
                if collapsed {
                    "Expand sidebar"
                } else {
                    "Collapse sidebar"
                },
                &crate::ToggleSidebar,
                None,
            )
            .on_click(cx.listener(|this, _, _, cx| this.toggle_sidebar(cx)))
    }

    /// Moves `delta` rows down the sidebar (up when negative), from the row
    /// the open session was chosen at, wrapping around; without a session in
    /// view, starts at the top or bottom.
    pub(crate) fn step_session(
        &mut self,
        delta: isize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let rows = self.sidebar_rows(cx);
        if rows.is_empty() {
            return;
        }
        let len = rows.len() as isize;
        let current = self
            .active
            .as_ref()
            .filter(|_| self.settings.ui.active_board.is_none())
            .and_then(|active| {
                let place = self.picked_place(active);
                rows.iter()
                    .position(|(s, p)| s == active && *p == place)
                    .or_else(|| rows.iter().position(|(s, _)| s == active))
            });
        let ix = match current {
            Some(ix) => (ix as isize + delta).rem_euclid(len),
            None if delta < 0 => len - 1,
            None => 0,
        };
        let (session, place) = rows[ix as usize].clone();
        self.activate_row(session, place, window, cx);
    }

    /// Opens the session of the `ix`th row of the sidebar, counting from 0.
    pub(crate) fn open_nth_session(
        &mut self,
        ix: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some((session, place)) = self.sidebar_rows(cx).get(ix).cloned() {
            self.activate_row(session, place, window, cx);
        }
    }

    /// The rail, and over it the tree unless collapsed.
    pub(super) fn render_sidebar(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = cx.theme().clone();
        let open = !self.settings.ui.sidebar_collapsed;
        let policy = if self.panel_drag.is_some() {
            crate::motion::snap()
        } else {
            crate::motion::normal(cx)
        };
        let t = crate::motion::progress("sidebar-open", open, policy, window, cx);
        // The workspace lays out the row and the edge from this; it drew
        // first, so it draws once more after each change.
        if t != self.sidebar_reveal {
            self.sidebar_reveal = t;
            window.request_animation_frame();
        }
        // The tree slides in over the rail at its own width, so it never
        // rewraps, and stays until the slide is over.
        let width = self.tree_width();
        let tree = (open || t > 0.).then(|| {
            div()
                .absolute()
                .top_0()
                .bottom_0()
                .left(px(-width * (1. - t)))
                .w(px(width))
                .bg(theme.sidebar)
                .child(self.render_tree(&theme, window, cx))
        });
        let rail = (!open || t < 1.).then(|| self.render_rail(&theme, cx));
        // Only the rail and the tree are filled: where the tree has slid
        // away, the main pane's surface shows until the row catches up.
        div()
            .relative()
            .size_full()
            .overflow_hidden()
            .text_color(theme.sidebar_foreground)
            .children(rail)
            .children(tree)
            .into_any_element()
    }

    /// The expanded sidebar: what waits for you across projects, then every
    /// project's tree and the automations.
    fn render_tree(
        &mut self,
        theme: &Theme,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let query = self.sidebar_query(cx);
        let list = if query.is_empty() {
            self.render_tree_list(theme, window, cx)
        } else {
            self.render_search_results(&query, theme, cx)
        };
        v_flex()
            .size_full()
            .when(
                self.sidebar_collapse_pending() || self.sidebar_closing_from.is_some(),
                |d| d.opacity(resize_band::PENDING_OPACITY),
            )
            .child(
                design::header_bar(cx)
                    .pl_3()
                    .pr_2()
                    .gap_2()
                    .child(app_logo(px(design::HEADER_LOGO)))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .font_semibold()
                            .child("Girard"),
                    )
                    .child(self.sidebar_toggle(cx)),
            )
            .child(self.render_search_field(&query, theme, cx))
            .child(
                div()
                    .id("session-list")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scrollbar()
                    .child(list),
            )
            .children(self.render_active_usage(theme, cx))
            .child(self.render_sidebar_footer(theme, cx))
            .into_any_element()
    }

    /// The search field, which covers every project.
    fn render_search_field(&self, query: &str, theme: &Theme, cx: &mut Context<Self>) -> Div {
        v_flex()
            .flex_shrink_0()
            .px_2()
            .pt_2()
            .capture_action(cx.listener(|this, _: &Escape, window, cx| {
                this.clear_sidebar_search(window, cx);
                cx.stop_propagation();
            }))
            .child(
                h_flex()
                    .h(px(design::CONTROL))
                    .px_1()
                    .gap_1()
                    .rounded(theme.radius)
                    .bg(theme.muted)
                    .child(
                        div().flex_1().min_w_0().child(
                            Input::new(&self.sidebar_search)
                                .small()
                                .appearance(false)
                                .prefix(
                                    Icon::new(Lucide::Search)
                                        .xsmall()
                                        .text_color(theme.muted_foreground),
                                ),
                        ),
                    )
                    .when(!query.is_empty(), |d| {
                        d.child(
                            crate::design::compact_button("sidebar-search-clear")
                                .icon(Lucide::X)
                                .xsmall()
                                .ghost()
                                .tooltip("Clear search")
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.clear_sidebar_search(window, cx)
                                })),
                        )
                    }),
            )
    }

    /// What a search finds, by project, then among the automations.
    fn render_search_results(&mut self, query: &str, theme: &Theme, cx: &mut Context<Self>) -> Div {
        let hint = |text: String| {
            div()
                .px_2()
                .py_1()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child(text)
        };
        let results = self.sidebar_search_results(query, cx);
        let automations: Vec<AutomationRow> =
            self.automation_groups(None, cx).into_rows().collect();
        let skills_sync = self.listed_skills_sync(cx);
        let mut list = v_flex().gap_0p5().p_2();
        if results.is_empty() && automations.is_empty() && skills_sync.is_none() {
            return list.child(hint("No matches".into()));
        }
        let mut count = 0;
        for (found_in, rows) in &results {
            count += rows.len();
            list = list.child(group_label(found_in.clone(), rows.len(), false, cx));
            for row in rows {
                list = list.child(self.render_listed_row(
                    row,
                    RowPlace::Below,
                    false,
                    true,
                    None,
                    theme,
                    cx,
                ));
            }
        }
        let background = usize::from(skills_sync.is_some());
        if automations.len() + background > 0 {
            count += automations.len() + background;
            list = list.child(group_label(
                "Automations",
                automations.len() + background,
                false,
                cx,
            ));
            for row in automations {
                self.sidebar_spinning |= row.status == Status::Working;
                list = list.child(self.render_automation_row(row, true, theme, cx));
            }
            if let Some(session) = skills_sync {
                self.sidebar_spinning |= session.read(cx).status() == Status::Working;
                list = list.child(self.render_skills_sync_row(session, theme, cx));
            }
        }
        list.child(hint(format!(
            "{}. Esc clears.",
            crate::text::count(count, "session", "sessions")
        )))
    }

    /// The tree: what waits for you, newest first and named by project, then
    /// every project, unfolded ones with their sessions, then the automations.
    fn render_tree_list(
        &mut self,
        theme: &Theme,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let rule = || {
            div()
                .h(px(1.))
                .flex_shrink_0()
                .my_1p5()
                .mx(px(-8.))
                .bg(theme.sidebar_border)
        };
        let mut list = v_flex()
            .gap_0p5()
            .p_2()
            .child(self.render_home_row(theme, cx))
            .child(self.render_all_boards_row(theme, cx))
            .child(rule());
        let tree = self.tree(cx);
        let waiting = tree.needs_you(cx);
        // What the top lists of the projects' sessions, which their unfolded
        // projects list again.
        let mut on_top = HashSet::new();
        if !waiting.is_empty() {
            list = list.child(group_label("Needs you", waiting.len(), true, cx).mt_0());
            for row in waiting {
                match row {
                    Waiting::Project(project, row) => {
                        let tag = self
                            .project(&project)
                            .map(|p| SharedString::from(p.name.clone()));
                        let twice = self.project_unfolded(&project);
                        for listed in row.listed() {
                            on_top.insert(listed.session.entity_id());
                            let tag = tag.clone().filter(|_| !listed.nested);
                            list = list.child(self.render_listed_row(
                                &listed,
                                RowPlace::Top,
                                twice,
                                false,
                                tag,
                                theme,
                                cx,
                            ));
                        }
                    }
                    Waiting::Automation(row) => {
                        list = list.child(self.render_automation_row(row, true, theme, cx));
                    }
                    Waiting::SkillsSync(session) => {
                        list = list.child(self.render_skills_sync_row(session, theme, cx));
                    }
                }
            }
            list = list.child(rule());
        }
        list = list.child(
            h_flex()
                .h(px(design::COMPACT_CONTROL))
                .flex_shrink_0()
                .pl_2()
                .justify_between()
                .items_center()
                .text_xs()
                .font_medium()
                .text_color(theme.muted_foreground)
                .child("Projects")
                .child(
                    crate::design::compact_button("tree-add-project")
                        .icon(IconName::Plus)
                        .xsmall()
                        .ghost()
                        .tooltip("Add project")
                        .dropdown_menu(self.add_project_menu(cx)),
                ),
        );
        if self.projects.is_empty() {
            list = list.child(self.render_first_run(theme, cx));
        }
        let Tree {
            projects,
            automations,
            skills_sync,
        } = tree;
        for (project, groups) in &projects {
            list = list.child(self.render_project_row(project, groups, theme, window, cx));
            let t = crate::motion::progress(
                SharedString::from(format!("project-unfold-{project}")),
                self.project_unfolded(project),
                crate::motion::normal(cx),
                window,
                cx,
            );
            if t > 0. {
                let rows = self.render_project_rows(groups, &on_top, theme, cx);
                list = list.child(crate::motion::unfold(
                    SharedString::from(format!("project-rows-{project}")),
                    t,
                    rows.into_any_element(),
                ));
            }
        }
        list.child(rule())
            .child(self.render_remote_fold(theme, window, cx))
            .child(rule())
            .child(self.render_automations_fold(automations, skills_sync, theme, window, cx))
    }

    /// What the tree shows before there's any project: the ways to add one.
    fn render_first_run(&self, theme: &Theme, cx: &mut Context<Self>) -> Div {
        v_flex()
            .gap_1()
            .p_2()
            .child(
                div()
                    .px_2()
                    .py_1()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child("No projects yet"),
            )
            .child(
                panel_action("first-open-folder", "Open Folder…", IconName::FolderOpen).on_click(
                    cx.listener(|this, _, window, cx| this.new_project_from_folder(window, cx)),
                ),
            )
            .child(
                panel_action("first-clone", "Clone from GitHub…", IconName::Github).on_click(
                    cx.listener(|this, _, window, cx| this.open_clone_dialog(window, cx)),
                ),
            )
            .child(
                panel_action("first-new-project", "New Project…", Lucide::FolderPlus).on_click(
                    cx.listener(|this, _, window, cx| this.open_new_project_dialog(window, cx)),
                ),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[::core::prelude::v1::test]
    fn a_moving_fold_draws_only_its_first_rows() {
        let drawn = |t: f32| {
            let mut unfolding = Unfolding::new(t);
            (0..100).filter(|_| unfolding.draws()).count()
        };
        assert_eq!(drawn(0.), 0, "folded");
        assert_eq!(drawn(0.5), Unfolding::ROWS, "moving");
        assert_eq!(drawn(1.), 100, "unfolded");
    }

    #[::core::prelude::v1::test]
    fn summary_puts_waiting_first_and_counts_it() {
        use Status::*;
        let summary = |statuses: &[Status]| {
            let s = summarize(statuses.iter().copied());
            (s.status, s.waiting)
        };
        assert_eq!(summary(&[]), (Idle, 0));
        assert_eq!(summary(&[Idle, Working]), (Working, 0));
        assert_eq!(summary(&[Working, Error]), (Error, 0));
        assert_eq!(summary(&[NeedsInput, Error, NeedsInput]), (NeedsInput, 2));
    }

    #[::core::prelude::v1::test]
    fn a_search_finds_titles_ignoring_case() {
        assert_eq!(title_match("SQLite analytics", "sql"), Some(0..3));
        assert_eq!(title_match("My SQL notes", "sql"), Some(3..6));
        assert_eq!(title_match("Fix Čeština", "češ"), Some(4..9));
        assert_eq!(title_match("SQLite", "sqlite plus"), None);
        assert_eq!(title_match("SQLite", "postgres"), None);
        assert_eq!(title_match("SQLite", ""), None);
    }

    #[::core::prelude::v1::test]
    fn the_tooltip_says_what_a_project_is_up_to() {
        use Status::*;
        assert_eq!(summarize([Idle]).tooltip("infra"), "infra");
        assert_eq!(
            summarize([NeedsInput, Working, Idle]).tooltip("infra"),
            "infra: 1 Review, 1 working"
        );
        assert_eq!(
            summarize([Error, Error]).tooltip("infra"),
            "infra: 2 failed"
        );
    }

    #[::core::prelude::v1::test]
    fn dragged_width_clamps_and_snaps_to_the_rail() {
        assert_eq!(sidebar_landing(100.).width(), None);
        assert_eq!(
            sidebar_landing(170.).width(),
            Some(design::SIDEBAR_MIN_WIDTH)
        );
        assert_eq!(sidebar_landing(320.).width(), Some(320.));
        assert_eq!(
            sidebar_landing(900.).width(),
            Some(design::SIDEBAR_MAX_WIDTH)
        );
    }

    #[::core::prelude::v1::test]
    fn a_ticket_groups_by_the_more_urgent_of_it_and_its_review() {
        use Status::*;
        for (own, reviewer, done, group) in [
            (Idle, None, false, Group::Idle),
            (Idle, None, true, Group::Done),
            (Idle, Some(Working), false, Group::Working),
            (Idle, Some(Working), true, Group::Working),
            (Idle, Some(NeedsInput), false, Group::NeedsYou),
            (Idle, Some(Error), true, Group::NeedsYou),
            (Idle, Some(Idle), true, Group::Done),
            (NeedsInput, Some(Working), false, Group::NeedsYou),
            (Working, Some(Idle), false, Group::Working),
            (Error, Some(Working), false, Group::NeedsYou),
        ] {
            assert_eq!(
                group_of(own, reviewer, done, false),
                group,
                "{own:?} with a {reviewer:?} review, done {done}"
            );
        }
        assert_eq!(group_of(Idle, None, false, true), Group::Finished);
        assert_eq!(group_of(Idle, None, true, true), Group::Done);
        assert_eq!(group_of(Working, None, false, true), Group::Working);
    }

    fn row(session: &'static str, reviewer: Option<&'static str>) -> ProjectRow<&'static str> {
        ProjectRow { session, reviewer }
    }

    fn at(session: &'static str, nested: bool) -> ListedRow<&'static str> {
        ListedRow { session, nested }
    }

    #[::core::prelude::v1::test]
    fn a_review_is_listed_right_after_its_ticket() {
        let rows = [
            row("Fix login", Some("Review: Fix login")),
            row("Chat", None),
        ];
        assert_eq!(
            listed(&rows).collect::<Vec<_>>(),
            [
                at("Fix login", false),
                at("Review: Fix login", true),
                at("Chat", false),
            ]
        );
    }

    #[::core::prelude::v1::test]
    fn a_search_brings_a_tickets_review_along() {
        let ticket = row("Fix login", Some("Review: Fix login"));
        let hit = |query: &'static str| move |s: &&'static str| title_match(s, query).is_some();
        assert_eq!(
            ticket.search(hit("login")),
            [at("Fix login", false), at("Review: Fix login", true)]
        );
        // Found alone, the review is listed on its own.
        assert_eq!(
            ticket.search(hit("review:")),
            [at("Review: Fix login", false)]
        );
        assert!(ticket.search(hit("nothing")).is_empty());
        assert_eq!(row("Chat", None).search(hit("chat")), [at("Chat", false)]);
    }
}
