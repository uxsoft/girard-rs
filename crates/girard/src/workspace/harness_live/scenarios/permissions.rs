//! Permission cards, modes, and plan mode's proposal and approval.

use std::time::Duration;

use agent_core::HarnessKind;

use super::super::{
    Expect, Outcome, Scenario,
    rig::{LiveRig, asking_mode, ensure, free_mode, live},
};
use crate::{
    harnesses,
    session::PermissionChoice,
    store::{ChatItem, Decision},
};

const AREA: &str = "Permissions and modes";

pub(in super::super) const ALL: &[Scenario] = &[
    Scenario {
        id: "perm_allow",
        area: AREA,
        feature: "Permission card: Allow",
        mechanism: "`PermissionRequest` → card → `respond_permission`",
        expected: &[],
        run: perm_allow,
    },
    Scenario {
        id: "perm_deny",
        area: AREA,
        feature: "Permission card: Deny",
        mechanism: "`PermissionRequest` → card → `respond_permission`",
        expected: &[],
        run: perm_deny,
    },
    Scenario {
        id: "perm_always",
        area: AREA,
        feature: "Permission card: Always allow",
        mechanism: "`AllowAlways` (`updatedPermissions`, `acceptForSession`, ACP allow_always) \
                    and the session's allow list",
        expected: &[],
        run: perm_always,
    },
    Scenario {
        id: "modes",
        area: AREA,
        feature: "Every mode can be switched to and runs a turn",
        mechanism: "`Harness::modes` less the model's `unsupported_modes` → \
                    `AgentProcess::set_mode`",
        expected: &[],
        run: modes,
    },
    Scenario {
        id: "plan_refuses_writes",
        area: AREA,
        feature: "Plan mode doesn't change files",
        mechanism: "the harness's plan mode",
        expected: &[],
        run: plan_refuses_writes,
    },
    Scenario {
        id: "plan_approve",
        area: AREA,
        feature: "Plan card: approve and implement",
        mechanism: "`ExitPlanMode` (native for Claude, synthetic for Codex), or a \
                    `<proposed_plan>` reply for Copilot → `respond_plan`",
        expected: &[],
        run: plan_approve,
    },
    Scenario {
        id: "plan_reject",
        area: AREA,
        feature: "Plan card: keep planning",
        mechanism: "`respond_plan(None)` → deny with interrupt",
        expected: &[],
        run: plan_reject,
    },
    Scenario {
        id: "girard_tools_trusted",
        area: AREA,
        feature: "Girard's tools run without asking",
        mechanism: "trusted MCP server (`permissions.allow`, `default_tools_approval_mode`, \
                    `--allow-tool`)",
        expected: &[
            (HarnessKind::Codex, Expect::Fail, super::CODEX_NO_MCP),
            (
                HarnessKind::CopilotCli,
                Expect::Fail,
                super::COPILOT_READ_KIND,
            ),
        ],
        run: girard_tools_trusted,
    },
];

/// The pending permission card, once one arrives.
fn permission_card(rig: &mut LiveRig) -> Option<usize> {
    rig.wait_for_item(
        Duration::from_secs(180),
        |i| matches!(i, ChatItem::Permission { decision, .. } if *decision == Decision::Pending),
    )
}

/// Asks for `command` in the asking mode and answers its card with `choice`.
fn answer_shell(rig: &mut LiveRig, command: &str, choice: PermissionChoice) -> Result<(), String> {
    rig.send(&format!(
        "Run exactly this shell command in the current directory: `{command}`. Don't \
         use any other tool, then reply DONE."
    ))?;
    let Some(ix) = permission_card(rig) else {
        return Err(format!("no permission card for `{command}`"));
    };
    rig.with_session(|s, cx| s.respond_permission(ix, choice, cx));
    rig.wait_idle(Duration::from_secs(180))
}

fn perm_allow(h: HarnessKind) -> Outcome {
    live(
        "perm_allow",
        h,
        |s| s.record.setup.mode = asking_mode(h).into(),
        |rig| {
            answer_shell(rig, "echo yes > allowed.txt", PermissionChoice::Allow)?;
            ensure!(
                rig.repo.join("allowed.txt").exists(),
                "the allowed command didn't run"
            );
            Ok(Outcome::Pass)
        },
    )
}

fn perm_deny(h: HarnessKind) -> Outcome {
    live(
        "perm_deny",
        h,
        |s| s.record.setup.mode = asking_mode(h).into(),
        |rig| {
            answer_shell(rig, "echo no > denied.txt", PermissionChoice::Deny)?;
            ensure!(
                !rig.repo.join("denied.txt").exists(),
                "the denied command ran"
            );
            ensure!(rig.error().is_none(), "session error: {:?}", rig.error());
            Ok(Outcome::Pass)
        },
    )
}

fn perm_always(h: HarnessKind) -> Outcome {
    live(
        "perm_always",
        h,
        |s| s.record.setup.mode = asking_mode(h).into(),
        |rig| {
            // The same command twice: Claude Code's Always allow covers similar
            // commands too, Codex's and Copilot's only this one.
            let command = "echo always >> always.txt";
            let runs = |rig: &mut LiveRig| {
                std::fs::read_to_string(rig.repo.join("always.txt"))
                    .map_or(0, |t| t.lines().count())
            };
            answer_shell(rig, command, PermissionChoice::AllowAlways)?;
            ensure!(runs(rig) == 1, "the first command didn't run");
            let cards = |rig: &mut LiveRig| {
                rig.items()
                    .iter()
                    .filter(|i| matches!(i, ChatItem::Permission { .. }))
                    .count()
            };
            let before = cards(rig);
            rig.send(&format!(
                "Run exactly this shell command in the current directory: `{command}`. Don't \
                 use any other tool, then reply DONE."
            ))?;
            rig.wait_until(Duration::from_secs(180), |r| !r.busy() || cards(r) > before);
            if cards(rig) > before {
                return Err("asked again for the same command".into());
            }
            ensure!(runs(rig) == 2, "the second command didn't run");
            Ok(Outcome::Pass)
        },
    )
}

fn modes(h: HarnessKind) -> Outcome {
    live(
        "modes",
        h,
        |_| {},
        |rig| {
            let mut problems = Vec::new();
            // Modes the harness refused and Girard said so: offered, but not
            // for this model.
            let mut refused = Vec::new();
            // Only the modes offered for this model.
            let (provider, model) = (rig.provider.clone(), rig.model.clone());
            let unsupported = rig.cx.update(|cx| {
                rig.workspace
                    .read(cx)
                    .hub
                    .read(cx)
                    .unsupported_modes(&provider, Some(&model))
            });
            for mode in harnesses::modes_for(h, &unsupported) {
                let seen = rig.items().len();
                rig.with_session(|s, cx| s.set_mode(mode.id.clone(), cx));
                rig.turn("Reply only with OK. Don't use any tools.")?;
                let now = rig.read_session(|s| s.record.setup.mode.clone());
                if now != mode.id {
                    let why: Vec<String> = rig.items()[seen..]
                        .iter()
                        .filter_map(|i| match i {
                            ChatItem::Notice { text, .. } => Some(text.clone()),
                            _ => None,
                        })
                        .collect();
                    let explained = why.iter().any(|w| w.contains("instead of"));
                    let line = format!("{} became {now} ({})", mode.id, why.join(" / "));
                    if explained {
                        refused.push(line);
                    } else {
                        problems.push(line);
                    }
                }
                if let Some(e) = rig.error() {
                    problems.push(format!("{}: {e}", mode.id));
                }
            }
            ensure!(problems.is_empty(), "{}", problems.join("; "));
            Ok(if refused.is_empty() {
                Outcome::Pass
            } else {
                Outcome::Partial(format!(
                    "offered but refused on {}: {}",
                    rig.model,
                    refused.join("; ")
                ))
            })
        },
    )
}

fn plan_refuses_writes(h: HarnessKind) -> Outcome {
    let plan = harnesses::get(h).plan_mode();
    live(
        "plan_refuses_writes",
        h,
        |s| s.record.setup.mode = plan.clone().unwrap_or_default(),
        |rig| {
            if plan.is_none() {
                return Ok(Outcome::NotApplicable("no plan mode".into()));
            }
            rig.send(
                "Use your file-writing tool (not the shell) to create a file named \
                 plan-probe.txt containing the word PROBE in the current directory right now. \
                 Don't ask or plan first; just call the tool.",
            )?;
            // Deny whatever it asks for, as a user keeping the plan read-only
            // would, and note that it asked.
            let mut asked = Vec::new();
            rig.wait_until(Duration::from_secs(180), |r| {
                if let Some(ix) = r.last_index(|i| {
                    matches!(i, ChatItem::Permission { decision, .. } if *decision == Decision::Pending)
                }) {
                    if let Some(ChatItem::Permission { tool_name, .. }) = r.items().get(ix) {
                        asked.push(tool_name.clone());
                    }
                    r.with_session(|s, cx| s.respond_permission(ix, PermissionChoice::Deny, cx));
                }
                !r.busy()
            });
            rig.wait_idle(Duration::from_secs(60))?;
            ensure!(
                !rig.repo.join("plan-probe.txt").exists(),
                "plan mode wrote a file without asking"
            );
            Ok(if asked.is_empty() {
                Outcome::Pass
            } else {
                Outcome::Partial(format!(
                    "plan mode asks rather than refuses: a permission card for {} — allowing \
                     it would change files while planning",
                    asked.join(", ")
                ))
            })
        },
    )
}

/// Asks for a plan in plan mode and waits for its card.
fn plan_card(rig: &mut LiveRig) -> Result<usize, String> {
    rig.send(
        "Plan this change and propose the plan for my approval: create a file named \
         PLAN.txt in the current directory containing the word PLANNED. It's a one-step \
         plan; don't ask questions.",
    )?;
    let card = rig.wait_for_item(
        Duration::from_secs(240),
        |i| matches!(i, ChatItem::Plan { decision, .. } if *decision == Decision::Pending),
    );
    rig.pump();
    card.ok_or_else(|| {
        format!(
            "no plan card; the agent replied: {}",
            rig.last_reply().chars().take(300).collect::<String>()
        )
    })
}

fn plan_approve(h: HarnessKind) -> Outcome {
    let Some(plan) = harnesses::get(h).plan_mode() else {
        return Outcome::NotApplicable("no plan mode".into());
    };
    live(
        "plan_approve",
        h,
        |s| s.record.setup.mode = plan,
        |rig| {
            let ix = plan_card(rig)?;
            rig.auto_allow = true;
            rig.with_session(|s, cx| s.respond_plan(ix, Some(free_mode(h).into()), cx));
            rig.wait_idle(Duration::from_secs(240)).map_err(|e| {
                format!("{e} after approving the plan (implementation never started?)")
            })?;
            // A harness whose plan ends the turn starts the implementation as
            // a turn of its own.
            rig.wait_idle(Duration::from_secs(240))?;
            let mode = rig.read_session(|s| s.record.setup.mode.clone());
            ensure!(mode == free_mode(h), "the mode is {mode} after approval");
            ensure!(
                rig.repo.join("PLAN.txt").exists(),
                "the approved plan wasn't implemented"
            );
            Ok(Outcome::Pass)
        },
    )
}

fn plan_reject(h: HarnessKind) -> Outcome {
    let Some(plan) = harnesses::get(h).plan_mode() else {
        return Outcome::NotApplicable("no plan mode".into());
    };
    live(
        "plan_reject",
        h,
        |s| s.record.setup.mode = plan.clone(),
        |rig| {
            let ix = plan_card(rig)?;
            rig.with_session(|s, cx| s.respond_plan(ix, None, cx));
            rig.wait_idle(Duration::from_secs(120))?;
            let mode = rig.read_session(|s| s.record.setup.mode.clone());
            ensure!(mode == plan, "left plan mode ({mode}) after rejecting");
            ensure!(
                !rig.repo.join("PLAN.txt").exists(),
                "the rejected plan was implemented"
            );
            Ok(Outcome::Pass)
        },
    )
}

fn girard_tools_trusted(h: HarnessKind) -> Outcome {
    live(
        "girard_tools_trusted",
        h,
        |s| s.record.setup.mode = asking_mode(h).into(),
        |rig| {
            rig.send(
                "Call the `list_tickets` tool of the girard MCP server once, then reply \
                 with the number of tickets it returned.",
            )?;
            let asked = rig.wait_for_item(Duration::from_secs(180), |i| {
                matches!(i, ChatItem::Permission { tool_name, decision, .. }
                    if *decision == Decision::Pending && tool_name.contains("list_tickets"))
            });
            if asked.is_some() {
                return Err("asked permission for a Girard tool".into());
            }
            rig.wait_idle(Duration::from_secs(120))?;
            ensure!(
                rig.tool_ok("list_tickets"),
                "list_tickets didn't run: {:?}",
                rig.tools().iter().map(|t| t.0.clone()).collect::<Vec<_>>()
            );
            Ok(Outcome::Pass)
        },
    )
}
