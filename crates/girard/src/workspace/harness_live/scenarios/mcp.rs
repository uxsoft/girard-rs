//! The user's MCP servers: managing them through Girard's tools, handing
//! them their secrets, and reporting the ones that fail to start.

use std::{cell::RefCell, path::PathBuf, rc::Rc, time::Duration};

use agent_core::HarnessKind;
use sha2::Digest as _;

use super::super::{
    Expect, Outcome, Scenario,
    rig::{LiveRig, asking_mode, ensure, free_mode, live},
};
use crate::{
    mcp::{McpDraft, McpKind},
    session::PermissionChoice,
    store::{ChatItem, Decision, NoticeKind},
};

const AREA: &str = "MCP servers";

pub(in super::super) const ALL: &[Scenario] = &[
    Scenario {
        id: "mcp_manage",
        area: AREA,
        feature: "Add and test an MCP server through Girard's tools",
        mechanism: "`create_mcp_server` → approval card → `test_mcp_server`",
        expected: &[(HarnessKind::Codex, Expect::Fail, super::CODEX_NO_MCP)],
        run: mcp_manage,
    },
    Scenario {
        id: "mcp_stdio_secret",
        area: AREA,
        feature: "A local MCP server gets its secret, kept off command lines",
        mechanism: "stdio server env (`${GIRARD_MCP_…}` refs, renamed `env_vars`, private file)",
        expected: &[(HarnessKind::Codex, Expect::Fail, super::CODEX_NO_MCP)],
        run: mcp_stdio_secret,
    },
    Scenario {
        id: "mcp_http_secret",
        area: AREA,
        feature: "A remote MCP server gets its secret header",
        mechanism: "HTTP server headers (`headers`, `env_http_headers`)",
        expected: &[(HarnessKind::Codex, Expect::Fail, super::CODEX_NO_MCP)],
        run: mcp_http_secret,
    },
    Scenario {
        id: "mcp_startup_failure",
        area: AREA,
        feature: "A server that fails to start is reported",
        mechanism: "`Init.mcp_problems`, or a later `McpProblems` (Codex's startup status, \
                    Copilot's log) → error notice",
        expected: &[(
            HarnessKind::CopilotCli,
            Expect::Fail,
            "Copilot CLI 1.0.105 logs nothing for a stdio server whose command doesn't exist, so Girard's log watcher has nothing to report (copilot_harness/src/mcp_log.rs)",
        )],
        run: mcp_startup_failure,
    },
    Scenario {
        id: "mcp_trust",
        area: AREA,
        feature: "Trusting an MCP server from its permission card",
        mechanism: "`PermissionRequest.mcp_server` → Trust button → `McpServerConfig::trusted` \
                    (Codex: `mcpServer/elicitation/request` with `codex_approval_kind`)",
        expected: &[
            (HarnessKind::Codex, Expect::Fail, super::CODEX_NO_MCP),
            (
                HarnessKind::CopilotCli,
                Expect::Fail,
                "ACP's `session/request_permission` doesn't name the MCP server, so the card has only Always allow (copilot_harness/src/events.rs)",
            ),
        ],
        run: mcp_trust,
    },
];

fn echo_server() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("src/workspace/harness_live/fixtures/echo_mcp.py")
}

fn digest(secret: &str) -> String {
    let hash = sha2::Sha256::digest(secret.as_bytes());
    hash.iter().map(|b| format!("{b:02x}")).collect::<String>()[..12].to_string()
}

/// Saves `draft` as the user would in Settings and returns its id.
fn add_server(rig: &mut LiveRig, draft: McpDraft) -> Result<String, String> {
    let name = draft.name.clone();
    ensure!(
        rig.wait_until(Duration::from_secs(20), |r| r.cx.update(|cx| r
            .workspace
            .read(cx)
            .mcp
            .read(cx)
            .ready())),
        "the MCP servers never loaded"
    );
    let done: Rc<RefCell<Option<Result<(), String>>>> = Rc::default();
    let slot = done.clone();
    rig.ws(|w, _, cx| {
        let saving = w.mcp.update(cx, |m, cx| m.save(None, draft, cx));
        cx.spawn(async move |_, _| {
            *slot.borrow_mut() = Some(saving.await.map_err(|e| format!("{e:#}")));
        })
        .detach();
    });
    rig.wait_until(Duration::from_secs(20), |_| done.borrow().is_some());
    let saved = done.borrow_mut().take();
    match saved {
        Some(Ok(())) => {}
        Some(Err(e)) => return Err(format!("couldn't save the server: {e}")),
        // Reported as skipped by the callers: no keychain here.
        None => return Err("saving the server didn't finish".into()),
    }
    let id = rig.cx.update(|cx| {
        rig.workspace
            .read(cx)
            .mcp
            .read(cx)
            .servers()
            .iter()
            .find(|s| s.name == name)
            .map(|s| s.id.clone())
    });
    id.ok_or_else(|| "the saved server isn't listed".into())
}

/// Secret values live in the keychain; without one there is nothing to test.
fn no_keychain(error: String) -> Outcome {
    Outcome::Skipped(format!("no keychain to keep the secret in: {error}"))
}

/// Removes the server and its stored values from the keychain.
fn remove_server(rig: &mut LiveRig, id: &str) {
    let id = id.to_string();
    rig.ws(|w, _, cx| {
        w.mcp.update(cx, |m, cx| m.remove(&id, cx)).ok();
    });
}

fn draft(name: &str, kind: McpKind, command: &str, args: Vec<String>, url: &str) -> McpDraft {
    McpDraft {
        name: name.into(),
        kind,
        command: command.into(),
        args,
        url: url.into(),
        values: Vec::new(),
        oauth: false,
        oauth_client_name: None,
    }
}

/// Whether any process's command line holds `secret`.
fn on_a_command_line(secret: &str) -> bool {
    std::fs::read_dir("/proc")
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| std::fs::read(e.path().join("cmdline")).ok())
        .any(|c| String::from_utf8_lossy(&c).contains(secret))
}

fn mcp_manage(h: HarnessKind) -> Outcome {
    live(
        "mcp_manage",
        h,
        |s| s.record.setup.mode = free_mode(h).into(),
        |rig| {
            rig.auto_allow = true;
            rig.send(&format!(
                "With the girard MCP server's tools: add a stdio MCP server named live-echo \
                 whose command is `python3` with the arguments `-I` and `{}` \
                 (`create_mcp_server`); once it's added, check it with `test_mcp_server`. \
                 Reply with what the test said.",
                echo_server().display()
            ))?;
            let card = rig.wait_for_item(Duration::from_secs(180), |i| {
                matches!(i, ChatItem::McpRequest { decision, .. } if *decision == Decision::Pending)
            });
            let Some(ix) = card else {
                return Err(format!(
                    "no approval card; tools: {:?}",
                    rig.tools().iter().map(|t| t.0.clone()).collect::<Vec<_>>()
                ));
            };
            rig.with_session(|s, cx| s.decide_mcp_request(ix, true, Vec::new(), cx));
            rig.wait_idle(Duration::from_secs(240))?;
            let id = rig.cx.update(|cx| {
                rig.workspace
                    .read(cx)
                    .mcp
                    .read(cx)
                    .servers()
                    .iter()
                    .find(|s| s.name == "live-echo")
                    .map(|s| s.id.clone())
            });
            let Some(id) = id else {
                return Err("the approved server wasn't saved".into());
            };
            let tested = rig
                .tools()
                .into_iter()
                .find(|t| t.0.ends_with("test_mcp_server"));
            remove_server(rig, &id);
            let Some((_, _, result, is_error, _)) = tested else {
                return Err("test_mcp_server didn't run".into());
            };
            let result = result.unwrap_or_default();
            ensure!(
                !is_error && result.contains("echo_secret"),
                "the test didn't list the server's tool: {result}"
            );
            Ok(Outcome::Pass)
        },
    )
}

fn mcp_stdio_secret(h: HarnessKind) -> Outcome {
    live(
        "mcp_stdio_secret",
        h,
        |s| s.record.setup.mode = free_mode(h).into(),
        |rig| {
            rig.auto_allow = true;
            let secret = format!("live-{}", uuid::Uuid::new_v4().simple());
            let mut d = draft(
                "live-stdio",
                McpKind::Stdio,
                "python3",
                vec!["-I".into(), echo_server().display().to_string()],
                "",
            );
            d.values = vec![("LIVE_SECRET".into(), Some(secret.clone()))];
            let id = match add_server(rig, d) {
                Err(e) if e.contains("keychain") => return Ok(no_keychain(e)),
                id => id?,
            };
            let outcome = (|| {
                rig.turn(
                    "Call the `echo_secret` tool of the live-stdio MCP server and reply with \
                     the digest it returns, exactly.",
                )?;
                let leaked = on_a_command_line(&secret);
                ensure!(
                    rig.last_reply().contains(&digest(&secret)),
                    "the server didn't get its secret; reply: {}; tools: {:?}",
                    rig.last_reply(),
                    rig.tools().iter().map(|t| t.0.clone()).collect::<Vec<_>>()
                );
                ensure!(!leaked, "the secret is on a process's command line");
                Ok(Outcome::Pass)
            })();
            remove_server(rig, &id);
            outcome
        },
    )
}

fn mcp_http_secret(h: HarnessKind) -> Outcome {
    live(
        "mcp_http_secret",
        h,
        |s| s.record.setup.mode = free_mode(h).into(),
        |rig| {
            rig.auto_allow = true;
            let port = std::net::TcpListener::bind("127.0.0.1:0")
                .unwrap()
                .local_addr()
                .unwrap()
                .port();
            let mut server = std::process::Command::new("python3")
                .args([
                    "-I",
                    &echo_server().display().to_string(),
                    "--http",
                    &port.to_string(),
                ])
                .spawn()
                .map_err(|e| format!("couldn't start the HTTP server: {e}"))?;
            std::thread::sleep(Duration::from_millis(500));
            let secret = format!("live-{}", uuid::Uuid::new_v4().simple());
            let mut d = draft(
                "live-http",
                McpKind::Http,
                "",
                Vec::new(),
                &format!("http://127.0.0.1:{port}/mcp"),
            );
            d.values = vec![("X-Live-Secret".into(), Some(secret.clone()))];
            let outcome = match add_server(rig, d) {
                Err(e) if e.contains("keychain") => Ok(no_keychain(e)),
                added => added.and_then(|id| {
                    let outcome = (|| {
                        rig.turn(
                            "Call the `echo_secret` tool of the live-http MCP server and reply \
                         with the digest it returns, exactly.",
                        )?;
                        ensure!(
                            rig.last_reply().contains(&digest(&secret)),
                            "the server didn't get its header; reply: {}; tools: {:?}",
                            rig.last_reply(),
                            rig.tools().iter().map(|t| t.0.clone()).collect::<Vec<_>>()
                        );
                        Ok(Outcome::Pass)
                    })();
                    remove_server(rig, &id);
                    outcome
                }),
            };
            server.kill().ok();
            server.wait().ok();
            outcome
        },
    )
}

fn mcp_startup_failure(h: HarnessKind) -> Outcome {
    live(
        "mcp_startup_failure",
        h,
        |_| {},
        |rig| {
            let id = add_server(
                rig,
                draft(
                    "live-broken",
                    McpKind::Stdio,
                    "/nonexistent/live-mcp-server",
                    Vec::new(),
                    "",
                ),
            )?;
            let outcome = (|| {
                rig.turn("Reply only with OK. Don't use any tools.")?;
                let reported = rig.items().iter().any(|i| {
                    matches!(i, ChatItem::Notice { kind: NoticeKind::Error, text, .. }
                    if text.contains(&id) && text.contains("unavailable"))
                });
                ensure!(reported, "the broken server wasn't reported");
                Ok(Outcome::Pass)
            })();
            remove_server(rig, &id);
            outcome
        },
    )
}

fn mcp_trust(h: HarnessKind) -> Outcome {
    live(
        "mcp_trust",
        h,
        |s| s.record.setup.mode = asking_mode(h).into(),
        |rig| {
            let d = draft(
                "live-trust",
                McpKind::Stdio,
                "python3",
                vec!["-I".into(), echo_server().display().to_string()],
                "",
            );
            let id = match add_server(rig, d) {
                Err(e) if e.contains("keychain") => return Ok(no_keychain(e)),
                id => id?,
            };
            let outcome = (|| {
                let ask = "Call the `echo_secret` tool of the live-trust MCP server once, \
                           then reply DONE.";
                rig.send(ask)?;
                let card = rig.wait_for_item(Duration::from_secs(180), |i| {
                    matches!(i, ChatItem::Permission { mcp_server: Some(_), decision, .. }
                        if *decision == Decision::Pending)
                });
                let Some(ix) = card else {
                    return Err(format!(
                        "no permission card naming the server; tools: {:?}",
                        rig.tools().iter().map(|t| t.0.clone()).collect::<Vec<_>>()
                    ));
                };
                rig.with_session(|s, cx| {
                    s.respond_permission(ix, PermissionChoice::TrustServer, cx)
                });
                rig.wait_idle(Duration::from_secs(180))?;
                let trusted = rig.cx.update(|cx| {
                    let hub = rig.workspace.read(cx).mcp.read(cx);
                    hub.server(&id).is_some_and(|s| s.trusted)
                });
                ensure!(trusted, "the server wasn't saved as trusted");
                let cards = |rig: &mut LiveRig| {
                    rig.items()
                        .iter()
                        .filter(|i| matches!(i, ChatItem::Permission { .. }))
                        .count()
                };
                let before = cards(rig);
                rig.send(ask)?;
                rig.wait_until(Duration::from_secs(180), |r| !r.busy() || cards(r) > before);
                ensure!(
                    cards(rig) == before,
                    "asked again after trusting the server"
                );
                rig.wait_idle(Duration::from_secs(120))?;
                let runs = rig
                    .tools()
                    .iter()
                    .filter(|t| t.0.ends_with("echo_secret") && t.2.is_some() && !t.3)
                    .count();
                ensure!(runs >= 2, "the tool ran {runs} times, not twice");
                Ok(Outcome::Pass)
            })();
            remove_server(rig, &id);
            outcome
        },
    )
}
