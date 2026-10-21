use super::*;

impl SettingsDialog {
    pub(super) fn render_providers(&mut self, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let providers: Vec<_> = self.hub.read(cx).providers().to_vec();
        let mut list =
            v_flex()
                .gap_2()
                .child(div().text_sm().text_color(theme.muted_foreground).child(
                    "Sign in to your subscriptions, or add an AWS Bedrock connection or any \
                     OpenAI-compatible endpoint. Pick the harness and model per session in the \
                     composer.",
                ));
        list = list.children(keychain_warning(theme));
        for p in &providers {
            let editing_endpoint = self
                .form
                .as_ref()
                .is_some_and(|f| f.id.as_deref() == Some(p.id()));
            let editing_bedrock = self
                .bedrock
                .as_ref()
                .is_some_and(|f| f.id.as_deref() == Some(p.id()));
            list = list.child(if editing_endpoint {
                self.render_form(theme, cx)
            } else if editing_bedrock {
                self.render_bedrock_form(theme, cx)
            } else {
                self.render_provider(&**p, theme, cx)
            });
        }
        if self.form.as_ref().is_some_and(|f| f.id.is_none()) {
            list = list.child(self.render_form(theme, cx));
        } else if self.bedrock.as_ref().is_some_and(|f| f.id.is_none()) {
            list = list.child(self.render_bedrock_form(theme, cx));
        } else if self.form.is_none() && self.bedrock.is_none() {
            list = list.child(
                h_flex()
                    .gap_2()
                    .child(
                        crate::design::button("add-endpoint")
                            .icon(IconName::Plus)
                            .label("Add OpenAI-compatible endpoint")
                            .small()
                            .secondary()
                            .on_click(
                                cx.listener(|this, _, window, cx| this.open_form(None, window, cx)),
                            ),
                    )
                    .child(
                        crate::design::button("add-bedrock")
                            .icon(IconName::Plus)
                            .label("Add AWS Bedrock")
                            .small()
                            .secondary()
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.open_bedrock_form(None, window, cx)
                            })),
                    ),
            );
        }
        list.into_any_element()
    }

    pub(super) fn render_provider(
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
            ProviderKind::Copilot => Icon::new(IconName::Github),
            ProviderKind::OpenAiCompatible => Icon::new(IconName::Globe),
            // The component set has no cloud; the icon assets do.
            ProviderKind::Bedrock => Icon::new(gpui_kit::assets::IconName::Cloud),
            ProviderKind::ClaudeSubscription | ProviderKind::ChatGpt => Icon::new(IconName::Bot),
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
                    // The AWS CLI can only sign out of every SSO profile at
                    // once, so say so rather than surprise the user.
                    let (label, tooltip) = if kind == ProviderKind::Bedrock {
                        (
                            "Sign out of AWS SSO",
                            Some(
                                "Runs `aws sso logout`, which signs out of AWS SSO for every \
                                 profile on this machine",
                            ),
                        )
                    } else {
                        ("Sign out", None)
                    };
                    let mut button = crate::design::compact_button(btn("sign-out"))
                        .label(label)
                        .xsmall()
                        .secondary();
                    if let Some(tooltip) = tooltip {
                        button = button.tooltip(tooltip);
                    }
                    actions = actions.child(button.on_click(cx.listener(move |this, _, _, cx| {
                        this.hub.update(cx, |h, cx| h.sign_out(&id, cx))
                    })));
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
            let is_bedrock = kind == ProviderKind::Bedrock;
            actions = actions
                .child(
                    crate::design::compact_button(btn("edit"))
                        .label("Edit")
                        .xsmall()
                        .ghost()
                        .disabled(self.form.is_some() || self.bedrock.is_some())
                        .on_click(cx.listener(move |this, _, window, cx| {
                            if is_bedrock {
                                this.open_bedrock_form(Some(edit_id.clone()), window, cx)
                            } else {
                                this.open_form(Some(edit_id.clone()), window, cx)
                            }
                        })),
                )
                .child(
                    crate::design::compact_button(btn("remove"))
                        .icon(IconName::Delete)
                        .xsmall()
                        .ghost()
                        .tooltip(if is_bedrock {
                            "Remove connection"
                        } else {
                            "Remove endpoint"
                        })
                        .on_click(cx.listener(move |this, _, _, cx| {
                            let result = this
                                .hub
                                .update(cx, |h, cx| h.remove_provider(&remove_id, cx));
                            if let Err(err) = result {
                                tracing::warn!("remove provider: {err:#}");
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
                            .child(icon.small().text_color(theme.muted_foreground)),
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
            .ml_7()
            .p_2()
            .rounded(theme.radius)
            .bg(theme.muted.opacity(0.5))
            .text_sm()
            .child(body)
            .into_any_element()
    }
}
