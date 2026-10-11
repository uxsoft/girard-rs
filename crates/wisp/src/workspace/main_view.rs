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
                .into_any_element();
        };

        let context_button =
            (!session.read(cx).read_only()).then(|| self.render_context_button(&session, cx));
        let search_button = self.chat_search_button(cx);
        let search_box = self.render_chat_search(&session, cx);
        let s = session.read(cx);
        let busy = s.is_busy();
        let queue = s.queue.clone();
        let status = s.status();
        let assistant_id = s.record.assistant_id.clone();
        let title = assistant_id
            .as_ref()
            .and_then(|id| self.assistants.read(cx).entry_for(id))
            .and_then(|e| e.snapshot.as_ref())
            .map(|s| s.config.name.clone())
            .unwrap_or_else(|| s.record.title.clone());
        let cwd = s.record.cwd.clone();
        let location = match s
            .record
            .project_id
            .as_deref()
            .and_then(|id| self.project(id))
        {
            Some(p) => format!("{} · {}", p.name, cwd.display()),
            None => cwd.display().to_string(),
        };
        let ticket = self
            .workflow
            .tickets
            .iter()
            .find(|ticket| ticket.session_id == s.id());
        let status_text = match status {
            Status::Idle => "Idle",
            Status::Working => "Working",
            Status::NeedsInput => "Needs input",
            Status::Error => "Error",
        };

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
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .overflow_hidden()
                            .child(location),
                    ),
            )
            .when(ticket.is_none(), |header| {
                header.child(
                    div()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(status_text),
                )
            })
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
            .child(search_button)
            .children(context_button)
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

        let transcript = div()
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
                            ),
                    ),
            );

        v_flex()
            .flex_1()
            .min_w_0()
            .h_full()
            .child(header)
            .child(transcript)
            .child(if session.read(cx).read_only() {
                div()
                    .p_3()
                    .text_sm()
                    .text_color(theme.muted_foreground)
                    .child("Session is read-only. Open Kanban for workflow status and recovery.")
                    .into_any_element()
            } else {
                composer.into_any_element()
            })
            .into_any_element()
    }
}
