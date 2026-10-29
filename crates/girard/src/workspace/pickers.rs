use super::*;
use crate::agent_picker::{AgentPicker, CustomPick};

impl Workspace {
    /// Ghost buttons picking the active session's agent (or harness and
    /// model), effort and mode.
    pub(super) fn render_pickers(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let Some(session) = &self.active else {
            return Vec::new();
        };
        let record = &session.read(cx).record;
        let harness = record.setup.harness;
        // Once the conversation started, another harness starts a new one.
        let started = record.started();
        let mode = record.setup.mode.clone();
        // While an agent is picked, it sets the harness, model and effort.
        let agent_hub = crate::agents::try_hub(cx);
        let agent_lock: Option<SharedString> = record.setup.agent.as_deref().map(|id| {
            let name = agent_hub
                .as_ref()
                .and_then(|hub| hub.read(cx).config(id).map(|c| c.name.clone()))
                .unwrap_or_else(|| id.to_string());
            format!("Set by agent “{name}”").into()
        });
        let this = cx.entity().downgrade();
        let agent_button = AgentPicker::new(
            "agent-picker",
            record.setup.agent.clone(),
            agent_hub.as_ref(),
            cx,
        )
        .custom(self.hub.clone(), CustomPick::of(&record.setup))
        .when(
            !Self::takes_agent(session.read(cx)),
            AgentPicker::without_agents,
        )
        .ghost()
        .when(record.setup.agent.is_some(), |p| {
            p.tooltip(if started {
                "Agent preset · switching to another harness starts a new conversation with this chat as context"
            } else {
                "Agent preset"
            })
        })
        .on_select({
            let this = this.clone();
            move |id, _, cx| {
                this.update(cx, |this, cx| this.apply_agent(id, cx)).ok();
            }
        })
        .on_custom({
            let this = this.clone();
            move |pick, _, cx| {
                this.update(cx, |this, cx| this.apply_custom(pick, cx)).ok();
            }
        });
        let hub = self.hub.read(cx);
        let modes = harnesses::modes_for(
            harness,
            &hub.unsupported_modes(&record.setup.provider, record.setup.model.as_deref()),
        );
        let mode_label = modes
            .iter()
            .find(|m| m.id == mode)
            .map(|m| m.label.clone())
            .unwrap_or_else(|| mode.clone());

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

        let mut pickers = vec![agent_button.into_any_element()];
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
                    .disabled(agent_lock.is_some())
                    .tooltip(if let Some(lock) = agent_lock.clone() {
                        lock
                    } else if busy {
                        "Applies to next turn".into()
                    } else {
                        "Model effort".into()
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
