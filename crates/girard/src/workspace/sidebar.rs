use super::flags;
use super::*;

/// What the sidebar shows for an automation, in the full list and on the rail.
struct AutomationRow {
    id: String,
    session: Option<Entity<Session>>,
    name: String,
    active: bool,
    status: Status,
    /// When it runs next; `None` while paused.
    next_run: Option<chrono::DateTime<chrono::Utc>>,
    flagged: bool,
}

impl AutomationRow {
    fn tooltip(&self) -> String {
        match self.next_run {
            Some(at) => format!(
                "{} · Next run {}",
                self.name,
                crate::wakeups::format_local(at)
            ),
            None => format!("{} · Paused", self.name),
        }
    }
}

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
    ticker: Option<Task<()>>,
    _observe: Subscription,
}

impl SidebarView {
    pub(super) fn new(workspace: &Entity<Workspace>, cx: &mut Context<Self>) -> Self {
        Self {
            workspace: workspace.downgrade(),
            ticker: None,
            _observe: cx.observe(workspace, |_, _, cx| cx.notify()),
        }
    }
}

impl Render for SidebarView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        crate::perf::count(crate::perf::Counter::SidebarRender);
        let _span = crate::perf::span("render_sidebar");
        let Some(workspace) = self.workspace.upgrade() else {
            return Empty.into_any_element();
        };
        let (sidebar, spinning) = workspace.update(cx, |this, cx| {
            this.sidebar_spinning = false;
            let sidebar = this.render_sidebar(cx);
            (sidebar, this.sidebar_spinning)
        });
        if !spinning {
            self.ticker = None;
        } else if self.ticker.is_none() {
            self.ticker = Some(cx.spawn(async move |this, cx| {
                loop {
                    cx.background_executor().timer(design::SPINNER_STEP).await;
                    if this.update(cx, |_, cx| cx.notify()).is_err() {
                        break;
                    }
                }
            }));
        }
        sidebar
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

/// A status slot's mark, which differs in shape as well as color: an orange
/// spinner while working, an orange ring while waiting for you, a danger dot
/// on error, and nothing when idle.
pub(super) fn status_mark(status: Status, cx: &App) -> AnyElement {
    let brand = design::brand(cx);
    let dot = div().size(px(7.)).rounded_full();
    match status {
        Status::Working => design::stepped_spinner(brand.accent).into_any_element(),
        Status::NeedsInput => dot.border_1().border_color(brand.accent).into_any_element(),
        Status::Error => dot.bg(cx.theme().danger).into_any_element(),
        Status::Idle => dot.into_any_element(),
    }
}

/// The badge that takes a row's age slot while a session waits for you.
fn review_badge(label: String, cx: &App) -> Div {
    let brand = design::brand(cx);
    div()
        .px_1p5()
        .rounded(px(4.))
        .bg(brand.accent_soft)
        .text_color(brand.accent_text)
        .text_xs()
        .font_semibold()
        .child(label)
}

/// The most urgent status among `statuses`, and how many wait for you.
fn summarize(statuses: impl IntoIterator<Item = Status>) -> (Status, usize) {
    let statuses: Vec<Status> = statuses.into_iter().collect();
    let waiting = statuses
        .iter()
        .filter(|s| **s == Status::NeedsInput)
        .count();
    let status = [Status::NeedsInput, Status::Error, Status::Working]
        .into_iter()
        .find(|s| statuses.contains(s))
        .unwrap_or(Status::Idle);
    (status, waiting)
}

impl Workspace {
    /// What a project shows for its sessions while folded away: the most
    /// urgent status, and how many sessions wait for you.
    fn project_status(&self, project_id: &str, cx: &App) -> (Status, usize) {
        summarize(
            self.sessions
                .iter()
                .map(|s| s.read(cx))
                .filter(|s| s.record.project_id.as_deref() == Some(project_id))
                .map(|s| s.status()),
        )
    }

    pub(super) fn sidebar_width(&self) -> f32 {
        self.settings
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
            .map_or(self.settings.sidebar_width, |drag| drag.width_before);
        let landing = sidebar_landing(pointer);
        let on_rail = self.settings.sidebar_collapsed;
        match landing.width() {
            Some(width) => {
                self.settings.sidebar_collapsed = false;
                self.settings.sidebar_width = Some(width);
            }
            None if on_rail => {}
            None => self.settings.sidebar_width = Some(design::SIDEBAR_MIN_WIDTH),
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
            self.settings.sidebar_collapsed = true;
            self.settings.sidebar_width = drag.width_before;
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
        self.settings.sidebar_width = None;
        self.save_settings();
        cx.notify();
    }

    /// The draggable trailing edge, rail included; a double-click restores
    /// the default width. It sits over the main pane as well, so the workspace
    /// draws it after that.
    pub(super) fn sidebar_resize_handle(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let workspace = cx.entity().downgrade();
        let collapsed = self.settings.sidebar_collapsed;
        let width = if collapsed {
            design::SIDEBAR_RAIL
        } else {
            self.sidebar_width()
        };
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

    fn automation_rows(&self, cx: &App) -> Vec<AutomationRow> {
        let mut rows: Vec<AutomationRow> = self
            .automations
            .read(cx)
            .all()
            .iter()
            .map(|a| {
                let session = self.session_by_id(&a.session_id, cx);
                AutomationRow {
                    id: a.id.clone(),
                    name: a.name.clone(),
                    active: session
                        .as_ref()
                        .is_some_and(|s| self.active.as_ref() == Some(s)),
                    status: session
                        .as_ref()
                        .map(|s| s.read(cx).status())
                        .unwrap_or(Status::Idle),
                    next_run: a.next_run_at.filter(|_| a.enabled),
                    flagged: session
                        .as_ref()
                        .is_some_and(|s| self.session_flagged(s.read(cx))),
                    session,
                }
            })
            .collect();
        rows.sort_by_cached_key(|r| r.name.to_lowercase());
        rows
    }

    fn sidebar_toggle(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let collapsed = self.settings.sidebar_collapsed;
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

    /// A project's sessions as the sidebar lists them: Orchestrator, then the most
    /// recently updated.
    fn sidebar_project_sessions(&self, project_id: &str, cx: &App) -> Vec<Entity<Session>> {
        let (mut sessions, done) = self.sidebar_project_groups(project_id, cx);
        sessions.extend(done.into_iter().filter(|s| self.done_shown(project_id, s)));
        sessions
    }

    /// A project's sessions, split into those in progress and Done tickets,
    /// each in sidebar order. Done tickets fold away, so the list doesn't grow
    /// with history.
    fn sidebar_project_groups(
        &self,
        project_id: &str,
        cx: &App,
    ) -> (Vec<Entity<Session>>, Vec<Entity<Session>>) {
        let mut sessions = self.project_sessions(project_id, cx);
        sessions.sort_by_key(|s| !s.read(cx).record.project_orchestrator);
        let (done, live) = sessions
            .into_iter()
            .partition(|s| s.read(cx).record.ticket == Some(crate::session::TicketPhase::Done));
        (live, done)
    }

    /// Whether the sidebar shows Done `session`: while its project's Done
    /// tickets are unfolded, or while it is open.
    fn done_shown(&self, project_id: &str, session: &Entity<Session>) -> bool {
        self.done_expanded.contains(project_id) || self.active.as_ref() == Some(session)
    }

    /// Every session the expanded sidebar shows, top to bottom: automations,
    /// then the sessions of each expanded project.
    pub(super) fn sidebar_sessions(&self, cx: &App) -> Vec<Entity<Session>> {
        let mut sessions: Vec<_> = self
            .automation_rows(cx)
            .into_iter()
            .filter_map(|row| row.session)
            .collect();
        let mut projects: Vec<_> = self.projects.iter().filter(|p| !p.collapsed).collect();
        projects.sort_by_key(|p| p.name.to_lowercase());
        for project in projects {
            sessions.extend(self.sidebar_project_sessions(&project.id, cx));
        }
        sessions
    }

    /// Moves `delta` sessions down the sidebar (up when negative), wrapping
    /// around; without a session in view, starts at the top or bottom.
    pub(crate) fn step_session(
        &mut self,
        delta: isize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let sessions = self.sidebar_sessions(cx);
        if sessions.is_empty() {
            return;
        }
        let len = sessions.len() as isize;
        let current = self
            .active
            .as_ref()
            .filter(|_| self.settings.active_board.is_none())
            .and_then(|active| sessions.iter().position(|s| s == active));
        let ix = match current {
            Some(ix) => (ix as isize + delta).rem_euclid(len),
            None if delta < 0 => len - 1,
            None => 0,
        };
        self.activate(sessions[ix as usize].clone(), window, cx);
    }

    /// Opens the `ix`th session of the sidebar, counting from 0.
    pub(crate) fn open_nth_session(
        &mut self,
        ix: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(session) = self.sidebar_sessions(cx).get(ix) {
            self.activate(session.clone(), window, cx);
        }
    }

    pub(super) fn render_sidebar(&mut self, cx: &mut Context<Self>) -> AnyElement {
        if self.settings.sidebar_collapsed {
            return self.render_sidebar_rail(cx);
        }
        let theme = cx.theme().clone();
        let section = |label: &str| {
            h_flex()
                .h(px(design::CONTROL))
                .px_2()
                .items_center()
                .justify_between()
                .text_sm()
                .font_medium()
                .text_color(theme.muted_foreground)
                .child(label.to_string())
        };
        let hint = |text: &str| {
            div()
                .px_2()
                .py_1()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child(text.to_string())
        };
        let this = cx.entity().downgrade();
        let add_menu = move |menu: PopupMenu, _: &mut Window, _: &mut Context<PopupMenu>| {
            let (folder, clone, idea) = (this.clone(), this.clone(), this.clone());
            menu.item(
                PopupMenuItem::new("Open Folder…")
                    .icon(IconName::FolderOpen)
                    .on_click(move |_, window, cx| {
                        folder
                            .update(cx, |this, cx| this.new_project_from_folder(window, cx))
                            .ok();
                    }),
            )
            .item(
                PopupMenuItem::new("Clone from GitHub…")
                    .icon(IconName::Github)
                    .on_click(move |_, window, cx| {
                        clone
                            .update(cx, |this, cx| this.open_clone_dialog(window, cx))
                            .ok();
                    }),
            )
            .item(
                PopupMenuItem::new("New Project…")
                    .icon(Lucide::Lightbulb)
                    .on_click(move |_, window, cx| {
                        idea.update(cx, |this, cx| this.open_new_project_dialog(window, cx))
                            .ok();
                    }),
            )
        };

        let mut list = v_flex().gap_0p5().p_2().child(
            section("Automations").child(
                crate::design::compact_button("add-automation")
                    .icon(IconName::Plus)
                    .xsmall()
                    .ghost()
                    .tooltip("New automation")
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.open_automation_dialog(None, window, cx)
                    })),
            ),
        );
        let automations = self.automation_rows(cx);
        self.sidebar_spinning |= automations.iter().any(|a| a.status == Status::Working);
        let skills_sync = self.skills_sync_session(cx);
        if automations.is_empty() && skills_sync.is_none() {
            list = list.child(hint("Schedule an agent to run on its own"));
        }
        for row in automations {
            list = list.child(self.render_automation_row(row, &theme, cx));
        }
        if let Some(session) = skills_sync {
            self.sidebar_spinning |= session.read(cx).status() == Status::Working;
            list = list.child(self.render_skills_sync_row(session, &theme, cx));
        }
        list = list.child(
            section("Projects").child(
                crate::design::compact_button("add-project")
                    .icon(IconName::Plus)
                    .xsmall()
                    .ghost()
                    .tooltip("Add project")
                    .dropdown_menu(add_menu),
            ),
        );
        let mut projects: Vec<&ProjectRecord> = self.projects.iter().collect();
        projects.sort_by_cached_key(|p| p.name.to_lowercase());
        if projects.is_empty() {
            list = list.child(hint("No projects yet"));
        }
        let mut spinning = false;
        for project in projects {
            let folded = project
                .collapsed
                .then(|| self.project_status(&project.id, cx));
            spinning |= folded.is_some_and(|(status, _)| status == Status::Working);
            list = list.child(self.render_project_row(project, folded, &theme, cx));
            if project.collapsed {
                continue;
            }
            let board_id = project.id.clone();
            list = list.child(
                crate::design::button(SharedString::from(format!("board-{}", project.id)))
                    .ghost()
                    .small()
                    .w_full()
                    .justify_start()
                    .pl(px(design::CHILD_INSET))
                    .accessibility_label("Kanban")
                    .child(
                        h_flex()
                            .w_full()
                            .gap_2()
                            .child(div().w(px(design::ROW_ICON)).flex_shrink_0())
                            .child(Icon::new(Lucide::Columns3).size(px(design::ROW_ICON)))
                            .child("Kanban"),
                    )
                    .when(
                        self.settings.active_board.as_deref() == Some(&project.id),
                        |b| b.bg(theme.sidebar_accent),
                    )
                    .on_click(cx.listener(move |this, _, _, cx| this.open_board(&board_id, cx))),
            );
            // The same rows, in the same order, as keyboard navigation steps
            // through (`sidebar_project_sessions`).
            let (live, done) = self.sidebar_project_groups(&project.id, cx);
            if live.is_empty() && done.is_empty() {
                list = list.child(hint("No sessions").pl(px(30.)));
            }
            for session in &live {
                spinning |= session.read(cx).status() == Status::Working;
                list = list.child(self.render_session_row(session, &theme, cx));
            }
            if !done.is_empty() {
                let open = self.done_expanded.contains(&project.id);
                list = list.child(self.render_done_toggle(&project.id, done.len(), open, cx));
                for session in done.iter().filter(|s| self.done_shown(&project.id, s)) {
                    list = list.child(self.render_session_row(session, &theme, cx));
                }
            }
        }
        self.sidebar_spinning |= spinning;

        v_flex()
            .relative()
            .w(px(self.sidebar_width()))
            .h_full()
            .flex_shrink_0()
            .bg(theme.sidebar)
            .text_color(theme.sidebar_foreground)
            .when(self.sidebar_collapse_pending(), |d| {
                d.opacity(resize_band::PENDING_OPACITY)
            })
            .child(
                design::header_bar(cx)
                    .pl_3()
                    .pr_2()
                    .gap_2()
                    .child(app_logo(px(design::HEADER_LOGO)))
                    .child(div().flex_1().font_semibold().child("Girard"))
                    .child(self.sidebar_toggle(cx)),
            )
            .child(
                div()
                    .id("session-list")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scrollbar()
                    .child(list),
            )
            .children(self.render_active_usage(&theme, cx))
            .child(self.render_sidebar_footer(&theme, cx))
            .into_any_element()
    }

    /// The collapsed sidebar: automations and projects as icons, names in tooltips.
    fn render_sidebar_rail(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let brand = design::brand(cx);
        let tile = |id: SharedString, tooltip: String, active: bool| {
            div()
                .id(id)
                .relative()
                .size(px(design::CONTROL + 4.))
                .flex_shrink_0()
                .flex()
                .items_center()
                .justify_center()
                .rounded(theme.radius)
                .cursor_pointer()
                .tooltip(move |window, cx| {
                    gpui_kit::component::tooltip::Tooltip::new(tooltip.clone()).build(window, cx)
                })
                .when(active, |d| d.bg(theme.sidebar_accent))
                .when(!active, |d| {
                    d.hover(|d| d.bg(theme.sidebar_accent.opacity(0.5)))
                })
        };

        // A corner badge for a tile's status: a filled dot while working, a
        // ring while waiting for you, a danger dot on error.
        let badge = |status: Status| {
            let dot = div()
                .absolute()
                .top(px(3.))
                .right(px(3.))
                .size(px(7.))
                .rounded_full();
            match status {
                Status::Working => Some(dot.bg(brand.accent)),
                Status::NeedsInput => {
                    Some(dot.border_1().border_color(brand.accent).bg(theme.sidebar))
                }
                Status::Error => Some(dot.bg(theme.danger)),
                Status::Idle => None,
            }
        };
        let mut list = v_flex().items_center().gap_1().py_2();
        let automations = self.automation_rows(cx);
        let skills_sync = self.skills_sync_session(cx);
        for row in automations {
            let tooltip = row.tooltip();
            let session = row.session;
            list = list.child(
                tile(
                    SharedString::from(format!("rail-automation-{}", row.id)),
                    tooltip,
                    row.active,
                )
                .child(
                    Icon::new(Lucide::CalendarClock)
                        .size(px(18.))
                        .text_color(theme.muted_foreground),
                )
                .children(badge(row.status))
                .on_click(cx.listener(move |this, _, window, cx| {
                    if let Some(session) = &session {
                        this.activate(session.clone(), window, cx);
                    }
                })),
            );
        }
        if let Some(session) = skills_sync {
            let active = self.active.as_ref() == Some(&session);
            let status = session.read(cx).status();
            list = list.child(
                tile("rail-skills-sync".into(), "Skills sync".into(), active)
                    .child(
                        Icon::new(Lucide::GitBranch)
                            .size(px(18.))
                            .text_color(theme.muted_foreground),
                    )
                    .children(badge(status))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.activate(session.clone(), window, cx)
                    })),
            );
        }
        let mut projects: Vec<&ProjectRecord> = self.projects.iter().collect();
        projects.sort_by_cached_key(|p| p.name.to_lowercase());
        if !projects.is_empty() {
            list = list.child(
                div()
                    .w(px(design::CONTROL))
                    .h(px(1.))
                    .my_1()
                    .bg(theme.sidebar_border),
            );
        }
        for project in projects {
            let active = self.settings.active_board.as_deref() == Some(&project.id);
            let id = project.id.clone();
            let (status, waiting) = self.project_status(&id, cx);
            let tooltip = match waiting {
                0 => project.name.clone(),
                n => format!("{} · {n} waiting for you", project.name),
            };
            // The project's initial, so neighbouring projects tell apart.
            let initial: String = project
                .name
                .chars()
                .find(|c| c.is_alphanumeric())
                .map(|c| c.to_uppercase().collect())
                .unwrap_or_else(|| "·".into());
            list = list.child(
                tile(
                    SharedString::from(format!("rail-project-{id}")),
                    tooltip,
                    active,
                )
                .map(|d| match self.project_icon(&id) {
                    Some(icon) => d.child(
                        img(icon)
                            .size(px(design::CONTROL - 8.))
                            .rounded(theme.radius),
                    ),
                    None => d.child(
                        div()
                            .size(px(design::CONTROL - 8.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded(theme.radius)
                            .border_1()
                            .border_color(theme.border)
                            .text_sm()
                            .font_semibold()
                            .text_color(theme.muted_foreground)
                            .child(initial),
                    ),
                })
                .children(badge(status))
                .on_click(cx.listener(move |this, _, _, cx| this.open_board(&id, cx))),
            );
        }

        v_flex()
            .w(px(design::SIDEBAR_RAIL))
            .h_full()
            .flex_shrink_0()
            .items_center()
            .bg(theme.sidebar)
            .text_color(theme.sidebar_foreground)
            // Only the toggle fits the band; the logo shows again expanded.
            .child(
                design::header_bar(cx)
                    .w_full()
                    .justify_center()
                    .child(self.sidebar_toggle(cx)),
            )
            .child(
                div()
                    .id("session-rail")
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .overflow_y_scrollbar()
                    .child(list),
            )
            .child(
                v_flex()
                    .w_full()
                    .items_center()
                    .gap_0p5()
                    .py_2()
                    .border_t_1()
                    .border_color(theme.sidebar_border)
                    .child(self.appearance_button(&theme))
                    .child(self.settings_button(cx)),
            )
            .into_any_element()
    }

    /// The actions offered for a project, both in its `⋯` menu and on right-click.
    pub(super) fn project_menu(
        &self,
        project: &ProjectRecord,
        cx: &mut Context<Self>,
    ) -> impl Fn(PopupMenu, &mut Window, &mut Context<PopupMenu>) -> PopupMenu + 'static {
        let this = cx.entity().downgrade();
        let id = project.id.clone();
        let path = project.path.clone();
        move |menu, _, _| {
            let action = |f: fn(&mut Workspace, String, &mut Window, &mut Context<Workspace>)| {
                let (this, id) = (this.clone(), id.clone());
                move |_: &ClickEvent, window: &mut Window, cx: &mut App| {
                    this.update(cx, |this, cx| f(this, id.clone(), window, cx))
                        .ok();
                }
            };
            let path = path.clone();
            menu.item(
                PopupMenuItem::new("Open Kanban")
                    .icon(Icon::new(Lucide::Columns3))
                    .on_click(action(|this, id, _window, cx| this.open_board(&id, cx))),
            )
            .item(PopupMenuItem::new("Rename").on_click(action(Workspace::rename_project)))
            .item(
                PopupMenuItem::new("Project settings…")
                    .icon(IconName::Settings)
                    .on_click(action(Workspace::open_project_settings)),
            )
            .item(
                PopupMenuItem::new("Analytics…")
                    .icon(Icon::new(Lucide::ChartColumn))
                    .on_click(action(Workspace::open_project_analytics)),
            )
            .item(
                PopupMenuItem::new(crate::launch::REVEAL_LABEL)
                    .icon(IconName::FolderOpen)
                    .on_click(move |_, _, _| {
                        crate::launch::reveal(&path);
                    }),
            )
            .separator()
            .item(
                PopupMenuItem::new("Remove project…")
                    .icon(Icon::new(gpui_kit::assets::IconName::Trash))
                    .on_click(action(Workspace::remove_project)),
            )
        }
    }

    /// A project's row; `folded` is its sessions' summary while collapsed.
    pub(super) fn render_project_row(
        &self,
        project: &ProjectRecord,
        folded: Option<(Status, usize)>,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let id = project.id.clone();
        let renaming = self
            .renaming_project
            .as_ref()
            .filter(|(renamed, _, _)| *renamed == id)
            .map(|(_, name, _)| name.clone());
        let group = SharedString::from(format!("project-{id}"));
        h_flex()
            .id(group.clone())
            .group(group.clone())
            .h(px(design::CONTROL))
            .flex_shrink_0()
            .w_full()
            .gap_1()
            .pl_1()
            .pr_1()
            .rounded(theme.radius)
            .hover(|d| d.bg(theme.sidebar_accent.opacity(0.5)))
            .child(
                h_flex()
                    .id(SharedString::from(format!("project-toggle-{id}")))
                    .flex_1()
                    .min_w_0()
                    .gap_1p5()
                    .cursor_pointer()
                    .child(
                        Icon::new(if project.collapsed {
                            IconName::ChevronRight
                        } else {
                            IconName::ChevronDown
                        })
                        .xsmall()
                        .text_color(theme.muted_foreground),
                    )
                    .map(|d| match self.project_icon(&id) {
                        Some(icon) => d.child(
                            img(icon)
                                .size(px(design::ROW_ICON))
                                .flex_shrink_0()
                                .rounded(px(3.)),
                        ),
                        None => d.child(
                            Icon::new(if project.collapsed {
                                IconName::FolderClosed
                            } else {
                                IconName::FolderOpen
                            })
                            .small()
                            .text_color(theme.muted_foreground),
                        ),
                    })
                    .map(|d| match renaming {
                        Some(name) => d.child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .h(px(design::COMPACT_CONTROL))
                                .child(name),
                        ),
                        None => d.child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .text_sm()
                                .font_medium()
                                .whitespace_nowrap()
                                .text_ellipsis()
                                .overflow_hidden()
                                .child(project.name.clone()),
                        ),
                    })
                    .on_click(cx.listener({
                        let id = id.clone();
                        move |this, _, _, cx| {
                            // Clicks in the name being typed are the input's.
                            if this
                                .renaming_project
                                .as_ref()
                                .is_none_or(|(r, _, _)| *r != id)
                            {
                                this.toggle_project(&id, cx)
                            }
                        }
                    })),
            )
            // The folded sessions' status gives way to the actions on hover,
            // as a session row's age does (visibility, not display: see there).
            .child(
                div()
                    .relative()
                    .flex()
                    .items_center()
                    .justify_end()
                    .min_w(px(2. * design::COMPACT_CONTROL))
                    .flex_shrink_0()
                    .when_some(folded, |d, (status, waiting)| {
                        d.child(
                            h_flex()
                                .pr_1()
                                .group_hover(group.clone(), |d| d.invisible())
                                .map(|d| match waiting {
                                    0 => d.child(status_mark(status, cx)),
                                    n => d.child(review_badge(format!("{n} Review"), cx)),
                                }),
                        )
                    })
                    .child(
                        h_flex()
                            .absolute()
                            .right_0()
                            .invisible()
                            .group_hover(group, |d| d.visible())
                            .child(
                                crate::design::compact_button(SharedString::from(format!(
                                    "project-new-{id}"
                                )))
                                .icon(Lucide::Columns3)
                                .xsmall()
                                .ghost()
                                .tooltip("Open Kanban")
                                .on_click(cx.listener({
                                    let id = id.clone();
                                    move |this, _, _window, cx| this.open_board(&id, cx)
                                })),
                            )
                            .child(
                                crate::design::compact_button(SharedString::from(format!(
                                    "project-more-{id}"
                                )))
                                .icon(IconName::Ellipsis)
                                .xsmall()
                                .ghost()
                                .tooltip("Project actions")
                                .dropdown_menu(self.project_menu(project, cx)),
                            ),
                    ),
            )
            .context_menu(self.project_menu(project, cx))
            .into_any_element()
    }

    /// An automation's row: its status while it runs or waits for you,
    /// otherwise when it runs next.
    fn render_automation_row(
        &self,
        row: AutomationRow,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let tooltip = row.tooltip();
        let AutomationRow {
            id,
            session,
            name,
            active,
            status,
            next_run,
            flagged,
        } = row;
        let settings_id = id.clone();
        let menu = {
            let id = id.clone();
            self.settings_row_menu(
                session.as_ref(),
                "Automation settings…",
                move |this, window, cx| this.open_automation_dialog(Some(id.clone()), window, cx),
                cx,
            )
        };
        let flag = flagged.then(|| flags::flag_mark(format!("flag-automation-{id}"), cx));
        h_flex()
            .id(SharedString::from(format!("automation-{id}")))
            .h(px(design::CONTROL))
            .tooltip(move |window, cx| {
                gpui_kit::component::tooltip::Tooltip::new(tooltip.clone()).build(window, cx)
            })
            .gap_2()
            .px_2()
            .flex_shrink_0()
            .rounded(theme.radius)
            .cursor_pointer()
            .when(active, |d| d.bg(theme.sidebar_accent))
            .when(!active, |d| {
                d.hover(|d| d.bg(theme.sidebar_accent.opacity(0.5)))
            })
            // As wide as a picture, so the names line up.
            .child(
                div()
                    .w(px(24.))
                    .flex_shrink_0()
                    .flex()
                    .justify_center()
                    .child(
                        Icon::new(Lucide::CalendarClock)
                            .size(px(design::ROW_ICON))
                            .text_color(theme.muted_foreground),
                    ),
            )
            .child(div().flex_1().min_w_0().text_sm().truncate().child(name))
            .children(flag)
            .child(
                h_flex()
                    .min_w(px(44.))
                    .flex_shrink_0()
                    .justify_end()
                    .map(|d| match status {
                        Status::NeedsInput => d.child(review_badge("Review".into(), cx)),
                        Status::Idle => {
                            d.text_xs()
                                .text_color(theme.muted_foreground)
                                .child(match next_run {
                                    Some(at) => crate::text::until(at),
                                    None => "Paused".into(),
                                })
                        }
                        status => d.child(status_mark(status, cx)),
                    }),
            )
            .child(
                crate::design::compact_button(SharedString::from(format!(
                    "automation-settings-{id}"
                )))
                .icon(IconName::Settings)
                .xsmall()
                .ghost()
                .tooltip("Automation settings")
                .on_click(cx.listener(move |this, _, window, cx| {
                    cx.stop_propagation();
                    this.open_automation_dialog(Some(settings_id.clone()), window, cx);
                })),
            )
            .on_click(cx.listener(move |this, _, window, cx| {
                if let Some(session) = &session {
                    this.activate(session.clone(), window, cx);
                }
            }))
            .context_menu(menu)
            .into_any_element()
    }

    /// The Skills sync chat's row, under Automations.
    fn render_skills_sync_row(
        &self,
        session: Entity<Session>,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let active = self.active.as_ref() == Some(&session);
        let status = session.read(cx).status();
        let flagged = self.session_flagged(session.read(cx));
        let flag = flagged.then(|| flags::flag_mark("flag-skills-sync".to_string(), cx));
        let menu = {
            let flag = self.session_flag_toggle(&session, cx);
            let this = cx.entity().downgrade();
            let session = session.clone();
            move |menu: PopupMenu, _: &mut Window, _: &mut Context<PopupMenu>| {
                let (this, session) = (this.clone(), session.clone());
                menu.item(flags::flag_menu_item(flag.0, flag.1.clone()))
                    .separator()
                    .item(
                        PopupMenuItem::new("Delete chat")
                            .icon(IconName::Delete)
                            .on_click(move |_, window, cx| {
                                this.update(cx, |this, cx| {
                                    this.delete_session(session.clone(), window, cx)
                                })
                                .ok();
                            }),
                    )
            }
        };
        h_flex()
            .id("skills-sync")
            .h(px(design::CONTROL))
            .tooltip(|window, cx| {
                gpui_kit::component::tooltip::Tooltip::new(
                    "Resolves conflicts syncing the global skills",
                )
                .build(window, cx)
            })
            .gap_2()
            .px_2()
            .flex_shrink_0()
            .rounded(theme.radius)
            .cursor_pointer()
            .when(active, |d| d.bg(theme.sidebar_accent))
            .when(!active, |d| {
                d.hover(|d| d.bg(theme.sidebar_accent.opacity(0.5)))
            })
            .child(
                div()
                    .w(px(24.))
                    .flex_shrink_0()
                    .flex()
                    .justify_center()
                    .child(
                        Icon::new(Lucide::GitBranch)
                            .size(px(design::ROW_ICON))
                            .text_color(theme.muted_foreground),
                    ),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .text_sm()
                    .truncate()
                    .child("Skills sync"),
            )
            .children(flag)
            .child(
                h_flex()
                    .min_w(px(44.))
                    .flex_shrink_0()
                    .justify_end()
                    .map(|d| match status {
                        Status::NeedsInput => d.child(review_badge("Review".into(), cx)),
                        Status::Idle => d,
                        status => d.child(status_mark(status, cx)),
                    }),
            )
            .on_click(
                cx.listener(move |this, _, window, cx| this.activate(session.clone(), window, cx)),
            )
            .context_menu(menu)
            .into_any_element()
    }

    /// The row that shows or hides a project's Done tickets.
    fn render_done_toggle(
        &self,
        project_id: &str,
        count: usize,
        open: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let id = project_id.to_owned();
        crate::design::button(SharedString::from(format!("done-{project_id}")))
            .ghost()
            .small()
            .w_full()
            .justify_start()
            .pl(px(design::CHILD_INSET))
            .accessibility_label(if open {
                "Hide Done tickets"
            } else {
                "Show Done tickets"
            })
            .child(
                h_flex()
                    .w_full()
                    .gap_2()
                    .text_color(cx.theme().muted_foreground)
                    .child(div().w(px(design::ROW_ICON)).flex_shrink_0())
                    .child(
                        Icon::new(if open {
                            IconName::ChevronDown
                        } else {
                            IconName::ChevronRight
                        })
                        .size(px(design::ROW_ICON)),
                    )
                    .child(format!("Done ({count})")),
            )
            .on_click(cx.listener(move |this, _, _, cx| {
                if !this.done_expanded.remove(&id) {
                    this.done_expanded.insert(id.clone());
                }
                cx.notify();
            }))
            .into_any_element()
    }

    pub(super) fn render_session_row(
        &self,
        session: &Entity<Session>,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let s = session.read(cx);
        let active = self.active.as_ref() == Some(session);
        let delete_reason = self
            .workflow
            .ticket_delete_reasons
            .get(s.id())
            .copied()
            .unwrap_or_else(|| {
                (!s.deletion_idle()).then_some(
                    "Stop the agent and resolve pending input or queued messages before deleting",
                )
            });
        let status = s.status();
        // Orange means "live": a spinner while working, a ring when the
        // session waits for you. Idle sessions show nothing.
        let indicator = status_mark(status, cx);
        let needs_input = status == Status::NeedsInput;
        let id = s.id().to_string();
        let wakeups = self.wakeup_indicator(&id, cx);
        let menu = self.session_menu(session, delete_reason, cx);
        let s = session.read(cx);
        let flag = self
            .session_flagged(s)
            .then(|| flags::flag_mark(format!("flag-{id}"), cx));
        let title = s.record.title.clone();
        let age = crate::text::ago(s.record.updated_at);
        let key = session.entity_id().as_u64();
        // The session's agent preset, shown in place of the harness logo.
        let agent = s.record.setup.agent.as_deref().and_then(|id| {
            let hub = crate::agents::try_hub(cx)?;
            let agent = hub.read(cx).get(id)?;
            Some((
                SharedString::from(format!("Agent: {}", agent.name())),
                agent.icon.clone(),
            ))
        });
        let group = SharedString::from(format!("session-{key}"));
        h_flex()
            .id(group.clone())
            .group(group.clone())
            .h(px(design::CONTROL))
            .flex_shrink_0()
            .w_full()
            .gap_2()
            .pl(px(design::CHILD_INSET))
            .pr_1()
            .rounded(theme.radius)
            .cursor_pointer()
            .when(active, |d| {
                d.bg(theme.sidebar_accent)
                    .text_color(theme.sidebar_accent_foreground)
            })
            .when(!active, |d| {
                d.hover(|d| d.bg(theme.sidebar_accent.opacity(0.5)))
            })
            .child(
                div()
                    .w(px(design::ROW_ICON))
                    .flex_shrink_0()
                    .flex()
                    .justify_center()
                    .child(indicator),
            )
            .child(if s.record.project_orchestrator {
                Icon::new(Lucide::House)
                    .size(px(design::ROW_ICON))
                    .flex_shrink_0()
                    .into_any_element()
            } else if let Some((name, icon)) = agent {
                div()
                    .id(SharedString::from(format!("session-agent-{key}")))
                    .flex_shrink_0()
                    .child(crate::agent_picker::agent_icon(icon, px(design::ROW_ICON)))
                    .tooltip(move |window, cx| {
                        gpui_kit::component::tooltip::Tooltip::new(name.clone()).build(window, cx)
                    })
                    .into_any_element()
            } else {
                harness_icon(s.record.setup.harness)
                    .size(px(design::ROW_ICON))
                    .flex_shrink_0()
                    .into_any_element()
            })
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .text_sm()
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .overflow_hidden()
                    .child(title),
            )
            .children(flag)
            .children(wakeups)
            // Swap the age for a delete button on hover. Toggle visibility, not
            // display: GPUI resolves hover styles only at paint time, so a
            // display change would paint children that were never prepainted.
            .child(
                div()
                    .relative()
                    .flex()
                    .items_center()
                    .justify_end()
                    .min_w(px(44.))
                    .flex_shrink_0()
                    .child(
                        div()
                            .when(!self.session_is_orchestrator(s), |d| {
                                d.group_hover(group.clone(), |d| d.invisible())
                            })
                            .map(|d| {
                                if needs_input {
                                    d.child(review_badge("Review".into(), cx))
                                } else {
                                    d.text_xs().text_color(theme.muted_foreground).child(age)
                                }
                            }),
                    )
                    .when(!self.session_is_orchestrator(s), |d| {
                        d.child(
                            div()
                                .absolute()
                                .right_0()
                                .invisible()
                                .group_hover(group, |d| d.visible())
                                .child(
                                    crate::design::compact_button(SharedString::from(format!(
                                        "delete-{key}"
                                    )))
                                    .icon(
                                        Icon::new(gpui_kit::assets::IconName::Trash)
                                            .text_color(theme.danger),
                                    )
                                    .xsmall()
                                    .ghost()
                                    .disabled(delete_reason.is_some())
                                    .tooltip(delete_reason.unwrap_or(
                                        if s.record.ticket.is_some() {
                                            "Delete ticket and session"
                                        } else {
                                            "Delete session"
                                        },
                                    ))
                                    .on_click(cx.listener({
                                        let session = session.clone();
                                        move |this, _, window, cx| {
                                            cx.stop_propagation();
                                            this.delete_session(session.clone(), window, cx)
                                        }
                                    })),
                                ),
                        )
                    }),
            )
            .on_click(cx.listener({
                let session = session.clone();
                move |this, _, window, cx| this.activate(session.clone(), window, cx)
            }))
            .context_menu(menu)
            .into_any_element()
    }

    /// A project session's context menu: Flag or Unflag, then Delete for
    /// all but the Orchestrator, disabled for `delete_reason`, and Reset for
    /// the Orchestrator, disabled while the project merges.
    fn session_menu(
        &self,
        session: &Entity<Session>,
        delete_reason: Option<&'static str>,
        cx: &mut Context<Self>,
    ) -> impl Fn(PopupMenu, &mut Window, &mut Context<PopupMenu>) -> PopupMenu + 'static {
        let (flagged, toggle) = self.session_flag_toggle(session, cx);
        let s = session.read(cx);
        let orchestrator = self.session_is_orchestrator(s);
        let delete = (!orchestrator).then_some(if s.record.ticket.is_some() {
            "Delete ticket and session…"
        } else {
            "Delete session…"
        });
        let merging = orchestrator
            && s.record
                .project_id
                .as_deref()
                .is_some_and(|p| self.other_merge_running(p, None));
        let this = cx.entity().downgrade();
        let session = session.clone();
        move |menu, _, _| {
            let menu = menu.item(flags::flag_menu_item(flagged, toggle.clone()));
            let (this, session) = (this.clone(), session.clone());
            let Some(label) = delete else {
                return menu.separator().item(
                    PopupMenuItem::new("Reset Orchestrator…")
                        .icon(IconName::RefreshCw)
                        .disabled(merging)
                        .on_click(move |_, window, cx| {
                            this.update(cx, |this, cx| {
                                this.reset_orchestrator(session.clone(), window, cx)
                            })
                            .ok();
                        }),
                );
            };
            menu.separator().item(
                PopupMenuItem::new(label)
                    .icon(Icon::new(gpui_kit::assets::IconName::Trash))
                    .disabled(delete_reason.is_some())
                    .on_click(move |_, window, cx| {
                        this.update(cx, |this, cx| {
                            this.delete_session(session.clone(), window, cx)
                        })
                        .ok();
                    }),
            )
        }
    }

    /// An automation's context menu: Flag or Unflag while it
    /// has a session, then `settings_label`, which opens its settings.
    fn settings_row_menu(
        &self,
        session: Option<&Entity<Session>>,
        settings_label: &'static str,
        open_settings: impl Fn(&mut Workspace, &mut Window, &mut Context<Workspace>) + 'static,
        cx: &mut Context<Self>,
    ) -> impl Fn(PopupMenu, &mut Window, &mut Context<PopupMenu>) -> PopupMenu + 'static {
        let flag = session.map(|session| self.session_flag_toggle(session, cx));
        let this = cx.entity().downgrade();
        let open_settings = std::rc::Rc::new(open_settings);
        move |menu, _, _| {
            let menu = match &flag {
                Some((flagged, toggle)) => menu
                    .item(flags::flag_menu_item(*flagged, toggle.clone()))
                    .separator(),
                None => menu,
            };
            let (this, open_settings) = (this.clone(), open_settings.clone());
            menu.item(
                PopupMenuItem::new(settings_label)
                    .icon(IconName::Settings)
                    .on_click(move |_, window, cx| {
                        this.update(cx, |this, cx| open_settings(this, window, cx))
                            .ok();
                    }),
            )
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[::core::prelude::v1::test]
    fn summary_puts_waiting_first_and_counts_it() {
        use Status::*;
        assert_eq!(summarize([]), (Idle, 0));
        assert_eq!(summarize([Idle, Working]), (Working, 0));
        assert_eq!(summarize([Working, Error]), (Error, 0));
        assert_eq!(summarize([NeedsInput, Error, NeedsInput]), (NeedsInput, 2));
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
}
