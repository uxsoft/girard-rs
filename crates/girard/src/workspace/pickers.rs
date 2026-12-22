use super::*;
use std::rc::Rc;

use crate::agent_picker::{AgentPicker, CustomPick, EffortSection};

impl Workspace {
    /// The composer's caption controls: one chip picking the active
    /// session's agent (or harness and model) and effort, and a switch of
    /// the harness's modes.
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
        let hub = self.hub.read(cx);
        // The model's efforts go in the chip's menu, after who answers.
        let effort = hub
            .effort_capabilities(
                harness,
                &record.setup.provider,
                record.setup.model.as_deref(),
            )
            .filter(|c| !c.levels.is_empty())
            .map(|caps| {
                let this = this.clone();
                EffortSection {
                    levels: caps
                        .levels
                        .iter()
                        .map(|l| (l.id.clone(), l.label.clone().into()))
                        .collect(),
                    selected: record.setup.effort.clone(),
                    locked: agent_lock.clone(),
                    on_select: Rc::new(move |id, _, cx| {
                        this.update(cx, |this, cx| this.apply_effort(id, cx)).ok();
                    }),
                }
            });
        let setup_chip = AgentPicker::new(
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
        .with_harness_name()
        .effort(effort)
        .compact()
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

        let modes = harnesses::modes_for(
            harness,
            &hub.unsupported_modes(&record.setup.provider, record.setup.model.as_deref()),
        );
        let plan = harnesses::get(harness).plan_mode();
        // Planning a ticket keeps plan mode until it moves on.
        let planning = record.ticket == Some(crate::session::TicketPhase::Planning);
        // A narrow composer shows the modes' icons; their names stay in the
        // tooltips.
        let narrow = self.composer_narrow.get();
        let segments = modes.into_iter().enumerate().map(|(ix, m)| {
            let selected = m.id == mode;
            let is_plan = plan.as_deref() == Some(m.id.as_str());
            let tooltip: SharedString = if planning {
                "Planning keeps plan mode".into()
            } else if m.description.is_empty() {
                format!("{} mode", m.label).into()
            } else if narrow {
                // Without its label, the tooltip names the mode.
                format!("{}: {}", m.label, m.description).into()
            } else {
                m.description.clone().into()
            };
            let this = this.clone();
            let id = m.id.clone();
            // Plan mode changes what the agent does next: it takes the
            // primary tint, as the box does.
            if selected && is_plan {
                crate::design::accent_segment(("mode", ix), cx)
            } else {
                crate::design::segment(("mode", ix), selected, cx)
            }
            .icon(mode_icon(m.kind).xsmall())
            .map(|b| {
                if narrow {
                    // An icon alone gets a square button, too narrow for a
                    // segment's padding: room for the icon instead.
                    b.w(crate::design::px(30.)).px_1p5()
                } else {
                    b.label(m.label.clone())
                }
            })
            .disabled(planning)
            .tooltip(tooltip)
            .on_click(move |_, _, cx| {
                let id = id.clone();
                this.update(cx, |this, cx| this.apply_mode(id, cx)).ok();
            })
            .into_any_element()
        });
        let mode_switch = crate::design::segmented(cx)
            .id("mode-switch")
            .children(segments);

        vec![
            setup_chip.into_any_element(),
            mode_switch.into_any_element(),
        ]
    }
}
