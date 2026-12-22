//! The collapsed sidebar: a rail of tiles, each opening a menu of its
//! sessions or automations.

use super::*;

/// A project's initial, for where it has no icon.
pub(super) fn project_initial(name: &str) -> String {
    name.chars()
        .find(|c| c.is_alphanumeric())
        .map(|c| c.to_uppercase().collect())
        .unwrap_or_else(|| "·".into())
}

/// A project's small picture for the rows that name it: its icon, or its
/// initial.
pub(in crate::workspace) fn project_picture(
    icon: Option<PathBuf>,
    name: &str,
    size: f32,
    radius: Pixels,
    cx: &App,
) -> AnyElement {
    let theme = cx.theme();
    match icon {
        Some(icon) => img(icon)
            .size(px(size))
            .flex_shrink_0()
            .rounded(radius)
            .into_any_element(),
        None => div()
            .size(px(size))
            .flex_shrink_0()
            .flex()
            .items_center()
            .justify_center()
            .rounded(radius)
            .border_1()
            .border_color(theme.border)
            .text_size(px(size * 0.6))
            .font_semibold()
            .text_color(theme.muted_foreground)
            .child(project_initial(name))
            .into_any_element(),
    }
}

/// How many open menus are redrawing themselves, so a test can see that closing
/// one stops it.
#[cfg(test)]
pub(in crate::workspace) mod rail_menu_tickers {
    use std::cell::Cell;

    thread_local! {
        static RUNNING: Cell<isize> = const { Cell::new(0) };
    }

    pub(super) fn started() {
        RUNNING.set(RUNNING.get() + 1);
    }

    pub(super) fn stopped() {
        RUNNING.set(RUNNING.get() - 1);
    }

    pub(in crate::workspace) fn running() -> isize {
        RUNNING.get()
    }
}

/// How wide a collapsed tile's menu is.
pub(super) const RAIL_MENU_WIDTH: f32 = 288.;

/// What a row of a collapsed tile's menu says about itself.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum RowMark {
    None,
    /// It's on screen.
    Current,
    /// It's what its project reopens.
    Last,
}

/// A collapsed tile: a button, so it opens a menu and tests can find it.
pub(super) fn rail_menu_button(
    id: SharedString,
    name: String,
    tooltip: String,
    active: bool,
    theme: &Theme,
) -> Button {
    crate::design::button(id)
        .w(px(design::CONTROL + 4.))
        .h(px(design::CONTROL + 4.))
        .p_0()
        .ghost()
        .accessibility_label(name)
        .tooltip(tooltip)
        .when(active, |b| b.bg(theme.sidebar_accent))
}

/// A collapsed tile's menu before its rows: as wide as drawn, scrolling past
/// most of the window's height, and redrawing while it's open so its spinners
/// turn and its marks keep up with their sessions.
pub(super) fn rail_menu(
    menu: PopupMenu,
    window: &Window,
    cx: &mut Context<PopupMenu>,
) -> PopupMenu {
    cx.spawn(async move |menu, cx| {
        #[cfg(test)]
        rail_menu_tickers::started();
        loop {
            cx.background_executor().timer(design::SPINNER_STEP).await;
            if menu.update(cx, |_, cx| cx.notify()).is_err() {
                break;
            }
        }
        #[cfg(test)]
        rail_menu_tickers::stopped();
    })
    .detach();
    menu.min_w(px(RAIL_MENU_WIDTH))
        .max_w(px(RAIL_MENU_WIDTH))
        .max_h(window.viewport_size().height * 0.8)
        .scrollable(true)
}

/// A row of a collapsed tile's menu: `icon`, `title`, then `trailing`, on the
/// selection fill while marked.
pub(super) fn menu_row(
    icon: AnyElement,
    title: String,
    flag: Option<AnyElement>,
    trailing: Vec<AnyElement>,
    mark: RowMark,
    cx: &App,
) -> Div {
    let theme = cx.theme();
    // From no width of its own: the menu item's wrapper would otherwise grow
    // to the whole title, past the menu's edge, rather than cut it short.
    h_flex()
        .w_0()
        .flex_1()
        .min_w_0()
        .gap_2()
        .items_center()
        .text_sm()
        .when(mark != RowMark::None, |d| {
            d.mx(px(-6.))
                .px(px(6.))
                .h(px(design::COMPACT_CONTROL))
                .rounded(theme.radius)
                .bg(theme.sidebar_accent)
                .font_medium()
        })
        .child(
            div()
                .w(px(design::ROW_ICON))
                .flex_shrink_0()
                .flex()
                .justify_center()
                .child(icon),
        )
        .child(div().flex_1().min_w_0().truncate().child(title))
        .children(flag)
        .child(
            h_flex()
                .flex_shrink_0()
                .gap_1p5()
                .items_center()
                .text_xs()
                .font_normal()
                .text_color(theme.muted_foreground)
                .when(mark == RowMark::Last, |d| d.child("Last view"))
                .when(mark != RowMark::Last, |d| d.children(trailing)),
        )
}

/// A session's row in a collapsed tile's menu, its status kept live while the
/// menu stays open. `title` stands in for the session's own; a `nested` row is
/// a code review, indented under its ticket's.
pub(super) fn session_menu_row(
    session: Entity<Session>,
    title: Option<&'static str>,
    badge: bool,
    flagged: bool,
    mark: RowMark,
    nested: bool,
    workspace: WeakEntity<Workspace>,
) -> PopupMenuItem {
    let opened = session.clone();
    PopupMenuItem::element(move |_, cx| {
        let s = session.read(cx);
        let status = s.status();
        let icon = if status != Status::Idle {
            status_mark(status, cx)
        } else if finished_unseen(s) {
            unseen::finished_mark(cx).into_any_element()
        } else if nested {
            Icon::new(Lucide::CornerDownRight)
                .size(px(design::ROW_ICON))
                .text_color(cx.theme().muted_foreground)
                .into_any_element()
        } else if s.record.is_orchestrator() {
            Icon::new(Lucide::House)
                .size(px(design::ROW_ICON))
                .into_any_element()
        } else if s.record.is_skills_sync() {
            Icon::new(Lucide::GitBranch)
                .size(px(design::ROW_ICON))
                .into_any_element()
        } else {
            let agent = s.record.setup.agent.as_deref().and_then(|id| {
                let hub = crate::agents::try_hub(cx)?;
                Some(hub.read(cx).get(id)?.icon.clone())
            });
            match agent {
                Some(icon) => {
                    crate::agent_picker::agent_icon(icon, px(design::ROW_ICON)).into_any_element()
                }
                None => harness_icon(s.record.setup.harness)
                    .size(px(design::ROW_ICON))
                    .into_any_element(),
            }
        };
        let trailing = if badge && status == Status::NeedsInput {
            review_badge("Review".into(), cx).into_any_element()
        } else {
            crate::text::ago(s.record.updated_at).into_any_element()
        };
        let flag = flagged.then(|| flags::flag_mark(format!("menu-flag-{}", s.id()), cx));
        let id = SharedString::from(format!("rail-menu-session-{}", s.id()));
        let row = menu_row(
            icon,
            title.map_or_else(|| s.record.title.clone(), str::to_string),
            flag,
            vec![trailing],
            mark,
            cx,
        );
        // A marked row already pads its fill.
        match (nested, mark) {
            (false, _) => row,
            (true, RowMark::None) => row.pl(px(NESTED_INDENT)),
            (true, _) => row.pl(px(6. + NESTED_INDENT)),
        }
        .id(id)
        .test_support()
    })
    .on_click(move |_, window, cx| {
        workspace
            .update(cx, |w, cx| w.activate(opened.clone(), window, cx))
            .ok();
    })
}

/// An automation's row in a collapsed tile's menu; `tag` is the picture and
/// name of the project it names.
pub(super) fn automation_menu_row(
    row: AutomationRow,
    tag: Option<(Option<PathBuf>, String)>,
    workspace: WeakEntity<Workspace>,
) -> PopupMenuItem {
    const TAG: f32 = 14.;
    let AutomationRow {
        id,
        session,
        name,
        status,
        next_run,
        last_run,
        active,
        unseen,
        ..
    } = row;
    let row_id = SharedString::from(format!("rail-menu-automation-{id}"));
    let opened = session.clone();
    PopupMenuItem::element(move |_, cx| {
        let status = session
            .as_ref()
            .map_or(status, |session| session.read(cx).status());
        let icon = match status {
            Status::Idle if unseen => unseen::finished_mark(cx).into_any_element(),
            Status::Idle => Icon::new(Lucide::CalendarClock)
                .size(px(design::ROW_ICON))
                .into_any_element(),
            status => status_mark(status, cx),
        };
        let when = match status {
            Status::NeedsInput => review_badge("Review".into(), cx).into_any_element(),
            Status::Idle => next_run
                .map_or_else(|| "Paused".to_string(), crate::text::until)
                .into_any_element(),
            _ => last_run
                .map(crate::text::ago)
                .unwrap_or_default()
                .into_any_element(),
        };
        let picture = tag
            .clone()
            .map(|(icon, name)| project_picture(icon, &name, TAG, px(4.), cx));
        let mut trailing = vec![when];
        trailing.extend(picture);
        menu_row(
            icon,
            name.clone(),
            None,
            trailing,
            if active {
                RowMark::Current
            } else {
                RowMark::None
            },
            cx,
        )
        .id(row_id.clone())
        .test_support()
    })
    .disabled(opened.is_none())
    .on_click(move |_, window, cx| {
        if let Some(session) = &opened {
            workspace
                .update(cx, |w, cx| w.activate(session.clone(), window, cx))
                .ok();
        }
    })
}

/// The name a collapsed tile's menu starts with.
pub(super) fn menu_heading(name: String) -> PopupMenuItem {
    PopupMenuItem::element(move |_, _| div().font_semibold().child(name.clone())).disabled(true)
}

/// A group's heading in a collapsed tile's menu.
pub(super) fn menu_group(label: &'static str, count: usize, hot: bool) -> PopupMenuItem {
    PopupMenuItem::element(move |_, cx| group_label(label, count, hot, cx).mt_0().px_0())
        .disabled(true)
}

/// A group's heading in the panel, with how many it holds: an accent badge
/// for what needs you, muted otherwise.
pub(super) fn group_label(
    label: impl Into<SharedString>,
    count: usize,
    hot: bool,
    cx: &App,
) -> Div {
    let theme = cx.theme();
    let label = label.into();
    h_flex()
        .h(px(design::COMPACT_CONTROL))
        .flex_shrink_0()
        .mt_1()
        .px_2()
        .gap_1p5()
        .items_center()
        .text_xs()
        .font_medium()
        .text_color(theme.muted_foreground)
        .map(|d| match hot {
            true => d
                .child(
                    div()
                        .text_color(theme.foreground)
                        .font_semibold()
                        .child(label),
                )
                .child(review_badge(count.to_string(), cx)),
            false => d.child(label).child(count.to_string()),
        })
}

/// A square rail button showing `icon`, accented while `active`.
fn rail_tile(
    id: &'static str,
    icon: Lucide,
    active: bool,
    theme: &Theme,
    cx: &App,
) -> Stateful<Div> {
    div()
        .id(id)
        .size(px(design::CONTROL + 4.))
        .flex_shrink_0()
        .flex()
        .items_center()
        .justify_center()
        .map(|d| highlight(d, active, theme))
        .child(Icon::new(icon).size(px(18.)).text_color(if active {
            design::brand(cx).accent_text
        } else {
            theme.muted_foreground
        }))
}

/// What a rail menu button shows: `face`, with its status badge in the
/// corner.
pub(super) fn tile_face(face: impl IntoElement, badge: Option<Div>) -> Div {
    div()
        .relative()
        .size_full()
        .flex()
        .items_center()
        .justify_center()
        .child(face)
        .children(badge)
}

/// A rail tile's plain icon.
pub(super) fn tile_icon(icon: Lucide, theme: &Theme) -> Icon {
    Icon::new(icon)
        .size(px(18.))
        .text_color(theme.muted_foreground)
}

impl Workspace {
    /// What adding a project offers, on the rail and in the palette's words.
    pub(super) fn add_project_menu(
        &self,
        cx: &mut Context<Self>,
    ) -> impl Fn(PopupMenu, &mut Window, &mut Context<PopupMenu>) -> PopupMenu + 'static {
        let this = cx.entity().downgrade();
        move |menu, _, _| {
            let (folder, clone, create) = (this.clone(), this.clone(), this.clone());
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
                    .icon(Lucide::FolderPlus)
                    .on_click(move |_, window, cx| {
                        create
                            .update(cx, |this, cx| this.open_new_project_dialog(window, cx))
                            .ok();
                    }),
            )
        }
    }

    /// The collapsed sidebar: Search, then every project and Automations as
    /// tiles that open their menus, names in tooltips, and the appearance and
    /// Settings buttons.
    pub(super) fn render_rail(&mut self, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let brand = design::brand(cx);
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
        let finished = |summary: &Summary| {
            (summary.finished > 0).then(|| {
                div()
                    .absolute()
                    .top(px(3.))
                    .right(px(3.))
                    .size(px(7.))
                    .rounded_full()
                    .bg(theme.success)
            })
        };
        let divider = || {
            div()
                .w(px(design::CONTROL - 8.))
                .h(px(1.))
                .my_1()
                .flex_shrink_0()
                .bg(theme.sidebar_border)
        };
        let automation_open = self.automation_open(cx);
        let open_project = self.open_project(cx).filter(|_| !automation_open);
        let mut list = v_flex().items_center().gap_1().py_2().child(
            rail_tile("rail-search", Lucide::Search, false, theme, cx)
                .tooltip(|window, cx| {
                    gpui_kit::component::tooltip::Tooltip::new("Search").build(window, cx)
                })
                .on_click(cx.listener(|this, _, window, cx| {
                    this.toggle_sidebar(cx);
                    this.sidebar_search
                        .update(cx, |input, cx| input.focus(window, cx));
                })),
        );
        let home_open = self.home_shown();
        list = list.child(
            rail_tile("rail-home", Lucide::LayoutDashboard, home_open, theme, cx)
                .tooltip(|window, cx| {
                    gpui_kit::component::tooltip::Tooltip::new("Home")
                        .action(&crate::OpenHome, None)
                        .build(window, cx)
                })
                .on_click(cx.listener(|this, _, _, cx| this.open_home(cx))),
        );
        let boards_open = self.all_boards_shown();
        list = list.child(
            rail_tile("rail-all-boards", Lucide::Kanban, boards_open, theme, cx)
                .tooltip(|window, cx| {
                    gpui_kit::component::tooltip::Tooltip::new("All Boards")
                        .action(&crate::OpenAllBoards, None)
                        .build(window, cx)
                })
                .on_click(cx.listener(|this, _, _, cx| this.open_all_boards(cx))),
        );
        list = list.child(divider());
        for project in &self.sorted_projects() {
            let id = project.id.clone();
            let summary = self.project_summary(&id, cx);
            let picture = project_picture(
                self.project_icon(&id),
                &project.name,
                design::CONTROL - 8.,
                theme.radius,
                cx,
            );
            let tile_id = SharedString::from(format!("rail-project-{id}"));
            let tooltip = summary.tooltip(&project.name);
            let active = open_project.as_deref() == Some(id.as_str());
            list = list.child(
                div()
                    .id(SharedString::from(format!("rail-tile-{id}")))
                    .child(
                        rail_menu_button(tile_id, project.name.clone(), tooltip, active, theme)
                            .child(tile_face(
                                picture,
                                badge(summary.status).or_else(|| finished(&summary)),
                            ))
                            .dropdown_menu_with_anchor(
                                Anchor::LeftCenter,
                                self.project_views_menu(id.clone(), cx),
                            ),
                    )
                    .context_menu(self.project_menu(project, cx)),
            );
        }
        list = list
            .child(
                crate::design::button("add-project")
                    .icon(IconName::Plus)
                    .w(px(design::CONTROL + 4.))
                    .h(px(design::CONTROL + 4.))
                    .p_0()
                    .ghost()
                    .tooltip("Add project")
                    .dropdown_menu(self.add_project_menu(cx)),
            )
            .child(divider());
        let automations = self.automations_summary(cx);
        list = list.child(
            rail_menu_button(
                "rail-automations".into(),
                "Automations".into(),
                automations.tooltip("Automations"),
                automation_open,
                theme,
            )
            .child(tile_face(
                tile_icon(Lucide::CalendarClock, theme),
                badge(automations.status).or_else(|| finished(&automations)),
            ))
            .dropdown_menu_with_anchor(Anchor::LeftCenter, self.automations_menu(cx)),
        );
        list = list.child(self.render_remote_tile(&badge, theme, cx));

        v_flex()
            .w(px(design::SIDEBAR_RAIL))
            .h_full()
            .bg(theme.sidebar)
            .flex_shrink_0()
            .items_center()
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
                    .child(self.appearance_button(theme))
                    .child(self.settings_button(cx)),
            )
            .into_any_element()
    }
}
