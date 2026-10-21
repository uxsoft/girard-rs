use super::*;

impl SettingsDialog {
    pub(super) fn render_harnesses(&self, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let code_review = self.render_code_review(theme, cx);
        let hub = self.hub.read(cx);
        let rows = HarnessKind::ALL.into_iter().map(|kind| {
            let binary = harnesses::binary(kind);
            let installed = binary.is_some();
            let kinds: Vec<&str> = [
                ProviderKind::ClaudeSubscription,
                ProviderKind::ChatGpt,
                ProviderKind::Copilot,
                ProviderKind::Bedrock,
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
                            None => kind.spec().install_hint(),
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
            .child(code_review)
            .into_any_element()
    }

    /// The harness, model and effort that review tickets in Code Review.
    fn render_code_review(&self, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        use crate::code_review::{self, Reviewer};
        use gpui_kit::component::{
            Side,
            menu::{DropdownMenu as _, PopupMenuItem},
        };
        let current = code_review::reviewer(cx);
        let hub = self.hub.read(cx);
        let this = cx.entity().downgrade();
        let choices: Vec<(HarnessKind, bool)> = HarnessKind::ALL
            .into_iter()
            .map(|kind| {
                (
                    kind,
                    harnesses::binary(kind).is_some() && hub.harness_usable(kind),
                )
            })
            .collect();
        let selected = current.as_ref().map(|r| r.harness);
        let harness_button = crate::design::button("review-harness")
            .secondary()
            .small()
            .label(selected.map_or("Not set", |k| k.label()))
            .dropdown_caret(true)
            .dropdown_menu({
                let (this, hub) = (this.clone(), self.hub.clone());
                move |mut menu, _, _| {
                    let none = this.clone();
                    menu = menu.check_side(Side::Right).item(
                        PopupMenuItem::new("Not set")
                            .checked(selected.is_none())
                            .on_click(move |_, window, cx| {
                                code_review::set(None, window, cx);
                                none.update(cx, |_, cx| cx.notify()).ok();
                            }),
                    );
                    for (kind, enabled) in &choices {
                        let (this, hub, kind) = (this.clone(), hub.clone(), *kind);
                        menu = menu.item(
                            PopupMenuItem::new(kind.label())
                                .checked(selected == Some(kind))
                                .disabled(!enabled)
                                .on_click(move |_, window, cx| {
                                    if let Some(choice) =
                                        hub.read(cx).default_choice(kind, None, None)
                                    {
                                        code_review::set(
                                            Some(Reviewer {
                                                harness: kind,
                                                provider: choice.provider_id,
                                                model: choice.model.id,
                                                effort: None,
                                            }),
                                            window,
                                            cx,
                                        );
                                    }
                                    this.update(cx, |_, cx| cx.notify()).ok();
                                }),
                        );
                    }
                    menu
                }
            });
        let mut pickers = vec![harness_button.into_any_element()];
        if let Some(reviewer) = current {
            let models = hub.models_for(reviewer.harness);
            let model_label = models
                .iter()
                .find(|c| c.provider_id == reviewer.provider && c.model.id == reviewer.model)
                .map(|c| c.model.display_name().to_string())
                .unwrap_or_else(|| reviewer.model.clone());
            let model_button = crate::design::button("review-model")
                .secondary()
                .small()
                .max_w(px(240.))
                .label(model_label)
                .dropdown_caret(true)
                .dropdown_menu({
                    let (this, reviewer) = (this.clone(), reviewer.clone());
                    move |mut menu, _, _| {
                        menu = menu
                            .check_side(Side::Right)
                            .scrollable(true)
                            .max_h(crate::design::layout_px(420.))
                            .min_w(crate::design::layout_px(260.));
                        let mut provider: Option<&str> = None;
                        for c in &models {
                            if provider != Some(c.provider_id.as_str()) {
                                if provider.is_some() {
                                    menu = menu.separator();
                                }
                                menu = menu.label(c.provider_name.clone());
                                provider = Some(&c.provider_id);
                            }
                            let this = this.clone();
                            let chosen = Reviewer {
                                provider: c.provider_id.clone(),
                                model: c.model.id.clone(),
                                effort: None,
                                ..reviewer.clone()
                            };
                            menu = menu.item(
                                PopupMenuItem::new(c.model.display_name().to_string())
                                    .checked(
                                        c.provider_id == reviewer.provider
                                            && c.model.id == reviewer.model,
                                    )
                                    .on_click(move |_, window, cx| {
                                        code_review::set(Some(chosen.clone()), window, cx);
                                        this.update(cx, |_, cx| cx.notify()).ok();
                                    }),
                            );
                        }
                        menu
                    }
                });
            pickers.push(model_button.into_any_element());
            if let Some(caps) = hub
                .effort_capabilities(reviewer.harness, &reviewer.provider, Some(&reviewer.model))
                .filter(|c| !c.levels.is_empty())
            {
                let label = reviewer
                    .effort
                    .as_deref()
                    .map(|e| caps.label(e))
                    .unwrap_or_else(|| "Default".into());
                let levels: Vec<(Option<String>, String)> =
                    std::iter::once((None, "Default".into()))
                        .chain(
                            caps.levels
                                .iter()
                                .map(|l| (Some(l.id.clone()), l.label.clone())),
                        )
                        .collect();
                pickers.push(
                    crate::design::button("review-effort")
                        .secondary()
                        .small()
                        .label(format!("Effort: {label}"))
                        .dropdown_caret(true)
                        .dropdown_menu(move |mut menu, _, _| {
                            menu = menu.check_side(Side::Right);
                            for (id, label) in &levels {
                                let this = this.clone();
                                let chosen = Reviewer {
                                    effort: id.clone(),
                                    ..reviewer.clone()
                                };
                                menu = menu.item(
                                    PopupMenuItem::new(label.clone())
                                        .checked(*id == reviewer.effort)
                                        .on_click(move |_, window, cx| {
                                            code_review::set(Some(chosen.clone()), window, cx);
                                            this.update(cx, |_, cx| cx.notify()).ok();
                                        }),
                                );
                            }
                            menu
                        })
                        .into_any_element(),
                );
            }
        }
        v_flex()
            .gap_2()
            .pt_4()
            .child(div().text_sm().font_medium().child("Code review"))
            .child(div().text_sm().text_color(theme.muted_foreground).child(
                "Reviews a ticket's changes when it moves to Code Review. \
                 It must use a different harness or model than the ticket.",
            ))
            .child(h_flex().gap_2().flex_wrap().children(pickers))
            .into_any_element()
    }
}
