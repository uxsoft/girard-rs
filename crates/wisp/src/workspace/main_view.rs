use super::*;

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
                crate::design::button("context")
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

    pub(super) fn render_main(&mut self, cx: &mut Context<Self>) -> AnyElement {
        if let Some(id) = self
            .settings
            .active_board
            .clone()
            .filter(|id| self.project(id).is_some())
        {
            return self.render_board(&id, cx);
        }
        let theme = cx.theme().clone();
        let Some(session) = self.active.clone() else {
            let unconnected = self.hub.read(cx).connected_count() == 0;
            return v_flex()
                .flex_1()
                .items_center()
                .justify_center()
                .gap_3()
                .text_color(theme.muted_foreground)
                .child(app_logo(px(80.)))
                .child("Create an assistant or project to start chatting")
                .child(
                    h_flex()
                        .gap_2()
                        .child(
                            crate::design::button("empty-assistant")
                                .label("New assistant")
                                .secondary()
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.open_assistant_picker(window, cx)
                                })),
                        )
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
                })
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
        let queue = s.queue.clone();
        let status = s.status();
        let assistant_id = s.record.assistant_id.clone();
        let automation_id = s.record.automation_id.clone();
        let title = self.session_title(s, cx);
        let cwd = s.record.cwd.clone();
        let path = super::display_path(&cwd);
        let location = match s
            .record
            .project_id
            .as_deref()
            .and_then(|id| self.project(id))
        {
            Some(p) => format!("{} · {path}", p.name),
            None => path,
        };
        let full_path = cwd.display().to_string();
        let usage = self
            .session_usage_line(s)
            .map(|line| line.label("session-usage", cx));
        let project_id = s.record.project_id.clone();
        let ticket = self
            .workflow
            .tickets
            .iter()
            .find(|ticket| ticket.session_id == s.id());
        let brand = design::brand(cx);
        // Idle says nothing; the rest pair their word with the sidebar's
        // shapes: a dot while working, a ring while waiting, red on error.
        let status_badge = match status {
            Status::Idle => None,
            Status::Working => Some(("Working", div().bg(brand.accent))),
            Status::NeedsInput => {
                Some(("Needs input", div().border_1().border_color(brand.accent)))
            }
            Status::Error => Some(("Error", div().bg(theme.danger))),
        }
        .map(|(label, dot)| {
            h_flex()
                .gap_1p5()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child(dot.size(px(7.)).rounded_full())
                .child(label)
        });

        let header = h_flex()
            .flex_wrap()
            .min_h(px(crate::design::HEADER_HEIGHT))
            .px_4()
            .py_2()
            .gap_3()
            .border_b_1()
            .border_color(theme.border)
            .child(
                v_flex()
                    .flex_1()
                    .overflow_hidden()
                    .child(
                        div()
                            .font_semibold()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .overflow_hidden()
                            .child(title),
                    )
                    .child(
                        div()
                            .id("session-location")
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .overflow_hidden()
                            .child(location)
                            .tooltip(move |window, cx| {
                                gpui_kit::component::tooltip::Tooltip::new(full_path.clone())
                                    .build(window, cx)
                            }),
                    ),
            )
            .when(ticket.is_none(), |header| header.children(status_badge))
            .when_some(assistant_id, |d, id| {
                d.child(
                    crate::design::button("assistant-config")
                        .icon(IconName::Settings)
                        .small()
                        .ghost()
                        .tooltip("Assistant settings")
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.open_assistant_settings(id.clone(), window, cx)
                        })),
                )
            })
            .when_some(automation_id, |d, id| {
                let run_id = id.clone();
                d.child(
                    crate::design::button("automation-run")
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
                    crate::design::button("automation-config")
                        .icon(IconName::Settings)
                        .small()
                        .ghost()
                        .tooltip("Automation settings")
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.open_automation_dialog(Some(id.clone()), window, cx)
                        })),
                )
            })
            .children(usage)
            .child(search_button)
            .children(context_button)
            .children(launch_button)
            .child(
                crate::design::button("reveal")
                    .icon(IconName::FolderOpen)
                    .small()
                    .ghost()
                    .tooltip("Open folder")
                    .on_click(move |_, _, _| {
                        crate::launch::open_url(&cwd);
                    }),
            )
            .when_some(ticket, |header, ticket| {
                header.child(self.ticket_activity_badge(ticket, cx))
            })
            .child(self.canvas_toggle(cx));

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
                d.child(div().absolute().top_2().right_4().child(search_box))
            });

        let completion = self
            .completion(cx)
            .map(|c| self.render_completion(c, &theme, cx));
        let sync_notice = self.render_sync_notice(&session, &theme, cx);
        let todos = self.render_todos(&session, &theme, cx);
        let queued = self.render_queue(&queue, &theme, cx);
        let has_draft = !self.composer.read(cx).value().trim().is_empty()
            || !self.composer_attachments.is_empty();
        let draft_attachments = self.render_draft_attachments(cx);
        let workspace = cx.entity().downgrade();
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
                    .children(sync_notice)
                    .children(todos)
                    .children(queued)
                    .child(
                        v_flex()
                            .relative()
                            .w_full()
                            .gap_2()
                            .p_2()
                            .rounded(theme.radius_lg)
                            .border_1()
                            .border_color(theme.border)
                            .bg(theme.background)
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
                                if !action.shift && this.accept_completion(true, window, cx) {
                                    cx.stop_propagation();
                                }
                            }))
                            .capture_action(cx.listener(|this, _: &Escape, _, cx| {
                                if this.completion(cx).is_some() {
                                    this.completion_dismissed = true;
                                    cx.stop_propagation();
                                    cx.notify();
                                }
                            }))
                            .when_some(completion, |d, popup| d.child(popup))
                            .children(draft_attachments)
                            .child(
                                Textarea::new(&self.composer)
                                    .appearance(false)
                                    .token(|token, _, cx| {
                                        let brand = design::brand(cx);
                                        InputToken::new(token)
                                            .font_family(cx.theme().mono_font_family.clone())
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
                            )
                            .child(
                                h_flex()
                                    .gap_1()
                                    .items_end()
                                    .child(
                                        h_flex()
                                            .flex_1()
                                            .min_w_0()
                                            .flex_wrap()
                                            .gap_1()
                                            .child(
                                                crate::design::button("attach")
                                                    .icon(Lucide::Plus)
                                                    .ghost()
                                                    .accessibility_label("Attach files")
                                                    .tooltip("Attach files")
                                                    .on_click(cx.listener(
                                                        |this, _, window, cx| {
                                                            this.pick_attachments(window, cx)
                                                        },
                                                    )),
                                            )
                                            .children(self.render_pickers(cx)),
                                    )
                                    .child(
                                        SendButton::new("send", busy)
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
            .child(header)
            .child(transcript)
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
