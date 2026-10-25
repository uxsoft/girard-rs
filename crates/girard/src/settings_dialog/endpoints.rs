use super::*;

impl SettingsDialog {
    pub(super) fn open_form(
        &mut self,
        id: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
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

    pub(super) fn apply_preset(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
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

    pub(super) fn save_form(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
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

    pub(super) fn render_form(&self, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let Some(form) = &self.form else {
            return div().into_any_element();
        };
        let editing = form.id.is_some();
        let base_url = form.base_url.read(cx).value().to_string();
        form_card(
            if editing {
                "Edit OpenAI-compatible endpoint"
            } else {
                "Add OpenAI-compatible endpoint"
            },
            theme,
        )
        .when(!editing, |d| {
            d.child(start_from(
                PRESETS.iter().enumerate().map(|(ix, preset)| {
                    crate::design::compact_button(("preset", ix))
                        .label(preset.name)
                        .xsmall()
                        .when(preset.base_url == base_url, |b| b.secondary().toggled(true))
                        .when(preset.base_url != base_url, |b| b.ghost())
                        .on_click(
                            cx.listener(move |this, _, window, cx| {
                                this.apply_preset(ix, window, cx)
                            }),
                        )
                }),
                theme,
            ))
        })
        .child(
            h_flex()
                .gap_3()
                .items_start()
                .child(div().flex_1().child(field(
                    "Name",
                    None,
                    Input::new(&form.name).small(),
                    theme,
                )))
                .child(div().flex_1().flex_grow(2.).child(field(
                    "Base URL",
                    None,
                    Input::new(&form.base_url).small(),
                    theme,
                ))),
        )
        .child(field(
            "API key",
            Some(if editing {
                "Leave empty to keep the current key."
            } else {
                "Optional for local servers. Kept in the system keyring."
            }),
            Input::new(&form.api_key).small().mask_toggle(),
            theme,
        ))
        .child(
            Checkbox::new("supports-responses")
                .label("Serves the Responses API (/responses), so Codex can use it directly")
                .checked(form.supports_responses)
                .on_click(cx.listener(|this, checked: &bool, _, cx| {
                    if let Some(form) = &mut this.form {
                        form.supports_responses = *checked;
                        cx.notify();
                    }
                })),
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
                        .secondary()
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
                        .on_click(cx.listener(|this, _, window, cx| this.save_form(window, cx))),
                ),
        )
        .into_any_element()
    }
}
