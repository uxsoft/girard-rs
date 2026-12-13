use super::{keys::card_key_of, *};
use crate::design::px;
use crate::session::CardKey;

impl Workspace {
    /// Opens the context window breakdown, asking the harness for it fresh.
    fn render_context_button(
        &mut self,
        session: &Entity<Session>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let panel = match &self.context_panel {
            Some(panel) if panel.read(cx).session() == session => panel.clone(),
            _ => {
                let panel = cx.new(|cx| ContextPanel::new(session.clone(), cx));
                self.context_panel = Some(panel.clone());
                panel
            }
        };
        let session = session.clone();
        Popover::new("context-window")
            .anchor(Anchor::TopRight)
            .w(crate::design::layout_px(360.))
            .on_open_change(move |open, _, cx| {
                if *open {
                    session.update(cx, |s, cx| s.request_context(cx));
                }
            })
            .trigger(
                crate::design::compact_button("context")
                    .icon(Lucide::ChartPie)
                    .small()
                    .ghost()
                    .accessibility_label("Context window usage")
                    .tooltip("Context window"),
            )
            .content(move |_, _, _| panel.clone())
            .into_any_element()
    }

    /// The session's token use for the header; a ticket's sessions also
    /// give their ticket's total in the tooltip.
    fn session_usage_line(&self, s: &Session) -> Option<crate::token_usage::UsageLine> {
        let prices = providers::api_cost::loaded_prices();
        let mut line = crate::token_usage::summary(s.record.usage.as_ref()?, prices.as_deref())?;
        let ticket = self.workflow.tickets.iter().find(|t| {
            t.session_id == s.id()
                || s.record.review_of.as_deref() == Some(t.id.as_str())
                || t.review.as_ref().is_some_and(|r| r.session_id == s.id())
        });
        if let Some(total) =
            ticket.and_then(|t| crate::token_usage::ticket_summary(&t.usage, prices.as_deref()))
        {
            line.tooltip.push_str(&format!(
                "\n\nTicket total (incl. code review): {}",
                total.text
            ));
        }
        Some(line)
    }

    pub(super) fn render_main(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        if let Some(view) = &self.remote_view {
            return v_flex()
                .flex_1()
                .min_w_0()
                .h_full()
                .child(view.clone())
                .into_any_element();
        }
        let board = self.settings.active_board.clone().filter(|id| {
            self.project(id).is_some() && !self.settings.home.open && !self.settings.all_boards.open
        });
        // The boards' meter samples only while one shows.
        self.resource_meter
            .update(cx, |meter, cx| meter.show(board.as_deref(), cx));
        if let Some(id) = board {
            self.workflow.overview_hidden = true;
            return self.render_board(&id, cx);
        }
        if self.settings.all_boards.open {
            return self.render_all_boards(window, cx);
        }
        self.workflow.overview_hidden = true;
        // Home stands in for the empty state once it is set up.
        if self.settings.home.open
            || (self.active.is_none() && self.settings.home.automation_id.is_some())
        {
            return self.render_home(window, cx);
        }
        let theme = cx.theme().clone();
        let Some(session) = self.active.clone() else {
            let unconnected = self.hub.read(cx).connected_count() == 0;
            let empty = v_flex()
                .flex_1()
                .items_center()
                .justify_center()
                .gap_3()
                .text_color(theme.muted_foreground)
                .child(app_logo(px(80.)))
                .child("Create a project to start chatting")
                .child(
                    h_flex()
                        .gap_2()
                        .child(
                            crate::design::button("empty-folder")
                                .primary()
                                .icon(IconName::FolderOpen)
                                .label("Open Folder")
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.new_project_from_folder(window, cx)
                                })),
                        )
                        .child(
                            crate::design::button("empty-clone")
                                .icon(IconName::Github)
                                .label("Clone from GitHub")
                                .secondary()
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.open_clone_dialog(window, cx)
                                })),
                        )
                        .child(
                            crate::design::button("empty-idea")
                                .icon(Lucide::Lightbulb)
                                .label("Start from an Idea")
                                .secondary()
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.open_new_project_dialog(window, cx)
                                })),
                        ),
                )
                // Nothing runs without a model, so point there first.
                .when(unconnected, |d| {
                    d.child(
                        h_flex()
                            .gap_1()
                            .text_xs()
                            .child("No provider is connected yet.")
                            .child(
                                crate::design::compact_button("empty-connect")
                                    .label("Connect one in Settings")
                                    .xsmall()
                                    .ghost()
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.open_settings(window, cx)
                                    })),
                            ),
                    )
                });
            // An empty stretch of the header band keeps it unbroken.
            return v_flex()
                .flex_1()
                .min_w_0()
                .h_full()
                .child(design::header_bar(cx))
                .child(empty)
                .into_any_element();
        };

        let context_button =
            (!session.read(cx).read_only()).then(|| self.render_context_button(&session, cx));
        let launch_button =
            (!session.read(cx).read_only()).then(|| self.launch_button(&session, cx));
        let search_button = self.chat_search_button(cx);
        let search_box = self.render_chat_search(&session, cx);
        let s = session.read(cx);
        let busy = s.is_busy();
        let working = s.is_working();
        // Working between turns: on what runs in the background.
        let background = working && !busy;
        let queue = s.queue.clone();
        let status = s.status();
        let automation_id = s.record.automation_id.clone();
        let title = s.record.title.clone();
        let s_id = s.id().to_string();
        let cwd = s.record.cwd.clone();
        let project = s
            .record
            .project_id
            .as_deref()
            .and_then(|id| self.project(id))
            .map(|p| (p.id.clone(), p.name.clone(), self.project_icon(&p.id)));
        let full_path = cwd.display().to_string();
        let usage = self
            .session_usage_line(s)
            .map(|line| line.label("session-usage", cx));
        // Paired devices following this conversation.
        let watchers = self.remote_watchers(s.id());
        let watching = match watchers.as_slice() {
            [] => None,
            [device] => Some(format!("{device} is watching")),
            many => Some(format!("{} devices are watching", many.len())),
        }
        .map(|label| {
            h_flex()
                .id("session-watching")
                .flex_shrink_0()
                .h(px(24.))
                .px_2()
                .gap_1p5()
                .rounded(theme.radius)
                .bg(theme.warning.opacity(0.15))
                .text_color(theme.warning)
                .text_xs()
                .font_semibold()
                .child(Icon::new(Lucide::Smartphone).xsmall())
                .child(label)
        });
        let project_id = s.record.project_id.clone();
        let ticket = self
            .workflow
            .tickets
            .iter()
            .find(|ticket| ticket.session_id == s.id());
        // Its activity after the title, and where it is and its next move
        // under the header.
        let (ticket_badge, ticket_strip) = ticket
            .map(|ticket| self.render_ticket_header(ticket, cx))
            .unzip();
        let brand = design::brand(cx);
        // Idle says nothing; the rest pair their word with the sidebar's
        // shapes: a dot while working, a ring while waiting, red on error.
        let in_background = status == Status::Working && background;
        let using_computer = crate::computer_use::indicator::is_using(s_id.as_str(), cx);
        let status_badge = match status {
            _ if using_computer => Some(("Using computer", div().bg(brand.accent))),
            Status::Idle => None,
            Status::Working if in_background => Some(("Background tasks", div().bg(brand.accent))),
            Status::Working => Some(("Working", div().bg(brand.accent))),
            Status::NeedsInput => {
                Some(("Needs input", div().border_1().border_color(brand.accent)))
            }
            Status::Error => Some(("Error", div().bg(theme.danger))),
        }
        .map(|(label, dot)| {
            // Read when it shows: the tasks change without a redraw.
            let tasks_of = session.downgrade();
            h_flex()
                .id("session-status")
                .flex_shrink_0()
                .when(in_background, |d| {
                    d.tooltip(move |window, cx| {
                        let tasks = tasks_of
                            .upgrade()
                            .map(|s| {
                                let s = s.read(cx);
                                let tasks: Vec<_> = s
                                    .background_tasks()
                                    .iter()
                                    .map(|t| t.description.as_str())
                                    .collect();
                                if tasks.is_empty() {
                                    "Finishing in the background".to_string()
                                } else {
                                    tasks.join("\n")
                                }
                            })
                            .unwrap_or_default();
                        gpui_kit::component::tooltip::Tooltip::new(tasks).build(window, cx)
                    })
                })
                .gap_1p5()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child(dot.size(px(7.)).rounded_full())
                .child(label)
        });

        // The project crumb opens its board; the title's tooltip has the
        // folder the session works in.
        let crumbs = h_flex()
            .flex_1()
            .min_w_0()
            .gap_1()
            .text_sm()
            .when_some(project, |d, (id, name, icon)| {
                d.child(
                    crate::design::compact_button("session-project")
                        .ghost()
                        .small()
                        .flex_shrink_0()
                        .px_1p5()
                        .child(
                            h_flex()
                                .gap_1p5()
                                .font_medium()
                                .text_color(theme.muted_foreground)
                                .when_some(icon, |d, icon| {
                                    d.child(
                                        img(icon)
                                            .size(px(crate::design::ROW_ICON))
                                            .flex_shrink_0()
                                            .rounded(px(3.)),
                                    )
                                })
                                .child(name),
                        )
                        .tooltip("Open Kanban")
                        .on_click(cx.listener(move |this, _, _, cx| this.open_board(&id, cx))),
                )
                .child(
                    Icon::new(Lucide::ChevronRight)
                        .xsmall()
                        .text_color(theme.muted_foreground),
                )
            })
            .child(
                div()
                    .id("session-location")
                    .min_w_0()
                    .px_1p5()
                    .font_semibold()
                    .truncate()
                    .child(title)
                    .tooltip(move |window, cx| {
                        gpui_kit::component::tooltip::Tooltip::new(full_path.clone())
                            .build(window, cx)
                    }),
            )
            .when(ticket.is_none(), |d| d.children(status_badge))
            .when_some(ticket_badge, |d, badge| {
                d.child(div().flex_shrink_0().child(badge))
            });

        let header = design::header_bar(cx)
            .pl_2()
            .pr_2()
            .child(crumbs)
            .children(usage.map(|usage| div().flex_shrink_0().px_1().child(usage)))
            .children(watching)
            .when_some(automation_id, |d, id| {
                let run_id = id.clone();
                d.child(
                    crate::design::compact_button("automation-run")
                        .icon(Lucide::Play)
                        .small()
                        .ghost()
                        .disabled(busy)
                        .tooltip("Run now")
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.run_automation_now(&run_id, window, cx)
                        })),
                )
                .child(
                    crate::design::compact_button("automation-config")
                        .icon(IconName::Settings)
                        .small()
                        .ghost()
                        .tooltip("Automation settings")
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.open_automation_dialog(Some(id.clone()), window, cx)
                        })),
                )
            })
            .child(search_button)
            .children(context_button)
            .children(launch_button)
            .child(
                crate::design::compact_button("reveal")
                    .icon(IconName::FolderOpen)
                    .small()
                    .ghost()
                    .tooltip("Open folder")
                    .on_click(move |_, _, _| {
                        crate::launch::open_url(&cwd);
                    }),
            )
            // An open canvas has its own button to hide it.
            .when(!self.settings.canvas_open, |header| {
                header.child(self.canvas_toggle(cx))
            });

        let verbatim = {
            let session = session.clone();
            move |cx: &App| session.read(cx).verbatim_text_views()
        };
        let transcript = div()
            // Ahead of the focused text view, which would copy plain text.
            .capture_action({
                let verbatim = verbatim.clone();
                move |_: &gpui_kit::base::input::Copy, window, cx| {
                    if crate::rich_copy::copy_selection(&verbatim(cx), window, cx) {
                        cx.stop_propagation();
                    }
                }
            })
            .relative()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .child(chat::transcript(&session))
            .when_some(search_box, |d, search_box| {
                d.child(crate::motion::enter(
                    div().absolute().top_2().right_4().child(search_box),
                    "chat-search-enter",
                ))
            });

        let completion = self
            .completion(cx)
            .map(|c| self.render_completion(c, &theme, cx));
        let review_link = self.render_review_link(&session, cx);
        let todos = self.render_todos(&session, &theme, window, cx);
        let paused = session.read(cx).paused();
        let queued = self.render_queue(&session, &queue, paused.is_some(), &theme, window, cx);
        let paused = paused.map(|paused| {
            crate::motion::enter(
                div().child(self.render_paused(paused, &theme, cx)),
                "queue-paused-enter",
            )
        });
        let has_draft = !self.composer.read(cx).value().trim().is_empty()
            || !self.composer_attachments.is_empty();
        let draft_attachments = self.render_draft_attachments(cx);
        let workspace = cx.entity().downgrade();
        let plan_tint = {
            let setup = &session.read(cx).record.setup;
            harnesses::get(setup.harness).plan_mode().as_deref() == Some(setup.mode.as_str())
        };
        let composer = div()
            .w_full()
            .flex()
            .justify_center()
            .px_4()
            .pb_3()
            .pt_2()
            .child(
                v_flex()
                    .w_full()
                    .max_w(px(crate::design::CONTENT_WIDTH))
                    .gap_2()
                    .children(todos)
                    .children(paused)
                    .children(queued)
                    .child(
                        v_flex()
                            .relative()
                            .w_full()
                            .gap_1p5()
                            .p_1p5()
                            .rounded(theme.radius_lg)
                            .border_1()
                            .map(|d| {
                                if plan_tint {
                                    d.border_color(brand.accent.opacity(0.55))
                                        .bg(brand.accent_soft.opacity(0.35))
                                } else {
                                    d.border_color(theme.border).bg(theme.background)
                                }
                            })
                            .group("composer")
                            .drag_over::<ExternalPaths>(|style, _, _, cx| {
                                style.border_color(cx.theme().ring)
                            })
                            .on_drop(cx.listener(|this, paths: &ExternalPaths, window, cx| {
                                this.add_attachment_paths(paths.paths().to_vec(), window, cx)
                            }))
                            // While the slash-command popup is open it owns these keys.
                            .capture_action(cx.listener(|this, _: &MoveUp, _, cx| {
                                if this.move_completion(-1, cx) {
                                    cx.stop_propagation();
                                }
                            }))
                            .capture_action(cx.listener(|this, _: &MoveDown, _, cx| {
                                if this.move_completion(1, cx) {
                                    cx.stop_propagation();
                                }
                            }))
                            .capture_action(cx.listener(|this, _: &IndentInline, window, cx| {
                                if this.accept_completion(false, window, cx) {
                                    cx.stop_propagation();
                                }
                            }))
                            .capture_action(cx.listener(|this, action: &Enter, window, cx| {
                                let key = match action.shift {
                                    true => CardKey::ShiftEnter,
                                    false => CardKey::Enter,
                                };
                                if !action.shift && this.accept_completion(true, window, cx)
                                    || !action.secondary && this.card_key(key, window, cx)
                                {
                                    cx.stop_propagation();
                                }
                            }))
                            // Digits are text, not actions.
                            .capture_key_down(cx.listener(
                                |this, event: &KeyDownEvent, window, cx| {
                                    if let Some(key @ CardKey::Digit(_)) = card_key_of(event)
                                        && this.card_key(key, window, cx)
                                    {
                                        cx.stop_propagation();
                                    }
                                },
                            ))
                            .capture_action(cx.listener(|this, _: &Escape, _, cx| {
                                if this.completion(cx).is_some() {
                                    match &this.mention {
                                        Some(m) => this.mention_dismissed = Some(m.range.start),
                                        None => this.completion_dismissed = true,
                                    }
                                    cx.stop_propagation();
                                    cx.notify();
                                }
                            }))
                            .when_some(completion, |d, popup| d.child(popup))
                            .when_some(draft_attachments, |d, tray| {
                                d.child(div().px_0p5().pt_0p5().child(tray))
                            })
                            // One row: Attach, the text, and Send at the bottom
                            // as the text grows.
                            .child(
                                h_flex()
                                    .w_full()
                                    .gap_1p5()
                                    .items_end()
                                    .child(
                                        crate::design::button("attach")
                                            .icon(Lucide::Plus)
                                            .ghost()
                                            .accessibility_label("Attach files")
                                            .tooltip("Attach files")
                                            .on_click(cx.listener(|this, _, window, cx| {
                                                this.pick_attachments(window, cx)
                                            })),
                                    )
                                    .child(
                                        div().flex_1().min_w_0().child(
                                            Textarea::new(&self.composer)
                                                .appearance(false)
                                                .token(|token, _, cx| {
                                                    let brand = design::brand(cx);
                                                    InputToken::new(token)
                                                        .font_family(
                                                            cx.theme().mono_font_family.clone(),
                                                        )
                                                        .when(!token.is_selected(), |t| {
                                                            t.text_color(brand.accent_text)
                                                                .bg(brand.accent_soft)
                                                                .border_color(brand.accent_soft)
                                                        })
                                                })
                                                // Files and pictures become attachments, not text.
                                                .on_paste(move |item, window, cx| {
                                                    workspace
                                                        .update(cx, |this, cx| {
                                                            this.paste_attachments(item, window, cx)
                                                        })
                                                        .unwrap_or(false)
                                                }),
                                        ),
                                    )
                                    .child(
                                        // Background tasks alone can be stopped, but
                                        // a draft still goes out at once.
                                        SendButton::new("send", busy || working && !has_draft)
                                            .ring(self.busy_ring.clone())
                                            .queue(busy && has_draft)
                                            .on_send(cx.listener(|this, _, window, cx| {
                                                this.send(window, cx)
                                            }))
                                            .on_stop(cx.listener(|this, _, _, cx| {
                                                if let Some(s) = &this.active {
                                                    s.update(cx, |s, cx| s.request_stop(cx));
                                                }
                                            })),
                                    ),
                            )
                            // Last, to cover the box: says what a drop does while files
                            // hover over it.
                            .child(
                                div()
                                    .absolute()
                                    .inset_0()
                                    .invisible()
                                    .group_drag_over::<ExternalPaths>("composer", |s| s.visible())
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .gap_2()
                                    .rounded(theme.radius_lg)
                                    .bg(theme.background.opacity(0.92))
                                    .text_sm()
                                    .text_color(brand.accent_text)
                                    .child(Icon::new(Lucide::Paperclip).xsmall())
                                    .child("Drop to attach"),
                            ),
                    )
                    // The caption: who answers and how, then what the keys do.
                    // The hint gives way first; on narrow panes the mode switch
                    // wraps under the setup chip.
                    .child(
                        h_flex()
                            .w_full()
                            .gap_1p5()
                            .px_0p5()
                            .items_center()
                            .flex_wrap()
                            .children(self.render_pickers(cx))
                            .child(div().flex_1().min_w_0().flex().justify_end().children(
                                composer_hint(busy, has_draft, self.stop_armed.is_some(), &theme),
                            )),
                    ),
            );

        v_flex()
            .flex_1()
            .min_w_0()
            .h_full()
            // A transcript selection copied with the focus elsewhere, after
            // inputs have copied theirs.
            .on_action(move |_: &gpui_kit::base::input::Copy, window, cx| {
                if !crate::rich_copy::copy_selection(&verbatim(cx), window, cx) {
                    cx.propagate();
                }
            })
            // After whatever Esc closes first: popups, the search box.
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                if let Some(key) = card_key_of(event)
                    && this.card_key(key, window, cx)
                {
                    cx.stop_propagation();
                } else if event.keystroke.key == "escape"
                    && !event.keystroke.modifiers.modified()
                    && !event.is_held
                    && this.escape_pressed(cx)
                {
                    cx.stop_propagation();
                }
            }))
            .child(header)
            .children(crate::computer_use::indicator::strip(&s_id, cx))
            .children(ticket_strip.flatten())
            .child(transcript)
            .children(review_link.map(|link| {
                div()
                    .w_full()
                    .flex()
                    .justify_center()
                    .px_4()
                    .pt_2()
                    .child(div().w_full().max_w(px(design::CONTENT_WIDTH)).child(link))
            }))
            .child(if session.read(cx).read_only() {
                h_flex()
                    .p_3()
                    .gap_2()
                    .justify_center()
                    .flex_wrap()
                    .text_sm()
                    .text_color(theme.muted_foreground)
                    .child(
                        "This session is read-only. Kanban shows its workflow status and recovery.",
                    )
                    .when_some(project_id, |d, id| {
                        d.child(
                            crate::design::button("read-only-kanban")
                                .icon(Lucide::Columns3)
                                .label("Open Kanban")
                                .ghost()
                                .on_click(
                                    cx.listener(move |this, _, _, cx| this.open_board(&id, cx)),
                                ),
                        )
                    })
                    .into_any_element()
            } else {
                composer.into_any_element()
            })
            .into_any_element()
    }
}

/// What the keys do in the composer, under it: how to start a command and a
/// new line, or, while the agent works, how to stop it and what Enter does
/// with the draft. `stop_armed` once Esc was pressed.
fn composer_hint(
    busy: bool,
    has_draft: bool,
    stop_armed: bool,
    theme: &Theme,
) -> Option<AnyElement> {
    let key = |k: &'static str| {
        div()
            .flex_shrink_0()
            .px_1()
            .rounded(px(4.))
            .bg(theme.muted)
            .font_family(theme.mono_font_family.clone())
            .child(k)
    };
    const NOW: &str = if cfg!(target_os = "macos") {
        "⌘↵"
    } else {
        "Ctrl↵"
    };
    let parts: Vec<AnyElement> = match (busy, has_draft) {
        _ if stop_armed => vec![
            "Press".into_any_element(),
            key("Esc").into_any_element(),
            "again to stop".into_any_element(),
        ],
        (true, false) => vec![
            key("Esc").into_any_element(),
            key("Esc").into_any_element(),
            "stops".into_any_element(),
        ],
        (true, true) => vec![
            key("↵").into_any_element(),
            "queues it ·".into_any_element(),
            key(NOW).into_any_element(),
            "sends it now".into_any_element(),
        ],
        (false, _) => vec![
            key("/").into_any_element(),
            "commands ·".into_any_element(),
            key("⇧↵").into_any_element(),
            "new line".into_any_element(),
        ],
    };
    Some(
        h_flex()
            .id("composer-hint")
            .min_w_0()
            .overflow_hidden()
            .whitespace_nowrap()
            .gap_1()
            .text_xs()
            .text_color(theme.muted_foreground.opacity(0.8))
            .children(parts)
            .into_any_element(),
    )
}
