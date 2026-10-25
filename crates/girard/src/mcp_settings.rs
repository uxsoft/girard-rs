//! The "MCP servers" settings tab: the servers every harness gets, with a
//! form to add or edit one.

use gpui_kit::assets::IconName as Lucide;
use gpui_kit::component::{
    ActiveTheme as _, Icon, IconName, Sizable as _, Theme,
    button::ButtonVariants as _,
    h_flex,
    input::{Input, InputEvent, InputState},
    spinner::Spinner,
    v_flex,
};
use gpui_kit::component::{Disableable as _, StyledExt as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use std::collections::HashMap;

use crate::mcp::{
    McpCheck, McpDraft, McpHub, McpKind, McpServerConfig, SIGN_IN_NEEDED, offers_sign_in,
};

/// A warning when secrets only last until reboot: Linux without a Secret
/// Service (GNOME Keyring, or KWallet with its Secret Service enabled) or
/// `systemd-creds` (systemd 256 or later).
pub fn keychain_warning(theme: &Theme) -> Option<AnyElement> {
    if secrets::is_persistent() {
        return None;
    }
    Some(
        h_flex()
            .gap_2()
            .items_start()
            .p_2()
            .rounded(theme.radius)
            .border_1()
            .border_color(theme.warning)
            .text_xs()
            .child(
                Icon::new(IconName::TriangleAlert)
                    .small()
                    .text_color(theme.warning),
            )
            .child(div().flex_1().min_w_0().whitespace_normal().child(
                "No system keyring (Secret Service) or systemd credential encryption is \
                 available, so API keys and MCP values are kept in memory and forgotten when \
                 you restart the computer. Install GNOME Keyring or KWallet, or use systemd \
                 256 or later, to keep them.",
            ))
            .into_any_element(),
    )
}

/// Whether server `s` works, as far as Girard can tell.
pub fn status_line(hub: &McpHub, s: &McpServerConfig, theme: &Theme, cx: &App) -> AnyElement {
    let muted = theme.muted_foreground;
    let (label, color): (SharedString, _) = if !s.enabled {
        ("Not started · disabled".into(), muted)
    } else if !hub.ready() && (!s.value_names.is_empty() || s.oauth) {
        ("Waiting for keychain…".into(), muted)
    } else if hub.problem(&s.id).as_deref() == Some(SIGN_IN_NEEDED) {
        ("Not started · not signed in".into(), theme.warning)
    } else if let Some(problem) = hub.problem(&s.id) {
        (format!("Not started · {problem}").into(), theme.danger)
    } else {
        match hub.check(s, cx) {
            // Not checked yet: a check starts on the next frame.
            None | Some(McpCheck::Checking) => {
                return h_flex()
                    .gap_1p5()
                    .text_xs()
                    .text_color(muted)
                    .child(Spinner::new().xsmall())
                    .child("Checking…")
                    .into_any_element();
            }
            Some(McpCheck::Connected { tools: 1 }) => ("Connected · 1 tool".into(), theme.success),
            Some(McpCheck::Connected { tools }) => {
                (format!("Connected · {tools} tools").into(), theme.success)
            }
            Some(McpCheck::NeedsAuth) if offers_sign_in(s) => {
                ("Needs sign-in".into(), theme.warning)
            }
            Some(McpCheck::NeedsAuth) => (
                "Failed · it turned the credentials down (HTTP 401 or 403)".into(),
                theme.danger,
            ),
            Some(McpCheck::Failed(err)) => (format!("Failed · {err}").into(), theme.danger),
        }
    };
    h_flex()
        .gap_1p5()
        .items_start()
        .text_xs()
        .text_color(color)
        // Level with the first line when the text wraps.
        .child(
            div()
                .mt(px(5.))
                .size_1p5()
                .flex_shrink_0()
                .rounded_full()
                .bg(color),
        )
        .child(div().min_w_0().whitespace_normal().child(label))
        .into_any_element()
}

/// One env var (stdio) or header (HTTP) in the form.
struct ValueRow {
    name: Entity<InputState>,
    value: Entity<InputState>,
    /// The stored name, if the row was loaded from an existing server; an
    /// empty value then keeps the stored one.
    stored: Option<String>,
    _subscriptions: Vec<Subscription>,
}

/// Adding or editing a server.
struct McpForm {
    /// The server being edited; `None` when adding one.
    id: Option<String>,
    kind: McpKind,
    name: Entity<InputState>,
    /// Command and arguments, shell-quoted.
    command: Entity<InputState>,
    url: Entity<InputState>,
    /// Whether the user signs in with OAuth (HTTP only).
    oauth: bool,
    /// The name Girard registers under when signing in; empty for the default.
    client_name: Entity<InputState>,
    values: Vec<ValueRow>,
    /// Keeps row element ids stable as rows come and go.
    next_row: usize,
    row_ids: Vec<usize>,
    error: Option<String>,
    saving: bool,
    _subscriptions: Vec<Subscription>,
}

pub struct McpSettings {
    hub: Entity<McpHub>,
    form: Option<McpForm>,
    pub read_only: bool,
    /// Sign-ins waiting for the user's browser, by server id; dropping one
    /// stops waiting.
    signing_in: HashMap<String, Task<()>>,
    /// Why the last sign-in to a server failed, by server id.
    sign_in_errors: HashMap<String, String>,
    _subscriptions: Vec<Subscription>,
}

impl McpSettings {
    pub fn new(hub: Entity<McpHub>, cx: &mut Context<Self>) -> Self {
        let observe = cx.observe(&hub, |_, _, cx| cx.notify());
        let checks = hub.read(cx).checks().clone();
        let observe_checks = cx.observe(&checks, |_, _, cx| cx.notify());
        Self {
            hub,
            form: None,
            read_only: false,
            signing_in: HashMap::new(),
            sign_in_errors: HashMap::new(),
            _subscriptions: vec![observe, observe_checks],
        }
    }

    fn input(
        placeholder: &str,
        value: String,
        masked: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<InputState> {
        let placeholder = placeholder.to_string();
        cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(placeholder)
                .masked(masked)
                .default_value(value)
        })
    }

    /// Clears the error on edits and saves on Enter.
    fn watch(
        state: &Entity<InputState>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Subscription {
        cx.subscribe_in(state, window, |this, _, event, window, cx| match event {
            InputEvent::Change => {
                if let Some(form) = &mut this.form
                    && form.error.take().is_some()
                {
                    cx.notify();
                }
            }
            InputEvent::PressEnter { .. } => this.save(window, cx),
            _ => {}
        })
    }

    fn value_row(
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
        let name_state = Self::input("NAME", name.clone(), false, window, cx);
        let value = Self::input(value_placeholder, String::new(), true, window, cx);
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

    fn open_form(&mut self, id: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
        if self.read_only {
            return;
        }
        let existing = id
            .as_deref()
            .and_then(|id| self.hub.read(cx).server(id).cloned());
        let get = |f: fn(&McpServerConfig) -> String| existing.as_ref().map(f).unwrap_or_default();
        let name = Self::input(
            "Name, e.g. GitHub",
            get(|s| s.name.clone()),
            false,
            window,
            cx,
        );
        let command = Self::input(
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
        let url = Self::input(
            "URL, e.g. https://mcp.example.com/mcp",
            get(|s| s.url.clone()),
            false,
            window,
            cx,
        );
        let client_name = Self::input(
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
        let values: Vec<ValueRow> = existing
            .iter()
            .flat_map(|s| s.value_names.clone())
            .map(|name| Self::value_row(name, true, window, cx))
            .collect();
        let subscriptions = [&name, &command, &url, &client_name]
            .into_iter()
            .map(|state| Self::watch(state, window, cx))
            .collect();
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
            values,
            next_row: rows,
            row_ids: (0..rows).collect(),
            error: None,
            saving: false,
            _subscriptions: subscriptions,
        });
        cx.notify();
    }

    fn add_row(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let row = Self::value_row(String::new(), false, window, cx);
        row.name.update(cx, |i, cx| i.focus(window, cx));
        if let Some(form) = &mut self.form {
            form.values.push(row);
            form.row_ids.push(form.next_row);
            form.next_row += 1;
        }
        cx.notify();
    }

    fn remove_row(&mut self, ix: usize, cx: &mut Context<Self>) {
        if let Some(form) = &mut self.form
            && ix < form.values.len()
        {
            form.values.remove(ix);
            form.row_ids.remove(ix);
            cx.notify();
        }
    }

    /// The form's contents as a draft, or what's wrong with them.
    fn draft(form: &McpForm, cx: &App) -> Result<McpDraft, String> {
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
                if !(url.starts_with("http://") || url.starts_with("https://")) {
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
        let oauth = form.kind == McpKind::Http && form.oauth;
        let client_name = text(&form.client_name);
        Ok(McpDraft {
            name,
            kind: form.kind,
            command,
            args,
            url,
            values,
            oauth,
            oauth_client_name: (oauth && !client_name.is_empty()).then_some(client_name),
        })
    }

    fn save(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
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
        let task = self.hub.update(cx, |hub, cx| hub.save(id, draft, cx));
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                match result {
                    Ok(()) => this.form = None,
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

    /// Opens the browser to sign in to server `id`.
    fn sign_in(&mut self, id: String, cx: &mut Context<Self>) {
        if self.read_only || self.signing_in.contains_key(&id) {
            return;
        }
        self.sign_in_errors.remove(&id);
        let task = self.hub.update(cx, |h, cx| h.sign_in(&id, cx));
        let key = id.clone();
        let wait = cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                this.signing_in.remove(&key);
                if let Err(err) = result {
                    this.sign_in_errors.insert(key, format!("{err:#}"));
                }
                cx.notify();
            })
            .ok();
        });
        self.signing_in.insert(id, wait);
        cx.notify();
    }

    /// The sign-in controls of OAuth server `s`, if it is one or turned
    /// Girard away.
    fn sign_in_controls(
        &self,
        s: &McpServerConfig,
        busy: bool,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let hub = self.hub.read(cx);
        let id = s.id.clone();
        let btn = |suffix: &str| SharedString::from(format!("mcp-{suffix}-{id}"));
        if self.signing_in.contains_key(&s.id) {
            let cancel = s.id.clone();
            return Some(
                crate::design::compact_button(btn("sign-in-cancel"))
                    .label("Cancel sign-in")
                    .xsmall()
                    .ghost()
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.signing_in.remove(&cancel);
                        cx.notify();
                    }))
                    .into_any_element(),
            );
        }
        if s.oauth && hub.signed_in(&s.id) {
            let out = s.id.clone();
            return Some(
                crate::design::compact_button(btn("sign-out"))
                    .label("Sign out")
                    .xsmall()
                    .ghost()
                    .disabled(busy || self.read_only)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.hub.update(cx, |h, cx| h.sign_out(&out, cx))
                    }))
                    .into_any_element(),
            );
        }
        let turned_away = hub.check(s, cx) == Some(McpCheck::NeedsAuth) && offers_sign_in(s);
        if !(s.oauth && hub.ready()) && !turned_away {
            return None;
        }
        let sign_in = s.id.clone();
        Some(
            crate::design::compact_button(btn("sign-in"))
                .label("Sign in")
                .xsmall()
                .primary()
                .tooltip("Sign in with OAuth in your browser")
                .disabled(busy || self.read_only)
                .on_click(cx.listener(move |this, _, _, cx| this.sign_in(sign_in.clone(), cx)))
                .into_any_element(),
        )
    }

    // MARK: Rendering

    /// A server's card; `busy` while a form is open.
    fn render_server(
        &self,
        s: &McpServerConfig,
        busy: bool,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let id = s.id.clone();
        let btn = |suffix: &str| SharedString::from(format!("mcp-{suffix}-{id}"));
        let sign_in = self.sign_in_controls(s, busy, cx);
        let hub = self.hub.read(cx);
        let status = if self.signing_in.contains_key(&s.id) {
            h_flex()
                .gap_1p5()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child(Spinner::new().xsmall())
                .child("Waiting for you to sign in in your browser…")
                .into_any_element()
        } else {
            status_line(hub, s, theme, cx)
        };
        let sign_in_error = self.sign_in_errors.get(&s.id).cloned();
        let signed_in = hub.signed_in(&s.id);
        let checking = hub.check(s, cx) == Some(McpCheck::Checking);
        let (toggle_id, recheck_id, edit_id, remove_id) =
            (id.clone(), id.clone(), id.clone(), id.clone());
        h_flex()
            .gap_3()
            .p_3()
            .rounded(theme.radius)
            .border_1()
            .border_color(theme.border)
            .child(
                Icon::new(match s.kind {
                    McpKind::Stdio => Lucide::SquareTerminal,
                    McpKind::Http => Lucide::Globe,
                })
                .text_color(theme.muted_foreground),
            )
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .gap_0p5()
                    .child(div().font_semibold().text_sm().child(s.name.clone()))
                    .child(
                        div()
                            .text_xs()
                            .font_family(theme.mono_font_family.clone())
                            .text_color(theme.muted_foreground)
                            .truncate()
                            .child(s.summary()),
                    )
                    .when(!s.value_names.is_empty(), |d| {
                        d.child(
                            h_flex()
                                .gap_1()
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .child(Icon::new(Lucide::KeyRound).xsmall())
                                .child(s.value_names.join(", ")),
                        )
                    })
                    .when(s.oauth, |d| {
                        d.child(
                            h_flex()
                                .gap_1()
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .child(Icon::new(Lucide::KeyRound).xsmall())
                                .child(if signed_in {
                                    "OAuth · signed in"
                                } else {
                                    "OAuth · not signed in"
                                }),
                        )
                    })
                    .child(status)
                    .when_some(sign_in_error, |d, err| {
                        d.child(
                            div()
                                .text_xs()
                                .text_color(theme.danger)
                                .whitespace_normal()
                                .child(format!("Sign-in failed · {err}")),
                        )
                    }),
            )
            .child(
                h_flex()
                    .gap_1()
                    .flex_shrink_0()
                    .children(sign_in)
                    .child(
                        crate::design::switch(btn("enabled"))
                            .checked(s.enabled)
                            .small()
                            .tooltip(if s.enabled { "Enabled" } else { "Disabled" })
                            .on_click(cx.listener(move |this, checked: &bool, _, cx| {
                                this.hub
                                    .update(cx, |h, cx| h.set_enabled(&toggle_id, *checked, cx))
                            })),
                    )
                    .when(s.enabled, |d| {
                        d.child(
                            crate::design::compact_button(btn("recheck"))
                                .icon(IconName::RefreshCw)
                                .xsmall()
                                .ghost()
                                .tooltip("Check again")
                                .disabled(busy || checking)
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.hub.update(cx, |h, cx| h.recheck(&recheck_id, cx))
                                })),
                        )
                    })
                    .child(
                        crate::design::compact_button(btn("edit"))
                            .label("Edit")
                            .xsmall()
                            .ghost()
                            .disabled(busy)
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.open_form(Some(edit_id.clone()), window, cx)
                            })),
                    )
                    .child(
                        crate::design::compact_button(btn("remove"))
                            .icon(IconName::Delete)
                            .xsmall()
                            .ghost()
                            .tooltip("Remove server")
                            .disabled(busy)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.hub.update(cx, |h, cx| h.remove(&remove_id, cx))
                            })),
                    ),
            )
            .into_any_element()
    }

    fn render_form(&self, form: &McpForm, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let label = |text: &'static str| {
            div()
                .w(crate::design::layout_px(88.))
                .flex_shrink_0()
                .text_sm()
                .text_color(theme.muted_foreground)
                .child(text)
        };
        let kind_button = |kind: McpKind, text: &'static str| {
            crate::design::compact_button(SharedString::from(format!("mcp-kind-{text}")))
                .label(text)
                .xsmall()
                .map(|b| {
                    if form.kind == kind {
                        b.primary()
                    } else {
                        b.ghost()
                    }
                })
                .on_click(cx.listener(move |this, _, _, cx| {
                    if let Some(form) = &mut this.form {
                        form.kind = kind;
                        form.error = None;
                        cx.notify();
                    }
                }))
        };
        let (values_label, add_label) = match form.kind {
            McpKind::Stdio => ("Environment", "Add variable"),
            McpKind::Http => ("Headers", "Add header"),
        };
        let rows = form.values.iter().enumerate().map(|(ix, row)| {
            let row_id = form.row_ids[ix];
            h_flex()
                .gap_1()
                .child(
                    div()
                        .w(crate::design::layout_px(160.))
                        .child(Input::new(&row.name).small().h(px(crate::design::CONTROL))),
                )
                .child(
                    div().flex_1().child(
                        Input::new(&row.value)
                            .small()
                            .h(px(crate::design::CONTROL))
                            .mask_toggle(),
                    ),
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
        v_flex()
            .gap_2()
            .p_3()
            .rounded(theme.radius)
            .border_1()
            .border_color(theme.ring)
            .child(div().font_semibold().text_sm().child(if form.id.is_some() {
                "Edit MCP server"
            } else {
                "Add MCP server"
            }))
            .child(
                h_flex()
                    .gap_1()
                    .child(label("Transport"))
                    .child(kind_button(McpKind::Stdio, "Local command"))
                    .child(kind_button(McpKind::Http, "Remote URL")),
            )
            .child(
                h_flex()
                    .gap_1()
                    .child(label("Name"))
                    .child(Input::new(&form.name).small().h(px(crate::design::CONTROL))),
            )
            .when(form.kind == McpKind::Http, |d| {
                let oauth_button = |oauth: bool, text: &'static str| {
                    crate::design::compact_button(SharedString::from(format!("mcp-auth-{text}")))
                        .label(text)
                        .xsmall()
                        .map(|b| {
                            if form.oauth == oauth {
                                b.primary()
                            } else {
                                b.ghost()
                            }
                        })
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if let Some(form) = &mut this.form {
                                form.oauth = oauth;
                                form.error = None;
                                cx.notify();
                            }
                        }))
                };
                d.child(
                    h_flex()
                        .gap_1()
                        .child(label("Sign-in"))
                        .child(oauth_button(false, "Headers only"))
                        .child(oauth_button(true, "OAuth in browser")),
                )
                .when(form.oauth, |d| {
                    d.child(
                        h_flex().gap_1().child(label("Client name")).child(
                            Input::new(&form.client_name)
                                .small()
                                .h(px(crate::design::CONTROL)),
                        ),
                    )
                })
            })
            .child(match form.kind {
                McpKind::Stdio => h_flex().gap_1().child(label("Command")).child(
                    Input::new(&form.command)
                        .small()
                        .h(px(crate::design::CONTROL)),
                ),
                McpKind::Http => h_flex()
                    .gap_1()
                    .child(label("URL"))
                    .child(Input::new(&form.url).small().h(px(crate::design::CONTROL))),
            })
            .child(
                h_flex()
                    .gap_1()
                    .items_start()
                    .child(label(values_label).pt_1())
                    .child(
                        v_flex().flex_1().gap_1().children(rows).child(
                            h_flex().child(
                                crate::design::compact_button("mcp-row-add")
                                    .icon(IconName::Plus)
                                    .label(add_label)
                                    .xsmall()
                                    .ghost()
                                    .on_click(
                                        cx.listener(|this, _, window, cx| this.add_row(window, cx)),
                                    ),
                            ),
                        ),
                    ),
            )
            .when_some(form.error.clone(), |d, err| {
                d.child(div().text_xs().text_color(theme.danger).child(err))
            })
            .child(
                h_flex()
                    .gap_2()
                    .justify_end()
                    .child(
                        crate::design::button("mcp-cancel")
                            .label("Cancel")
                            .small()
                            .ghost()
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.form = None;
                                cx.notify();
                            })),
                    )
                    .child(
                        crate::design::button("mcp-save")
                            .label(if form.id.is_some() {
                                "Save"
                            } else {
                                "Add server"
                            })
                            .small()
                            .primary()
                            .loading(form.saving)
                            .disabled(self.read_only)
                            .on_click(cx.listener(|this, _, window, cx| this.save(window, cx))),
                    ),
            )
            .into_any_element()
    }
}

impl Render for McpSettings {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        if self.hub.read(cx).has_unchecked(cx) {
            let hub = self.hub.clone();
            cx.defer(move |cx| hub.update(cx, |h, cx| h.check_unchecked(cx)));
        }
        let servers = self.hub.read(cx).servers().to_vec();
        let form = self.form.take();
        let mut list = v_flex()
            .gap_2()
            .child(div().text_sm().text_color(theme.muted_foreground).child(
                "MCP servers give the agents extra tools. Enabled servers are passed to \
                     Claude Code, Codex and Copilot CLI when a session starts. Girard checks each \
                     enabled server by starting it briefly and listing its tools. Environment \
                     variable and header values are kept in the system keychain. Remote servers \
                     that use OAuth sign in in your browser; Girard keeps their tokens in the \
                     keychain and refreshes them, and the agents never see them.",
            ))
            .children(keychain_warning(&theme));
        for s in &servers {
            let editing = form
                .as_ref()
                .is_some_and(|f| f.id.as_deref() == Some(&s.id));
            list = list.child(match &form {
                Some(form) if editing => self.render_form(form, &theme, cx),
                _ => self.render_server(s, form.is_some() || self.read_only, &theme, cx),
            });
        }
        match &form {
            Some(form) if form.id.is_none() => {
                list = list.child(self.render_form(form, &theme, cx))
            }
            Some(_) => {}
            None => {
                list = list.child(
                    h_flex().child(
                        crate::design::button("mcp-add")
                            .icon(IconName::Plus)
                            .label("Add MCP server")
                            .disabled(self.read_only)
                            .small()
                            .secondary()
                            .on_click(
                                cx.listener(|this, _, window, cx| this.open_form(None, window, cx)),
                            ),
                    ),
                )
            }
        }
        self.form = form;
        list
    }
}
