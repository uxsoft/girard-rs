//! The "MCP servers" settings tab: the servers every harness gets, with a
//! form to add or edit one.

use crate::design::px;
use crate::mcp::{
    McpCheck, McpDraft, McpHub, McpKind, McpServerConfig, Offered, SIGN_IN_NEEDED, ServerReport,
    offers_sign_in,
};
use gpui_kit::assets::IconName as Lucide;
use gpui_kit::component::{
    ActiveTheme as _, Icon, IconName, Sizable as _, Theme,
    button::ButtonVariants as _,
    h_flex,
    input::{Input, InputEvent, InputState, Textarea, TextareaState},
    menu::{DropdownMenu as _, PopupMenuItem},
    spinner::Spinner,
    v_flex,
};
use gpui_kit::component::{Disableable as _, StyledExt as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use std::collections::HashMap;

mod form;
mod offered;
mod server_card;

use form::*;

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
            crate::notices::report_failure(window, "save", &err, cx);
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
                crate::notices::report_failure(window, "remove the server", &err, cx);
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
                    .map(|error| crate::notices::file_warning(error, &theme)),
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
