use crate::design::px;
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};

use providers::ollama::OllamaStatus;

use super::*;

/// A short pill naming a harness that can use a provider.
fn harness_chip(id: &str, label: &'static str, gateway: bool, theme: &Theme) -> AnyElement {
    div()
        .id(SharedString::from(format!("harness-{id}-{label}")))
        .px_1p5()
        .py_0p5()
        .rounded(theme.radius)
        .border_1()
        .border_color(theme.border)
        .text_xs()
        .text_color(theme.muted_foreground)
        .whitespace_nowrap()
        .child(label)
        .when(gateway, |chip| {
            chip.tooltip(move |window, cx| {
                gpui_kit::component::tooltip::Tooltip::new("Through Girard's gateway")
                    .build(window, cx)
            })
        })
        .into_any_element()
}

impl SettingsDialog {
    pub(super) fn render_providers(&mut self, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        // Ollama's row follows it starting and stopping while this shows.
        self.local.models.update(cx, |m, cx| m.watch(cx));
        let providers: Vec<_> = self.hub.read(cx).providers().to_vec();
        let editing = self.form.is_some() || self.bedrock.is_some();
        let this = cx.entity().downgrade();
        let add = crate::design::button("add-provider")
            .icon(IconName::Plus)
            .label("Add provider")
            .small()
            .secondary()
            .disabled(editing)
            .dropdown_caret(true)
            .dropdown_menu(move |menu, _, _| {
                let (endpoint, bedrock) = (this.clone(), this.clone());
                menu.item(
                    PopupMenuItem::new("OpenAI-compatible endpoint")
                        .icon(IconName::Globe)
                        .on_click(move |_, window, cx| {
                            endpoint
                                .update(cx, |this, cx| this.open_endpoint_form(None, window, cx))
                                .ok();
                        }),
                )
                .item(
                    PopupMenuItem::new("AWS Bedrock")
                        .icon(Icon::new(gpui_kit::assets::IconName::Cloud))
                        .on_click(move |_, window, cx| {
                            bedrock
                                .update(cx, |this, cx| this.open_bedrock_form(None, window, cx))
                                .ok();
                        }),
                )
            });
        let rows: Vec<AnyElement> = providers
            .iter()
            .enumerate()
            .map(|(ix, p)| self.render_provider(&**p, ix > 0, theme, cx))
            .collect();
        v_flex()
            .gap_3()
            .child(
                h_flex()
                    .gap_4()
                    .justify_between()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_sm()
                            .text_color(theme.muted_foreground)
                            .child("Sign in to subscriptions, or connect your own endpoints."),
                    )
                    .child(div().flex_shrink_0().child(add)),
            )
            // A form opens at the top, where the button that opened it is.
            .when(self.form.is_some(), |d| d.child(self.render_form(theme, cx)))
            .when(self.bedrock.is_some(), |d| {
                d.child(self.render_bedrock_form(theme, cx))
            })
            .child(
                v_flex()
                    .rounded(theme.radius_lg)
                    .border_1()
                    .border_color(theme.border)
                    .children(rows),
            )
            .children(
                self.hub
                    .read(cx)
                    .config_error()
                    .map(|error| crate::mcp_settings::file_warning(error, theme)),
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
                        "No system keyring, so API keys are kept only until you restart. \
                         Install GNOME Keyring or KWallet, or use systemd 256 or later, to keep them.",
                    ))
            }))
            .into_any_element()
    }

    /// A provider's row: what it is, its state, which harnesses use it, the
    /// one thing to do next, and the rest in its `⋯` menu.
    pub(super) fn render_provider(
        &self,
        p: &dyn Provider,
        divided: bool,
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
        let editing = self.form.is_some() || self.bedrock.is_some();

        let icon = match kind {
            ProviderKind::Copilot => Icon::new(IconName::Github),
            ProviderKind::OpenAiCompatible => Icon::new(IconName::Globe),
            // The component set has no cloud; the icon assets do.
            ProviderKind::Bedrock => Icon::new(gpui_kit::assets::IconName::Cloud),
            ProviderKind::ClaudeSubscription | ProviderKind::ChatGpt => Icon::new(IconName::Bot),
            ProviderKind::Ollama => Icon::new(gpui_kit::assets::IconName::Cpu),
            ProviderKind::AnthropicApi => Icon::new(crate::assets::BrandIcon::Claude),
        };
        let dot = |color: Hsla| {
            div()
                .size(px(6.))
                .rounded_full()
                .bg(color)
                .into_any_element()
        };
        let (mark, line, error): (AnyElement, String, Option<String>) = match &status {
            ProviderStatus::Checking => (
                Spinner::new().xsmall().into_any_element(),
                "Checking…".into(),
                None,
            ),
            ProviderStatus::SignedOut => (
                dot(theme.muted_foreground),
                if signs_in {
                    "Not signed in"
                } else {
                    "Not connected"
                }
                .into(),
                None,
            ),
            ProviderStatus::SigningIn(_) => (
                Spinner::new().xsmall().into_any_element(),
                "Signing in…".into(),
                None,
            ),
            ProviderStatus::Connected(conn) => {
                let mut parts = vec![conn.account.clone()];
                parts.extend(conn.detail.clone());
                parts.push(crate::text::count(conn.models.len(), "model", "models"));
                (dot(theme.success), parts.join(" · "), None)
            }
            // Ollama missing or stopped is a state, not a failure.
            ProviderStatus::Unavailable(u) => match u.status {
                OllamaStatus::NotRunning { installed: false } => (
                    dot(theme.muted_foreground),
                    "Not installed".into(),
                    Some(u.message.clone()),
                ),
                OllamaStatus::NotRunning { installed: true } => (
                    dot(theme.warning),
                    "Not running".into(),
                    Some(u.message.clone()),
                ),
                _ => (
                    dot(theme.danger),
                    "Can't reach".into(),
                    Some(u.message.clone()),
                ),
            },
            ProviderStatus::Error(err) => {
                (dot(theme.danger), "Can't connect".into(), Some(err.clone()))
            }
        };
        let ollama = kind == ProviderKind::Ollama;
        // Ollama missing or stopped says what to do, in the muted color.
        let error_color = match &status {
            ProviderStatus::Unavailable(u)
                if matches!(u.status, OllamaStatus::NotRunning { .. }) =>
            {
                theme.muted_foreground
            }
            _ => theme.danger,
        };

        // Which harnesses can use it; the tooltip says when through the gateway.
        let harnesses: Vec<AnyElement> = HarnessKind::ALL
            .into_iter()
            .filter_map(|h| {
                let route = agent_core::route(h, kind)?;
                Some(harness_chip(
                    &id,
                    h.label(),
                    matches!(route, Route::Gateway(_)),
                    theme,
                ))
            })
            .collect();

        let btn = |suffix: &str| SharedString::from(format!("{suffix}-{id}"));
        // Ollama isn't on this computer: where to get it.
        let get_ollama = matches!(&status, ProviderStatus::Unavailable(u)
            if u.status == OllamaStatus::NotRunning { installed: false })
        .then(|| {
            crate::design::compact_button(btn("get"))
                .icon(IconName::ExternalLink)
                .label("Get Ollama")
                .xsmall()
                .secondary()
                .on_click(|_, _, _| crate::launch::open_url(super::local_models::OLLAMA_DOWNLOAD))
        });
        // The one thing to do next, in gray: the accent stays for live status.
        let action = match &status {
            // Its models open under the row.
            ProviderStatus::Connected(_) if ollama => Some(
                crate::design::compact_button(btn("manage"))
                    .label(if self.local.open {
                        "Hide models"
                    } else {
                        "Manage models"
                    })
                    .xsmall()
                    .secondary()
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.local.open = !this.local.open;
                        cx.notify();
                    })),
            ),
            ProviderStatus::Checking | ProviderStatus::Connected(_) => None,
            ProviderStatus::SigningIn(_) => {
                let id = id.clone();
                Some(
                    crate::design::compact_button(btn("cancel"))
                        .label("Cancel")
                        .xsmall()
                        .secondary()
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.hub.update(cx, |h, cx| h.cancel_sign_in(&id, cx))
                        })),
                )
            }
            ProviderStatus::SignedOut
            | ProviderStatus::Error(_)
            | ProviderStatus::Unavailable(_) => {
                let id = id.clone();
                Some(if signs_in {
                    crate::design::compact_button(btn("sign-in"))
                        .label("Sign in")
                        .xsmall()
                        .secondary()
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.hub.update(cx, |h, cx| {
                                h.sign_in(&id, cx);
                            })
                        }))
                } else {
                    crate::design::compact_button(btn("retry"))
                        .label(if ollama { "Check again" } else { "Retry" })
                        .xsmall()
                        .secondary()
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.hub.update(cx, |h, cx| h.refresh(&id, cx));
                            if ollama {
                                this.local.models.update(cx, |m, cx| m.refresh(cx));
                            }
                        }))
                })
            }
        };

        let connected = matches!(status, ProviderStatus::Connected(_));
        let has_models = matches!(&status, ProviderStatus::Connected(c) if !c.models.is_empty());
        let signing_in = matches!(status, ProviderStatus::SigningIn(_));
        let has_menu = connected || (removable && !signing_in);
        let menu = has_menu.then(|| {
            let this = cx.entity().downgrade();
            let id = id.clone();
            let is_bedrock = kind == ProviderKind::Bedrock;
            crate::design::compact_button(btn("menu"))
                .icon(IconName::Ellipsis)
                .xsmall()
                .ghost()
                .dropdown_menu(move |mut menu, _, _| {
                    let act = |f: fn(
                        &mut SettingsDialog,
                        &str,
                        &mut Window,
                        &mut Context<SettingsDialog>,
                    )| {
                        let (this, id) = (this.clone(), id.clone());
                        move |_: &ClickEvent, window: &mut Window, cx: &mut App| {
                            this.update(cx, |this, cx| f(this, &id, window, cx)).ok();
                        }
                    };
                    if has_models {
                        menu = menu.item(
                            PopupMenuItem::new(if expanded {
                                "Hide models"
                            } else {
                                "Show models"
                            })
                            .on_click(act(|this, id, _, cx| {
                                if !this.expanded.remove(id) {
                                    this.expanded.insert(id.to_string());
                                }
                                cx.notify();
                            })),
                        );
                    }
                    if connected {
                        menu = menu.item(
                            PopupMenuItem::new("Reload models")
                                .icon(IconName::RefreshCw)
                                .on_click(act(|this, id, _, cx| {
                                    this.hub.update(cx, |h, cx| h.refresh(id, cx))
                                })),
                        );
                        if signs_in {
                            // The AWS CLI can only sign out of every SSO
                            // profile at once, so the item says so.
                            menu = menu.item(
                                PopupMenuItem::new(if is_bedrock {
                                    "Sign out of AWS SSO (every profile)"
                                } else {
                                    "Sign out"
                                })
                                .on_click(act(
                                    |this, id, _, cx| {
                                        this.hub.update(cx, |h, cx| h.sign_out(id, cx))
                                    },
                                )),
                            );
                        }
                    }
                    if removable && !signing_in {
                        menu = menu
                            .separator()
                            .item(PopupMenuItem::new("Edit…").disabled(editing).on_click(
                                if is_bedrock {
                                    act(|this, id, window, cx| {
                                        this.open_bedrock_form(Some(id.to_string()), window, cx)
                                    })
                                } else {
                                    act(|this, id, window, cx| {
                                        this.open_endpoint_form(Some(id.to_string()), window, cx)
                                    })
                                },
                            ))
                            .item(
                                PopupMenuItem::new(if is_bedrock {
                                    "Remove connection"
                                } else {
                                    "Remove endpoint"
                                })
                                .icon(Icon::new(gpui_kit::assets::IconName::Trash))
                                .on_click(act(
                                    |this, id, _, cx| {
                                        let result =
                                            this.hub.update(cx, |h, cx| h.remove_provider(id, cx));
                                        if let Err(err) = result {
                                            tracing::warn!("remove provider: {err:#}");
                                        }
                                    },
                                )),
                            );
                    }
                    menu
                })
        });

        let prompt = match &status {
            ProviderStatus::SigningIn(prompt) => {
                Some(self.render_prompt(&id, prompt.as_ref(), theme, cx))
            }
            _ => None,
        };
        let models = match (&status, expanded) {
            (ProviderStatus::Connected(conn), true) => Some(h_flex().flex_wrap().gap_1().children(
                conn.models.iter().map(|m| {
                    div()
                        .text_xs()
                        .px_1p5()
                        .py_0p5()
                        .rounded(theme.radius)
                        .bg(theme.muted)
                        .text_color(theme.muted_foreground)
                        .child(m.display_name().to_string())
                }),
            )),
            _ => None,
        };

        v_flex()
            .px_3()
            .py_2p5()
            .gap_2()
            .when(divided, |d| d.border_t_1().border_color(theme.border))
            .child(
                h_flex()
                    .gap_3()
                    .items_start()
                    .child(
                        div()
                            .size(px(28.))
                            .flex_shrink_0()
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded(theme.radius)
                            .bg(theme.muted)
                            .child(icon.size(px(16.)).text_color(theme.muted_foreground)),
                    )
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .gap_0p5()
                            .child(
                                h_flex()
                                    .gap_2()
                                    .child(div().text_sm().font_semibold().child(p.name()))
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
                                h_flex()
                                    .gap_1p5()
                                    .text_xs()
                                    .text_color(theme.muted_foreground)
                                    .child(mark)
                                    .child(line),
                            )
                            .children(
                                error.map(|err| div().text_xs().text_color(error_color).child(err)),
                            ),
                    )
                    .child(h_flex().gap_1().pt_0p5().flex_wrap().children(harnesses))
                    .child(
                        h_flex()
                            .gap_1()
                            .flex_shrink_0()
                            .children(get_ollama)
                            .children(action)
                            .children(menu),
                    ),
            )
            .children(prompt)
            .when(ollama, |d| d.children(self.render_ollama_panel(theme, cx)))
            .children(models.map(|m| div().pl(px(40.)).child(m)))
            .into_any_element()
    }

    /// What the user has to do to finish signing in.
    pub(super) fn render_prompt(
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
            .ml(px(40.))
            .p_2()
            .rounded(theme.radius)
            .bg(theme.muted.opacity(0.5))
            .text_sm()
            .child(body)
            .into_any_element()
    }
}
