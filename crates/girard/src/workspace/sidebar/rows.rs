//! The tree's rows: projects, sessions, automations and their folds.

use super::*;

/// A status slot's mark, which differs in shape as well as color: an accent
/// spinner while working, an accent ring while waiting for you, a danger dot
/// on error, and nothing when idle.
pub(in crate::workspace) fn status_mark(status: Status, cx: &App) -> AnyElement {
    let brand = design::brand(cx);
    let dot = crate::design::dot(7.);
    match status {
        Status::Working => design::stepped_spinner(brand.accent).into_any_element(),
        Status::NeedsInput => design::waiting_ring(cx).into_any_element(),
        Status::Error => dot.bg(cx.theme().danger).into_any_element(),
        Status::Idle => dot.into_any_element(),
    }
}

/// The badge that takes a row's age slot while a session waits for you.
pub(in crate::workspace) fn review_badge(label: String, cx: &App) -> Div {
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

/// A full-width button in the panel's empty states, its icon and label at the
/// start.
pub(super) fn panel_action(id: &'static str, label: &'static str, icon: impl Into<Icon>) -> Button {
    crate::design::button(id)
        .secondary()
        .small()
        .w_full()
        .justify_start()
        .accessibility_label(label)
        .child(
            h_flex()
                .w_full()
                .gap_2()
                .child(icon.into().size(px(design::ROW_ICON)))
                .child(label),
        )
}

/// A row's or tile's fill: the accent while `on`, a faint one under the
/// pointer otherwise.
pub(in crate::workspace) fn highlight(
    row: Stateful<Div>,
    on: bool,
    theme: &Theme,
) -> Stateful<Div> {
    row.rounded(theme.radius)
        .cursor_pointer()
        .when(on, |d| d.bg(theme.sidebar_accent))
        .when(!on, |d| {
            d.hover(|d| d.bg(theme.sidebar_accent.opacity(0.5)))
        })
}

/// A place at the top of the tree, such as Home or All Boards: its icon
/// and name, and a short note on the right.
pub(in crate::workspace) fn place_row(
    id: &'static str,
    icon: Lucide,
    label: &'static str,
    note: Option<String>,
    selected: bool,
    theme: &Theme,
    cx: &App,
) -> Stateful<Div> {
    h_flex()
        .id(id)
        .h(px(design::CONTROL))
        .flex_shrink_0()
        .w_full()
        .gap_2()
        .px_2()
        .text_sm()
        .map(|d| highlight(d, selected, theme))
        .when(selected, |d| {
            d.text_color(theme.sidebar_accent_foreground)
                .font_semibold()
        })
        .child(
            Icon::new(icon)
                .size(px(design::ROW_ICON))
                .text_color(if selected {
                    design::brand(cx).accent_text
                } else {
                    theme.muted_foreground
                }),
        )
        .child(div().flex_1().min_w_0().truncate().child(label))
        .when_some(note, |d, note| {
            d.child(
                div()
                    .flex_shrink_0()
                    .text_xs()
                    .font_medium()
                    .text_color(theme.muted_foreground)
                    .child(note),
            )
        })
}

impl Workspace {
    /// A project's row in the tree, which opens its board and unfolds it; its
    /// chevron only folds. It says what its sessions (`groups`) are up to, and
    /// offers the project's actions on hover.
    pub(super) fn render_project_row(
        &mut self,
        id: &str,
        groups: &ProjectGroups,
        theme: &Theme,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let summary = sessions_summary(groups, cx);
        self.sidebar_spinning |= summary.working > 0;
        let Some(project) = self.project(id) else {
            return Empty.into_any_element();
        };
        let id = id.to_string();
        let selected = self.settings.ui.active_board.as_deref() == Some(id.as_str());
        let open = self.project_unfolded(&id);
        let renaming = self
            .renaming_project
            .as_ref()
            .filter(|(renamed, _, _)| *renamed == id)
            .map(|(_, name, _)| name.clone());
        let group = SharedString::from(format!("project-{id}"));
        let chevron = crate::motion::chevron(
            SharedString::from(format!("project-chevron-{id}")),
            open,
            window,
            cx,
        );
        let fold = {
            let id = id.clone();
            crate::design::compact_button(SharedString::from(format!("project-fold-{id}")))
                .child(chevron.size(px(12.)).text_color(theme.muted_foreground))
                .xsmall()
                .ghost()
                .w(px(TREE_FOLD))
                .h(px(TREE_FOLD))
                .min_w(px(TREE_FOLD))
                .p_0()
                .accessibility_label(format!(
                    "{} {}",
                    if open { "Fold" } else { "Unfold" },
                    project.name
                ))
                .on_click(cx.listener(move |this, _, _, cx| {
                    cx.stop_propagation();
                    this.toggle_project_fold(&id, cx);
                }))
        };
        let waiting = summary.waiting + summary.failed;
        let brand = design::brand(cx);
        let status = h_flex()
            .gap_1p5()
            .items_center()
            .group_hover(group.clone(), |d| d.invisible())
            .when(summary.working > 0, |d| {
                d.child(design::stepped_spinner(brand.accent).size(px(12.)))
            })
            // Unfolded, what finished or waits for you is listed below.
            .when(summary.finished > 0 && !open, |d| {
                d.child(
                    h_flex()
                        .gap_0p5()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(unseen::finished_mark(cx).size(px(12.)))
                        .child(summary.finished.to_string()),
                )
            })
            .when(waiting > 0 && !open, |d| {
                d.child(review_badge(waiting.to_string(), cx))
            });
        // Its menu opens from the button without the row opening the board.
        let actions = div()
            .absolute()
            .right_0()
            .invisible()
            .group_hover(group.clone(), |d| d.visible())
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(
                crate::design::compact_button(SharedString::from(format!("project-actions-{id}")))
                    .icon(IconName::Ellipsis)
                    .xsmall()
                    .ghost()
                    .tooltip("Project actions")
                    .dropdown_menu(self.project_menu(project, cx)),
            );
        let name = match renaming {
            // Clicks in the field place the caret, not open the board.
            Some(name) => div()
                .flex_1()
                .min_w_0()
                .h(px(design::COMPACT_CONTROL))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .child(name),
            None => div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_sm()
                .font_semibold()
                .child(project.name.clone()),
        };
        let row = h_flex()
            .id(group.clone())
            .group(group)
            .h(px(design::CONTROL))
            .flex_shrink_0()
            .w_full()
            .gap(px(TREE_GAP))
            .pl(px(TREE_GAP))
            .pr_1()
            .map(|d| highlight(d, selected, theme))
            .when(selected, |d| d.text_color(theme.sidebar_accent_foreground))
            .child(fold)
            .child(project_picture(
                self.project_icon(&id),
                &project.name,
                design::ROW_ICON,
                px(4.),
                cx,
            ))
            .child(name)
            .child(
                div()
                    .relative()
                    .flex()
                    .items_center()
                    .justify_end()
                    .min_w(px(design::COMPACT_CONTROL))
                    .flex_shrink_0()
                    .child(status)
                    .child(actions),
            )
            .on_click(cx.listener({
                let id = id.clone();
                move |this, _, _, cx| this.open_board(&id, cx)
            }))
            .test_support();
        div()
            .id(SharedString::from(format!("project-row-{id}")))
            .child(row)
            .context_menu(self.project_menu(project, cx))
            .into_any_element()
    }

    /// What an unfolded project lists under its row: its Orchestrator, what
    /// waits for you (at the top of the tree as well), then what's working or
    /// idle. `on_top` holds the sessions the top lists.
    pub(super) fn render_project_rows(
        &mut self,
        groups: &ProjectGroups,
        on_top: &HashSet<EntityId>,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> Div {
        let rows = tree_rows(groups);
        let mut list = v_flex().relative().gap_0p5().pl(px(TREE_INDENT)).child(
            div()
                .absolute()
                .top_0()
                .bottom_0()
                .left(px(TREE_GAP + TREE_FOLD / 2.))
                .w(px(1.))
                .bg(theme.sidebar_border),
        );
        if rows.is_empty() {
            list = list.child(
                div()
                    .px_2()
                    .py_1()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child("No sessions"),
            );
        }
        let finished: Vec<_> = groups.finished.iter().map(|r| r.session.clone()).collect();
        let idle = groups.idle.first().map(|row| row.session.clone());
        for row in &rows {
            if finished.first() == Some(&row.session) {
                list = list.child(self.finished_label(finished.clone(), cx));
            } else if !finished.is_empty() && idle.as_ref() == Some(&row.session) {
                list = list.child(group_label("Idle", groups.idle.len(), false, cx));
            }
            let twice = on_top.contains(&row.session.entity_id());
            list = list.child(self.render_listed_row(
                row,
                RowPlace::Below,
                twice,
                true,
                None,
                theme,
                cx,
            ));
        }
        list
    }

    /// The heading of what finished unseen in a project.
    pub(super) fn finished_label(
        &self,
        sessions: Vec<Entity<Session>>,
        cx: &mut Context<Self>,
    ) -> Div {
        let id = sessions.first().map_or(0, |s| s.entity_id().as_u64());
        group_label("Finished", sessions.len(), false, cx)
            .pr_0()
            .child(div().flex_1())
            .child(
                crate::design::compact_button(("mark-seen", id))
                    .label("Mark as seen")
                    .ghost()
                    .text_color(cx.theme().muted_foreground)
                    .on_click(cx.listener(move |this, _, _, cx| this.mark_seen(&sessions, cx))),
            )
    }

    /// Every automation that isn't waiting for you, and the skills sync chat,
    /// folded away at the foot of the tree. Folded, it still shows the one
    /// that's open.
    pub(super) fn render_automations_fold(
        &mut self,
        groups: AutomationGroups,
        skills_sync: Option<Entity<Session>>,
        theme: &Theme,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let open = self.settings.ui.automations_unfolded;
        let none = groups.needs_you.is_empty();
        let skills_sync = skills_sync.filter(|s| urgency(s.read(cx).status()) < 2);
        let rows: Vec<AutomationRow> = groups
            .running
            .into_iter()
            .chain(groups.scheduled)
            .chain(groups.paused)
            .collect();
        let count = rows.len() + usize::from(skills_sync.is_some());
        let toggle = self
            .fold_row(
                "tree-automations".into(),
                "Automations",
                open,
                div().text_xs().child(count.to_string()).into_any_element(),
                window,
                cx,
            )
            .on_click(cx.listener(|this, _, _, cx| {
                this.settings.ui.automations_unfolded = !this.settings.ui.automations_unfolded;
                this.save_settings();
                cx.notify();
            }));
        let mut fold = v_flex().gap_0p5().child(
            h_flex()
                .gap_1()
                .items_center()
                .child(div().flex_1().min_w_0().child(toggle))
                .child(
                    crate::design::compact_button("tree-add-automation")
                        .icon(IconName::Plus)
                        .xsmall()
                        .ghost()
                        .tooltip("New automation")
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.open_automation_dialog(None, window, cx)
                        })),
                ),
        );
        let t = crate::motion::progress(
            "automations-unfold",
            open,
            crate::motion::normal(cx),
            window,
            cx,
        );
        if count == 0 && none && t > 0. {
            let empty = v_flex()
                .gap_1()
                .pl(px(TREE_INDENT))
                .child(
                    div()
                        .px_2()
                        .py_1()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child("Schedule an agent to run on its own"),
                )
                .child(
                    panel_action("automations-empty-add", "New automation", IconName::Plus)
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.open_automation_dialog(None, window, cx)
                        })),
                );
            return fold.child(crate::motion::unfold(
                "automations-empty",
                t,
                empty.into_any_element(),
            ));
        }
        let mut unfolding = Unfolding::new(t);
        for row in rows
            .into_iter()
            .filter(|row| row.active || row.unseen || unfolding.draws())
        {
            self.sidebar_spinning |= row.status == Status::Working;
            let folds = !row.active && !row.unseen;
            let id = SharedString::from(format!("automation-unfold-{}", row.id));
            let row = div()
                .pl(px(TREE_INDENT))
                .child(self.render_automation_row(row, true, theme, cx))
                .into_any_element();
            fold = fold.child(if folds {
                crate::motion::unfold(id, t, row)
            } else {
                row
            });
        }
        if let Some(session) = skills_sync {
            let active = self.active.as_ref() == Some(&session);
            if active || unfolding.draws() {
                self.sidebar_spinning |= session.read(cx).status() == Status::Working;
                let row = div()
                    .pl(px(TREE_INDENT))
                    .child(self.render_skills_sync_row(session, theme, cx))
                    .into_any_element();
                fold = fold.child(if active {
                    row
                } else {
                    crate::motion::unfold("skills-sync-unfold", t, row)
                });
            }
        }
        fold
    }

    /// An automation's row: its mark while it runs or waits for you, and when
    /// it runs next, which give way to Run now and settings on hover. `tagged`
    /// names its project, for the list that mixes them.
    pub(super) fn render_automation_row(
        &self,
        row: AutomationRow,
        tagged: bool,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let tooltip = row.tooltip();
        let AutomationRow {
            id,
            project_id,
            session,
            name,
            active,
            status,
            next_run,
            last_run,
            enabled,
            flagged,
            unseen,
        } = row;
        let settings_id = id.clone();
        let run_id = id.clone();
        let menu = self.automation_menu(&id, session.as_ref(), enabled, cx);
        let flag = flagged.then(|| flags::flag_mark(format!("flag-automation-{id}"), cx));
        const TAG: f32 = 14.;
        let tag = project_id
            .as_deref()
            .filter(|_| tagged)
            .and_then(|id| self.project(id))
            .map(|project| {
                project_picture(
                    self.project_icon(&project.id),
                    &project.name,
                    TAG,
                    px(4.),
                    cx,
                )
            });
        let group = SharedString::from(format!("automation-{id}"));
        h_flex()
            .id(group.clone())
            .group(group.clone())
            .h(px(design::CONTROL))
            .tooltip(move |window, cx| {
                gpui_kit::component::tooltip::Tooltip::new(tooltip.clone()).build(window, cx)
            })
            .gap_2()
            .pl_2()
            .pr_1()
            .flex_shrink_0()
            .map(|d| highlight(d, active, theme))
            .child(
                div()
                    .w(px(design::ROW_ICON))
                    .flex_shrink_0()
                    .flex()
                    .justify_center()
                    .child(match status {
                        Status::Idle if unseen => unseen::finished_mark(cx).into_any_element(),
                        Status::Idle => Icon::new(Lucide::CalendarClock)
                            .size(px(design::ROW_ICON))
                            .text_color(theme.muted_foreground)
                            .into_any_element(),
                        status => status_mark(status, cx),
                    }),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .text_sm()
                    .truncate()
                    .child(self.titled(name, theme, cx)),
            )
            .children(flag)
            // Toggle visibility, not display, as a session row does.
            .child(
                div()
                    .relative()
                    .flex()
                    .items_center()
                    .justify_end()
                    .min_w(px(2. * design::COMPACT_CONTROL))
                    .flex_shrink_0()
                    .child(
                        h_flex()
                            .gap_1p5()
                            .pr_1()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .group_hover(group.clone(), |d| d.invisible())
                            .map(|d| match status {
                                Status::NeedsInput => d.child(review_badge("Review".into(), cx)),
                                Status::Idle => d.child(match next_run {
                                    Some(at) => crate::text::until(at),
                                    None => "Paused".into(),
                                }),
                                _ => d.children(last_run.map(crate::text::ago)),
                            })
                            .children(tag),
                    )
                    .child(
                        h_flex()
                            .absolute()
                            .right_0()
                            .invisible()
                            .group_hover(group, |d| d.visible())
                            .child(
                                crate::design::compact_button(SharedString::from(format!(
                                    "automation-run-{id}"
                                )))
                                .icon(Lucide::Play)
                                .xsmall()
                                .ghost()
                                .tooltip("Run now")
                                .on_click(cx.listener(
                                    move |this, _, window, cx| {
                                        cx.stop_propagation();
                                        this.run_automation_now(&run_id, window, cx);
                                    },
                                )),
                            )
                            .child(
                                crate::design::compact_button(SharedString::from(format!(
                                    "automation-settings-{id}"
                                )))
                                .icon(IconName::Settings)
                                .xsmall()
                                .ghost()
                                .tooltip("Automation settings")
                                .on_click(cx.listener(
                                    move |this, _, window, cx| {
                                        cx.stop_propagation();
                                        this.open_automation_dialog(
                                            Some(settings_id.clone()),
                                            window,
                                            cx,
                                        );
                                    },
                                )),
                            ),
                    ),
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
    pub(super) fn render_skills_sync_row(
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
            move |menu: PopupMenu, _: &mut Window, cx: &mut Context<PopupMenu>| {
                let (this, session) = (this.clone(), session.clone());
                menu.item(flags::flag_menu_item(flag.0, flag.1.clone()))
                    .separator()
                    .item(
                        crate::design::danger_menu_item("Delete chat", false, None, cx).on_click(
                            move |_, window, cx| {
                                this.update(cx, |this, cx| {
                                    this.delete_session(session.clone(), window, cx)
                                })
                                .ok();
                            },
                        ),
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
            .map(|d| highlight(d, active, theme))
            .child(
                div()
                    .w(px(design::ROW_ICON))
                    .flex_shrink_0()
                    .flex()
                    .justify_center()
                    .child(match status {
                        Status::Idle => Icon::new(Lucide::GitBranch)
                            .size(px(design::ROW_ICON))
                            .text_color(theme.muted_foreground)
                            .into_any_element(),
                        status => status_mark(status, cx),
                    }),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .text_sm()
                    .truncate()
                    .child(self.titled("Skills sync".into(), theme, cx)),
            )
            .children(flag)
            .child(
                h_flex()
                    .min_w(px(44.))
                    .flex_shrink_0()
                    .justify_end()
                    .when(status == Status::NeedsInput, |d| {
                        d.child(review_badge("Review".into(), cx))
                    }),
            )
            .on_click(
                cx.listener(move |this, _, window, cx| this.activate(session.clone(), window, cx)),
            )
            .context_menu(menu)
            .into_any_element()
    }

    /// A row that folds a group of the panel away, with `trailing` where a
    /// session row has its age.
    pub(super) fn fold_row(
        &self,
        id: String,
        label: &'static str,
        open: bool,
        trailing: AnyElement,
        window: &mut Window,
        cx: &mut App,
    ) -> Button {
        let chevron =
            crate::motion::chevron(SharedString::from(format!("{id}-fold")), open, window, cx);
        crate::design::button(SharedString::from(id))
            .ghost()
            .small()
            .w_full()
            .justify_start()
            .accessibility_label(format!("{} {label}", if open { "Hide" } else { "Show" }))
            .child(
                h_flex()
                    .w_full()
                    .gap_2()
                    .text_color(cx.theme().muted_foreground)
                    .child(chevron.size(px(design::ROW_ICON)))
                    .child(div().flex_1().min_w_0().truncate().child(label))
                    .child(trailing),
            )
    }

    /// A session's row at `place` in the tree, keeping the spinner turning
    /// while it works. `twice` says the tree draws it at the other place as
    /// well. `badge` says it waits for you with a Review badge in place of its
    /// age, for a row outside the group that says so already. A nested row is
    /// a code review, indented under its ticket's. A `tag` names its project
    /// in place of its age, for the list that mixes them.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn render_listed_row(
        &mut self,
        row: &ListedRow,
        place: RowPlace,
        twice: bool,
        badge: bool,
        tag: Option<SharedString>,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let ListedRow { session, nested } = row;
        let nested = *nested;
        let s = session.read(cx);
        self.sidebar_spinning |= s.status() == Status::Working;
        // Of two copies, only the one it was opened from is filled.
        let active = self.active.as_ref() == Some(session)
            && (!twice || self.picked_place(session) == place);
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
        // The accent means "live": a spinner while working, a ring when the
        // session waits for you. Idle sessions show who is behind them.
        let indicator = (status != Status::Idle)
            .then(|| status_mark(status, cx))
            .or_else(|| finished_unseen(s).then(|| unseen::finished_mark(cx).into_any_element()));
        let needs_input = badge && status == Status::NeedsInput;
        let id = s.id().to_string();
        let prefix = match place {
            RowPlace::Top => "top-",
            RowPlace::Below => "",
        };
        let wakeups = self.wakeup_indicator(&id, cx);
        let computer_use = crate::computer_use::indicator::sidebar_mark(&id, cx);
        let menu = self.session_menu(session, delete_reason, cx);
        let s = session.read(cx);
        let flag = self
            .session_flagged(s)
            .then(|| flags::flag_mark(format!("flag-{prefix}{id}"), cx));
        let title = if nested {
            "Code review".to_string()
        } else {
            s.record.title.clone()
        };
        // A code review goes with its ticket, and the Orchestrator is reset
        // rather than deleted.
        let deletable = !self.session_is_orchestrator(s) && self.review_ticket(&s.record).is_none();
        // A search lists Done tickets among the rest, so it says which they are.
        let age = if s.record.ticket == Some(crate::session::TicketPhase::Done)
            && !self.sidebar_query(cx).is_empty()
        {
            "Done".to_string()
        } else {
            crate::text::ago(s.record.updated_at)
        };
        // The two copies of a row go by ids and hover groups of their own.
        let key = format!("{prefix}{}", session.entity_id().as_u64());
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
            .pl(px(if nested { 8. + NESTED_INDENT } else { 8. }))
            .pr_1()
            .map(|d| highlight(d, active, theme))
            .when(active, |d| d.text_color(theme.sidebar_accent_foreground))
            .child(if let Some(indicator) = indicator {
                div()
                    .w(px(design::ROW_ICON))
                    .flex_shrink_0()
                    .flex()
                    .justify_center()
                    .child(indicator)
                    .into_any_element()
            } else if nested {
                Icon::new(Lucide::CornerDownRight)
                    .size(px(design::ROW_ICON))
                    .flex_shrink_0()
                    .text_color(theme.muted_foreground)
                    .into_any_element()
            } else if s.record.project_orchestrator {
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
                    .child(self.titled(title.to_string(), theme, cx)),
            )
            .children(flag)
            .children(computer_use)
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
                            .when(deletable, |d| {
                                d.group_hover(group.clone(), |d| d.invisible())
                            })
                            .map(|d| {
                                if needs_input {
                                    d.child(review_badge("Review".into(), cx))
                                } else {
                                    d.text_xs()
                                        .text_color(theme.muted_foreground)
                                        .max_w(px(TAG_MAX_WIDTH))
                                        .truncate()
                                        .child(tag.unwrap_or_else(|| age.into()))
                                }
                            }),
                    )
                    .when(deletable, |d| {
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
                move |this, _, window, cx| this.activate_row(session.clone(), place, window, cx)
            }))
            .context_menu(menu)
            .into_any_element()
    }
}
