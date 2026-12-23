//! Questions, to-dos, attachments and subagents.

use std::time::Duration;

use agent_core::HarnessKind;

use super::super::{
    Expect, Outcome, Scenario,
    rig::{LiveRig, ensure, free_mode, live},
};
use crate::{
    store::{ChatItem, Decision},
    todos::TodoStatus,
};

const AREA: &str = "Cards and attachments";

pub(in super::super) const ALL: &[Scenario] = &[
    Scenario {
        id: "question",
        area: AREA,
        feature: "Question card",
        mechanism: "`AskUserQuestion` (native for Claude, `requestUserInput` for Codex, \
                    Girard's `ask_user` MCP tool for Copilot) → `submit_answers`",
        // Codex's `request_user_input` works outside plan mode with its
        // `default_mode_request_user_input` feature, which Girard turns on.
        expected: &[],
        run: question,
    },
    Scenario {
        id: "todos",
        area: AREA,
        feature: "To-do list above the composer",
        mechanism: "`TodoWrite`/`TaskCreate`, Codex `turn/plan/updated`, ACP `plan`",
        // Codex's `update_plan` is off unless `tools.update_plan` turns it on,
        // which Girard does.
        expected: &[],
        run: todos,
    },
    Scenario {
        id: "attach_image",
        area: AREA,
        feature: "Attach a picture",
        mechanism: "`Attachment` → base64 block, `localImage`, or ACP image",
        expected: &[],
        run: attach_image,
    },
    Scenario {
        id: "attach_file",
        area: AREA,
        feature: "Attach a file",
        mechanism: "file paths listed in the message",
        expected: &[],
        run: attach_file,
    },
    Scenario {
        id: "subagents",
        area: AREA,
        feature: "Subagent calls nest under their launcher",
        mechanism: "`parent_tool_use_id` (Codex: `collabAgentToolCall` and the subagent's thread)",
        expected: &[(
            HarnessKind::CopilotCli,
            Expect::Partial,
            "ACP tool calls carry no parent or agent (CLI 1.0.105): the findings arrive, the subagent's calls aren't nested",
        )],
        run: subagents,
    },
];

fn question(h: HarnessKind) -> Outcome {
    live(
        "question",
        h,
        |_| {},
        |rig| {
            rig.send(
                "Use your tool for asking the user a multiple-choice question (not a plain \
             message) to ask me which color I prefer, with exactly two options: Red and \
             Blue. After I answer, reply with the color I chose in capitals.",
            )?;
            let card = rig.wait_for_item(Duration::from_secs(180), |i| {
            matches!(i, ChatItem::Question { decision, .. } if *decision == Decision::Pending)
        });
            let Some(ix) = card else {
                return Err(format!(
                    "no question card; tools: {:?}; reply: {}",
                    rig.tools().iter().map(|t| t.0.clone()).collect::<Vec<_>>(),
                    rig.last_reply().chars().take(200).collect::<String>()
                ));
            };
            let count = rig.read_session(|s| match s.record.items.get(ix) {
                Some(ChatItem::Question { answers, .. }) => answers.len(),
                _ => 0,
            });
            rig.with_session(|s, cx| s.submit_answers(ix, vec!["Blue".into(); count], cx));
            rig.wait_idle(Duration::from_secs(180))?;
            ensure!(
                rig.last_reply().contains("BLUE"),
                "the answer didn't reach the agent: {}",
                rig.last_reply()
            );
            Ok(Outcome::Pass)
        },
    )
}

fn todos(h: HarnessKind) -> Outcome {
    live(
        "todos",
        h,
        |s| s.record.setup.mode = free_mode(h).into(),
        |rig| {
            rig.auto_allow = true;
            rig.turn(
                "Use your to-do/task list tool to track these three steps, marking each \
                 done as you go: 1. create a.txt, 2. create b.txt, 3. create c.txt (each \
                 empty, in the current directory). Then reply DONE.",
            )?;
            let shown = rig.read_session(|s| s.summary().has_todos());
            ensure!(
                shown,
                "no to-do list; tools: {:?}",
                rig.tools().iter().map(|t| t.0.clone()).collect::<Vec<_>>()
            );
            // Copilot's list comes from its `sql` tool's table, so a change of
            // status has to arrive too, not just the first rows.
            if h == HarnessKind::CopilotCli {
                let todos = crate::todos::todos(&rig.items()).unwrap_or_default();
                ensure!(
                    todos.len() == 3 && todos.iter().all(|t| t.status == TodoStatus::Completed),
                    "the three steps didn't end completed: {todos:?}"
                );
            }
            Ok(Outcome::Pass)
        },
    )
}

/// Sends `text` with `files` attached, as the composer does.
fn send_with(rig: &mut LiveRig, text: &str, files: &[std::path::PathBuf]) -> Result<(), String> {
    let session = rig.session.clone();
    let attachments = files
        .iter()
        .map(|p| crate::attachments::import_path(p))
        .collect();
    let text = text.to_string();
    rig.ws(|w, window, cx| {
        w.composer_attachments = attachments;
        w.send_text(text, &session, window, cx);
    });
    rig.wait_idle(Duration::from_secs(180))
}

fn attach_image(h: HarnessKind) -> Outcome {
    live(
        "attach_image",
        h,
        |_| {},
        |rig| {
            let png = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                .join("src/workspace/harness_live/fixtures/red.png");
            send_with(
                rig,
                "What single color fills the attached picture? Reply with one lowercase word. \
             Don't use any tools.",
                &[png],
            )?;
            let saved = rig.items().iter().any(
                |i| matches!(i, ChatItem::User { attachments, .. } if !attachments.is_empty()),
            );
            ensure!(saved, "the message lost its attachment");
            ensure!(
                rig.last_reply().to_lowercase().contains("red"),
                "the agent didn't see the picture: {}",
                rig.last_reply()
            );
            let read_it = !rig.tools().is_empty();
            Ok(if read_it {
                Outcome::Partial(
                    "the agent opened the picture with a tool rather than seeing it inline".into(),
                )
            } else {
                Outcome::Pass
            })
        },
    )
}

fn attach_file(h: HarnessKind) -> Outcome {
    live(
        "attach_file",
        h,
        |s| s.record.setup.mode = free_mode(h).into(),
        |rig| {
            rig.auto_allow = true;
            let note = rig.data.join("note.txt");
            std::fs::write(&note, "The code word is WALRUS-8.\n").unwrap();
            send_with(
                rig,
                "What is the code word in the attached file? Reply with the code word only.",
                &[note],
            )?;
            ensure!(
                rig.last_reply().contains("WALRUS-8"),
                "the agent didn't read the file: {}",
                rig.last_reply()
            );
            Ok(Outcome::Pass)
        },
    )
}

fn subagents(h: HarnessKind) -> Outcome {
    live(
        "subagents",
        h,
        |s| s.record.setup.mode = free_mode(h).into(),
        |rig| {
            rig.auto_allow = true;
            rig.turn(
                "Launch one subagent (your tool for delegating a task to another agent) \
                 and have it list the files in the current directory with a shell command. \
                 Then reply with what it found.",
            )?;
            // A subagent may run in the background past the turn's end; its
            // result then has to come back on its own.
            let ended = rig.items().len();
            let mut later = false;
            // Whether the session showed idle while the subagent still ran.
            let mut idle = false;
            rig.wait_until(Duration::from_secs(120), |r| {
                later = r.items()[ended.min(r.items().len())..].iter().any(
                    |i| matches!(i, ChatItem::Assistant { text, .. } if text.contains("README")),
                );
                let done = later || r.assistant_text().contains("README");
                idle |= !done && !r.working();
                done
            });
            rig.wait_idle(Duration::from_secs(120))?;
            let tools = rig.tools();
            let found = rig.assistant_text().contains("README");
            let nested = tools.iter().any(|t| t.4);
            let background = tools.iter().any(|t| {
                t.2.as_deref()
                    .is_some_and(|r| r.to_lowercase().contains("async agent launched"))
            });
            ensure!(
                found,
                "the subagent's findings never reached the chat{}; tools: {:?}",
                if background {
                    " (it ran in the background, past the end of the turn)"
                } else {
                    ""
                },
                tools.iter().map(|t| t.0.clone()).collect::<Vec<_>>()
            );
            ensure!(
                !(background && idle),
                "the session showed idle while its background subagent ran"
            );
            // Girard's live model of it: launched, ended, with its steps.
            let session = rig.session.clone();
            let (followed, steps, ended, task) = rig.cx.update(|cx| {
                let s = session.read(cx);
                let list = s.subagents.list();
                (
                    !list.is_empty(),
                    list.iter().map(|a| a.tool_count()).sum::<usize>(),
                    list.iter().all(|a| !a.is_running()),
                    list.iter().any(|a| a.task_id.is_some()),
                )
            });
            ensure!(followed, "Girard didn't follow the subagent it launched");
            ensure!(
                ended,
                "Girard still shows the subagent running after it finished"
            );
            ensure!(
                !background || task,
                "the background subagent's task wasn't matched, so it can't be stopped"
            );
            if nested && steps == 0 {
                return Ok(Outcome::Partial(
                    "the subagents tab didn't get the subagent's tool calls".into(),
                ));
            }
            if !nested {
                return Ok(Outcome::Partial(format!(
                    "the subagent's own tool calls aren't shown nested{}",
                    if background {
                        " (background subagent)"
                    } else {
                        ""
                    }
                )));
            }
            Ok(Outcome::Pass)
        },
    )
}
