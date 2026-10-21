use super::*;
use crate::{harness_picker::HarnessPicker, model_picker::ModelPicker};

impl Workspace {
    /// Ghost buttons picking the active session's harness, model and mode.
    pub(super) fn render_pickers(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let Some(session) = &self.active else {
            return Vec::new();
        };
        let record = &session.read(cx).record;
        let harness = record.setup.harness;
        let started = record.started();
        // Assistants switch harness at any time; other sessions only before
        // their conversation starts.
        let locked = started && record.assistant_id.is_none();
        let mode = record.setup.mode.clone();
        let hub = self.hub.read(cx);
        let models = hub.models_for(harness);
        let modes = harnesses::get(harness).modes();
        let mode_label = modes
            .iter()
            .find(|m| m.id == mode)
            .map(|m| m.label.clone())
            .unwrap_or_else(|| mode.clone());
        let this = cx.entity().downgrade();

        let harness_button = HarnessPicker::new("harness-picker", Some(harness), hub)
            .ghost()
            .disabled(locked)
            .tooltip(if locked {
                "The agent can't change once the session started"
            } else if started {
                "Agent · switching starts a new conversation (after the current turn)"
            } else {
                "Agent"
            })
            .on_select({
                let this = this.clone();
                move |kind, _, cx| {
                    this.update(cx, |this, cx| this.apply_harness(kind, cx))
                        .ok();
                }
            });

        let model_button = ModelPicker::new(
            "model-picker",
            models,
            &record.setup.provider,
            record.setup.model.as_deref(),
        )
        .ghost()
        .max_w(px(200.))
        .tooltip("Model")
        .on_select({
            let this = this.clone();
            move |c, _, cx| {
                let key = ModelKey {
                    provider: c.provider_id.clone().into(),
                    model: c.model.id.clone().into(),
                };
                this.update(cx, |this, cx| this.apply_model(key, cx)).ok();
            }
        });

        let mode_button = crate::design::button("mode-picker")
            .disabled(record.ticket == Some(crate::session::TicketPhase::Planning))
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
            .effort_capabilities(
                harness,
                &record.setup.provider,
                record.setup.model.as_deref(),
            )
            .filter(|c| !c.levels.is_empty())
        {
            let selected = record.setup.effort.clone();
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
        }
        pickers.push(mode_button.into_any_element());
        pickers
    }
}
