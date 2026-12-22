//! The menus of the tree's rows: a project's, a session's and an
//! automation's.

use super::*;

impl Workspace {
    /// A collapsed project tile's menu: everything its panel would list, for
    /// going straight to one of them. Built each time the menu opens.
    pub(super) fn project_views_menu(
        &self,
        project_id: String,
        cx: &mut Context<Self>,
    ) -> impl Fn(PopupMenu, &mut Window, &mut Context<PopupMenu>) -> PopupMenu + 'static {
        let this = cx.entity().downgrade();
        move |menu, window, cx| {
            let Some(workspace) = this.upgrade() else {
                return menu;
            };
            let w = workspace.read(cx);
            let Some(name) = w.project(&project_id).map(|p| p.name.clone()) else {
                return menu;
            };
            let groups = w.project_groups(&project_id, cx);
            let automations: Vec<AutomationRow> = w
                .automation_groups(Some(&project_id), cx)
                .into_rows()
                .collect();
            let on_board = w.settings.ui.active_board.as_deref() == Some(project_id.as_str());
            let in_view = w.open_project(cx).as_deref() == Some(project_id.as_str());
            let last = w.settings.ui.project_last_session.get(&project_id).cloned();
            let active = w.active.clone().filter(|_| !on_board);
            // What the menu marks: what's on screen, or what the project
            // showed last while it's another project's turn.
            let mark = |session: &Entity<Session>, cx: &App| {
                if active.as_ref() == Some(session) {
                    RowMark::Current
                } else if !in_view && last.as_deref() == Some(session.read(cx).id()) {
                    RowMark::Last
                } else {
                    RowMark::None
                }
            };
            let rows = |w: &Workspace, rows: &[ProjectRow], badge: bool, cx: &App| {
                listed(rows)
                    .map(|row| {
                        session_menu_row(
                            row.session.clone(),
                            row.nested.then_some("Code review"),
                            badge,
                            w.session_flagged(row.session.read(cx)),
                            mark(&row.session, cx),
                            row.nested,
                            this.clone(),
                        )
                    })
                    .collect::<Vec<_>>()
            };
            let board = {
                let (this, id) = (this.clone(), project_id.clone());
                PopupMenuItem::element(move |_, cx| {
                    let mark = if on_board {
                        RowMark::Current
                    } else {
                        RowMark::None
                    };
                    menu_row(
                        Icon::new(Lucide::Columns3)
                            .size(px(design::ROW_ICON))
                            .into_any_element(),
                        "Kanban".to_string(),
                        None,
                        Vec::new(),
                        mark,
                        cx,
                    )
                    .id("rail-menu-kanban")
                    .test_support()
                })
                .on_click(move |_, _, cx| {
                    this.update(cx, |w, cx| w.open_board(&id, cx)).ok();
                })
            };
            let top = groups
                .orchestrator
                .as_ref()
                .map(|o| rows(w, &[ProjectRow::plain(o.clone())], true, cx))
                .unwrap_or_default();
            // A section counts tickets, their code reviews with them.
            let sections = [
                (
                    "Needs you",
                    true,
                    groups.needs_you.len(),
                    rows(w, &groups.needs_you, false, cx),
                ),
                (
                    "Working",
                    false,
                    groups.working.len(),
                    rows(w, &groups.working, true, cx),
                ),
                (
                    "Finished",
                    false,
                    groups.finished.len(),
                    rows(w, &groups.finished, true, cx),
                ),
                (
                    "Idle",
                    false,
                    groups.idle.len(),
                    rows(w, &groups.idle, true, cx),
                ),
            ];
            let review = automations
                .iter()
                .filter(|row| row.status == Status::NeedsInput)
                .count();
            let automation_count = automations.len();
            let mut menu = rail_menu(menu, window, cx)
                .item(menu_heading(name))
                .item(board);
            for row in top {
                menu = menu.item(row);
            }
            for (label, hot, count, rows) in sections {
                if rows.is_empty() {
                    continue;
                }
                menu = menu.item(menu_group(label, count, hot));
                for row in rows {
                    menu = menu.item(row);
                }
            }
            if automation_count > 0 {
                menu = menu.separator();
            }
            if automation_count > 0 {
                let label = match review {
                    0 => format!("Automations ({automation_count})"),
                    n => format!("Automations ({n} Review)"),
                };
                let this = this.clone();
                let id = project_id.clone();
                menu = menu.submenu(label, window, cx, move |menu, _, cx| {
                    let Some(workspace) = this.upgrade() else {
                        return menu;
                    };
                    let groups = workspace.read(cx).automation_groups(Some(&id), cx);
                    let menu = menu.min_w(px(RAIL_MENU_WIDTH)).max_w(px(RAIL_MENU_WIDTH));
                    groups.into_rows().fold(menu, |menu, row| {
                        menu.item(automation_menu_row(row, None, this.clone()))
                    })
                });
            }
            menu
        }
    }

    /// The collapsed Automations tile's menu: every automation by what it's up
    /// to, and the skills sync chat. Built each time the menu opens.
    pub(super) fn automations_menu(
        &self,
        cx: &mut Context<Self>,
    ) -> impl Fn(PopupMenu, &mut Window, &mut Context<PopupMenu>) -> PopupMenu + 'static {
        let this = cx.entity().downgrade();
        move |menu, window, cx| {
            let Some(workspace) = this.upgrade() else {
                return menu;
            };
            let w = workspace.read(cx);
            let groups = w.automation_groups(None, cx);
            let skills_sync = w.skills_sync_session(cx);
            let tag = |row: &AutomationRow| {
                row.project_id
                    .as_deref()
                    .and_then(|id| w.project(id))
                    .map(|p| (w.project_icon(&p.id), p.name.clone()))
            };
            let section = |rows: Vec<AutomationRow>| {
                rows.into_iter()
                    .map(|row| {
                        let tag = tag(&row);
                        automation_menu_row(row, tag, this.clone())
                    })
                    .collect::<Vec<_>>()
            };
            let sections = [
                ("Needs you", true, section(groups.needs_you)),
                ("Running", false, section(groups.running)),
                ("Scheduled", false, section(groups.scheduled)),
                ("Paused", false, section(groups.paused)),
            ];
            let background = skills_sync.map(|session| {
                let flagged = w.session_flagged(session.read(cx));
                session_menu_row(
                    session,
                    Some("Skills sync"),
                    true,
                    flagged,
                    RowMark::None,
                    false,
                    this.clone(),
                )
            });
            let empty = sections.iter().all(|(_, _, rows)| rows.is_empty()) && background.is_none();
            let mut menu = rail_menu(menu, window, cx).item(menu_heading("Automations".into()));
            if empty {
                menu = menu.item(
                    PopupMenuItem::element(|_, cx| {
                        div()
                            .text_xs()
                            .text_color(cx.theme().muted_foreground)
                            .child("Schedule an agent to run on its own")
                    })
                    .disabled(true),
                );
            }
            for (label, hot, rows) in sections {
                if rows.is_empty() {
                    continue;
                }
                menu = menu.item(menu_group(label, rows.len(), hot));
                for row in rows {
                    menu = menu.item(row);
                }
            }
            if let Some(row) = background {
                menu = menu.item(menu_group("Background", 1, false)).item(row);
            }
            menu
        }
    }

    /// The actions offered for a project, both in its `⋯` menu and on right-click.
    pub(in crate::workspace) fn project_menu(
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

    /// A project session's context menu: Flag or Unflag, then a ticket's
    /// worktree (copy its branch or path, open it in an editor), then Delete for
    /// all but the Orchestrator, disabled for `delete_reason`, and Reset for
    /// the Orchestrator, disabled while the project merges. A code review,
    /// which goes with its ticket, leads to the ticket in place of Delete.
    pub(super) fn session_menu(
        &self,
        session: &Entity<Session>,
        delete_reason: Option<&'static str>,
        cx: &mut Context<Self>,
    ) -> impl Fn(PopupMenu, &mut Window, &mut Context<PopupMenu>) -> PopupMenu + 'static {
        let (flagged, toggle) = self.session_flag_toggle(session, cx);
        let s = session.read(cx);
        let orchestrator = self.session_is_orchestrator(s);
        let delete = (!orchestrator).then_some(if s.record.ticket.is_some() {
            "Delete"
        } else {
            "Delete session…"
        });
        let merging = orchestrator
            && s.record
                .project_id
                .as_deref()
                .is_some_and(|p| self.other_merge_running(p, None));
        let review = self.review_ticket(&s.record).map(|ticket| {
            let open = self.ticket_session(ticket, cx).is_some();
            (ticket.id.clone(), open, s.record.project_id.clone())
        });
        let checkout = self.session_checkout(s);
        let this = cx.entity().downgrade();
        let session = session.clone();
        move |menu, _, cx| {
            let menu = menu
                .item(flags::flag_menu_item(flagged, toggle.clone()))
                .separator();
            let menu = match &checkout {
                Some(checkout) => checkout.add_to(menu),
                None => menu,
            };
            if let Some((ticket, open, project)) = &review {
                let (this, ticket) = (this.clone(), ticket.clone());
                let board = this.clone();
                let menu = menu.item(
                    PopupMenuItem::new("Open ticket conversation")
                        .icon(Icon::new(Lucide::MessageSquare))
                        .disabled(!open)
                        .on_click(move |_, window, cx| {
                            this.update(cx, |this, cx| this.open_ticket(&ticket, window, cx))
                                .ok();
                        }),
                );
                let Some(project) = project.clone() else {
                    return menu;
                };
                return menu.item(
                    PopupMenuItem::new("Show on Kanban")
                        .icon(Icon::new(Lucide::Columns3))
                        .on_click(move |_, _, cx| {
                            board
                                .update(cx, |this, cx| this.open_board(&project, cx))
                                .ok();
                        }),
                );
            }
            let (this, session) = (this.clone(), session.clone());
            let Some(label) = delete else {
                return menu.item(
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
            menu.item(
                crate::design::danger_menu_item(
                    label,
                    delete_reason.is_some(),
                    delete_reason.map(SharedString::from),
                    cx,
                )
                .on_click(move |_, window, cx| {
                    this.update(cx, |this, cx| {
                        this.delete_session(session.clone(), window, cx)
                    })
                    .ok();
                }),
            )
        }
    }

    /// An automation's context menu: Run now, Pause or Resume, Flag or Unflag
    /// while it has a session, then its settings.
    pub(super) fn automation_menu(
        &self,
        id: &str,
        session: Option<&Entity<Session>>,
        enabled: bool,
        cx: &mut Context<Self>,
    ) -> impl Fn(PopupMenu, &mut Window, &mut Context<PopupMenu>) -> PopupMenu + 'static {
        let flag = session.map(|session| self.session_flag_toggle(session, cx));
        let this = cx.entity().downgrade();
        let id = id.to_string();
        move |menu, _, _| {
            let action = |f: fn(&mut Workspace, &str, &mut Window, &mut Context<Workspace>)| {
                let (this, id) = (this.clone(), id.clone());
                move |_: &ClickEvent, window: &mut Window, cx: &mut App| {
                    this.update(cx, |this, cx| f(this, &id, window, cx)).ok();
                }
            };
            let menu = menu
                .item(
                    PopupMenuItem::new("Run now")
                        .icon(Icon::new(Lucide::Play))
                        .on_click(action(Workspace::run_automation_now)),
                )
                .item(if enabled {
                    PopupMenuItem::new("Pause")
                        .icon(Icon::new(Lucide::Pause))
                        .on_click(action(|this, id, window, cx| {
                            this.set_automation_enabled(id, false, window, cx)
                        }))
                } else {
                    PopupMenuItem::new("Resume")
                        .icon(Icon::new(Lucide::Play))
                        .on_click(action(|this, id, window, cx| {
                            this.set_automation_enabled(id, true, window, cx)
                        }))
                });
            let menu = match &flag {
                Some((flagged, toggle)) => {
                    menu.item(flags::flag_menu_item(*flagged, toggle.clone()))
                }
                None => menu,
            };
            menu.separator().item(
                PopupMenuItem::new("Automation settings…")
                    .icon(IconName::Settings)
                    .on_click(action(|this, id, window, cx| {
                        this.open_automation_dialog(Some(id.to_string()), window, cx)
                    })),
            )
        }
    }
}
