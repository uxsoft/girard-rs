use super::*;

impl Workspace {
    /// Ghost buttons picking the active session's harness, model and mode.
    pub(super) fn render_pickers(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let Some(session) = &self.active else {
            return Vec::new();
        };
        let record = &session.read(cx).record;
        let (harness, started) = (record.harness, record.started());
        let current = ModelKey {
            provider: record.provider.clone().into(),
            model: record.model.clone().unwrap_or_default().into(),
        };
        let mode = record.mode.clone();
        let hub = self.hub.read(cx);
        let harnesses: Vec<(HarnessKind, String, bool)> = HarnessKind::ALL
            .into_iter()
            .map(|kind| {
                let installed = harnesses::binary(kind).is_some();
                let usable = hub.harness_usable(kind);
                let title = match (installed, usable) {
                    (false, _) => format!("{} (not installed)", kind.label()),
                    (true, false) => format!("{} (no provider)", kind.label()),
                    (true, true) => kind.label().to_string(),
                };
                (kind, title, installed && usable)
            })
            .collect();
        let models = hub.models_for(harness);
        let model_label = models
            .iter()
            .find(|c| c.provider_id == *current.provider && c.model.id == *current.model)
            .map(|c| c.model.display_name().to_string())
            .or_else(|| record.model.clone())
            .unwrap_or_else(|| "Model".into());
        let modes = harnesses::get(harness).modes();
        let mode_label = modes
            .iter()
            .find(|m| m.id == mode)
            .map(|m| m.label.clone())
            .unwrap_or_else(|| mode.clone());
        let this = cx.entity().downgrade();

        let harness_button = crate::design::button("harness-picker")
            .ghost()
            .small()
            .icon(harness_icon(harness))
            .label(harness.label())
            .dropdown_caret(true)
            .disabled(started)
            .tooltip(if started {
                "The agent can't change once the session started"
            } else {
                "Agent"
            })
            .dropdown_menu({
                let this = this.clone();
                move |mut menu, _, _| {
                    // Keep the logos; the check goes on the right.
                    menu = menu.check_side(Side::Right);
                    for (kind, title, enabled) in &harnesses {
                        let (this, kind) = (this.clone(), *kind);
                        menu = menu.item(
                            PopupMenuItem::new(title.clone())
                                .icon(harness_icon(kind))
                                .checked(kind == harness)
                                .disabled(!enabled)
                                .on_click(move |_, _, cx| {
                                    this.update(cx, |this, cx| this.apply_harness(kind, cx))
                                        .ok();
                                }),
                        );
                    }
                    menu
                }
            });

        let model_button = crate::design::button("model-picker")
            .max_w(px(200.))
            .ghost()
            .small()
            .icon(model_icon(&current.model))
            .label(model_label)
            .dropdown_caret(true)
            .tooltip("Model")
            .dropdown_menu({
                let this = this.clone();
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
                        let key = ModelKey {
                            provider: c.provider_id.clone().into(),
                            model: c.model.id.clone().into(),
                        };
                        let this = this.clone();
                        menu = menu.item(
                            PopupMenuItem::new(model_title(&c.model))
                                .icon(model_icon(&c.model.id))
                                .checked(key == current)
                                .on_click(move |_, _, cx| {
                                    let key = key.clone();
                                    this.update(cx, |this, cx| this.apply_model(key, cx)).ok();
                                }),
                        );
                    }
                    menu
                }
            });

        let mode_button = crate::design::button("mode-picker")
            .disabled(record.ticket_stage == Some(crate::kanban::Stage::Planning))
            .ghost()
            .small()
            .icon(mode_icon(&mode))
            .label(mode_label)
            .dropdown_caret(true)
            .tooltip("Mode")
            .dropdown_menu(move |mut menu, _, _| {
                menu = menu.check_side(Side::Right);
                for m in &modes {
                    let (this, id) = (this.clone(), m.id.clone());
                    menu = menu.item(
                        PopupMenuItem::new(m.label.clone())
                            .icon(mode_icon(&m.id))
                            .checked(m.id == mode)
                            .on_click(move |_, _, cx| {
                                let id = id.clone();
                                this.update(cx, |this, cx| this.apply_mode(id, cx)).ok();
                            }),
                    );
                }
                menu
            });

        let mut pickers = vec![
            harness_button.into_any_element(),
            model_button.into_any_element(),
        ];
        if let Some(caps) = hub
            .effort_capabilities(harness, &record.provider, record.model.as_deref())
            .filter(|c| !c.levels.is_empty())
        {
            let selected = record.effort.clone();
            let label = selected
                .as_deref()
                .map(|e| caps.label(e))
                .unwrap_or_else(|| "Default".into());
            let weak = cx.entity().downgrade();
            let busy = session.read(cx).is_busy();
            pickers.push(
                crate::design::button("effort-picker")
                    .ghost()
                    .small()
                    .label(format!("Effort: {label}"))
                    .dropdown_caret(true)
                    .tooltip(if busy {
                        "Applies to next turn"
                    } else {
                        "Model effort"
                    })
                    .dropdown_menu(move |mut menu, _, _| {
                        let weak_default = weak.clone();
                        menu = menu.check_side(Side::Right).item(
                            PopupMenuItem::new("Default")
                                .checked(selected.is_none())
                                .on_click(move |_, _, cx| {
                                    weak_default
                                        .update(cx, |this, cx| this.apply_effort(None, cx))
                                        .ok();
                                }),
                        );
                        for level in &caps.levels {
                            let weak = weak.clone();
                            let id = level.id.clone();
                            menu = menu.item(
                                PopupMenuItem::new(level.label.clone())
                                    .checked(selected.as_deref() == Some(level.id.as_str()))
                                    .on_click(move |_, _, cx| {
                                        weak.update(cx, |this, cx| {
                                            this.apply_effort(Some(id.clone()), cx)
                                        })
                                        .ok();
                                    }),
                            );
                        }
                        menu
                    })
                    .into_any_element(),
            );
            if busy {
                pickers.push(
                    div()
                        .text_xs()
                        .text_color(cx.theme().muted_foreground)
                        .child("Applies to next turn")
                        .into_any_element(),
                );
            }
        }
        pickers.push(mode_button.into_any_element());
        pickers
    }
}
