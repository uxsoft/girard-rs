//! The form that adds or edits an MCP server, and the lookup that fills it
//! in from a remote server's URL.

use super::*;

/// One env var (stdio) or header (HTTP) in the form.
pub(super) struct ValueRow {
    pub(super) name: Entity<InputState>,
    pub(super) value: Entity<InputState>,
    /// The stored name, if the row was loaded from an existing server; an
    /// empty value then keeps the stored one.
    pub(super) stored: Option<String>,
    pub(super) _subscriptions: Vec<Subscription>,
}

/// Adding or editing a server.
pub(super) struct McpForm {
    /// The server being edited; `None` when adding one.
    pub(super) id: Option<String>,
    pub(super) kind: McpKind,
    pub(super) name: Entity<InputState>,
    /// Command and arguments, shell-quoted.
    pub(super) command: Entity<InputState>,
    pub(super) url: Entity<InputState>,
    /// Whether the user signs in with OAuth (HTTP only).
    pub(super) oauth: bool,
    /// The name Girard registers under when signing in; empty for the default.
    pub(super) client_name: Entity<InputState>,
    /// A client registered ahead of time (Microsoft Entra); empty to
    /// register one.
    pub(super) client_id: Entity<InputState>,
    pub(super) redirect_port: Entity<InputState>,
    /// What every agent given the server is told about it.
    pub(super) instructions: Entity<TextareaState>,
    pub(super) values: Vec<ValueRow>,
    /// Keeps row element ids stable as rows come and go.
    pub(super) next_row: usize,
    pub(super) row_ids: Vec<usize>,
    pub(super) error: Option<String>,
    pub(super) saving: bool,
    /// What looking up a new remote server's URL found.
    pub(super) lookup: Lookup,
    /// Its server card chose OAuth.
    pub(super) oauth_from_card: bool,
    /// The headers its server card asks for, which must get a value while
    /// their rows are there.
    pub(super) card_headers: Vec<String>,
    /// The name the lookup filled in, while it is still that.
    pub(super) card_name: Option<String>,
    /// The rows the lookup added, by row id, with the value each started
    /// with, so a different URL can take back the untouched ones.
    pub(super) card_rows: Vec<(usize, String)>,
    pub(super) _subscriptions: Vec<Subscription>,
}

/// Looking up the URL of a server being added ([`crate::server_card`]).
pub(super) enum Lookup {
    Idle,
    Looking {
        url: String,
        _task: Task<()>,
    },
    Found {
        url: String,
        found: crate::server_card::Found,
    },
    NotFound {
        url: String,
    },
}

impl Lookup {
    fn url(&self) -> Option<&str> {
        match self {
            Lookup::Idle => None,
            Lookup::Looking { url, .. } | Lookup::Found { url, .. } | Lookup::NotFound { url } => {
                Some(url)
            }
        }
    }
}

/// How long the URL must rest before it is looked up.
pub(super) const LOOKUP_DELAY: std::time::Duration = std::time::Duration::from_millis(500);

/// Whether `url` is worth looking up: an HTTPS address, or one on this
/// computer.
pub(super) fn lookup_worthy(url: &str) -> bool {
    let Ok(parsed) = reqwest::Url::parse(url) else {
        return false;
    };
    match parsed.scheme() {
        "https" => parsed.host_str().is_some_and(|h| h.contains('.')),
        "http" => matches!(parsed.host_str(), Some("localhost" | "127.0.0.1" | "[::1]")),
        _ => false,
    }
}

/// What the lookup of a new server's URL found: its first letter as the
/// icon, its name, what it does and the facts.
pub(super) fn found_tile(found: &crate::server_card::Found, theme: &Theme) -> AnyElement {
    let name = found.title.clone().unwrap_or_else(|| "The server".into());
    let letter = name
        .chars()
        .find(|c| c.is_alphanumeric())
        .map_or_else(|| "?".to_string(), |c| c.to_uppercase().collect());
    let website = found.website.clone();
    h_flex()
        .gap_3()
        .items_center()
        .p_2p5()
        .rounded(theme.radius)
        .border_1()
        .border_color(theme.border)
        .bg(theme.background)
        .child(
            div()
                .size(px(36.))
                .flex_shrink_0()
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(9.))
                .border_1()
                .border_color(theme.border)
                .bg(theme.muted)
                .text_base()
                .font_semibold()
                .child(letter),
        )
        .child(
            v_flex()
                .flex_1()
                .min_w_0()
                .gap_0p5()
                .child(
                    h_flex()
                        .gap_1p5()
                        .child(div().text_sm().font_semibold().child(name))
                        .child(
                            h_flex()
                                .gap_1()
                                .text_xs()
                                .text_color(theme.success)
                                .child(Icon::new(IconName::Check).size(px(12.)))
                                .child(if found.from_card {
                                    "Server card found"
                                } else {
                                    "Server found"
                                }),
                        ),
                )
                .children(found.description.clone().map(|d| {
                    div()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .whitespace_normal()
                        .child(d)
                }))
                .child(
                    div()
                        .text_xs()
                        .font_family(theme.mono_font_family.clone())
                        .text_color(theme.muted_foreground)
                        .child(found.facts()),
                ),
        )
        .children(website.map(|url| {
            crate::design::compact_button("mcp-card-docs")
                .label("Documentation")
                .xsmall()
                .ghost()
                .on_click(move |_, _, _| crate::launch::open_url(&url))
        }))
        .into_any_element()
}

impl McpSettings {
    pub(super) fn value_row(
        name: String,
        stored: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> ValueRow {
        let value_placeholder = if stored {
            "Value (leave empty to keep the current one)"
        } else {
            "Value"
        };
        let name_state = crate::form::input("NAME", name.clone(), false, window, cx);
        let value = crate::form::input(value_placeholder, String::new(), true, window, cx);
        ValueRow {
            _subscriptions: vec![
                Self::watch(&name_state, window, cx),
                Self::watch(&value, window, cx),
            ],
            name: name_state,
            value,
            stored: stored.then_some(name),
        }
    }

    pub(super) fn open_form(
        &mut self,
        id: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.read_only {
            return;
        }
        let existing = id
            .as_deref()
            .and_then(|id| self.hub.read(cx).server(id).cloned());
        let get = |f: fn(&McpServerConfig) -> String| existing.as_ref().map(f).unwrap_or_default();
        let name = crate::form::input(
            "Name, e.g. GitHub",
            get(|s| s.name.clone()),
            false,
            window,
            cx,
        );
        let command = crate::form::input(
            "Command, e.g. npx -y @modelcontextprotocol/server-github",
            existing
                .as_ref()
                .filter(|s| s.kind == McpKind::Stdio)
                .map(McpServerConfig::summary)
                .unwrap_or_default(),
            false,
            window,
            cx,
        );
        let url = crate::form::input(
            "URL, e.g. https://mcp.example.com/mcp",
            get(|s| s.url.clone()),
            false,
            window,
            cx,
        );
        let client_name = crate::form::input(
            &format!(
                "Client name (default: {})",
                crate::mcp_oauth::default_client_name(&get(|s| s.url.clone()))
            ),
            existing
                .as_ref()
                .and_then(|s| s.oauth_client_name.clone())
                .unwrap_or_default(),
            false,
            window,
            cx,
        );
        let preset = existing.as_ref().and_then(|s| s.oauth_client.clone());
        let client_id = crate::form::input(
            "Client ID (only if the server can't register apps)",
            preset
                .as_ref()
                .map(|c| c.client_id.clone())
                .unwrap_or_default(),
            false,
            window,
            cx,
        );
        let redirect_port = crate::form::input(
            "Redirect port, e.g. 12798 (empty for any)",
            preset
                .as_ref()
                .and_then(|c| c.redirect_port)
                .map(|p| p.to_string())
                .unwrap_or_default(),
            false,
            window,
            cx,
        );
        let instructions = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(2, 8)
                .placeholder("Optional, e.g. Use it instead of Ghidra for reverse engineering.")
                .default_value(get(|s| s.instructions.clone()))
        });
        let values: Vec<ValueRow> = existing
            .iter()
            .flat_map(|s| s.value_names.clone())
            .map(|name| Self::value_row(name, true, window, cx))
            .collect();
        let subscriptions = [
            &name,
            &command,
            &url,
            &client_name,
            &client_id,
            &redirect_port,
        ]
        .into_iter()
        .map(|state| Self::watch(state, window, cx))
        .collect::<Vec<_>>();
        let mut subscriptions = subscriptions;
        // Enter makes a new line here, so edits only clear the error.
        subscriptions.push(cx.subscribe_in(
            &instructions,
            window,
            |this, _, event: &InputEvent, _, cx| {
                if matches!(event, InputEvent::Change)
                    && this.form.as_mut().is_some_and(|f| f.error.take().is_some())
                {
                    cx.notify();
                }
            },
        ));
        subscriptions.push(cx.subscribe_in(&url, window, |this, _, event, window, cx| {
            if matches!(event, gpui_kit::component::input::InputEvent::Change) {
                this.url_changed(window, cx);
            }
        }));
        name.update(cx, |i, cx| i.focus(window, cx));
        let rows = values.len();
        self.form = Some(McpForm {
            id,
            kind: existing.as_ref().map_or(McpKind::Stdio, |s| s.kind),
            name,
            command,
            url,
            oauth: existing.as_ref().is_some_and(|s| s.oauth),
            client_name,
            client_id,
            redirect_port,
            instructions,
            values,
            next_row: rows,
            row_ids: (0..rows).collect(),
            error: None,
            saving: false,
            lookup: Lookup::Idle,
            oauth_from_card: false,
            card_headers: Vec::new(),
            card_name: None,
            card_rows: Vec::new(),
            _subscriptions: subscriptions,
        });
        cx.notify();
    }

    /// Looks up a new remote server's URL once it rests, to fill in the
    /// rest of the form.
    pub(super) fn url_changed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(form) = &mut self.form else {
            return;
        };
        if form.id.is_some() || form.kind != McpKind::Http {
            return;
        }
        let url = form.url.read(cx).value().trim().to_string();
        if form.lookup.url() == Some(url.as_str()) {
            return;
        }
        // What the last URL's card filled in doesn't hold for this one.
        Self::forget_card(form, window, cx);
        if !lookup_worthy(&url) {
            form.lookup = Lookup::Idle;
            cx.notify();
            return;
        }
        let looked_up = url.clone();
        let task = cx.spawn_in(window, async move |this, cx| {
            cx.background_executor().timer(LOOKUP_DELAY).await;
            let found = crate::runtime::on_tokio_cancellable({
                let url = looked_up.clone();
                async move { Ok(crate::server_card::lookup(&url).await) }
            })
            .await
            .ok()
            .flatten();
            this.update_in(cx, |this, window, cx| {
                this.apply_lookup(looked_up, found, window, cx)
            })
            .ok();
        });
        form.lookup = Lookup::Looking { url, _task: task };
        cx.notify();
    }

    /// Takes back what a lookup filled in and the user left as it was: the
    /// name, OAuth, and header rows still at their starting value.
    pub(super) fn forget_card(form: &mut McpForm, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(name) = form.card_name.take()
            && form.name.read(cx).value().trim() == name
        {
            form.name
                .update(cx, |i, cx| i.set_value(String::new(), window, cx));
        }
        if std::mem::take(&mut form.oauth_from_card) {
            form.oauth = false;
        }
        form.card_headers.clear();
        for (row_id, start) in std::mem::take(&mut form.card_rows) {
            let Some(ix) = form.row_ids.iter().position(|id| *id == row_id) else {
                continue;
            };
            if form.values[ix].value.read(cx).value() == start {
                form.values.remove(ix);
                form.row_ids.remove(ix);
            }
        }
    }

    /// Fills in what the lookup of `url` found, keeping what the user typed.
    pub(super) fn apply_lookup(
        &mut self,
        url: String,
        found: Option<crate::server_card::Found>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(form) = &mut self.form else {
            return;
        };
        if form.lookup.url() != Some(url.as_str()) {
            return;
        }
        let Some(found) = found else {
            form.lookup = Lookup::NotFound { url };
            cx.notify();
            return;
        };
        if let Some(title) = &found.title
            && form.name.read(cx).value().trim().is_empty()
        {
            form.name
                .update(cx, |i, cx| i.set_value(title.clone(), window, cx));
            form.card_name = Some(title.clone());
        }
        if found.oauth && !form.oauth {
            form.oauth = true;
            form.oauth_from_card = true;
        }
        let mut new_rows = Vec::new();
        for header in &found.headers {
            if header.required && !form.card_headers.contains(&header.name) {
                form.card_headers.push(header.name.clone());
            }
            let listed = form
                .values
                .iter()
                .any(|row| row.name.read(cx).value().trim() == header.name);
            if !listed {
                new_rows.push(header.clone());
            }
        }
        form.lookup = Lookup::Found { url, found };
        for header in new_rows {
            let row = Self::value_row(header.name.clone(), false, window, cx);
            if !header.prefix.is_empty() {
                row.value
                    .update(cx, |i, cx| i.set_value(header.prefix.clone(), window, cx));
            }
            if let Some(form) = &mut self.form {
                form.values.push(row);
                form.row_ids.push(form.next_row);
                form.card_rows.push((form.next_row, header.prefix));
                form.next_row += 1;
            }
        }
        cx.notify();
    }

    pub(super) fn add_row(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let row = Self::value_row(String::new(), false, window, cx);
        row.name.update(cx, |i, cx| i.focus(window, cx));
        if let Some(form) = &mut self.form {
            form.values.push(row);
            form.row_ids.push(form.next_row);
            form.next_row += 1;
        }
        cx.notify();
    }

    pub(super) fn remove_row(&mut self, ix: usize, cx: &mut Context<Self>) {
        if let Some(form) = &mut self.form
            && ix < form.values.len()
        {
            form.values.remove(ix);
            form.row_ids.remove(ix);
            cx.notify();
        }
    }

    /// The form's contents as a draft, or what's wrong with them.
    pub(super) fn draft(form: &McpForm, cx: &App) -> Result<McpDraft, String> {
        let text = |state: &Entity<InputState>| state.read(cx).value().trim().to_string();
        let name = text(&form.name);
        if name.is_empty() {
            return Err("Enter a name.".into());
        }
        let (mut command, mut args, mut url) = (String::new(), Vec::new(), String::new());
        match form.kind {
            McpKind::Stdio => {
                let mut words = shlex::split(&text(&form.command))
                    .ok_or("The command has an unmatched quote.")?
                    .into_iter();
                command = words
                    .next()
                    .ok_or("Enter the command that starts the server.")?;
                args = words.collect();
            }
            McpKind::Http => {
                url = text(&form.url);
                if !crate::text::is_http_url(&url) {
                    return Err("The URL must start with http:// or https://.".into());
                }
            }
        }
        let what = match form.kind {
            McpKind::Stdio => "variable",
            McpKind::Http => "header",
        };
        let mut values: Vec<(String, Option<String>)> = Vec::new();
        for row in &form.values {
            let row_name = text(&row.name);
            let value = row.value.read(cx).value().to_string();
            if row_name.is_empty() {
                if value.is_empty() {
                    continue;
                }
                return Err(format!("Give every {what} a name."));
            }
            if values.iter().any(|(n, _)| *n == row_name) {
                return Err(format!("The {what} {row_name} is listed twice."));
            }
            let keep = value.is_empty() && row.stored.as_deref() == Some(row_name.as_str());
            values.push((row_name, (!keep).then_some(value)));
        }
        // A header the card asks for needs a value while its row is there;
        // removing the row says the user knows better.
        for header in &form.card_headers {
            let empty = form.values.iter().any(|row| {
                let value = row.value.read(cx).value().to_string();
                text(&row.name) == *header && (value.trim().is_empty() || value.ends_with(' '))
            });
            if form.kind == McpKind::Http && empty {
                return Err(format!(
                    "Enter the value of {header}; its server card asks for it."
                ));
            }
        }
        let oauth = form.kind == McpKind::Http && form.oauth;
        let client_name = text(&form.client_name);
        let client_id = text(&form.client_id);
        // The port only counts for a preset client.
        let port = text(&form.redirect_port);
        let redirect_port = match port.as_str() {
            _ if !oauth || client_id.is_empty() => None,
            "" => None,
            port => Some(
                port.parse::<u16>()
                    .ok()
                    .filter(|p| *p != 0)
                    .ok_or("The redirect port must be a number from 1 to 65535.")?,
            ),
        };
        Ok(McpDraft {
            name,
            kind: form.kind,
            command,
            args,
            url,
            values,
            oauth,
            oauth_client_name: (oauth && !client_name.is_empty()).then_some(client_name),
            oauth_client: (oauth && !client_id.is_empty()).then_some(
                crate::mcp_oauth::PresetClient {
                    client_id,
                    redirect_port,
                },
            ),
            instructions: Some(form.instructions.read(cx).value().trim().to_string()),
        })
    }

    pub(super) fn save(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        if self.read_only {
            return;
        }
        let Some(form) = &mut self.form else {
            return;
        };
        if form.saving {
            return;
        }
        let draft = match Self::draft(form, cx) {
            Ok(draft) => draft,
            Err(err) => {
                form.error = Some(err);
                cx.notify();
                return;
            }
        };
        form.saving = true;
        let id = form.id.clone();
        // A new OAuth server signs in right away.
        let sign_in_after = id.is_none() && draft.oauth;
        let task = self.hub.update(cx, |hub, cx| hub.save(id, draft, cx));
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                match result {
                    Ok(added) => {
                        this.form = None;
                        if sign_in_after {
                            this.sign_in(added, cx);
                        }
                    }
                    Err(err) => {
                        if let Some(form) = &mut this.form {
                            form.saving = false;
                            form.error = Some(format!("{err:#}"));
                        }
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    pub(super) fn render_form(
        &self,
        form: &McpForm,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let field = |label, hint, input: AnyElement| crate::form::field(label, hint, input, theme);
        let brand = crate::design::brand(cx);
        let transport = h_flex().gap_2().children(
            [
                (
                    McpKind::Stdio,
                    Lucide::SquareTerminal,
                    "Local command",
                    "Runs on this computer, e.g. with npx",
                ),
                (
                    McpKind::Http,
                    Lucide::Globe,
                    "Remote URL",
                    "A server on the web, often with OAuth",
                ),
            ]
            .into_iter()
            .map(|(kind, icon, title, detail)| {
                let on = form.kind == kind;
                h_flex()
                    .id(SharedString::from(format!("mcp-kind-{title}")))
                    .flex_1()
                    .p_2p5()
                    .gap_2()
                    .rounded(theme.radius)
                    .border_1()
                    .border_color(if on { brand.accent } else { theme.border })
                    .when(on, |d| d.bg(brand.accent_soft))
                    .when(!on, |d| d.cursor_pointer().hover(|d| d.bg(theme.muted)))
                    .child(Icon::new(icon).size(px(18.)))
                    .child(
                        v_flex()
                            .child(div().text_sm().font_medium().child(title))
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(theme.muted_foreground)
                                    .child(detail),
                            ),
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if let Some(form) = &mut this.form {
                            form.kind = kind;
                            form.error = None;
                            cx.notify();
                        }
                    }))
            }),
        );
        let (values_label, values_hint, add_label) = match form.kind {
            McpKind::Stdio => (
                "Environment",
                "Values are kept in the system keyring; the server gets them when it starts.",
                "Add variable",
            ),
            McpKind::Http => (
                "Headers",
                "Values are kept in the system keyring and sent with every request.",
                "Add header",
            ),
        };
        let rows = form.values.iter().enumerate().map(|(ix, row)| {
            let row_id = form.row_ids[ix];
            h_flex()
                .gap_1()
                .child(
                    div()
                        .w(crate::design::layout_px(180.))
                        .child(Input::new(&row.name).small()),
                )
                .child(
                    div()
                        .flex_1()
                        .child(Input::new(&row.value).small().mask_toggle()),
                )
                .child(
                    crate::design::compact_button(("mcp-row-remove", row_id))
                        .icon(IconName::Minus)
                        .xsmall()
                        .ghost()
                        .tooltip("Remove")
                        .on_click(cx.listener(move |this, _, _, cx| {
                            let ix = this
                                .form
                                .as_ref()
                                .and_then(|f| f.row_ids.iter().position(|id| *id == row_id));
                            if let Some(ix) = ix {
                                this.remove_row(ix, cx);
                            }
                        })),
                )
        });
        let values = v_flex().gap_1().children(rows).child(
            h_flex().child(
                crate::design::compact_button("mcp-row-add")
                    .icon(IconName::Plus)
                    .label(add_label)
                    .xsmall()
                    .ghost()
                    .on_click(cx.listener(|this, _, window, cx| this.add_row(window, cx))),
            ),
        );
        let oauth_choice = |oauth: bool, text: &'static str| {
            let on = form.oauth == oauth;
            div()
                .id(SharedString::from(format!("mcp-auth-{text}")))
                .h(px(crate::design::COMPACT_CONTROL))
                .px_3()
                .flex()
                .items_center()
                .rounded(theme.radius)
                .text_sm()
                .cursor_pointer()
                .when(on, |d| {
                    d.bg(theme.background)
                        .font_medium()
                        .border_1()
                        .border_color(theme.border)
                })
                .when(!on, |d| d.text_color(theme.muted_foreground))
                .child(text)
                .on_click(cx.listener(move |this, _, _, cx| {
                    if let Some(form) = &mut this.form {
                        form.oauth = oauth;
                        form.error = None;
                        cx.notify();
                    }
                }))
        };
        crate::form::form_card(
            if form.id.is_some() {
                "Edit MCP server"
            } else {
                "Add MCP server"
            },
            theme,
        )
            .child(transport)
            .when(form.kind == McpKind::Stdio, |d| {
                d.child(
                    h_flex()
                        .gap_3()
                        .items_start()
                        .child(
                            div()
                                .w(crate::design::layout_px(200.))
                                .child(field("Name", None, Input::new(&form.name).small().into_any_element())),
                        )
                        .child(div().flex_1().child(field(
                            "Command",
                            Some("With its arguments, as you'd type it in a terminal."),
                            Input::new(&form.command).small().into_any_element(),
                        ))),
                )
            })
            .when(form.kind == McpKind::Http, |d| {
                let adding = form.id.is_none();
                let looking = matches!(form.lookup, Lookup::Looking { .. });
                let url_input = Input::new(&form.url).small().when(looking, |i| {
                    i.suffix(
                        h_flex()
                            .gap_1p5()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(Spinner::new().xsmall())
                            .child("Looking for a server card…"),
                    )
                });
                let url_hint = match &form.lookup {
                    Lookup::NotFound { .. } => None,
                    _ if adding => Some(
                        "Paste the server's address. Girard reads its server card, if it has \
                         one, and fills in the rest.",
                    ),
                    _ => None,
                };
                let sign_in = h_flex()
                    .gap_2()
                    .child(
                        h_flex()
                            .p_0p5()
                            .gap_0p5()
                            .rounded(theme.radius)
                            .bg(theme.muted)
                            .child(oauth_choice(false, "Headers only"))
                            .child(oauth_choice(true, "OAuth in browser")),
                    )
                    .when(form.oauth && form.oauth_from_card, |d| {
                        d.child(
                            div()
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .child("From its server card"),
                        )
                    });
                d.child(field("URL", url_hint, url_input.into_any_element()))
                    .children(match &form.lookup {
                        Lookup::Found { found, .. } => Some(found_tile(found, theme)),
                        Lookup::NotFound { .. } => Some(
                            h_flex()
                                .gap_1p5()
                                .mt(px(-6.))
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .child(Icon::new(IconName::Info).size(px(12.)))
                                .child(
                                    "No server card at this address, so fill in the rest. \
                                     Test checks it once it's added.",
                                )
                                .into_any_element(),
                        ),
                        _ => None,
                    })
                    .child(
                        h_flex()
                            .gap_3()
                            .items_start()
                            .child(
                                div()
                                    .w(crate::design::layout_px(200.))
                                    .child(field("Name", None, Input::new(&form.name).small().into_any_element())),
                            )
                            .child(div().flex_1().child(field(
                                "Sign-in",
                                None,
                                sign_in.into_any_element(),
                            ))),
                    )
                .when(form.oauth, |d| {
                    d.child(field(
                        "Client name",
                        Some("The name Girard registers under when you sign in. Leave empty for the default."),
                        Input::new(&form.client_name).small().into_any_element(),
                    ))
                    .child(field(
                        "Client ID",
                        Some("For servers that only accept an app registered ahead of time, such as Microsoft Work IQ. Leave empty to register Girard."),
                        Input::new(&form.client_id).small().into_any_element(),
                    ))
                    .child(field(
                        "Redirect port",
                        Some("The loopback port that client's redirect is registered on."),
                        Input::new(&form.redirect_port).small().into_any_element(),
                    ))
                })
            })
            .child(field(
                values_label,
                Some(if form.kind == McpKind::Http && !form.card_headers.is_empty() {
                    "Its server card asks for these headers. Values are kept in the system \
                     keyring and sent with every request."
                } else {
                    values_hint
                }),
                values.into_any_element(),
            ))
            .child(field(
                "Instructions for agents",
                Some("Every agent given this server is told this, such as when to use it and \
                      what to prefer it over. Marketplace servers can fill it in."),
                Textarea::new(&form.instructions).w_full().small().into_any_element(),
            ))
            .children(crate::form::editor_footer(
                form.error.clone(),
                false,
                Some(crate::form::cancel_button("mcp-cancel", "Cancel").on_click(
                    cx.listener(|this, _, _, cx| {
                        this.form = None;
                        cx.notify();
                    }),
                )),
                crate::form::save_button(
                    "mcp-save",
                    if form.id.is_some() {
                        "Save"
                    } else if form.kind == McpKind::Http && form.oauth {
                        "Add and sign in"
                    } else {
                        "Add server"
                    },
                )
                .loading(form.saving)
                .disabled(self.read_only)
                .on_click(cx.listener(|this, _, window, cx| this.save(window, cx))),
                theme,
            ))
            .into_any_element()
    }
}
