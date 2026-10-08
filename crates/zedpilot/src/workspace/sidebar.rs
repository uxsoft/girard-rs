use super::*;

/// What the sidebar shows for an agent, in the full list and on the rail.
struct AgentRow {
    id: String,
    session: Option<Entity<Session>>,
    name: String,
    icon: Option<PathBuf>,
    active: bool,
    status: Status,
    has_error: bool,
    detail: String,
}

fn agent_icon(icon: Option<PathBuf>) -> AnyElement {
    match icon {
        Some(path) => img(path).size(px(24.)).flex_shrink_0().into_any_element(),
        None => Icon::new(Lucide::Bot).size(px(24.)).into_any_element(),
    }
}

impl Workspace {
    fn agent_rows(&self, cx: &App) -> Vec<AgentRow> {
        self.agents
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
                AgentRow {
                    id: e.record.id.clone(),
                    name: snapshot
                        .map(|s| s.config.name.clone())
                        .unwrap_or_else(|| "Loading agent…".into()),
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
                PopupMenuItem::new("New project from folder…")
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
            section("Agents").child(
                crate::design::compact_button("add-agent")
                    .icon(IconName::Plus)
                    .xsmall()
                    .ghost()
                    .tooltip("New agent")
                    .on_click(
                        cx.listener(|this, _, window, cx| this.open_agent_picker(window, cx)),
                    ),
            ),
        );
        let entries = self.agent_rows(cx);
        if entries.is_empty() {
            list = list.child(hint("Pick a repository to create an agent"));
        }
        for AgentRow {
            id,
            session,
            name,
            icon,
            active,
            status,
            has_error,
            detail,
        } in entries
        {
            let settings_id = id.clone();
            let agent_tooltip = format!("{name} · {detail}");
            list = list.child(
                h_flex()
                    .id(SharedString::from(format!("agent-{id}")))
                    .h(px(design::CONTROL))
                    .tooltip(move |window, cx| {
                        gpui_kit::component::tooltip::Tooltip::new(agent_tooltip.clone())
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
                    .child(agent_icon(icon))
                    .child(div().flex_1().min_w_0().text_sm().truncate().child(name))
                    .child(
                        div()
                            .w(px(44.))
                            .flex_shrink_0()
                            .flex()
                            .justify_end()
                            .when(status == Status::Working && !has_error, |d| {
                                d.child(Spinner::new().xsmall().color(design::brand(cx).accent))
                            })
                            .when(status == Status::NeedsInput && !has_error, |d| {
                                d.child(div().text_xs().child("Review"))
                            })
                            .when(status == Status::Error || has_error, |d| {
                                d.child(div().text_xs().text_color(theme.danger).child("Error"))
                            }),
                    )
                    .child(
                        crate::design::compact_button(SharedString::from(format!("settings-{id}")))
                            .icon(IconName::Settings)
                            .xsmall()
                            .ghost()
                            .tooltip("Agent settings")
                            .on_click(cx.listener(move |this, _, window, cx| {
                                cx.stop_propagation();
                                this.open_agent_settings(settings_id.clone(), window, cx);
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
        let mut projects = self.projects.clone();
        projects.sort_by_key(|p| p.name.to_lowercase());
        if projects.is_empty() {
            list = list.child(hint("No projects yet"));
        }
        for project in &projects {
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
            let mut sessions = self.project_sessions(&project.id, cx);
            sessions.sort_by_key(|s| !s.read(cx).record.project_master);
            if sessions.is_empty() {
                list = list.child(hint("No sessions").pl(px(30.)));
            }
            for session in &sessions {
                list = list.child(self.render_session_row(session, &theme, cx));
            }
        }

        v_flex()
            .w(px(design::SIDEBAR_WIDTH))
            .h_full()
            .flex_shrink_0()
            .bg(theme.sidebar)
            .text_color(theme.sidebar_foreground)
            .border_r_1()
            .border_color(theme.sidebar_border)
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
            .into_any_element()
    }

    /// The collapsed sidebar: agents and projects as icons, names in tooltips.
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
        for row in self.agent_rows(cx) {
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
                    SharedString::from(format!("rail-agent-{}", row.id)),
                    format!("{} · {}", row.name, row.detail),
                    row.active,
                )
                .child(agent_icon(row.icon))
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
        let mut projects = self.projects.clone();
        projects.sort_by_key(|p| p.name.to_lowercase());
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
            Status::Working => Spinner::new()
                .xsmall()
                .color(brand.accent)
                .into_any_element(),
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
