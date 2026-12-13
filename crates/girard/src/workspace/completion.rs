use super::*;
use crate::canvas::diff::FileStatus;
use crate::design::px;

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
        if let Some(hits) = self.mentioned().filter(|hits| hits.len() > 0) {
            return Some(Completion::Files(hits));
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
        self.follow_mention(cx);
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
        let Some(completion) = self.completion(cx) else {
            return false;
        };
        let len = completion.len();
        self.completion_ix =
            (self.completion_ix as isize + delta).rem_euclid(len as isize) as usize;
        let row = completion.row(self.completion_ix);
        self.completion_scroll.scroll_to_item(row);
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
            Completion::Files(_) => self.insert_mention(ix, window, cx),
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
        if let Completion::Files(hits) = &completion {
            return self.render_files(hits, selected, theme, cx);
        }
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
            Completion::Files(_) => Vec::new(),
        };
        let is_commands = matches!(completion, Completion::Commands(_));
        let popup =
            self.completion_popup(theme)
                .right_0()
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
                                                    d.font_family(mono.clone())
                                                        .text_color(accent_text)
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

    /// The box the suggestions show in, above the composer.
    fn completion_popup(&self, theme: &Theme) -> Stateful<Div> {
        div()
            .id("slash-completion")
            .absolute()
            .bottom_full()
            .left_0()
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
    }

    /// The files for a mention: those changed first, with their Git letter.
    fn render_files(
        &self,
        hits: &crate::file_index::Hits,
        selected: usize,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let on_branch = self
            .active
            .as_ref()
            .is_some_and(|s| self.merge_target(&s.read(cx).record.cwd).is_some());
        let changed = match on_branch {
            true => "Changed on this branch",
            false => "Changed",
        };
        let groups = [
            (changed, 0, &hits.changed),
            ("Files", hits.changed.len(), &hits.others),
        ];
        let mut rows = Vec::new();
        for (heading, first, files) in groups {
            if files.is_empty() {
                continue;
            }
            rows.push(
                div()
                    .px_2()
                    .pt_1()
                    .pb_0p5()
                    .text_xs()
                    .font_semibold()
                    .text_color(theme.muted_foreground)
                    .child(heading)
                    .into_any_element(),
            );
            for (n, hit) in files.iter().enumerate() {
                let ix = first + n;
                rows.push(
                    file_row(("completion", ix), hit, ix == selected, theme)
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.insert_mention(ix, window, cx);
                        }))
                        .into_any_element(),
                );
            }
        }
        let popup = self
            .completion_popup(theme)
            .w(px(460.))
            .max_w_full()
            .children(rows);
        crate::motion::enter(popup, "file-completion-enter").into_any_element()
    }
}

/// A file in a list to pick from: its name, its folder and its Git letter.
fn file_row(
    id: impl Into<ElementId>,
    hit: &crate::file_index::Hit,
    selected: bool,
    theme: &Theme,
) -> Stateful<Div> {
    h_flex()
        .id(id)
        .w_full()
        .h(px(design::CONTROL))
        .gap_2()
        .px_2()
        .rounded(theme.radius)
        .cursor_pointer()
        .map(|d| match selected {
            true => d.bg(theme.accent).text_color(theme.accent_foreground),
            false => d.hover(|d| d.bg(theme.accent.opacity(0.5))),
        })
        .child(
            Icon::new(Lucide::File)
                .xsmall()
                .text_color(theme.muted_foreground),
        )
        .child(
            div()
                .flex_shrink_0()
                .font_medium()
                .child(hit.name().to_string()),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child(hit.folder().to_string()),
        )
        .children(hit.status.map(|status| git_letter(status, theme)))
}

/// A file's Git status, as `git status` abbreviates it.
pub(super) fn git_letter(status: FileStatus, theme: &Theme) -> Div {
    let color = match status {
        FileStatus::Added | FileStatus::Untracked => theme.success,
        FileStatus::Deleted | FileStatus::Conflicted => theme.danger,
        FileStatus::Renamed | FileStatus::Modified => theme.warning,
    };
    div()
        .flex_shrink_0()
        .text_xs()
        .font_medium()
        .font_family(theme.mono_font_family.clone())
        .text_color(color)
        .child(status.letter())
}

impl Completion {
    /// Which child of the popup suggestion `ix` is: files sit under
    /// headings.
    fn row(&self, ix: usize) -> usize {
        let Self::Files(hits) = self else { return ix };
        match hits.changed.len() {
            // The first one brings its heading along.
            _ if ix == 0 => 0,
            changed if changed > 0 && ix >= changed => ix + 2,
            _ => ix + 1,
        }
    }
}
