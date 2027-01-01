//! The `girard` MCP server's tools, one scenario per group
//! (`local_server/tools.rs`), the skills index, and the browser tools.

use std::time::Duration;

use agent_core::HarnessKind;

use super::super::{
    Outcome, Scenario,
    rig::{LiveRig, asking_mode, ensure, free_mode, live},
};
use crate::{
    canvas::CanvasTool,
    store::{AgentSetup, ChatItem, Decision, SessionRecord},
};

const AREA: &str = "Girard tools";

pub(in super::super) const ALL: &[Scenario] = &[
    Scenario {
        id: "intercom",
        area: AREA,
        feature: "List sessions and message one",
        mechanism: "`list_sessions`, `send_message` → `Session::deliver`",
        expected: &[],
        run: intercom,
    },
    Scenario {
        id: "tickets",
        area: AREA,
        feature: "Create, list and edit tickets",
        mechanism: "`create_ticket`, `list_tickets`, `edit_ticket`",
        expected: &[],
        run: tickets,
    },
    Scenario {
        id: "canvas",
        area: AREA,
        feature: "Open a Markdown file in the canvas",
        mechanism: "`open_markdown`",
        expected: &[],
        run: canvas,
    },
    Scenario {
        id: "documents",
        area: AREA,
        feature: "Open and read an Office document",
        mechanism: "`open_document`, `read_document`",
        expected: &[],
        run: documents,
    },
    Scenario {
        id: "web_search",
        area: AREA,
        feature: "Web search",
        mechanism: "`web_search` (DuckDuckGo or Serper)",
        expected: &[],
        run: web_search,
    },
    Scenario {
        id: "skills_index",
        area: AREA,
        feature: "Use a global skill without asking",
        mechanism: "skills index in the message context, `read_dirs` (Claude `--add-dir`; Codex \
                    and Copilot approve reads inside them)",
        expected: &[],
        run: skills_index,
    },
    Scenario {
        id: "skills_tools",
        area: AREA,
        feature: "List and save skills",
        mechanism: "`list_skills`, `save_skill`",
        expected: &[],
        run: skills_tools,
    },
    Scenario {
        id: "wakeups",
        area: AREA,
        feature: "Schedule, list, cancel and receive a wake-up call",
        mechanism: "`schedule_wakeup`, `list_wakeups`, `cancel_wakeup` → `Sender::Wakeup`",
        expected: &[],
        run: wakeups,
    },
    Scenario {
        id: "tool_gating",
        area: AREA,
        feature: "A switched-off tool group is gone",
        mechanism: "`girard_tools.json` → `tools/list` and `tools/call` checks",
        expected: &[],
        run: tool_gating,
    },
    Scenario {
        id: "browser",
        area: AREA,
        feature: "Drive the canvas browser",
        mechanism: "`browser_*` → `AgentBrowser` over Girard's CDP proxy",
        expected: &[],
        run: browser,
    },
];

/// Asks for tool calls in the free mode and waits for the turn.
fn call(rig: &mut LiveRig, text: &str) -> Result<(), String> {
    rig.auto_allow = true;
    rig.turn(text)
}

fn tool_names(rig: &mut LiveRig) -> Vec<String> {
    rig.tools().into_iter().map(|t| t.0).collect()
}

fn intercom(h: HarnessKind) -> Outcome {
    let peer_id = std::cell::RefCell::new(String::new());
    live(
        "intercom",
        h,
        |s| {
            s.record.setup.mode = free_mode(h).into();
            let mut peer = SessionRecord::new(s.project, s.record.setup.clone());
            peer.title = "Peer listener".into();
            *peer_id.borrow_mut() = peer.id.clone();
            s.extra.push(peer);
        },
        |rig| {
            let peer_id = peer_id.borrow().clone();
            call(
                rig,
                "Use the girard MCP server's `list_sessions` tool, find the session titled \
                 \"Peer listener\", and send it the message \"PING-CRANE-11, reply OK\" with \
                 `send_message`. Then reply DONE.",
            )?;
            ensure!(
                rig.tool_ok("list_sessions"),
                "list_sessions didn't run: {:?}",
                tool_names(rig)
            );
            ensure!(
                rig.tool_ok("send_message"),
                "send_message didn't run: {:?}",
                tool_names(rig)
            );
            let peer = rig.cx.update(|cx| {
                rig.workspace
                    .read(cx)
                    .sessions
                    .iter()
                    .find(|s| s.read(cx).id() == peer_id)
                    .cloned()
            });
            let Some(peer) = peer else {
                return Err("the peer session is gone".into());
            };
            let got = rig.wait_until(Duration::from_secs(60), |r| {
                r.cx.update(|cx| {
                    peer.read(cx).record.items.iter().any(|i| {
                        matches!(i, ChatItem::User { text, .. } if text.contains("PING-CRANE-11"))
                    })
                })
            });
            ensure!(got, "the peer never got the message");
            // Let the peer's turn end before the rig stops.
            rig.wait_until(Duration::from_secs(120), |r| {
                r.cx.update(|cx| !peer.read(cx).is_busy())
            });
            Ok(Outcome::Pass)
        },
    )
}

fn tickets(h: HarnessKind) -> Outcome {
    live(
        "tickets",
        h,
        |s| s.record.setup.mode = free_mode(h).into(),
        |rig| {
            call(
                rig,
                "Using the girard MCP server's tools: create a ticket titled LIVE-TICKET \
                 with the prompt \"first\" (`create_ticket`), then list the tickets \
                 (`list_tickets`), then change that ticket's prompt to \"second\" \
                 (`edit_ticket`). Reply DONE.",
            )?;
            let ticket = rig.cx.update(|cx| {
                rig.workspace
                    .read(cx)
                    .workflow
                    .tickets
                    .iter()
                    .find(|t| t.title == "LIVE-TICKET")
                    .cloned()
            });
            let Some(ticket) = ticket else {
                return Err(format!(
                    "no ticket was created; tools: {:?}",
                    tool_names(rig)
                ));
            };
            ensure!(rig.tool_ok("list_tickets"), "list_tickets didn't run");
            ensure!(
                ticket.prompt.trim() == "second",
                "the edit didn't land: prompt is {:?}",
                ticket.prompt
            );
            Ok(Outcome::Pass)
        },
    )
}

fn canvas(h: HarnessKind) -> Outcome {
    live(
        "canvas",
        h,
        |s| s.record.setup.mode = free_mode(h).into(),
        |rig| {
            std::fs::write(rig.repo.join("NOTES.md"), "# Notes\n\nHello.\n").unwrap();
            call(
                rig,
                "Show me NOTES.md (in the current directory) with the girard MCP server's \
                 `open_markdown` tool. Reply DONE.",
            )?;
            let opened = rig.cx.update(|cx| {
                rig.workspace
                    .read(cx)
                    .settings
                    .ui
                    .canvas_tabs
                    .values()
                    .flat_map(|t| t.tabs.iter())
                    .any(|t| {
                        t.tool == CanvasTool::Markdown
                            && t.path.as_ref().is_some_and(|p| p.ends_with("NOTES.md"))
                    })
            });
            ensure!(
                opened,
                "no Markdown tab for NOTES.md; tools: {:?}",
                tool_names(rig)
            );
            Ok(Outcome::Pass)
        },
    )
}

fn documents(h: HarnessKind) -> Outcome {
    live(
        "documents",
        h,
        |s| s.record.setup.mode = free_mode(h).into(),
        |rig| {
            let bytes = crate::office::fixtures::docx(&["The launch code word is marmalade."]);
            std::fs::write(rig.repo.join("PLAN.docx"), bytes).unwrap();
            call(
                rig,
                "Show me PLAN.docx (in the current directory) with the girard MCP server's \
                 `open_document` tool, then read it with its `read_document` tool. Reply DONE.",
            )?;
            let opened = rig.cx.update(|cx| {
                let tabs = &rig.workspace.read(cx).settings.ui.canvas_tabs;
                tabs.values().flat_map(|t| t.tabs.iter()).any(|t| {
                    t.tool == CanvasTool::Office
                        && t.path.as_ref().is_some_and(|p| p.ends_with("PLAN.docx"))
                })
            });
            let tools = tool_names(rig);
            ensure!(opened, "no tab for PLAN.docx; tools: {tools:?}");
            ensure!(
                tools.iter().any(|t| t.contains("read_document")),
                "the document wasn't read; tools: {tools:?}"
            );
            Ok(Outcome::Pass)
        },
    )
}

fn web_search(h: HarnessKind) -> Outcome {
    live(
        "web_search",
        h,
        |s| s.record.setup.mode = free_mode(h).into(),
        |rig| {
            call(
                rig,
                "Search the web with the girard MCP server's `web_search` tool for \
                 \"Rust programming language\" and reply with the first result's URL.",
            )?;
            let result = rig
                .tools()
                .into_iter()
                .find(|t| t.0.ends_with("web_search"));
            let Some((_, _, result, is_error, _)) = result else {
                return Err(format!(
                    "web_search didn't run; tools: {:?}",
                    tool_names(rig)
                ));
            };
            let result = result.unwrap_or_default();
            if is_error && result.contains("refused the search") {
                return Ok(Outcome::Skipped(format!(
                    "the search engine refused: {result}"
                )));
            }
            ensure!(!is_error, "web_search failed: {result}");
            ensure!(result.contains("http"), "no results: {result}");
            Ok(Outcome::Pass)
        },
    )
}

/// Writes a global skill whose instructions hold a code word.
fn seed_skill(data: &std::path::Path) {
    let dir = data.join("skills").join("live-secret");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("SKILL.md"),
        crate::skills::render(
            "live-secret",
            "Use when asked for the live secret code word.",
            "The live secret code word is MARMOT-77.",
        ),
    )
    .unwrap();
}

fn skills_index(h: HarnessKind) -> Outcome {
    live(
        "skills_index",
        h,
        |s| {
            s.record.setup.mode = asking_mode(h).into();
            seed_skill(s.data);
        },
        |rig| {
            rig.send(
                "What is the live secret code word? Use your skills to find out, then reply \
                 with the code word only.",
            )?;
            let asked = rig.wait_for_item(Duration::from_secs(180), |i| {
                matches!(i, ChatItem::Permission { decision, .. } if *decision == Decision::Pending)
            });
            if let Some(ix) = asked {
                // Answer, to see whether it would have worked otherwise.
                rig.with_session(|s, cx| {
                    s.respond_permission(ix, crate::session::PermissionChoice::Allow, cx)
                });
                rig.auto_allow = true;
                rig.wait_idle(Duration::from_secs(180))?;
                return Ok(Outcome::Partial(format!(
                    "reading the skill asked for permission{}",
                    if rig.last_reply().contains("MARMOT-77") {
                        ""
                    } else {
                        ", and the code word never came back"
                    }
                )));
            }
            rig.wait_idle(Duration::from_secs(180))?;
            ensure!(
                rig.last_reply().contains("MARMOT-77"),
                "the agent didn't use the skill: {}",
                rig.last_reply()
            );
            Ok(Outcome::Pass)
        },
    )
}

fn skills_tools(h: HarnessKind) -> Outcome {
    live(
        "skills_tools",
        h,
        |s| s.record.setup.mode = free_mode(h).into(),
        |rig| {
            call(
                rig,
                "With the girard MCP server's tools: list the global skills (`list_skills`), \
                 then save a new skill (`save_skill`) named live-saved whose description is \
                 \"Says hello\" and whose instructions are \"Say hello.\". Reply DONE.",
            )?;
            ensure!(rig.tool_ok("list_skills"), "list_skills didn't run");
            let saved = crate::skills::dir().join("live-saved").join("SKILL.md");
            ensure!(
                saved.exists(),
                "no skill saved; tools: {:?}",
                tool_names(rig)
            );
            Ok(Outcome::Pass)
        },
    )
}

fn wakeups(h: HarnessKind) -> Outcome {
    live(
        "wakeups",
        h,
        |s| s.record.setup.mode = free_mode(h).into(),
        |rig| {
            call(
                rig,
                "With the girard MCP server's tools: schedule a wake-up call for yourself \
                 in 1 minute with the message \"WAKE-CHECK: reply AWAKE\"; schedule a second \
                 one in 30 minutes with the message \"cancel me\"; list your wake-up calls; \
                 then cancel the 30-minute one. Reply DONE.",
            )?;
            for tool in ["schedule_wakeup", "list_wakeups", "cancel_wakeup"] {
                ensure!(
                    rig.tool_ok(tool),
                    "{tool} didn't run: {:?}",
                    tool_names(rig)
                );
            }
            let left = rig.cx.update(|cx| {
                rig.workspace
                    .read(cx)
                    .wakeups
                    .read(cx)
                    .all()
                    .iter()
                    .map(|w| w.message.clone())
                    .collect::<Vec<_>>()
            });
            ensure!(
                left.len() == 1 && left[0].contains("WAKE-CHECK"),
                "wake-up calls left: {left:?}"
            );
            // The prompt itself is the first message that mentions it.
            let woke = rig.wait_until(Duration::from_secs(150), |r| {
                r.items()
                    .iter()
                    .filter(
                        |i| matches!(i, ChatItem::User { text, .. } if text.contains("WAKE-CHECK")),
                    )
                    .count()
                    > 1
            });
            ensure!(woke, "the wake-up call never arrived");
            rig.wait_idle(Duration::from_secs(120))?;
            ensure!(
                rig.last_reply().contains("AWAKE"),
                "the woken turn replied: {}",
                rig.last_reply()
            );
            Ok(Outcome::Pass)
        },
    )
}

fn tool_gating(h: HarnessKind) -> Outcome {
    live(
        "tool_gating",
        h,
        |s| {
            s.record.setup.mode = free_mode(h).into();
            std::fs::create_dir_all(s.data).unwrap();
            std::fs::write(
                s.data.join(crate::girard_tools::FILE),
                r#"{"disabled":["tickets"]}"#,
            )
            .unwrap();
        },
        |rig| {
            call(
                rig,
                "If the girard MCP server offers a `list_tickets` tool, call it. If it \
                 doesn't, don't look for alternatives. Reply AVAILABLE or UNAVAILABLE.",
            )?;
            ensure!(!rig.tool_ok("list_tickets"), "a switched-off tool ran");
            ensure!(
                rig.tool_ok("list_sessions") || !rig.tools().iter().any(|t| t.0.contains("girard")),
                "unexpected"
            );
            Ok(Outcome::Pass)
        },
    )
}

/// An agent that runs in a copy of the sandbox at `folder`.
fn sandboxed_agent(folder: &std::path::Path, setup: &AgentSetup) -> String {
    let id = folder.file_name().unwrap().to_str().unwrap();
    let copy = crate::sandboxes::dir().join(id);
    std::fs::create_dir_all(&copy).unwrap();
    for file in std::fs::read_dir(folder).unwrap().flatten() {
        if file.path().is_file() {
            std::fs::copy(file.path(), copy.join(file.file_name())).unwrap();
        }
    }
    let config = crate::agents::AgentConfig {
        name: "Live sandboxed".into(),
        harness: setup.harness,
        provider: setup.provider.clone(),
        // The rig picks the session's.
        model: "any".into(),
        effort: None,
        girard_tools: None,
        mcp_servers: None,
        skills: None,
        sandbox: Some(id.into()),
    };
    crate::agents::create(config, None).unwrap()
}

/// With `GIRARD_LIVE_SANDBOX`, the folder of a sandbox, the agent runs there.
fn browser(h: HarnessKind) -> Outcome {
    let sandbox = std::env::var_os("GIRARD_LIVE_SANDBOX").map(std::path::PathBuf::from);
    live(
        "browser",
        h,
        |s| {
            s.record.setup.mode = free_mode(h).into();
            s.browser = true;
            if let Some(sandbox) = &sandbox {
                s.record.setup.agent = Some(sandboxed_agent(sandbox, &s.record.setup));
            }
        },
        |rig| {
            if std::env::var_os("DISPLAY").is_none()
                && std::env::var_os("WAYLAND_DISPLAY").is_none()
            {
                return Ok(Outcome::Skipped(
                    "no display for Chromium (run under xvfb-run)".into(),
                ));
            }
            call(
                rig,
                "With the girard MCP server's browser tools, open \
                 data:text/html,<h1>LIVE-BROWSER</h1> and take a snapshot of it. Reply with \
                 the heading text you saw.",
            )?;
            let tab = rig.cx.update(|cx| {
                rig.workspace
                    .read(cx)
                    .settings
                    .ui
                    .canvas_tabs
                    .values()
                    .flat_map(|t| t.tabs.iter())
                    .any(|t| t.tool == CanvasTool::Browser)
            });
            ensure!(
                rig.tool_ok("browser_open"),
                "browser_open didn't run: {:?}",
                tool_names(rig)
            );
            ensure!(tab, "no browser tab opened in the canvas");
            if sandbox.is_some() {
                ensure!(
                    rig.read_session(|s| s.in_container()),
                    "the agent didn't run in its sandbox"
                );
            }
            let notices: Vec<String> = rig
                .items()
                .iter()
                .map(|item| format!("{item:?}"))
                .filter(|item| item.contains("is unavailable"))
                .collect();
            ensure!(
                notices.is_empty(),
                "an MCP server is unavailable: {notices:?}"
            );
            ensure!(
                rig.last_reply().contains("LIVE-BROWSER"),
                "the page wasn't read: {}",
                rig.last_reply()
            );
            Ok(Outcome::Pass)
        },
    )
}
