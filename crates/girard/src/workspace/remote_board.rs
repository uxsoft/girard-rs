//! A board's autopilot and who works on its tickets, for paired devices
//! (docs/remote-control.md). A device switches autopilot as the board's own
//! switch does, and picks among the agents and models set up here; it
//! can't change either.

use agent_core::HarnessKind;
use futures::channel::oneshot;
use remote_protocol::rpc::{self, ErrorCode, Reply};

use super::remote_peer::{RemoteReply, refuse};
use super::*;
use crate::agent_picker::{self, CustomPick};
use crate::kanban::{Stage, Ticket};
use crate::remote::{RemoteDevice, RemoteResult};
use crate::store::AgentSetup;

const STEPS: [rpc::AutopilotStep; 5] = [
    rpc::AutopilotStep::Plan,
    rpc::AutopilotStep::Implement,
    rpc::AutopilotStep::Review,
    rpc::AutopilotStep::Fix,
    rpc::AutopilotStep::Merge,
];

/// The step a ticket entering `stage` begins.
fn begins(stage: Stage) -> Option<rpc::AutopilotStep> {
    Some(match stage {
        Stage::Planning => rpc::AutopilotStep::Plan,
        Stage::InProgress => rpc::AutopilotStep::Implement,
        Stage::CodeReview => rpc::AutopilotStep::Review,
        Stage::Merge => rpc::AutopilotStep::Merge,
        Stage::Backlog | Stage::Todo | Stage::Done => return None,
    })
}

/// When `ticket` reached the steps up to `current`, the last time it did.
fn reached(ticket: &Ticket, current: usize) -> Vec<rpc::StepReached> {
    STEPS[..=current]
        .iter()
        .filter_map(|&step| {
            let entry = ticket
                .stages
                .iter()
                .rev()
                .find(|entry| begins(entry.stage) == Some(step))?;
            Some(rpc::StepReached {
                step,
                at: entry.at.timestamp_millis(),
            })
        })
        .collect()
}

/// A mode a ticket can work in: planning has its own.
fn works_in(harness: HarnessKind, unsupported: &[String]) -> Vec<rpc::ModeOption> {
    let h = harnesses::get(harness);
    harnesses::modes_for(harness, unsupported)
        .into_iter()
        .filter(|m| !h.is_plan_mode(&m.id))
        .map(|m| rpc::ModeOption {
            id: m.id,
            label: m.label,
            description: m.description,
        })
        .collect()
}

fn ticket_setup(setup: &AgentSetup) -> rpc::TicketSetup {
    rpc::TicketSetup {
        agent: setup.agent.clone(),
        harness: Some(setup.harness.id().to_string()),
        model: setup.model.clone().map(|id| rpc::ModelRef {
            provider: setup.provider.clone(),
            id,
        }),
        mode: Some(setup.mode.clone()).filter(|m| !m.is_empty()),
    }
}

impl Workspace {
    /// What `project_id`'s autopilot is doing.
    pub(super) fn remote_board(&self, project_id: &str, cx: &App) -> rpc::Board {
        let autopilot = self.project(project_id).is_some_and(|p| p.autopilot);
        let current = autopilot
            .then(|| self.autopilot_current(project_id, cx))
            .flatten()
            .map(|(ticket, step, waiting)| {
                let step = step.min(STEPS.len() - 1);
                rpc::AutopilotTicket {
                    ticket_id: ticket.id.clone(),
                    title: ticket.title.clone(),
                    step: STEPS[step],
                    waiting,
                    reached: reached(ticket, step),
                }
            });
        let mut order = self
            .workflow
            .board_orders
            .get(project_id)
            .cloned()
            .unwrap_or_default();
        order.reconcile(project_id, &self.workflow.tickets);
        let queue = order
            .column(Stage::Todo)
            .iter()
            .filter(|id| current.as_ref().is_none_or(|c| c.ticket_id != **id))
            .filter(|id| {
                self.workflow
                    .ticket(id)
                    .is_some_and(|t| !t.remote && !t.deletion_pending)
            })
            .cloned()
            .collect();
        rpc::Board {
            autopilot,
            current,
            queue,
            paused: self.workflow.autopilot_paused.get(project_id).cloned(),
        }
    }

    /// `board.get`.
    pub(super) fn remote_board_get(&self, project_id: &str, cx: &App) -> RemoteResult {
        if self.project(project_id).is_none() {
            return refuse(ErrorCode::NotFound, "There's no such project.");
        }
        Ok(Reply::Board {
            board: Box::new(self.remote_board(project_id, cx)),
        })
    }

    /// `board.set_autopilot`: switches it in the window, as the board does.
    pub(super) fn remote_set_autopilot(
        &mut self,
        device: RemoteDevice,
        project_id: String,
        on: bool,
        cx: &mut Context<Self>,
    ) -> RemoteReply {
        let Some(project) = self.project(&project_id) else {
            return RemoteReply::Now(refuse(ErrorCode::NotFound, "There's no such project."));
        };
        if project.autopilot == on {
            return RemoteReply::Now(self.remote_board_get(&project_id, cx));
        }
        if let Some(error) = self.workflow.workflow_error.as_ref().filter(|_| on) {
            return RemoteReply::Now(refuse(
                ErrorCode::Unavailable,
                format!("The Kanban board is unavailable: {error}"),
            ));
        }
        let name = project.name.clone();
        let (reply, answer) = oneshot::channel();
        let (handle, this) = (self.window_handle, cx.entity().downgrade());
        cx.defer(move |cx| {
            let result = handle.update(cx, |_, window, cx| {
                this.update(cx, |this, cx| {
                    this.set_autopilot(&project_id, on, window, cx);
                    let what = if on {
                        "Turned Autopilot on"
                    } else {
                        "Turned Autopilot off"
                    };
                    this.remote_log(&device, what, &name, None, None, cx);
                    this.remote_board_get(&project_id, cx)
                })
            });
            let result = result
                .ok()
                .and_then(Result::ok)
                .unwrap_or_else(|| refuse(ErrorCode::Unavailable, "Girard's window is closed."));
            reply.send(result).ok();
        });
        RemoteReply::Later(answer)
    }

    /// `ticket.options`: who can work on a ticket, and who does unless
    /// another is picked.
    pub(super) fn remote_ticket_options(
        &self,
        project_id: &str,
        ticket_id: Option<&str>,
        cx: &mut Context<Self>,
    ) -> RemoteResult {
        if self.project(project_id).is_none() {
            return refuse(ErrorCode::NotFound, "There's no such project.");
        }
        let setup = match ticket_id {
            Some(id) => match self.workflow.ticket(id) {
                Some(t) if t.project_id == project_id && !t.deletion_pending => t.setup.clone(),
                _ => return refuse(ErrorCode::NotFound, "There's no such ticket."),
            },
            None => self.new_ticket_defaults(cx),
        };
        let agents = crate::agents::hub(cx);
        let hub = self.hub.read(cx);
        let usable: Vec<HarnessKind> = HarnessKind::ALL
            .into_iter()
            .filter(|&h| harnesses::binary(h).is_some() && hub.harness_usable(h))
            .collect();
        let agents = agents
            .read(cx)
            .agents()
            .iter()
            .filter_map(|agent| {
                let config = agent.config.as_ref().ok()?;
                usable.contains(&config.harness).then(|| rpc::AgentOption {
                    id: agent.id.clone(),
                    name: agent.name().to_string(),
                    harness: config.harness.id().to_string(),
                    model: hub
                        .models_for(config.harness)
                        .iter()
                        .find(|c| c.provider_id == config.provider && c.model.id == config.model)
                        .map_or_else(
                            || config.model.clone(),
                            |c| c.model.display_name().to_string(),
                        ),
                })
            })
            .collect();
        let harnesses = usable
            .into_iter()
            .map(|harness| rpc::HarnessOption {
                id: harness.id().to_string(),
                name: harness.label().to_string(),
                models: self.remote_harness_models(harness, cx),
                modes: works_in(harness, &[]),
            })
            .collect();
        Ok(Reply::TicketOptions(rpc::TicketOptions {
            agents,
            harnesses,
            setup: ticket_setup(&setup),
        }))
    }

    /// `setup` with what a device picked, checked against what
    /// `ticket.options` offers.
    pub(super) fn remote_apply_setup(
        &self,
        mut setup: AgentSetup,
        picked: &rpc::TicketSetup,
        cx: &App,
    ) -> Result<AgentSetup, (ErrorCode, String)> {
        let invalid = |message: &str| Err((ErrorCode::Invalid, message.to_string()));
        let hub = self.hub.read(cx);
        if let Some(id) = &picked.agent {
            let agents = crate::agents::try_hub(cx);
            let Some(config) = agents.as_ref().and_then(|a| a.read(cx).config(id)) else {
                return invalid("There's no such agent.");
            };
            crate::agents::apply(id, config, &mut setup);
        } else if picked.harness.is_some() || picked.model.is_some() {
            let harness = match &picked.harness {
                Some(id) => HarnessKind::from_id(id),
                None => Some(setup.harness),
            };
            let Some(harness) =
                harness.filter(|&h| harnesses::binary(h).is_some() && hub.harness_usable(h))
            else {
                return invalid("There's no such harness.");
            };
            let Some(model) = &picked.model else {
                return invalid("Choose a model.");
            };
            let models = hub.models_for(harness);
            if !models
                .iter()
                .any(|c| c.provider_id == model.provider && c.model.id == model.id)
            {
                return invalid("There's no such model.");
            }
            agent_picker::apply_custom(
                &mut setup,
                &CustomPick {
                    harness,
                    provider: model.provider.clone(),
                    model: Some(model.id.clone()),
                },
            );
        }
        if let Some(mode) = &picked.mode {
            if !works_in(setup.harness, &[]).iter().any(|m| m.id == *mode) {
                return invalid("There's no such mode.");
            }
            setup.mode = mode.clone();
        }
        crate::ticket_dialog::fit_to_model(&mut setup, hub);
        Ok(setup)
    }

    /// Who works on `ticket`, as its card names them.
    pub(super) fn remote_ticket_agent(&self, ticket: &Ticket, cx: &App) -> Option<String> {
        let setup = &ticket.setup;
        if setup.agent.is_none() && setup.model.is_none() {
            return None;
        }
        let agents = crate::agents::try_hub(cx);
        let (label, _) = agent_picker::label_for(
            setup.agent.as_deref(),
            agents.as_ref().map(|a| a.read(cx)),
            Some((&CustomPick::of(setup), self.hub.read(cx))),
            "",
        );
        Some(label.to_string())
    }
}
