use super::*;

impl Workspace {
    /// Girard's commands plus the active session's harness commands (or the
    /// last list that harness reported, until the session has its own).
    pub(super) fn available_commands(&self, cx: &App) -> Vec<SlashCommand> {
        let Some(session) = &self.active else {
            return commands::merged(&[]);
        };
        let s = session.read(cx);
        let harness = if s.commands.is_empty() {
            self.settings
                .commands
                .get(&s.record.setup.harness)
                .map(Vec::as_slice)
                .unwrap_or_default()
        } else {
            &s.commands
        };
        commands::merged(harness)
    }

    pub(super) fn completion(&self, cx: &App) -> Option<Completion> {
        if self.completion_dismissed || self.active.is_none() {
            return None;
        }
        let text = self.composer.read(cx).value();
        let completion = match commands::query(&text)? {
            Query::Command(query) => {
                let all = self.available_commands(cx);
                Completion::Commands(
                    commands::matching(&all, query)
                        .into_iter()
                        .cloned()
                        .collect(),
                )
            }
            Query::Argument {
                command: "model",
                arg,
            } => {
                let models = self.hub.read(cx).models_for(self.active_harness(cx));
                Completion::Models(
                    commands::matching_models(&models, arg)
                        .into_iter()
                        .cloned()
                        .collect(),
                )
            }
            Query::Argument { .. } => return None,
        };
        (completion.len() > 0).then_some(completion)
    }

    pub(super) fn composer_changed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.drafts_changed(cx);
        // Typing on means the Esc before wasn't for the agent.
        self.stop_armed = None;
        self.completion_ix = 0;
        self.completion_dismissed = false;
        self.completion_scroll.scroll_to_item(0);
        let (text, has_tokens) = {
            let c = self.composer.read(cx);
            (c.value(), !c.tokens().is_empty())
        };
        if text.starts_with('/') {
            // Starting the harness makes no model request and reports the
            // folder's own commands (project commands, skills).
            if let Some(session) = self.active.clone()
                && !session.read(cx).has_process()
                && let Ok(ctx) = self.spawn_context(&session, cx)
            {
                session.update(cx, |s, cx| {
                    if let Err(err) = s.ensure_started(&ctx, cx) {
                        tracing::warn!("prestarting the harness: {err:#}");
                    }
                });
            }
            // Highlight a command typed out by hand once it's complete.
            if !has_tokens
                && let Some(Query::Argument { command, .. }) = commands::query(&text)
                && self
                    .available_commands(cx)
                    .iter()
                    .any(|c| c.name == command)
            {
                let command = command.to_string();
                self.composer.update(cx, |c, cx| {
                    let cursor = c.cursor_position();
                    let token = InlineToken::new(command.clone(), format!("/{command}"));
                    if c.replace_range_with_token(0..command.len() + 1, token, window, cx)
                        .is_ok()
                    {
                        c.set_cursor_position(cursor, window, cx);
                    }
                });
            }
        }
        cx.notify();
    }

    pub(super) fn move_completion(&mut self, delta: isize, cx: &mut Context<Self>) -> bool {
        let Some(len) = self.completion(cx).map(|c| c.len()) else {
            return false;
        };
        self.completion_ix =
            (self.completion_ix as isize + delta).rem_euclid(len as isize) as usize;
        self.completion_scroll.scroll_to_item(self.completion_ix);
        cx.notify();
        true
    }

    /// Takes the highlighted suggestion. With `run`, the command is executed
    /// right away (Enter); otherwise it is completed for arguments (Tab).
    pub(super) fn accept_completion(
        &mut self,
        run: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(completion) = self.completion(cx) else {
            return false;
        };
        let ix = self.completion_ix.min(completion.len() - 1);
        match completion {
            Completion::Commands(commands) => {
                let name = commands[ix].name.clone();
                // A bare `/model` opens the model list, like Claude Code's picker.
                if run && name != "model" {
                    self.composer
                        .update(cx, |c, cx| c.set_value(format!("/{name}"), window, cx));
                    self.send(window, cx);
                } else {
                    self.set_command(&name, "", window, cx);
                }
            }
            Completion::Models(models) => {
                let choice = models[ix].clone();
                if let Some(session) = self.active.clone() {
                    self.select_model(&choice, &session, window, cx);
                }
            }
        }
        true
    }

    /// Replaces the composer text with `/name ` (highlighted) and `args`.
    pub(super) fn set_command(
        &mut self,
        name: &str,
        args: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.composer.update(cx, |c, cx| {
            c.set_value("", window, cx);
            let token = InlineToken::new(name.to_string(), format!("/{name}"));
            if c.replace_with_token(token, window, cx).is_err() {
                c.insert(format!("/{name}"), window, cx);
            }
            c.insert(format!(" {args}"), window, cx);
            c.focus(window, cx);
        });
        self.completion_ix = 0;
        cx.notify();
    }

    pub(super) fn render_completion(
        &self,
        completion: Completion,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let selected = self.completion_ix.min(completion.len() - 1);
        let mono = theme.mono_font_family.clone();
        let accent_text = design::brand(cx).accent_text;
        let muted = |text: String| {
            div()
                .text_color(theme.muted_foreground)
                .whitespace_nowrap()
                .text_ellipsis()
                .overflow_hidden()
                .child(text)
        };
        let rows: Vec<(String, String, String)> = match &completion {
            Completion::Commands(commands) => commands
                .iter()
                .map(|c| {
                    (
                        format!("/{}", c.name),
                        c.argument_hint.clone(),
                        c.description.lines().next().unwrap_or("").to_string(),
                    )
                })
                .collect(),
            Completion::Models(models) => models
                .iter()
                .map(|m| {
                    (
                        m.model.display_name().to_string(),
                        m.provider_name.clone(),
                        m.model.id.clone(),
                    )
                })
                .collect(),
        };
        let is_commands = matches!(completion, Completion::Commands(_));
        let popup = div()
            .id("slash-completion")
            .absolute()
            .bottom_full()
            .left_0()
            .right_0()
            .mb_1()
            .max_h(px(8. * design::CONTROL + 12.))
            .overflow_y_scroll()
            .track_scroll(&self.completion_scroll)
            .p_1()
            .rounded(theme.radius_lg)
            .border_1()
            .border_color(theme.border)
            .bg(theme.popover)
            .text_color(theme.popover_foreground)
            .shadow_md()
            .text_sm()
            .children(
                rows.into_iter()
                    .enumerate()
                    .map(|(i, (title, hint, detail))| {
                        h_flex()
                            .id(("completion", i))
                            .w_full()
                            .h(px(design::CONTROL))
                            .gap_3()
                            .px_2()
                            .rounded(theme.radius)
                            .cursor_pointer()
                            .when(i == selected, |d| {
                                d.bg(theme.accent).text_color(theme.accent_foreground)
                            })
                            .when(i != selected, |d| {
                                d.hover(|d| d.bg(theme.accent.opacity(0.5)))
                            })
                            .child(
                                h_flex()
                                    .flex_shrink_0()
                                    .gap_1()
                                    .child(
                                        div()
                                            .when(is_commands, |d| {
                                                d.font_family(mono.clone()).text_color(accent_text)
                                            })
                                            .child(title),
                                    )
                                    .when(!hint.is_empty(), |d| d.child(muted(hint))),
                            )
                            .child(div().flex_1().min_w_0().child(muted(detail)))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.completion_ix = i;
                                this.accept_completion(false, window, cx);
                            }))
                    }),
            );
        crate::motion::enter(popup, "slash-completion-enter").into_any_element()
    }
}
