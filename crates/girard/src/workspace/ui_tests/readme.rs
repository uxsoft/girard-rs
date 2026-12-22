//! The README's screenshot: a project's Kanban board with tickets in every
//! column. `cargo test -p girard readme_screenshot -- --ignored` writes it to
//! `docs/images/screenshot.png`.

use super::*;
use crate::{
    kanban::{self, Stage, Ticket},
    store::{self, AgentSetup, ProjectRecord, SessionRecord},
};
use agent_core::HarnessKind;

#[test]
#[ignore = "requires Vulkan; rewrites docs/images/screenshot.png"]
fn readme_screenshot() {
    let output = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/images");
    std::fs::create_dir_all(&output).unwrap();
    let temp = tempfile::tempdir().unwrap();
    let _data = store::TestDataDir::new(temp.path().join("data"));
    let mut project = ProjectRecord::new("girard".into(), temp.path().into());
    project.target_branch = Some("main".into());
    let mut orchestrator = SessionRecord::new(&project, AgentSetup::default());
    orchestrator.role = crate::store::SessionRole::Orchestrator;
    orchestrator.title = "Orchestrator".into();
    project.orchestrator_session_id = Some(orchestrator.id.clone());
    store::save_session(&orchestrator).unwrap();
    store::save_projects(&[project.clone()]).unwrap();

    let claude = || AgentSetup {
        agent: None,
        effort: None,
        harness: HarnessKind::ClaudeCode,
        provider: "claude".into(),
        model: Some("opus".into()),
        mode: "auto".into(),
    };
    let codex = || AgentSetup {
        harness: HarnessKind::Codex,
        provider: "chatgpt".into(),
        model: Some("gpt-5.4".into()),
        ..claude()
    };
    let copilot = || AgentSetup {
        harness: HarnessKind::CopilotCli,
        provider: "copilot".into(),
        model: Some("claude-sonnet-4.5".into()),
        ..claude()
    };
    let tickets = [
        (Stage::Backlog, "Export a board as Markdown", claude()),
        (
            Stage::Backlog,
            "Group sessions by agent in the sidebar",
            copilot(),
        ),
        (Stage::Todo, "Keyboard shortcuts for the board", codex()),
        (Stage::Todo, "Clearer errors when a clone fails", claude()),
        (
            Stage::Planning,
            "Search conversations across projects",
            claude(),
        ),
        (
            Stage::InProgress,
            "Stream tool output in the transcript",
            codex(),
        ),
        (
            Stage::InProgress,
            "Retry failed provider requests",
            copilot(),
        ),
        (
            Stage::CodeReview,
            "Remember the canvas width per project",
            claude(),
        ),
        (Stage::Merge, "Persist the window layout", codex()),
        (Stage::Done, "Light and dark themes", claude()),
        (Stage::Done, "Desktop notifications", copilot()),
    ];
    for (stage, title, setup) in tickets {
        let mut ticket = Ticket::new(
            &project,
            title.into(),
            "Explore the current behavior and prepare a plan for this change.".into(),
            setup,
        );
        ticket.stage = stage;
        if stage == Stage::Planning {
            ticket.issue = Some(kanban::IssueLink {
                number: 142,
                url: "https://github.com/uxsoft/girard-rs/issues/142".into(),
                title: ticket.title.clone(),
                body: String::new(),
                stage,
                closed: false,
            });
        }
        if !stage.is_unstarted() {
            ticket.prepared = true;
            ticket.initial_sent = true;
            let mut session = SessionRecord::new(&project, ticket.setup.clone());
            session.id = ticket.session_id.clone();
            session.title = ticket.title.clone();
            session.ticket = Some(stage.phase());
            session.items.push(store::ChatItem::Assistant {
                presentation: None,
                text: "Done; ready for review.".into(),
            });
            if stage == Stage::Planning {
                session.final_plan = Some("Add search across projects.".into());
            }
            store::save_session(&session).unwrap();
        }
        ticket.save().unwrap();
    }
    store::save_ui_state(&store::UiState {
        active_board: Some(project.id.clone()),
        // The rail only, so every column fits.
        sidebar_collapsed: true,
        ..Default::default()
    })
    .unwrap();

    let mut cx = preview_cx(ThemeMode::Dark);
    let (handle, workspace) = cx.open_workspace((2100., 660.));
    cx.run_until_parked();
    cx.advance_clock(Duration::from_secs(1));
    cx.run_until_parked();
    cx.update_window(handle.into(), |_, window, cx| {
        window.clear_notifications(cx);
        workspace.update(cx, |w, cx| {
            // Started cards show their worktree's git line.
            for ticket in &w.workflow.tickets {
                let mut git = kanban::GitStatus::default();
                git.target = "origin/main".into();
                git.fetched = true;
                git.conflicts = Some(Vec::new());
                (git.ahead, git.behind, git.added, git.removed) = match ticket.title.as_str() {
                    "Stream tool output in the transcript" => (3, 1, 214, 38),
                    "Retry failed provider requests" => (1, 0, 57, 12),
                    "Remember the canvas width per project" => (2, 0, 88, 20),
                    "Persist the window layout" => (4, 2, 131, 45),
                    _ => continue,
                };
                w.workflow.git_status.insert(ticket.id.clone(), git);
            }
            cx.notify();
        });
        window.render_frame(cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.save_shot(handle, output.join("screenshot.png"));
}
