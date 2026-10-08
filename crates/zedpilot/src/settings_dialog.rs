//! The settings dialog: providers to sign in to, the installed harnesses, MCP
//! servers, and (later) general preferences.

use std::collections::HashSet;

use agent_core::{HarnessKind, ProviderKind, Route};
use gpui_kit::component::{
    ActiveTheme as _, Icon, IconName, Sizable as _, Theme,
    button::{Button, ButtonVariants as _},
    checkbox::Checkbox,
    h_flex,
    input::{Input, InputEvent, InputState},
    spinner::Spinner,
    tab::{Tab, TabBar},
    v_flex,
};
use gpui_kit::component::{Disableable as _, StyledExt as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use providers::{LoginPrompt, PRESETS, Provider};

use crate::{
    harnesses,
    mcp::McpHub,
    mcp_settings::{McpSettings, keychain_warning},
    provider_hub::{self, ProviderHub, ProviderStatus},
};

const TABS: [&str; 4] = ["Providers", "Harnesses", "MCP servers", "General"];

/// Adding or editing an OpenAI-compatible endpoint.
struct EndpointForm {
    /// The endpoint being edited; `None` when adding one.
    id: Option<String>,
    name: Entity<InputState>,
    base_url: Entity<InputState>,
    api_key: Entity<InputState>,
    supports_responses: bool,
    error: Option<String>,
    _subscriptions: Vec<Subscription>,
}

pub struct SettingsDialog {
    hub: Entity<ProviderHub>,
    mcp: Entity<McpSettings>,
    tab: usize,
    form: Option<EndpointForm>,
    /// Providers whose model list is shown.
    expanded: HashSet<String>,
    _subscriptions: Vec<Subscription>,
}

impl SettingsDialog {
    #[cfg(test)]
    pub(crate) fn preview_general(&mut self) {
        self.tab = 3;
    }

    pub fn new(
        hub: Entity<ProviderHub>,
        mcp: Entity<McpHub>,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let observe = cx.observe(&hub, |_, _, cx| cx.notify());
        let tab = std::env::var("ZEDPILOT_DEV_SETTINGS")
            .ok()
            .and_then(|t| t.parse().ok())
            .filter(|t| *t < TABS.len())
            .unwrap_or(0);
        Self {
            hub,
            mcp: cx.new(|cx| McpSettings::new(mcp, cx)),
            tab,
            form: None,
            expanded: HashSet::new(),
            _subscriptions: vec![observe],
        }
    }

    // MARK: Endpoint form

    fn open_form(&mut self, id: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
        let existing = id
            .as_deref()
            .and_then(|id| self.hub.read(cx).endpoint(id).cloned());
        let mut input = |placeholder: &str, value: String, masked: bool, cx: &mut Context<Self>| {
            let placeholder = placeholder.to_string();
            cx.new(|cx| {
                InputState::new(window, cx)
                    .placeholder(placeholder)
                    .masked(masked)
                    .default_value(value)
            })
        };
        let name = input(
            "Name, e.g. OpenRouter",
            existing
                .as_ref()
                .map(|e| e.name.clone())
                .unwrap_or_default(),
            false,
            cx,
        );
        let base_url = input(
            "Base URL, e.g. https://openrouter.ai/api/v1",
            existing
                .as_ref()
                .map(|e| e.base_url.clone())
                .unwrap_or_default(),
            false,
            cx,
        );
        let api_key = input(
            if existing.is_some() {
                "API key (leave empty to keep the current one)"
            } else {
                "API key (optional for local servers)"
            },
            String::new(),
            true,
            cx,
        );
        let subscriptions = [&name, &base_url, &api_key]
            .into_iter()
            .map(|state| {
                cx.subscribe_in(state, window, |this, _, event, window, cx| match event {
                    InputEvent::Change => {
                        if let Some(form) = &mut this.form {
                            form.error = None;
                            cx.notify();
                        }
                    }
                    InputEvent::PressEnter { .. } => this.save_form(window, cx),
                    _ => {}
                })
            })
            .collect();
        name.update(cx, |i, cx| i.focus(window, cx));
        self.form = Some(EndpointForm {
            id,
            name,
            base_url,
            api_key,
            supports_responses: existing.is_some_and(|e| e.supports_responses),
            error: None,
            _subscriptions: subscriptions,
        });
        cx.notify();
    }

    fn apply_preset(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(form), Some(preset)) = (&mut self.form, PRESETS.get(ix)) else {
            return;
        };
        form.name
            .update(cx, |i, cx| i.set_value(preset.name, window, cx));
        form.base_url
            .update(cx, |i, cx| i.set_value(preset.base_url, window, cx));
        form.supports_responses = preset.supports_responses;
        form.error = None;
        form.api_key.update(cx, |i, cx| i.focus(window, cx));
        cx.notify();
    }

    fn save_form(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        let Some(form) = &mut self.form else {
            return;
        };
        let name = form.name.read(cx).value().trim().to_string();
        let base_url = form.base_url.read(cx).value().trim().to_string();
        let api_key = form.api_key.read(cx).value().trim().to_string();
        if name.is_empty() || base_url.is_empty() {
            form.error = Some("Enter a name and a base URL.".into());
            cx.notify();
            return;
        }
        if !(base_url.starts_with("http://") || base_url.starts_with("https://")) {
            form.error = Some("The base URL must start with http:// or https://.".into());
            cx.notify();
            return;
        }
        let id = form.id.clone();
        let supports_responses = form.supports_responses;
        let result = self.hub.update(cx, |hub, cx| {
            hub.save_endpoint(
                id.as_deref(),
                &name,
                &base_url,
                &api_key,
                supports_responses,
                cx,
            )
        });
        match result {
            Ok(_) => self.form = None,
            Err(err) => {
                if let Some(form) = &mut self.form {
                    form.error = Some(format!("{err:#}"));
                }
            }
        }
        cx.notify();
    }

    // MARK: Rendering

    fn render_providers(&mut self, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let providers: Vec<_> = self.hub.read(cx).providers().to_vec();
        let mut list =
            v_flex()
                .gap_2()
                .child(div().text_sm().text_color(theme.muted_foreground).child(
                    "Sign in to your subscriptions, or add any OpenAI-compatible endpoint. \
                     Pick the harness and model per session in the composer.",
                ));
        list = list.children(keychain_warning(theme));
        for p in &providers {
            let editing = self
                .form
                .as_ref()
                .is_some_and(|f| f.id.as_deref() == Some(p.id()));
            list = list.child(if editing {
                self.render_form(theme, cx)
            } else {
                self.render_provider(&**p, theme, cx)
            });
        }
        if self.form.as_ref().is_some_and(|f| f.id.is_none()) {
            list = list.child(self.render_form(theme, cx));
        } else if self.form.is_none() {
            list = list.child(
                h_flex().child(
                    crate::design::button("add-endpoint")
                        .icon(IconName::Plus)
                        .label("Add OpenAI-compatible endpoint")
                        .small()
                        .secondary()
                        .on_click(
                            cx.listener(|this, _, window, cx| this.open_form(None, window, cx)),
                        ),
                ),
            );
        }
        list.into_any_element()
    }

    fn render_provider(
        &self,
        p: &dyn Provider,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let hub = self.hub.read(cx);
        let id = p.id().to_string();
        let kind = p.kind();
        let status = hub.status(&id);
        let signs_in = provider_hub::signs_in(kind);
        let removable = p.removable();
        let expanded = self.expanded.contains(&id);

        let icon = match kind {
            ProviderKind::Copilot => IconName::Github,
            ProviderKind::OpenAiCompatible => IconName::Globe,
            ProviderKind::ClaudeSubscription | ProviderKind::ChatGpt => IconName::Bot,
        };
        let (dot, line): (Hsla, AnyElement) = match &status {
            ProviderStatus::Checking => (
                theme.muted_foreground,
                h_flex()
                    .gap_1()
                    .child(Spinner::new().xsmall())
                    .child("Checking…")
                    .into_any_element(),
            ),
            ProviderStatus::SignedOut => (
                theme.muted_foreground,
                div()
                    .child(if signs_in {
                        "Not signed in"
                    } else {
                        "Not connected"
                    })
                    .into_any_element(),
            ),
            ProviderStatus::SigningIn(_) => (
                theme.warning,
                h_flex()
                    .gap_1()
                    .child(Spinner::new().xsmall())
                    .child("Signing in…")
                    .into_any_element(),
            ),
            ProviderStatus::Connected(conn) => {
                let mut parts = vec![conn.account.clone()];
                parts.extend(conn.detail.clone());
                parts.push(match conn.models.len() {
                    1 => "1 model".into(),
                    n => format!("{n} models"),
                });
                (
                    theme.success,
                    div().child(parts.join(" · ")).into_any_element(),
                )
            }
            ProviderStatus::Error(err) => (
                theme.danger,
                div()
                    .text_color(theme.danger)
                    .child(err.clone())
                    .into_any_element(),
            ),
        };

        // Which harnesses can use it, and how.
        let harness_names: Vec<String> = HarnessKind::ALL
            .into_iter()
            .filter_map(|h| {
                let route = agent_core::route(h, kind)?;
                Some(match route {
                    Route::Gateway(_) => format!("{} (via gateway)", h.label()),
                    Route::Native | Route::Direct(_) => h.label().to_string(),
                })
            })
            .collect();

        let mut actions = h_flex().gap_1().flex_shrink_0();
        let btn = |suffix: &str| SharedString::from(format!("{suffix}-{id}"));
        match &status {
            ProviderStatus::Checking => {}
            ProviderStatus::SigningIn(_) => {
                let id = id.clone();
                actions = actions.child(
                    crate::design::compact_button(btn("cancel"))
                        .label("Cancel")
                        .xsmall()
                        .ghost()
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.hub.update(cx, |h, cx| h.cancel_sign_in(&id, cx))
                        })),
                );
            }
            ProviderStatus::Connected(_) => {
                let refresh_id = id.clone();
                actions = actions.child(
                    crate::design::compact_button(btn("refresh"))
                        .icon(IconName::RefreshCw)
                        .xsmall()
                        .ghost()
                        .tooltip("Reload models")
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.hub.update(cx, |h, cx| h.refresh(&refresh_id, cx))
                        })),
                );
                if signs_in {
                    let id = id.clone();
                    actions = actions.child(
                        crate::design::compact_button(btn("sign-out"))
                            .label("Sign out")
                            .xsmall()
                            .secondary()
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.hub.update(cx, |h, cx| h.sign_out(&id, cx))
                            })),
                    );
                }
            }
            ProviderStatus::SignedOut | ProviderStatus::Error(_) => {
                if signs_in {
                    let id = id.clone();
                    actions = actions.child(
                        crate::design::compact_button(btn("sign-in"))
                            .label("Sign in")
                            .xsmall()
                            .primary()
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.hub.update(cx, |h, cx| h.sign_in(&id, cx))
                            })),
                    );
                } else {
                    let id = id.clone();
                    actions = actions.child(
                        crate::design::compact_button(btn("retry"))
                            .label("Retry")
                            .xsmall()
                            .secondary()
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.hub.update(cx, |h, cx| h.refresh(&id, cx))
                            })),
                    );
                }
            }
        }
        if removable && !matches!(status, ProviderStatus::SigningIn(_)) {
            let edit_id = id.clone();
            let remove_id = id.clone();
            actions = actions
                .child(
                    crate::design::compact_button(btn("edit"))
                        .label("Edit")
                        .xsmall()
                        .ghost()
                        .disabled(self.form.is_some())
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.open_form(Some(edit_id.clone()), window, cx)
                        })),
                )
                .child(
                    crate::design::compact_button(btn("remove"))
                        .icon(IconName::Delete)
                        .xsmall()
                        .ghost()
                        .tooltip("Remove endpoint")
                        .on_click(cx.listener(move |this, _, _, cx| {
                            let result = this
                                .hub
                                .update(cx, |h, cx| h.remove_endpoint(&remove_id, cx));
                            if let Err(err) = result {
                                tracing::warn!("remove endpoint: {err:#}");
                            }
                        })),
                );
        }

        let prompt = match &status {
            ProviderStatus::SigningIn(prompt) => {
                Some(self.render_prompt(&id, prompt.as_ref(), theme, cx))
            }
            _ => None,
        };
        let models = match (&status, expanded) {
            (ProviderStatus::Connected(conn), true) => Some(
                h_flex()
                    .flex_wrap()
                    .gap_1()
                    .children(conn.models.iter().map(|m| {
                        div()
                            .text_xs()
                            .px_1p5()
                            .py_0p5()
                            .rounded(theme.radius)
                            .border_1()
                            .border_color(theme.border)
                            .text_color(theme.muted_foreground)
                            .child(m.display_name().to_string())
                    }))
                    .into_any_element(),
            ),
            _ => None,
        };
        let model_toggle = matches!(&status, ProviderStatus::Connected(c) if !c.models.is_empty())
            .then(|| {
                let id = id.clone();
                crate::design::compact_button(btn("models"))
                    .label(if expanded {
                        "Hide models"
                    } else {
                        "Show models"
                    })
                    .xsmall()
                    .link()
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if !this.expanded.remove(&id) {
                            this.expanded.insert(id.clone());
                        }
                        cx.notify();
                    }))
            });

        v_flex()
            .gap_2()
            .p_3()
            .rounded(theme.radius)
            .border_1()
            .border_color(theme.border)
            .child(
                h_flex()
                    .gap_3()
                    .items_start()
                    .child(
                        div()
                            .pt_0p5()
                            .child(Icon::new(icon).small().text_color(theme.muted_foreground)),
                    )
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .gap_0p5()
                            .child(
                                h_flex()
                                    .gap_2()
                                    .child(div().size_2().rounded_full().bg(dot))
                                    .child(div().font_semibold().text_sm().child(p.name()))
                                    .when(removable, |d| {
                                        d.child(
                                            div()
                                                .text_xs()
                                                .text_color(theme.muted_foreground)
                                                .child(kind.label()),
                                        )
                                    }),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(theme.muted_foreground)
                                    .child(line),
                            )
                            .child(
                                h_flex()
                                    .gap_2()
                                    .text_xs()
                                    .text_color(theme.muted_foreground)
                                    .child(format!("Works with {}", harness_names.join(", ")))
                                    .children(model_toggle),
                            ),
                    )
                    .child(actions),
            )
            .children(prompt)
            .children(models)
            .into_any_element()
    }

    /// What the user has to do to finish signing in.
    fn render_prompt(
        &self,
        id: &str,
        prompt: Option<&LoginPrompt>,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let body = match prompt {
            None => div().child("Starting sign-in…").into_any_element(),
            Some(LoginPrompt::DeviceCode { url, code }) => {
                let url = url.clone();
                let code = code.clone();
                v_flex()
                    .gap_2()
                    .child(format!(
                        "Enter this code at {url} (it's on your clipboard, and the page should have opened):"
                    ))
                    .child(
                        h_flex()
                            .gap_2()
                            .child(
                                div()
                                    .px_2()
                                    .py_1()
                                    .rounded(theme.radius)
                                    .bg(theme.secondary)
                                    .font_family(theme.mono_font_family.clone())
                                    .text_base()
                                    .font_semibold()
                                    .child(code.clone()),
                            )
                            .child(
                                crate::design::compact_button(SharedString::from(format!("copy-code-{id}")))
                                    .icon(IconName::Copy)
                                    .label("Copy")
                                    .xsmall()
                                    .secondary()
                                    .on_click(move |_, _, cx| {
                                        cx.write_to_clipboard(ClipboardItem::new_string(
                                            code.clone(),
                                        ))
                                    }),
                            )
                            .child(open_button(id, url)),
                    )
                    .into_any_element()
            }
            Some(LoginPrompt::Browser { url, opened }) => v_flex()
                .gap_2()
                .child(if *opened {
                    "Finish signing in in your browser. If it didn't open, open the page yourself:"
                } else {
                    "Finish signing in in your browser:"
                })
                .child(
                    h_flex()
                        .gap_2()
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .font_family(theme.mono_font_family.clone())
                                .text_xs()
                                .whitespace_nowrap()
                                .text_ellipsis()
                                .overflow_hidden()
                                .child(url.clone()),
                        )
                        .child({
                            let url = url.clone();
                            crate::design::compact_button(SharedString::from(format!(
                                "copy-url-{id}"
                            )))
                            .icon(IconName::Copy)
                            .xsmall()
                            .ghost()
                            .tooltip("Copy link")
                            .on_click(move |_, _, cx| {
                                cx.write_to_clipboard(ClipboardItem::new_string(url.clone()))
                            })
                        })
                        .child(open_button(id, url.clone())),
                )
                .into_any_element(),
        };
        let _ = cx;
        div()
            .ml_7()
            .p_2()
            .rounded(theme.radius)
            .bg(theme.muted.opacity(0.5))
            .text_sm()
            .child(body)
            .into_any_element()
    }

    fn render_form(&self, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let Some(form) = &self.form else {
            return div().into_any_element();
        };
        let editing = form.id.is_some();
        let label = |text: &'static str| {
            div()
                .w(crate::design::layout_px(88.))
                .flex_shrink_0()
                .text_sm()
                .text_color(theme.muted_foreground)
                .child(text)
        };
        v_flex()
            .gap_2()
            .p_3()
            .rounded(theme.radius)
            .border_1()
            .border_color(theme.ring)
            .child(div().font_semibold().text_sm().child(if editing {
                "Edit OpenAI-compatible endpoint"
            } else {
                "Add OpenAI-compatible endpoint"
            }))
            .when(!editing, |d| {
                d.child(h_flex().gap_1().child(label("Preset")).children(
                    PRESETS.iter().enumerate().map(|(ix, preset)| {
                        crate::design::compact_button(("preset", ix))
                            .label(preset.name)
                            .xsmall()
                            .secondary()
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.apply_preset(ix, window, cx)
                            }))
                    }),
                ))
            })
            .child(
                h_flex()
                    .gap_1()
                    .child(label("Name"))
                    .child(Input::new(&form.name).small().h(px(crate::design::CONTROL))),
            )
            .child(
                h_flex().gap_1().child(label("Base URL")).child(
                    Input::new(&form.base_url)
                        .small()
                        .h(px(crate::design::CONTROL)),
                ),
            )
            .child(
                h_flex().gap_1().child(label("API key")).child(
                    Input::new(&form.api_key)
                        .small()
                        .h(px(crate::design::CONTROL))
                        .mask_toggle(),
                ),
            )
            .child(
                h_flex().gap_1().child(label("")).child(
                    Checkbox::new("supports-responses")
                        .label(
                            "Serves the Responses API (/responses), so Codex can use it directly",
                        )
                        .checked(form.supports_responses)
                        .on_click(cx.listener(|this, checked: &bool, _, cx| {
                            if let Some(form) = &mut this.form {
                                form.supports_responses = *checked;
                                cx.notify();
                            }
                        })),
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
                        crate::design::button("endpoint-cancel")
                            .label("Cancel")
                            .small()
                            .ghost()
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.form = None;
                                cx.notify();
                            })),
                    )
                    .child(
                        crate::design::button("endpoint-save")
                            .label(if editing { "Save" } else { "Add and connect" })
                            .small()
                            .primary()
                            .on_click(
                                cx.listener(|this, _, window, cx| this.save_form(window, cx)),
                            ),
                    ),
            )
            .into_any_element()
    }

    fn render_harnesses(&self, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let hub = self.hub.read(cx);
        let rows = HarnessKind::ALL.into_iter().map(|kind| {
            let binary = harnesses::binary(kind);
            let installed = binary.is_some();
            let kinds: Vec<&str> = [
                ProviderKind::ClaudeSubscription,
                ProviderKind::ChatGpt,
                ProviderKind::Copilot,
                ProviderKind::OpenAiCompatible,
            ]
            .into_iter()
            .filter(|p| agent_core::route(kind, *p).is_some())
            .map(ProviderKind::label)
            .collect();
            let usable = hub.harness_usable(kind);
            v_flex()
                .gap_1()
                .p_3()
                .rounded(theme.radius)
                .border_1()
                .border_color(theme.border)
                .child(
                    h_flex()
                        .gap_2()
                        .child(
                            Icon::new(IconName::SquareTerminal)
                                .small()
                                .text_color(theme.muted_foreground),
                        )
                        .child(div().font_semibold().text_sm().child(kind.label()))
                        .child(
                            div()
                                .text_xs()
                                .text_color(if installed {
                                    theme.success
                                } else {
                                    theme.warning
                                })
                                .child(if installed {
                                    "Installed"
                                } else {
                                    "Not installed"
                                }),
                        ),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .font_family(if installed {
                            theme.mono_font_family.clone()
                        } else {
                            theme.font_family.clone()
                        })
                        .child(match &binary {
                            Some(path) => path.display().to_string(),
                            None => harnesses::install_hint(kind).to_string(),
                        }),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(format!(
                            "Uses {}{}",
                            kinds.join(", "),
                            if usable {
                                ""
                            } else {
                                " — none connected yet"
                            }
                        )),
                )
        });
        v_flex()
            .gap_2()
            .child(
                h_flex()
                    .gap_2()
                    .child(
                        div()
                            .flex_1()
                            .text_sm()
                            .text_color(theme.muted_foreground)
                            .child(
                                "The coding agents Wisp drives. Each session picks one; \
                                 its models come from the providers it can use.",
                            ),
                    )
                    .child(
                        crate::design::compact_button("rescan")
                            .icon(IconName::RefreshCw)
                            .label("Rescan")
                            .xsmall()
                            .secondary()
                            .on_click(cx.listener(|_, _, _, cx| {
                                harnesses::rescan();
                                cx.notify();
                            })),
                    ),
            )
            .children(rows)
            .into_any_element()
    }

    fn render_general(&self, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        use crate::design::{self, Appearance};
        v_flex()
            .gap_3()
            .child(div().text_sm().font_medium().child("Appearance"))
            .child(
                div()
                    .text_sm()
                    .text_color(theme.muted_foreground)
                    .child("Choose a theme, or follow your system appearance."),
            )
            .child(
                h_flex().gap_2().children(
                    [
                        ("System", Appearance::System),
                        ("Light", Appearance::Light),
                        ("Dark", Appearance::Dark),
                    ]
                    .into_iter()
                    .map(|(label, value)| {
                        crate::design::button(label)
                            .label(label)
                            .small()
                            .secondary()
                            .toggled(design::preference(cx) == value)
                            .when(design::preference(cx) == value, |b| b.primary())
                            .on_click(cx.listener(move |_, _, window, cx| {
                                design::set_appearance(value, window, cx);
                                cx.notify();
                            }))
                    }),
                ),
            )
            .into_any_element()
    }
}

fn open_button(id: &str, url: String) -> Button {
    crate::design::compact_button(SharedString::from(format!("open-{id}")))
        .icon(IconName::ExternalLink)
        .label("Open page")
        .xsmall()
        .secondary()
        .on_click(move |_, _, _| {
            if let Err(err) = open::that(&url) {
                tracing::warn!("open browser: {err}");
            }
        })
}

impl Render for SettingsDialog {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let content = match self.tab {
            0 => self.render_providers(&theme, cx),
            1 => self.render_harnesses(&theme, cx),
            2 => self.mcp.clone().into_any_element(),
            _ => self.render_general(&theme, cx),
        };
        v_flex()
            .gap_3()
            .child(
                TabBar::new("settings-tabs")
                    .underline()
                    .selected_index(self.tab)
                    .on_click(cx.listener(|this, ix: &usize, _, cx| {
                        this.tab = *ix;
                        cx.notify();
                    }))
                    .children(TABS.iter().map(|t| Tab::new().label(*t))),
            )
            .child(
                div()
                    .id("settings-content")
                    .h((window.viewport_size().height - px(220.))
                        .min(crate::design::layout_px(480.))
                        .max(px(120.)))
                    .overflow_y_scroll()
                    .pr_1()
                    .child(content),
            )
    }
}
