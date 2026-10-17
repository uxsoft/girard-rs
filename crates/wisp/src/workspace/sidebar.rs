use super::*;

/// What the sidebar shows for an assistant, in the full list and on the rail.
struct AssistantRow {
    id: String,
    session: Option<Entity<Session>>,
    name: String,
    icon: Option<PathBuf>,
    active: bool,
    status: Status,
    has_error: bool,
    detail: String,
    /// When the next wake-up call is, as tooltips show it.
    wakeup: Option<String>,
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

/// Where a sidebar drag to `pointer` px lands; `None` snaps to the rail.
fn dragged_sidebar_width(pointer: f32) -> Option<f32> {
    (pointer >= (design::SIDEBAR_RAIL + design::SIDEBAR_MIN_WIDTH) / 2.)
        .then(|| pointer.clamp(design::SIDEBAR_MIN_WIDTH, design::SIDEBAR_MAX_WIDTH))
}

fn assistant_icon(icon: Option<PathBuf>) -> AnyElement {
    match icon {
        Some(path) => img(path).size(px(24.)).flex_shrink_0().into_any_element(),
        None => Icon::new(Lucide::Bot).size(px(24.)).into_any_element(),
    }
}

impl Workspace {
    pub(super) fn sidebar_width(&self) -> f32 {
        self.settings
            .sidebar_width
            .unwrap_or(design::SIDEBAR_WIDTH)
            .clamp(design::SIDEBAR_MIN_WIDTH, design::SIDEBAR_MAX_WIDTH)
    }

    /// Follows an edge drag to `pointer` px from the sidebar's left edge,
    /// snapping to the rail when narrow; saved on drop.
    pub(super) fn resize_sidebar(
        &mut self,
        pointer: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if cx.active_drag_cursor_style() != Some(CursorStyle::ResizeLeftRight) {
            cx.set_active_drag_cursor_style(CursorStyle::ResizeLeftRight, window);
        }
        let (collapsed, width) = match dragged_sidebar_width(pointer) {
            Some(width) => (false, Some(width)),
            None => (true, self.settings.sidebar_width),
        };
        if (collapsed, width) != (self.settings.sidebar_collapsed, self.settings.sidebar_width) {
            self.settings.sidebar_collapsed = collapsed;
            self.settings.sidebar_width = width;
            cx.notify();
        }
    }

    fn reset_sidebar_width(&mut self, cx: &mut Context<Self>) {
        self.settings.sidebar_width = None;
        self.save_settings();
        cx.notify();
    }

    /// The draggable trailing edge; a double-click restores the default width.
    fn sidebar_resize_handle(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let workspace = cx.entity().downgrade();
        resize_band::resize_band(
            "sidebar-resize",
            base::HandleEdge::Trailing,
            SidebarResize,
            move |cx| {
                workspace
                    .update(cx, |this, cx| this.reset_sidebar_width(cx))
                    .ok();
            },
        )
    }

    fn assistant_rows(&self, cx: &App) -> Vec<AssistantRow> {
        self.assistants
            .read(cx)
            .entries
            .iter()
            .map(|e| {
                let session = self
                    .sessions
                    .iter()
                    .find(|s| s.read(cx).id() == e.record.session_id)
                    .cloned();
                let snapshot = e.snapshot.as_ref();
                AssistantRow {
                    id: e.record.id.clone(),
                    name: snapshot
                        .map(|s| s.config.name.clone())
                        .unwrap_or_else(|| "Loading assistant…".into()),
                    icon: snapshot.and_then(|s| s.icon.clone()),
                    active: session
                        .as_ref()
                        .is_some_and(|s| self.active.as_ref() == Some(s)),
                    status: session
                        .as_ref()
                        .map(|s| s.read(cx).status())
                        .unwrap_or(Status::Idle),
                    has_error: e.error.is_some()
                        || snapshot.is_some_and(|s| s.icon_error.is_some()),
                    detail: e
                        .error
                        .clone()
                        .or_else(|| snapshot.and_then(|s| s.icon_error.clone()))
                        .unwrap_or_else(|| e.sync_status.clone()),
                    wakeup: self.next_wakeup_label(&e.record.session_id, cx),
                    session,
                }
            })
            .collect()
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

    /// A project's sessions as the sidebar lists them: Master, then the most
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
        sessions.sort_by_key(|s| !s.read(cx).record.project_master);
        let (done, live) = sessions
            .into_iter()
            .partition(|s| s.read(cx).record.ticket_stage == Some(crate::kanban::Stage::Done));
        (live, done)
    }

    /// Whether the sidebar shows Done `session`: while its project's Done
    /// tickets are unfolded, or while it is open.
    fn done_shown(&self, project_id: &str, session: &Entity<Session>) -> bool {
        self.done_expanded.contains(project_id) || self.active.as_ref() == Some(session)
    }

    /// Every session the expanded sidebar shows, top to bottom: assistants,
    /// then the sessions of each expanded project.
    pub(super) fn sidebar_sessions(&self, cx: &App) -> Vec<Entity<Session>> {
        let mut sessions: Vec<_> = self
            .assistant_rows(cx)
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
            let (folder, clone) = (this.clone(), this.clone());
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
        };

        let mut list = v_flex().gap_0p5().p_2().child(
            section("Assistants").child(
                crate::design::compact_button("add-assistant")
                    .icon(IconName::Plus)
                    .xsmall()
                    .ghost()
                    .tooltip("New assistant")
                    .on_click(
                        cx.listener(|this, _, window, cx| this.open_assistant_picker(window, cx)),
                    ),
            ),
        );
        let entries = self.assistant_rows(cx);
        self.sidebar_spinning |= entries
            .iter()
            .any(|e| e.status == Status::Working && !e.has_error);
        if entries.is_empty() {
            list = list.child(hint("Pick a repository to create an assistant"));
        }
        for AssistantRow {
            id,
            session,
            name,
            icon,
            active,
            status,
            has_error,
            detail,
            wakeup: _,
        } in entries
        {
            let settings_id = id.clone();
            let assistant_tooltip = format!("{name} · {detail}");
            let wakeups = session
                .as_ref()
                .map(|s| s.read(cx).id().to_string())
                .and_then(|session_id| self.wakeup_indicator(&session_id, cx));
            list = list.child(
                h_flex()
                    .id(SharedString::from(format!("assistant-{id}")))
                    .h(px(design::CONTROL))
                    .tooltip(move |window, cx| {
                        gpui_kit::component::tooltip::Tooltip::new(assistant_tooltip.clone())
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
                    .child(assistant_icon(icon))
                    .child(div().flex_1().min_w_0().text_sm().truncate().child(name))
                    .child(
                        div()
                            .w(px(44.))
                            .flex_shrink_0()
                            .flex()
                            .justify_end()
                            .when(status == Status::Working && !has_error, |d| {
                                d.child(design::stepped_spinner(design::brand(cx).accent))
                            })
                            .when(status == Status::NeedsInput && !has_error, |d| {
                                d.child(div().text_xs().child("Review"))
                            })
                            .when(status == Status::Error || has_error, |d| {
                                d.child(div().text_xs().text_color(theme.danger).child("Error"))
                            }),
                    )
                    .children(wakeups)
                    .child(
                        crate::design::compact_button(SharedString::from(format!("settings-{id}")))
                            .icon(IconName::Settings)
                            .xsmall()
                            .ghost()
                            .tooltip("Assistant settings")
                            .on_click(cx.listener(move |this, _, window, cx| {
                                cx.stop_propagation();
                                this.open_assistant_settings(settings_id.clone(), window, cx);
                            })),
                    )
                    .on_click(cx.listener(move |this, _, window, cx| {
                        if let Some(session) = &session {
                            this.activate(session.clone(), window, cx);
                        }
                    })),
            );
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
            list = list.child(self.render_project_row(project, &theme, cx));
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
            .child(
                h_flex()
                    .px_3()
                    .py_2p5()
                    .gap_2()
                    .items_center()
                    .child(app_logo(px(design::HEADER_LOGO)))
                    .child(div().flex_1().text_lg().font_semibold().child("Wisp"))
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
            .child(self.sidebar_resize_handle(cx))
            .into_any_element()
    }

    /// The collapsed sidebar: assistants and projects as icons, names in tooltips.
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

        let mut list = v_flex().items_center().gap_1().py_2();
        for row in self.assistant_rows(cx) {
            let dot = if row.status == Status::Error || row.has_error {
                Some(theme.danger)
            } else if matches!(row.status, Status::Working | Status::NeedsInput) {
                Some(brand.accent)
            } else {
                None
            };
            let session = row.session;
            list = list.child(
                tile(
                    SharedString::from(format!("rail-assistant-{}", row.id)),
                    match &row.wakeup {
                        Some(wakeup) => format!("{} · {} · {wakeup}", row.name, row.detail),
                        None => format!("{} · {}", row.name, row.detail),
                    },
                    row.active,
                )
                .child(assistant_icon(row.icon))
                .when_some(dot, |d, color| {
                    d.child(
                        div()
                            .absolute()
                            .top(px(3.))
                            .right(px(3.))
                            .size(px(7.))
                            .rounded_full()
                            .bg(color),
                    )
                })
                .on_click(cx.listener(move |this, _, window, cx| {
                    if let Some(session) = &session {
                        this.activate(session.clone(), window, cx);
                    }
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
            list = list.child(
                tile(
                    SharedString::from(format!("rail-project-{id}")),
                    project.name.clone(),
                    active,
                )
                .child(
                    Icon::new(IconName::FolderClosed)
                        .size(px(design::FOOTER_ICON))
                        .text_color(theme.muted_foreground),
                )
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
            .border_r_1()
            .border_color(theme.sidebar_border)
            .child(
                v_flex()
                    .items_center()
                    .gap_2()
                    .py_2p5()
                    .child(app_logo(px(design::HEADER_LOGO)))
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
                    .icon(IconName::Plus)
                    .on_click(action(|this, id, _window, cx| this.open_board(&id, cx))),
            )
            .item(PopupMenuItem::new("Rename…").on_click(action(Workspace::rename_project)))
            .item(
                PopupMenuItem::new("Reveal in Finder")
                    .icon(IconName::FolderOpen)
                    .on_click(move |_, _, _| {
                        crate::launch::open_url(&path);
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

    pub(super) fn render_project_row(
        &self,
        project: &ProjectRecord,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let id = project.id.clone();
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
                    .child(
                        Icon::new(if project.collapsed {
                            IconName::FolderClosed
                        } else {
                            IconName::FolderOpen
                        })
                        .small()
                        .text_color(theme.muted_foreground),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_sm()
                            .font_medium()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .overflow_hidden()
                            .child(project.name.clone()),
                    )
                    .on_click(cx.listener({
                        let id = id.clone();
                        move |this, _, _, cx| this.toggle_project(&id, cx)
                    })),
            )
            .child(
                h_flex()
                    .invisible()
                    .group_hover(group, |d| d.visible())
                    .child(
                        crate::design::compact_button(SharedString::from(format!(
                            "project-new-{id}"
                        )))
                        .icon(IconName::Plus)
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
                        .dropdown_menu(self.project_menu(project, cx)),
                    ),
            )
            .context_menu(self.project_menu(project, cx))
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
        let brand = design::brand(cx);
        // Orange means "live": a spinner while working, a ring when the
        // session waits for you. Idle sessions show nothing.
        let indicator: AnyElement = match status {
            Status::Working => design::stepped_spinner(brand.accent).into_any_element(),
            Status::NeedsInput => div()
                .size(px(7.))
                .rounded_full()
                .border_1()
                .border_color(brand.accent)
                .into_any_element(),
            Status::Error => div()
                .size(px(7.))
                .rounded_full()
                .bg(theme.danger)
                .into_any_element(),
            Status::Idle => div().size(px(7.)).into_any_element(),
        };
        let needs_input = status == Status::NeedsInput;
        let id = s.id().to_string();
        let wakeups = self.wakeup_indicator(&id, cx);
        let s = session.read(cx);
        let title = s.record.title.clone();
        let age = ago(s.record.updated_at);
        let key = session.entity_id().as_u64();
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
            .child(
                if s.record.project_master {
                    Icon::new(Lucide::House)
                } else {
                    harness_icon(s.record.harness)
                }
                .size(px(design::ROW_ICON))
                .flex_shrink_0(),
            )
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
                            .when(!self.session_is_master(s), |d| {
                                d.group_hover(group.clone(), |d| d.invisible())
                            })
                            .map(|d| {
                                if needs_input {
                                    d.px_1p5()
                                        .rounded(px(4.))
                                        .bg(brand.accent_soft)
                                        .text_color(brand.accent_text)
                                        .text_xs()
                                        .font_semibold()
                                        .child("Review")
                                } else {
                                    d.text_xs().text_color(theme.muted_foreground).child(age)
                                }
                            }),
                    )
                    .when(!self.session_is_master(s), |d| {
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
                                        if s.record.ticket_stage.is_some() {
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
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[::core::prelude::v1::test]
    fn dragged_width_clamps_and_snaps_to_the_rail() {
        assert_eq!(dragged_sidebar_width(100.), None);
        assert_eq!(dragged_sidebar_width(150.), Some(design::SIDEBAR_MIN_WIDTH));
        assert_eq!(dragged_sidebar_width(320.), Some(320.));
        assert_eq!(dragged_sidebar_width(900.), Some(design::SIDEBAR_MAX_WIDTH));
    }
}
