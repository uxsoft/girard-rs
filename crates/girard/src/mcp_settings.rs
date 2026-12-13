//! The "MCP servers" settings tab: the servers every harness gets, with a
//! form to add or edit one.

use crate::design::px;
use gpui_kit::assets::IconName as Lucide;
use gpui_kit::component::{
    ActiveTheme as _, Icon, IconName, Sizable as _, Theme,
    button::ButtonVariants as _,
    h_flex,
    input::{Input, InputState},
    menu::{DropdownMenu as _, PopupMenuItem},
    spinner::Spinner,
    v_flex,
};
use gpui_kit::component::{Disableable as _, StyledExt as _, WindowExt as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use std::collections::HashMap;

use crate::mcp::{
    McpCheck, McpDraft, McpHub, McpKind, McpServerConfig, Offered, SIGN_IN_NEEDED, ServerReport,
    offers_sign_in,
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

/// Why a settings file couldn't be read, so changes aren't saved.
pub fn file_warning(error: &str, theme: &Theme) -> AnyElement {
    h_flex()
        .gap_2()
        .items_start()
        .text_xs()
        .text_color(theme.muted_foreground)
        .child(
            Icon::new(IconName::TriangleAlert)
                .size(px(14.))
                .text_color(theme.warning),
        )
        .child(div().flex_1().min_w_0().child(error.to_string()))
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
    /// A client registered ahead of time (Microsoft Entra); empty to
    /// register one.
    client_id: Entity<InputState>,
    redirect_port: Entity<InputState>,
    values: Vec<ValueRow>,
    /// Keeps row element ids stable as rows come and go.
    next_row: usize,
    row_ids: Vec<usize>,
    error: Option<String>,
    saving: bool,
    /// What looking up a new remote server's URL found.
    lookup: Lookup,
    /// Its server card chose OAuth.
    oauth_from_card: bool,
    /// The headers its server card asks for, which must get a value while
    /// their rows are there.
    card_headers: Vec<String>,
    /// The name the lookup filled in, while it is still that.
    card_name: Option<String>,
    /// The rows the lookup added, by row id, with the value each started
    /// with, so a different URL can take back the untouched ones.
    card_rows: Vec<(usize, String)>,
    _subscriptions: Vec<Subscription>,
}

/// Looking up the URL of a server being added ([`crate::server_card`]).
enum Lookup {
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
const LOOKUP_DELAY: std::time::Duration = std::time::Duration::from_millis(500);

pub struct McpSettings {
    hub: Entity<McpHub>,
    form: Option<McpForm>,
    pub read_only: bool,
    /// Sign-ins waiting for the user's browser, by server id; dropping one
    /// stops waiting.
    signing_in: HashMap<String, Task<()>>,
    /// Why the last sign-in to a server failed, by server id.
    sign_in_errors: HashMap<String, String>,
    /// What each running server's card shows of what it offers, by id.
    tabs: HashMap<String, CapTab>,
    _subscriptions: Vec<Subscription>,
}

/// What a running server's card lists of what it offers.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum CapTab {
    #[default]
    Tools,
    Skills,
    Prompts,
}

impl McpSettings {
    #[cfg(test)]
    pub(crate) fn preview_form(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.open_form(None, window, cx);
        if let Some(form) = &self.form {
            form.name
                .update(cx, |i, cx| i.set_value("GitHub", window, cx));
            form.command.update(cx, |i, cx| {
                i.set_value("npx -y @modelcontextprotocol/server-github", window, cx)
            });
        }
    }

    #[cfg(test)]
    pub(crate) fn preview_lookup(
        &mut self,
        url: &str,
        looking: bool,
        found: Option<crate::server_card::Found>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_form(None, window, cx);
        if let Some(form) = &mut self.form {
            form.kind = McpKind::Http;
            form.url
                .update(cx, |i, cx| i.set_value(url.to_string(), window, cx));
            form.lookup = Lookup::Looking {
                url: url.to_string(),
                _task: Task::ready(()),
            };
        }
        if !looking {
            self.apply_lookup(url.to_string(), found, window, cx);
        }
        cx.notify();
    }

    /// Types `url` into the open form's URL, as the user would.
    #[cfg(test)]
    pub(crate) fn type_url(&mut self, url: &str, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(form) = &self.form {
            form.url
                .update(cx, |i, cx| i.set_value(url.to_string(), window, cx));
        }
        // As the input's change event would.
        self.url_changed(window, cx);
    }

    /// The open form's header names, and those its server card asks for.
    #[cfg(test)]
    pub(crate) fn form_headers(&self, cx: &App) -> (Vec<String>, Vec<String>, bool) {
        let form = self.form.as_ref().expect("a form");
        (
            form.values
                .iter()
                .map(|r| r.name.read(cx).value().to_string())
                .collect(),
            form.card_headers.clone(),
            form.oauth,
        )
    }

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
            tabs: HashMap::new(),
            _subscriptions: vec![observe, observe_checks],
        }
    }

    /// Clears the error on edits and saves on Enter.
    fn watch(
        state: &Entity<InputState>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Subscription {
        crate::form::watch(
            state,
            |this: &mut Self| this.form.as_mut().is_some_and(|f| f.error.take().is_some()),
            Some(Self::save),
            window,
            cx,
        )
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

    fn open_form(&mut self, id: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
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
    fn url_changed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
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
    fn forget_card(form: &mut McpForm, window: &mut Window, cx: &mut Context<Self>) {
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
    fn apply_lookup(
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

    /// Asks before removing server `id`, with the secrets and sign-in that
    /// go with it.
    fn set_trusted(
        &mut self,
        id: &str,
        trusted: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Err(err) = self.hub.update(cx, |h, cx| h.set_trusted(id, trusted, cx)) {
            window.push_notification(format!("Couldn't save: {err:#}"), cx);
        }
    }

    fn confirm_remove(&mut self, id: String, window: &mut Window, cx: &mut Context<Self>) {
        let Some(server) = self.hub.read(cx).server(&id).cloned() else {
            return;
        };
        let mut alert =
            crate::confirm::Confirm::new(format!("Remove “{}”?", server.name), "Remove")
                .item(Lucide::Settings, "Its settings")
                .irreversible();
        if !server.value_names.is_empty() {
            let values =
                crate::text::count(server.value_names.len(), "saved value", "saved values");
            alert = alert.item(
                Lucide::KeyRound,
                format!("Its {values} in the system keychain"),
            );
        }
        if server.oauth {
            alert = alert.item(Lucide::Lock, "Its sign-in");
        }
        let hub = self.hub.downgrade();
        alert.open(window, cx, move |window, cx| {
            if let Ok(Err(err)) = hub.update(cx, |hub, cx| hub.remove(&id, cx)) {
                window.push_notification(format!("Couldn't remove the server: {err:#}"), cx);
            }
            true
        });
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

    // MARK: Rendering

    /// Where server `s` stands, and the one thing to do about it.
    fn health(&self, s: &McpServerConfig, cx: &App) -> Health {
        let hub = self.hub.read(cx);
        if self.signing_in.contains_key(&s.id) {
            return Health::Busy("Waiting for you to sign in in your browser…".into());
        }
        if let Some(err) = self.sign_in_errors.get(&s.id) {
            return Health::Attention {
                note: format!("Sign-in failed: {err}"),
                action: Some(Action::SignIn),
            };
        }
        if !s.enabled {
            return Health::Off;
        }
        if !hub.ready() && (!s.value_names.is_empty() || s.oauth) {
            return Health::Busy("Waiting for the keychain…".into());
        }
        match hub.problem(&s.id) {
            Some(problem) if problem == SIGN_IN_NEEDED => {
                return Health::Attention {
                    note: "Not signed in. Sign in in your browser; Girard keeps the token \
                           and refreshes it, and the agents never see it."
                        .into(),
                    action: Some(Action::SignIn),
                };
            }
            Some(problem) => {
                return Health::Attention {
                    note: format!("Can't start: {problem}."),
                    action: Some(Action::Edit),
                };
            }
            None => {}
        }
        if let Some(wider) = hub.wider_sign_in(&s.id) {
            return Health::Attention {
                note: match wider.tool {
                    Some(tool) => format!(
                        "It asks for a wider sign-in to use {tool}. Sign in again to allow it."
                    ),
                    None => "It asks for a wider sign-in. Sign in again to allow it.".into(),
                },
                action: Some(Action::SignIn),
            };
        }
        match hub.check(s, cx) {
            // Not checked yet: a check starts on the next frame.
            None | Some(McpCheck::Checking) => Health::Busy("Checking…".into()),
            Some(McpCheck::Connected(report)) => Health::Running(report),
            Some(McpCheck::NeedsAuth) if offers_sign_in(s) => Health::Attention {
                note: "It asks you to sign in. Sign in in your browser; Girard keeps the \
                       token and the agents never see it."
                    .into(),
                action: Some(Action::SignIn),
            },
            Some(McpCheck::NeedsAuth) => Health::Attention {
                note: "It turned the credentials down (HTTP 401 or 403). Check its headers.".into(),
                action: Some(Action::Edit),
            },
            Some(McpCheck::Failed(err)) => Health::Attention {
                note: err,
                action: Some(Action::Retry),
            },
        }
    }

    /// A server's card; `busy` while a form is open.
    fn render_server(
        &self,
        s: &McpServerConfig,
        health: &Health,
        busy: bool,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let id = s.id.clone();
        let btn = |suffix: &str| SharedString::from(format!("mcp-{suffix}-{id}"));
        let busy = busy || self.read_only;
        let attention = matches!(health, Health::Attention { .. });
        let tone = match health {
            Health::Attention {
                action: Some(Action::SignIn),
                ..
            } => theme.warning,
            Health::Attention { .. } => theme.danger,
            _ => theme.muted_foreground,
        };

        let action = match health {
            Health::Busy(_) if self.signing_in.contains_key(&s.id) => {
                let cancel = s.id.clone();
                Some(
                    crate::design::compact_button(btn("sign-in-cancel"))
                        .label("Cancel sign-in")
                        .xsmall()
                        .secondary()
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.signing_in.remove(&cancel);
                            cx.notify();
                        })),
                )
            }
            Health::Attention {
                action: Some(action),
                ..
            } => {
                let target = s.id.clone();
                let (suffix, label) = match action {
                    Action::SignIn => ("sign-in", "Sign in"),
                    Action::Retry => ("recheck", "Retry"),
                    Action::Edit => ("fix", "Edit"),
                };
                let action = *action;
                Some(
                    crate::design::compact_button(btn(suffix))
                        .label(label)
                        .xsmall()
                        .secondary()
                        .disabled(busy)
                        .on_click(cx.listener(move |this, _, window, cx| match action {
                            Action::SignIn => this.sign_in(target.clone(), cx),
                            Action::Retry => {
                                this.sign_in_errors.remove(&target);
                                this.hub.update(cx, |h, cx| h.recheck(&target, cx))
                            }
                            Action::Edit => this.open_form(Some(target.clone()), window, cx),
                        })),
                )
            }
            _ => None,
        };

        let signed_in = self.hub.read(cx).signed_in(&s.id);
        let checkable = s.enabled && !matches!(health, Health::Busy(_));
        let this = cx.entity().downgrade();
        let menu_id = s.id.clone();
        let oauth = s.oauth;
        let trusted = s.trusted;
        let menu = crate::design::compact_button(btn("menu"))
            .icon(IconName::Ellipsis)
            .xsmall()
            .ghost()
            .disabled(busy)
            .dropdown_menu(move |mut menu, _, _| {
                let act =
                    |f: fn(&mut McpSettings, &str, &mut Window, &mut Context<McpSettings>)| {
                        let (this, id) = (this.clone(), menu_id.clone());
                        move |_: &ClickEvent, window: &mut Window, cx: &mut App| {
                            this.update(cx, |this, cx| f(this, &id, window, cx)).ok();
                        }
                    };
                if checkable {
                    menu = menu.item(
                        PopupMenuItem::new("Check again")
                            .icon(IconName::RefreshCw)
                            .on_click(act(|this, id, _, cx| {
                                this.hub.update(cx, |h, cx| h.recheck(id, cx))
                            })),
                    );
                }
                menu = menu.item(PopupMenuItem::new("Edit…").on_click(act(
                    |this, id, window, cx| this.open_form(Some(id.to_string()), window, cx),
                )));
                let (label, trust): (_, fn(&mut McpSettings, &str, &mut Window, &mut Context<_>)) =
                    if trusted {
                        ("Ask before running its tools", |this, id, window, cx| {
                            this.set_trusted(id, false, window, cx)
                        })
                    } else {
                        (
                            "Trust: run its tools without asking",
                            |this, id, window, cx| this.set_trusted(id, true, window, cx),
                        )
                    };
                menu = menu.item(
                    PopupMenuItem::new(label)
                        .icon(Icon::new(Lucide::ShieldCheck))
                        .on_click(act(trust)),
                );
                if oauth && signed_in {
                    menu = menu.item(PopupMenuItem::new("Sign out").on_click(act(
                        |this, id, _, cx| this.hub.update(cx, |h, cx| h.sign_out(id, cx)),
                    )));
                }
                menu.separator().item(
                    PopupMenuItem::new("Remove server…")
                        .icon(Icon::new(Lucide::Trash))
                        .on_click(act(|this, id, window, cx| {
                            this.confirm_remove(id.to_string(), window, cx)
                        })),
                )
            });

        let toggle_id = s.id.clone();
        let header = h_flex()
            .gap_3()
            .child(
                Icon::new(match s.kind {
                    McpKind::Stdio => Lucide::SquareTerminal,
                    McpKind::Http => Lucide::Globe,
                })
                .size(px(18.))
                .text_color(theme.muted_foreground),
            )
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .child(
                        h_flex()
                            .gap_2()
                            .min_w_0()
                            .child(div().text_sm().font_semibold().child(s.name.clone()))
                            .children(match health {
                                Health::Running(report) => protocol_badge(&s.id, report, theme),
                                _ => None,
                            }),
                    )
                    .child(
                        div()
                            .text_xs()
                            .font_family(theme.mono_font_family.clone())
                            .text_color(theme.muted_foreground)
                            .truncate()
                            .child(s.summary()),
                    ),
            )
            .children(match health {
                Health::Running(_) => Some(
                    div()
                        .text_xs()
                        .text_color(theme.success)
                        .child("Connected")
                        .into_any_element(),
                ),
                Health::Busy(text) if !self.signing_in.contains_key(&s.id) => Some(
                    h_flex()
                        .gap_1p5()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(Spinner::new().xsmall())
                        .child(text.clone())
                        .into_any_element(),
                ),
                _ => None,
            })
            .children(action)
            .child(
                crate::design::switch(btn("enabled"), cx)
                    .checked(s.enabled)
                    .small()
                    .disabled(busy)
                    .tooltip(if s.enabled { "On" } else { "Off" })
                    .on_click(cx.listener(move |this, checked: &bool, window, cx| {
                        if let Err(err) = this
                            .hub
                            .update(cx, |h, cx| h.set_enabled(&toggle_id, *checked, cx))
                        {
                            window.push_notification(format!("Couldn't save: {err:#}"), cx);
                        }
                    })),
            )
            .child(menu);

        // The keychain values it gets, and its OAuth state.
        let mut secrets: Vec<String> = s.value_names.clone();
        if s.oauth && signed_in {
            secrets.push("OAuth: signed in".into());
        }
        let notice = match health {
            Health::Attention { note, .. } => Some((note.clone(), tone)),
            Health::Busy(text) if self.signing_in.contains_key(&s.id) => {
                Some((text.clone(), theme.muted_foreground))
            }
            _ => None,
        };
        v_flex()
            .p_3()
            .gap_2()
            .rounded(theme.radius_lg)
            .border_1()
            .border_color(if attention {
                tone.opacity(0.5)
            } else {
                theme.border
            })
            .when(matches!(health, Health::Off), |d| d.opacity(0.7))
            .child(header)
            .when(s.trusted, |d| {
                d.child(
                    h_flex()
                        .pl(px(30.))
                        .gap_1()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(Icon::new(Lucide::ShieldCheck).size(px(12.)))
                        .child("Trusted: its tools run without asking"),
                )
            })
            .when(!secrets.is_empty(), |d| {
                d.child(
                    h_flex()
                        .pl(px(30.))
                        .gap_1()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(Icon::new(Lucide::KeyRound).size(px(12.)))
                        .child(secrets.join(", ")),
                )
            })
            .children(match health {
                Health::Running(report) => self.capabilities(&s.id, report, theme, cx),
                _ => None,
            })
            .children(notice.map(|(text, color)| {
                h_flex()
                    .gap_2()
                    .items_start()
                    .px_2()
                    .py_1p5()
                    .rounded(theme.radius)
                    .bg(color.opacity(0.08))
                    .text_xs()
                    .child(
                        Icon::new(if color == theme.danger {
                            IconName::CircleAlert
                        } else {
                            IconName::Info
                        })
                        .size(px(14.))
                        .text_color(color),
                    )
                    .child(div().flex_1().min_w_0().whitespace_normal().child(text))
            }))
            .into_any_element()
    }

    /// What a running server offers: a Tools · Skills · Prompts switch with
    /// the Tasks and Apps markers beside it, and the chosen list under it.
    /// `None` when it offers nothing to list.
    fn capabilities(
        &self,
        id: &str,
        report: &ServerReport,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let tabs: Vec<(CapTab, &str, usize)> = [
            (CapTab::Tools, "Tools", report.tools.len()),
            (CapTab::Skills, "Skills", report.skills.len()),
            (CapTab::Prompts, "Prompts", report.prompts.len()),
        ]
        .into_iter()
        .filter(|(_, _, n)| *n > 0)
        .collect();
        let first = tabs.first()?.0;
        let chosen = self
            .tabs
            .get(id)
            .copied()
            .filter(|t| tabs.iter().any(|(tab, _, _)| tab == t))
            .unwrap_or(first);
        let switch = crate::design::segmented(cx).children(tabs.iter().map(|&(tab, label, n)| {
            let target = id.to_string();
            crate::design::segment(
                SharedString::from(format!("mcp-tab-{label}-{id}")),
                tab == chosen,
                cx,
            )
            .label(format!("{label} {n}"))
            .on_click(cx.listener(move |this, _, _, cx| {
                this.tabs.insert(target.clone(), tab);
                cx.notify();
            }))
        }));
        let row = h_flex()
            .pl(px(30.))
            .gap_2p5()
            .child(switch)
            .child(div().flex_1())
            .when(report.tasks, |d| {
                d.child(extension_marker(
                    format!("mcp-tasks-{id}").into(),
                    Lucide::Clock,
                    "Tasks",
                    "Long tool calls run as tasks",
                    theme,
                ))
            })
            .when(report.apps, |d| {
                d.child(extension_marker(
                    format!("mcp-apps-{id}").into(),
                    Lucide::AppWindow,
                    "Apps",
                    "Its tools come with screens of their own, which Claude's apps can show",
                    theme,
                ))
            });
        let panel = match chosen {
            CapTab::Tools => tool_chips(id, &report.tools, theme),
            CapTab::Prompts => offered_list(id, &report.prompts, theme),
            CapTab::Skills => v_flex()
                .gap_2()
                .child(offered_list(id, &report.skills, theme))
                .child(
                    div()
                        .pl(px(30.))
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(
                            "Claude Code loads a skill when it fits the task. Codex and Copilot \
                             don't read MCP skills yet.",
                        ),
                )
                .into_any_element(),
        };
        Some(
            v_flex()
                .gap_2p5()
                .child(row)
                .child(panel)
                .into_any_element(),
        )
    }

    fn render_form(&self, form: &McpForm, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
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
        v_flex()
            .gap_3()
            .p_4()
            .rounded(theme.radius_lg)
            .border_1()
            .border_color(theme.border)
            .bg(theme.sidebar)
            .child(div().text_sm().font_semibold().child(if form.id.is_some() {
                "Edit MCP server"
            } else {
                "Add MCP server"
            }))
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
                            .secondary()
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.form = None;
                                cx.notify();
                            })),
                    )
                    .child(
                        crate::design::button("mcp-save")
                            .label(if form.id.is_some() {
                                "Save"
                            } else if form.kind == McpKind::Http && form.oauth {
                                "Add and sign in"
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

/// Whether `url` is worth looking up: an HTTPS address, or one on this
/// computer.
fn lookup_worthy(url: &str) -> bool {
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
fn found_tile(found: &crate::server_card::Found, theme: &Theme) -> AnyElement {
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

/// The `MCP <revision>` badge beside a running server's name.
fn protocol_badge(id: &str, report: &ServerReport, theme: &Theme) -> Option<AnyElement> {
    let version = report.protocol.clone()?;
    let tip: SharedString = if report.modern {
        format!("Speaks MCP {version}").into()
    } else {
        "An older MCP revision. It works; agents use the 2025 handshake with it.".into()
    };
    Some(
        div()
            .id(SharedString::from(format!("mcp-protocol-{id}")))
            .flex_shrink_0()
            .px(px(5.))
            .rounded(px(5.))
            .border_1()
            .border_color(theme.border)
            .text_xs()
            .font_family(theme.mono_font_family.clone())
            .text_color(theme.muted_foreground)
            .child(format!("MCP {version}"))
            .tooltip(move |window, cx| {
                gpui_kit::component::tooltip::Tooltip::new(tip.clone()).build(window, cx)
            })
            .into_any_element(),
    )
}

/// A marker for an extension a server speaks, such as Tasks.
fn extension_marker(
    id: SharedString,
    icon: Lucide,
    label: &'static str,
    tip: &'static str,
    theme: &Theme,
) -> AnyElement {
    h_flex()
        .id(id)
        .gap_1()
        .text_xs()
        .text_color(theme.muted_foreground)
        .child(Icon::new(icon).size(px(12.)))
        .child(label)
        .tooltip(move |window, cx| {
            gpui_kit::component::tooltip::Tooltip::new(tip).build(window, cx)
        })
        .into_any_element()
}

/// Skills or prompts as a bordered list: the name, then what it does; six,
/// then how many more, with their names in a tooltip.
fn offered_list(id: &str, items: &[Offered], theme: &Theme) -> AnyElement {
    const SHOWN: usize = 6;
    let rest = items.len().saturating_sub(SHOWN);
    let more: SharedString = items
        .iter()
        .skip(SHOWN)
        .map(|i| i.name.as_str())
        .collect::<Vec<_>>()
        .join(", ")
        .into();
    let shown = items.len().min(SHOWN);
    v_flex()
        .ml(px(30.))
        .rounded(theme.radius)
        .border_1()
        .border_color(theme.border)
        .children(items.iter().take(SHOWN).enumerate().map(|(ix, item)| {
            h_flex()
                .gap_2p5()
                .items_start()
                .px_2p5()
                .py_2()
                .when(ix + 1 < shown || rest > 0, |d| {
                    d.border_b_1().border_color(theme.border)
                })
                .child(
                    div()
                        .w(crate::design::layout_px(160.))
                        .flex_shrink_0()
                        .text_xs()
                        .font_family(theme.mono_font_family.clone())
                        .truncate()
                        .child(item.name.clone()),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .whitespace_normal()
                        .child(item.description.clone()),
                )
        }))
        .when(rest > 0, |d| {
            d.child(
                div()
                    .id(SharedString::from(format!("mcp-offered-more-{id}")))
                    .px_2p5()
                    .py_1p5()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(format!("+{rest} more"))
                    .tooltip(move |window, cx| {
                        gpui_kit::component::tooltip::Tooltip::new(more.clone()).build(window, cx)
                    }),
            )
        })
        .into_any_element()
}

/// The names of a server's tools, the first few as chips.
fn tool_chips(id: &str, tools: &[String], theme: &Theme) -> AnyElement {
    const SHOWN: usize = 6;
    let rest = tools.len().saturating_sub(SHOWN);
    let all = tools.join(", ");
    h_flex()
        .pl(px(30.))
        .flex_wrap()
        .gap_1()
        .children(tools.iter().take(SHOWN).map(|tool| {
            div()
                .px_1p5()
                .py_0p5()
                .rounded(theme.radius)
                .bg(theme.muted)
                .text_xs()
                .font_family(theme.mono_font_family.clone())
                .text_color(theme.muted_foreground)
                .child(tool.clone())
        }))
        .when(rest > 0, |d| {
            d.child(
                div()
                    .id(SharedString::from(format!("mcp-tools-{id}")))
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(format!("+{rest} more"))
                    .tooltip(move |window, cx| {
                        gpui_kit::component::tooltip::Tooltip::new(all.clone()).build(window, cx)
                    }),
            )
        })
        .into_any_element()
}

/// Where a server stands, for grouping it.
enum Health {
    Running(ServerReport),
    Busy(String),
    Attention {
        note: String,
        action: Option<Action>,
    },
    Off,
}

/// The one thing to do about a server that needs you.
#[derive(Clone, Copy)]
enum Action {
    SignIn,
    Retry,
    Edit,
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
        let busy = form.is_some();
        let (mut attention, mut running, mut off) = (vec![], vec![], vec![]);
        for s in &servers {
            let health = self.health(s, cx);
            let card = self.render_server(s, &health, busy, &theme, cx);
            match health {
                Health::Attention { .. } => attention.push(card),
                Health::Off => off.push(card),
                Health::Running(_) | Health::Busy(_) => running.push(card),
            }
        }
        let group = |title: &'static str, cards: Vec<AnyElement>| {
            (!cards.is_empty()).then(|| {
                v_flex()
                    .gap_2()
                    .child(
                        h_flex()
                            .gap_2()
                            .text_xs()
                            .font_medium()
                            .text_color(theme.muted_foreground)
                            .child(title)
                            .child(cards.len().to_string()),
                    )
                    .children(cards)
            })
        };
        let list = v_flex()
            .gap_4()
            .child(
                h_flex()
                    .gap_4()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_sm()
                            .text_color(theme.muted_foreground)
                            .child(
                                "Extra tools for the agents. Enabled servers start with every \
                                 session; Girard checks each by starting it briefly.",
                            ),
                    )
                    .child(
                        div().flex_shrink_0().child(
                            crate::design::button("mcp-add")
                                .icon(IconName::Plus)
                                .label("Add server")
                                .small()
                                .secondary()
                                .disabled(busy || self.read_only)
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.open_form(None, window, cx)
                                })),
                        ),
                    ),
            )
            // A form opens at the top, where the button that opened it is.
            .children(form.as_ref().map(|f| self.render_form(f, &theme, cx)))
            .children(group("Needs attention", attention))
            .children(group("Running", running))
            .children(group("Off", off))
            .when(servers.is_empty() && !busy, |d| {
                d.child(
                    div()
                        .text_sm()
                        .text_color(theme.muted_foreground)
                        .child("No servers yet. Add one, or find one in the Marketplace."),
                )
            })
            .children(
                self.hub
                    .read(cx)
                    .load_error()
                    .map(|error| file_warning(error, &theme)),
            )
            .children((!secrets::is_persistent()).then(|| {
                h_flex()
                    .gap_2()
                    .items_start()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(
                        Icon::new(IconName::TriangleAlert)
                            .size(px(14.))
                            .text_color(theme.warning),
                    )
                    .child(div().flex_1().min_w_0().child(
                        "No system keyring, so secret values are kept only until you restart. \
                         Install GNOME Keyring or KWallet, or use systemd 256 or later, to keep them.",
                    ))
            }));
        self.form = form;
        list
    }
}
