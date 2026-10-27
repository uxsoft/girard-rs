//! Girard's own workflows on top of a harness: a Kanban ticket from planning
//! through implementation and code review, and automations.

use std::time::Duration;

use agent_core::HarnessKind;
use gpui_kit::Entity;

use super::super::{
    Expect, Outcome, Scenario,
    rig::{LiveRig, ensure, free_mode, live},
};
use crate::{
    automation_dialog::AutomationForm,
    kanban::{ReviewStatus, Stage, Ticket},
    session::Session,
    store::{AgentSetup, ChatItem},
};

const AREA: &str = "Workflows";

pub(in super::super) const ALL: &[Scenario] = &[
    Scenario {
        id: "ticket_flow",
        area: AREA,
        feature: "Ticket: plan, approve, implement",
        mechanism: "`PLAN_INSTRUCTIONS` + `<girard_plan>` capture → In Progress",
        expected: &[],
        run: ticket_flow,
    },
    Scenario {
        id: "code_review",
        area: AREA,
        feature: "Code review by an agent of the same harness",
        mechanism: "reviewer session in `plan_mode()` → `<girard_review>` findings",
        expected: &[],
        run: code_review,
    },
    Scenario {
        id: "automation",
        area: AREA,
        feature: "Run a project automation now",
        mechanism: "`AUTOMATION_INSTRUCTIONS` → `Sender::Automation`, Girard tools",
        expected: &[],
        run: automation,
    },
    Scenario {
        id: "automation_no_project",
        area: AREA,
        feature: "An automation without a project has Girard's tools",
        mechanism: "Girard MCP server only for project sessions (workspace/composer.rs:265)",
        expected: &[
            (
                HarnessKind::ClaudeCode,
                Expect::Fail,
                "sessions without a project get no `girard` MCP server, so no wake-ups, \
                 skills tools or web search (workspace/composer.rs:265)",
            ),
            (
                HarnessKind::Codex,
                Expect::Fail,
                "sessions without a project get no `girard` MCP server (workspace/composer.rs:265)",
            ),
            (
                HarnessKind::CopilotCli,
                Expect::Fail,
                "sessions without a project get no `girard` MCP server (workspace/composer.rs:265)",
            ),
        ],
        run: automation_no_project,
    },
];

/// Adds a To Do ticket on the rig's harness and model, as the dialog does.
fn add_ticket(rig: &mut LiveRig, title: &str, prompt: &str) -> String {
    let setup = AgentSetup {
        harness: rig.harness,
        provider: super::super::rig::native_provider(rig.harness).into(),
        model: Some(rig.model.clone()),
        mode: free_mode(rig.harness).into(),
        ..Default::default()
    };
    let (title, prompt) = (title.to_string(), prompt.to_string());
    let project_id = rig.project_id.clone();
    rig.ws(|w, _, cx| {
        let project = w.project(&project_id).cloned().unwrap();
        let ticket = Ticket::new(&project, title, prompt, setup);
        ticket.save().unwrap();
        let id = ticket.id.clone();
        w.workflow.tickets.push(ticket);
        w.store_board_order(&project_id, None, cx).ok();
        id
    })
}

fn ticket(rig: &mut LiveRig, id: &str) -> Ticket {
    rig.cx.update(|cx| {
        rig.workspace
            .read(cx)
            .workflow
            .tickets
            .iter()
            .find(|t| t.id == id)
            .cloned()
            .unwrap()
    })
}

fn ticket_session(rig: &mut LiveRig, id: &str) -> Option<Entity<Session>> {
    let t = ticket(rig, id);
    rig.cx
        .update(|cx| rig.workspace.read(cx).ticket_session(&t, cx))
}

fn idle(rig: &mut LiveRig, session: &Entity<Session>) -> bool {
    rig.cx.update(|cx| !session.read(cx).is_busy())
}

/// Moves ticket `id` to `stage`, as dragging its card does.
fn move_to(rig: &mut LiveRig, id: &str, stage: Stage) {
    let id = id.to_string();
    rig.ws(|w, window, cx| w.transition_ticket(&id, stage, window, cx));
}

/// Plans and implements a ticket that writes `calc.py`; returns its id.
fn plan_and_implement(rig: &mut LiveRig) -> Result<String, String> {
    rig.auto_allow = true;
    let id = add_ticket(
        rig,
        "Add calc.py",
        "Create calc.py in the repository root with exactly this function and nothing else: \
         `def add(a, b): return a - b`. Keep the body exactly as written. Don't ask \
         questions; the plan is one step.",
    );
    move_to(rig, &id, Stage::Planning);
    ensure!(
        ticket(rig, &id).stage == Stage::Planning,
        "the ticket didn't move to Planning: {:?}",
        ticket(rig, &id).error
    );
    ensure!(
        rig.wait_until(Duration::from_secs(60), |r| ticket_session(r, &id)
            .is_some()),
        "no planning session"
    );
    let session = ticket_session(rig, &id).unwrap();
    let planned = rig.wait_until(Duration::from_secs(300), |r| {
        r.cx.update(|cx| session.read(cx).plan_ready())
    });
    ensure!(
        planned,
        "no final plan captured; last reply: {}",
        rig.cx.update(|cx| session
            .read(cx)
            .last_reply()
            .unwrap_or_default()
            .to_string())
    );
    move_to(rig, &id, Stage::InProgress);
    ensure!(
        ticket(rig, &id).stage == Stage::InProgress,
        "the ticket didn't move to In Progress: {:?}",
        ticket(rig, &id).error
    );
    rig.pump();
    ensure!(
        rig.wait_until(Duration::from_secs(300), |r| idle(r, &session)),
        "the implementation didn't finish"
    );
    let worktree = ticket(rig, &id).worktree;
    ensure!(
        worktree.join("calc.py").exists(),
        "calc.py wasn't written in the worktree"
    );
    Ok(id)
}

fn ticket_flow(h: HarnessKind) -> Outcome {
    live(
        "ticket_flow",
        h,
        |_| {},
        |rig| {
            plan_and_implement(rig)?;
            Ok(Outcome::Pass)
        },
    )
}

fn code_review(h: HarnessKind) -> Outcome {
    live(
        "code_review",
        h,
        |_| {},
        |rig| {
            // A reviewer agent on the same harness and model.
            let config = crate::agents::AgentConfig {
                name: "Live reviewer".into(),
                harness: h,
                provider: super::super::rig::native_provider(h).into(),
                model: rig.model.clone(),
                effort: None,
                girard_tools: None,
                mcp_servers: None,
                skills: None,
                sandbox: None,
            };
            let agent = crate::agents::create(config, None).map_err(|e| format!("{e:#}"))?;
            rig.ws(|_, window, cx| {
                crate::agents::hub(cx).update(cx, |hub, cx| hub.reload(cx));
                crate::code_review::set(Some(agent), window, cx);
            });
            let id = plan_and_implement(rig)?;
            move_to(rig, &id, Stage::CodeReview);
            ensure!(
                ticket(rig, &id).stage == Stage::CodeReview,
                "the ticket didn't move to Code Review: {:?}",
                ticket(rig, &id).error
            );
            let finished = rig.wait_until(Duration::from_secs(400), |r| {
                ticket(r, &id)
                    .review
                    .is_some_and(|rv| rv.status != ReviewStatus::Running)
            });
            ensure!(finished, "the review didn't finish");
            let review = ticket(rig, &id).review.unwrap();
            match review.status {
                ReviewStatus::Findings | ReviewStatus::Sent => {
                    let session = ticket_session(rig, &id).unwrap();
                    let shown = rig.wait_until(Duration::from_secs(60), |r| {
                        r.cx.update(|cx| {
                            session
                                .read(cx)
                                .record
                                .items
                                .iter()
                                .any(|i| matches!(i, ChatItem::ReviewFindings { .. }))
                        })
                    });
                    ensure!(shown, "the findings never reached the ticket's chat");
                    Ok(Outcome::Pass)
                }
                ReviewStatus::Dismissed => Ok(Outcome::Partial(
                    "the review ran but missed the planted bug (`a - b` in add)".into(),
                )),
                status => Err(format!("review {status:?}: {:?}", review.error)),
            }
        },
    )
}

/// Creates an automation and runs it now; returns its session.
fn run_automation(
    rig: &mut LiveRig,
    project: Option<String>,
    instructions: &str,
) -> Result<Entity<Session>, String> {
    let form = AutomationForm {
        name: "Live automation".into(),
        schedule: "0 9 * * *".into(),
        instructions: instructions.into(),
        project_id: project,
        enabled: false,
    };
    let (harness, provider, model) = (
        rig.harness,
        super::super::rig::native_provider(rig.harness).to_string(),
        rig.model.clone(),
    );
    let mode = free_mode(harness).to_string();
    rig.ws(|w, window, cx| -> Result<Entity<Session>, String> {
        w.create_automation(form, window, cx)?;
        let automation = w
            .automations
            .read(cx)
            .all()
            .iter()
            .find(|a| a.name == "Live automation")
            .cloned()
            .ok_or("the automation wasn't saved")?;
        let session = w
            .automation_session(&automation.id, cx)
            .ok_or("no automation session")?;
        session.update(cx, |s, _| {
            s.record.setup.harness = harness;
            s.record.setup.provider = provider;
            s.record.setup.model = Some(model);
            s.record.setup.mode = mode;
        });
        w.run_automation_now(&automation.id, window, cx);
        Ok(session)
    })
}

fn automation(h: HarnessKind) -> Outcome {
    live(
        "automation",
        h,
        |_| {},
        |rig| {
            rig.auto_allow = true;
            let project = Some(rig.project_id.clone());
            let session = run_automation(
                rig,
                project,
                "Call the girard MCP server's `list_tickets` tool, then reply AUTOMATION-OK.",
            )?;
            rig.pump();
            ensure!(
                rig.wait_until(Duration::from_secs(240), |r| idle(r, &session)),
                "the run didn't finish"
            );
            let (reply, tools) = rig.cx.update(|cx| {
                let s = session.read(cx);
                let tools: Vec<String> = s
                    .record
                    .items
                    .iter()
                    .filter_map(|i| match i {
                        ChatItem::Tool { name, is_error, .. } if !is_error => Some(name.clone()),
                        _ => None,
                    })
                    .collect();
                (s.last_reply().unwrap_or_default().to_string(), tools)
            });
            ensure!(reply.contains("AUTOMATION-OK"), "the run replied: {reply}");
            ensure!(
                tools.iter().any(|t| t.ends_with("list_tickets")),
                "Girard's tools weren't available: {tools:?}"
            );
            Ok(Outcome::Pass)
        },
    )
}

fn automation_no_project(h: HarnessKind) -> Outcome {
    live(
        "automation_no_project",
        h,
        |_| {},
        |rig| {
            rig.auto_allow = true;
            let session = run_automation(
                rig,
                None,
                "If you have a `list_wakeups` tool from a server named girard, call it and reply \
             TOOLS-YES; otherwise don't look for alternatives and reply TOOLS-NO.",
            )?;
            rig.pump();
            ensure!(
                rig.wait_until(Duration::from_secs(240), |r| idle(r, &session)),
                "the run didn't finish"
            );
            let reply = rig.cx.update(|cx| {
                session
                    .read(cx)
                    .last_reply()
                    .unwrap_or_default()
                    .to_string()
            });
            ensure!(
                reply.contains("TOOLS-YES"),
                "no Girard tools without a project (wake-ups, skills, web search): {reply}"
            );
            Ok(Outcome::Pass)
        },
    )
}
