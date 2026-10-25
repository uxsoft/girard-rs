use super::*;

impl SettingsDialog {
    /// Opens the form for a Bedrock connection: `id` to edit one, `None` to
    /// add one. The first AWS profile found prefills it, since most machines
    /// have exactly one.
    pub(super) fn open_bedrock_form(
        &mut self,
        id: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let existing = id
            .as_deref()
            .and_then(|id| self.hub.read(cx).bedrock(id).cloned());
        let profiles = bedrock::profiles();
        let first = profiles.first();
        let mut input = |placeholder: &str, value: String, cx: &mut Context<Self>| {
            let placeholder = placeholder.to_string();
            cx.new(|cx| {
                InputState::new(window, cx)
                    .placeholder(placeholder)
                    .default_value(value)
            })
        };
        let name = input(
            "Name, e.g. AWS Bedrock",
            existing
                .as_ref()
                .map(|b| b.name.clone())
                .unwrap_or_else(|| "AWS Bedrock".into()),
            cx,
        );
        let profile = input(
            "AWS profile, e.g. cline",
            existing
                .as_ref()
                .map(|b| b.profile.clone())
                .or_else(|| first.map(|p| p.name.clone()))
                .unwrap_or_default(),
            cx,
        );
        let region = input(
            "Region, e.g. us-east-1",
            existing
                .as_ref()
                .map(|b| b.region.clone())
                .or_else(|| first.and_then(|p| p.region.clone()))
                .unwrap_or_default(),
            cx,
        );
        let subscriptions = [&name, &profile, &region]
            .into_iter()
            .map(|state| {
                cx.subscribe_in(state, window, |this, _, event, window, cx| match event {
                    InputEvent::Change => {
                        if let Some(form) = &mut this.bedrock {
                            form.error = None;
                            cx.notify();
                        }
                    }
                    InputEvent::PressEnter { .. } => this.save_bedrock_form(window, cx),
                    _ => {}
                })
            })
            .collect();
        name.update(cx, |i, cx| i.focus(window, cx));
        self.bedrock = Some(BedrockForm {
            id,
            name,
            profile,
            region,
            profiles,
            error: None,
            _subscriptions: subscriptions,
        });
        cx.notify();
    }

    /// Fills the form from a profile in `~/.aws/config`.
    pub(super) fn apply_profile(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(form) = &mut self.bedrock else {
            return;
        };
        let Some(profile) = form.profiles.get(ix).cloned() else {
            return;
        };
        form.profile
            .update(cx, |i, cx| i.set_value(profile.name, window, cx));
        if let Some(region) = profile.region {
            form.region
                .update(cx, |i, cx| i.set_value(region, window, cx));
        }
        form.error = None;
        cx.notify();
    }

    pub(super) fn save_bedrock_form(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        let Some(form) = &mut self.bedrock else {
            return;
        };
        let name = form.name.read(cx).value().trim().to_string();
        let profile = form.profile.read(cx).value().trim().to_string();
        let region = form.region.read(cx).value().trim().to_string();
        let id = form.id.clone();
        let result = self.hub.update(cx, |hub, cx| {
            hub.save_bedrock(id.as_deref(), &name, &profile, &region, cx)
        });
        match result {
            Ok(_) => self.bedrock = None,
            Err(err) => {
                if let Some(form) = &mut self.bedrock {
                    form.error = Some(format!("{err:#}"));
                }
            }
        }
        cx.notify();
    }

    // MARK: Rendering

    pub(super) fn render_bedrock_form(&self, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let Some(form) = &self.bedrock else {
            return div().into_any_element();
        };
        let editing = form.id.is_some();
        let profile = form.profile.read(cx).value().to_string();
        form_card(
            if editing {
                "Edit AWS Bedrock connection"
            } else {
                "Add AWS Bedrock connection"
            },
            theme,
        )
        .child(div().text_xs().text_color(theme.muted_foreground).child(
            "Girard uses the AWS CLI's credentials for this profile and stores no secret of \
             its own. Sign in afterwards to run `aws sso login`.",
        ))
        // The profiles found in ~/.aws/config.
        .when(!form.profiles.is_empty(), |d| {
            d.child(start_from(
                form.profiles.iter().enumerate().map(|(ix, p)| {
                    crate::design::compact_button(("aws-profile", ix))
                        .label(p.name.clone())
                        .xsmall()
                        .when(p.name == profile, |b| b.secondary().toggled(true))
                        .when(p.name != profile, |b| b.ghost())
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.apply_profile(ix, window, cx)
                        }))
                }),
                theme,
            ))
        })
        .child(field("Name", None, Input::new(&form.name).small(), theme))
        .child(
            h_flex()
                .gap_3()
                .items_start()
                .child(div().flex_1().child(field(
                    "AWS profile",
                    None,
                    Input::new(&form.profile).small(),
                    theme,
                )))
                .child(div().flex_1().child(field(
                    "Region",
                    None,
                    Input::new(&form.region).small(),
                    theme,
                ))),
        )
        .when_some(form.error.clone(), |d, err| {
            d.child(div().text_xs().text_color(theme.danger).child(err))
        })
        .child(
            h_flex()
                .gap_2()
                .justify_end()
                .child(
                    crate::design::button("bedrock-cancel")
                        .label("Cancel")
                        .small()
                        .secondary()
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.bedrock = None;
                            cx.notify();
                        })),
                )
                .child(
                    crate::design::button("bedrock-save")
                        .label(if editing { "Save" } else { "Add and connect" })
                        .small()
                        .primary()
                        .on_click(
                            cx.listener(|this, _, window, cx| this.save_bedrock_form(window, cx)),
                        ),
                ),
        )
        .into_any_element()
    }
}
