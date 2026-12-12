//! Running a conversation: streaming, resuming, interrupting, steering,
//! switching the model or effort, clearing, and counting usage.

use std::time::{Duration, Instant};

use agent_core::HarnessKind;

use super::super::{
    Expect, Outcome, Scenario,
    rig::{LiveRig, child_process_carries, ensure, free_mode, gateway_provider, live, var_name},
};
use crate::{
    session::ContextState,
    store::{ChatItem, NoticeKind},
};

const AREA: &str = "Conversation";

pub(in super::super) const ALL: &[Scenario] = &[
    Scenario {
        id: "start_stream",
        area: AREA,
        feature: "Start, stream text, finish the turn",
        mechanism: "harness events → transcript",
        expected: &[],
        run: start_stream,
    },
    Scenario {
        id: "resume",
        area: AREA,
        feature: "Resume the conversation after a restart",
        mechanism: "`SpawnRequest.resume` (`--resume`, `thread/resume`, `session/load`)",
        expected: &[],
        run: resume,
    },
    Scenario {
        id: "interrupt_early",
        area: AREA,
        feature: "Stop right after sending",
        mechanism: "`AgentProcess::interrupt`, killed after `STOP_GRACE`",
        expected: &[],
        run: interrupt_early,
    },
    Scenario {
        id: "interrupt_mid",
        area: AREA,
        feature: "Stop a running shell command",
        mechanism: "`AgentProcess::interrupt`",
        expected: &[(
            HarnessKind::Codex,
            Expect::Partial,
            "the command outlives Stop as a child of `codex app-server` (CLI 0.165)",
        )],
        run: interrupt_mid,
    },
    Scenario {
        id: "steer",
        area: AREA,
        feature: "Send a queued message into the running turn",
        mechanism: "`AgentProcess::steer` (Claude: a stream-json message with priority `next`; \
                    Codex: `turn/steer`), else interrupt and resend",
        expected: &[(
            HarnessKind::CopilotCli,
            Expect::Partial,
            "not built with `.steering()`: interrupt and resend (`CopilotHarness::spawn`)",
        )],
        run: steer,
    },
    Scenario {
        id: "model_switch",
        area: AREA,
        feature: "Switch the model mid-conversation",
        mechanism: "`AgentProcess::set_model`, else restart and resume",
        expected: &[(
            HarnessKind::Codex,
            Expect::Fail,
            "the switch restarts Codex, and the next turn is refused while the old process is \
             still ending: \"Failed to start Codex: Codex is still ending\" (session/lifecycle.rs)",
        )],
        run: model_switch,
    },
    Scenario {
        id: "effort_switch",
        area: AREA,
        feature: "Change reasoning effort",
        mechanism: "`AgentProcess::set_effort`, else restart and resume",
        expected: &[],
        run: effort_switch,
    },
    Scenario {
        id: "effort_switch_gateway",
        area: AREA,
        feature: "Change reasoning effort behind Girard's gateway",
        mechanism: "explicit-effort header (`x-girard-explicit-effort`), so repairs keep it",
        expected: &[],
        run: effort_switch_gateway,
    },
    Scenario {
        id: "slash_clear",
        area: AREA,
        feature: "`/clear` starts a new conversation",
        mechanism: "slash command → `ConversationReset` (Codex and Copilot: a new thread or \
                    session)",
        expected: &[],
        run: slash_clear,
    },
    Scenario {
        id: "context_usage",
        area: AREA,
        feature: "Context window popover",
        mechanism: "`request_context_usage` or pushed `ContextUsage`",
        expected: &[
            (
                HarnessKind::Codex,
                Expect::Partial,
                "pushes a total only, no breakdown (`context_usage` in codex_harness/src/events.rs)",
            ),
            (
                HarnessKind::CopilotCli,
                Expect::Partial,
                "pushes a total only, no breakdown (`context_usage` in copilot_harness/src/events.rs)",
            ),
        ],
        run: context_usage,
    },
    Scenario {
        id: "token_tally",
        area: AREA,
        feature: "Token use and API-price estimate",
        mechanism: "harness logs (`token_usage.rs`; Copilot's `session.usage_record`), else turn \
                    footers",
        expected: &[],
        run: token_tally,
    },
    Scenario {
        id: "background_shell",
        area: AREA,
        feature: "Keep working while a command runs in the background",
        mechanism: "`background_tasks_changed` → `Event::BackgroundTasks`; the CLI's own turn on \
                    `task_notification` → `Event::TurnStarted`",
        expected: &[],
        run: background_shell,
    },
];

fn start_stream(h: HarnessKind) -> Outcome {
    live(
        "start_stream",
        h,
        |_| {},
        |rig| {
            rig.send(
                "Write the numbers from 1 to 60, one per line, then the word LIVE-OK on a \
             line of its own. Don't use any tools.",
            )?;
            // The reply grows while the turn runs.
            let mut sizes = Vec::new();
            rig.wait_until(Duration::from_secs(180), |r| {
                let len = r
                    .items()
                    .iter()
                    .rev()
                    .find_map(|i| match i {
                        ChatItem::Assistant { text, .. } => Some(text.len()),
                        _ => None,
                    })
                    .unwrap_or(0);
                if r.busy() && len > 0 && sizes.last() != Some(&len) {
                    sizes.push(len);
                }
                !r.busy()
            });
            ensure!(!rig.busy(), "the turn didn't end");
            ensure!(rig.error().is_none(), "session error: {:?}", rig.error());
            let id = rig.read_session(|s| s.record.harness_session_id.clone());
            ensure!(id.is_some(), "no harness session id after the turn");
            ensure!(
                rig.last_reply().contains("LIVE-OK"),
                "reply lacks LIVE-OK: {}",
                rig.last_reply()
            );
            let Some((is_error, input, output, model)) = last_result(rig) else {
                return Err("no turn result".into());
            };
            ensure!(!is_error, "the turn ended in error");
            ensure!(
                input > 0 && output > 0,
                "usage missing: in {input}, out {output}"
            );
            ensure!(model.is_some(), "the result names no model");
            if sizes.len() < 2 {
                return Ok(Outcome::Partial(format!(
                    "the reply didn't stream: seen at sizes {sizes:?}"
                )));
            }
            Ok(Outcome::Pass)
        },
    )
}

/// The last turn's error flag, tokens in and out, and model.
fn last_result(rig: &mut LiveRig) -> Option<(bool, u64, u64, Option<String>)> {
    rig.items().into_iter().rev().find_map(|i| match i {
        ChatItem::Result {
            is_error,
            input_tokens,
            output_tokens,
            model,
            ..
        } => Some((is_error, input_tokens, output_tokens, model)),
        _ => None,
    })
}

fn resume(h: HarnessKind) -> Outcome {
    live(
        "resume",
        h,
        |_| {},
        |rig| {
            rig.turn(
                "Remember the code word PELICAN-42. Reply only with OK. Don't use any tools.",
            )?;
            let before = rig.read_session(|s| s.record.harness_session_id.clone());
            ensure!(before.is_some(), "no harness session id");
            rig.with_session(|s, cx| s.restart_harness(cx));
            ensure!(
                rig.wait_until(Duration::from_secs(10), |r| {
                    let s = r.session.clone();
                    r.cx.update(|cx| !s.read(cx).has_process())
                }),
                "the process didn't end on restart"
            );
            rig.turn(
                "What was the code word? Reply with the code word only. Don't use any tools.",
            )?;
            let after = rig.read_session(|s| s.record.harness_session_id.clone());
            ensure!(
                rig.last_reply().contains("PELICAN-42"),
                "the resumed conversation forgot the code word: {}",
                rig.last_reply()
            );
            ensure!(
                before == after,
                "the conversation id changed: {before:?} → {after:?}"
            );
            Ok(Outcome::Pass)
        },
    )
}

/// Starts a `secs`-second command in the shell, stops it `after` the send (or once the
/// command is running), and judges how the turn ended.
fn stop_scenario(id: &str, h: HarnessKind, secs: u32, early: bool) -> Outcome {
    live(
        id,
        h,
        |s| s.record.setup.mode = free_mode(h).into(),
        |rig| {
            rig.auto_allow = true;
            rig.send(&format!(
                "Run this shell command now, exactly as written and in the foreground, then \
                 reply DONE: `{}`",
                long_command(secs)
            ))?;
            if early {
                let started = Instant::now();
                rig.wait_until(Duration::from_secs(1), |_| {
                    started.elapsed() > Duration::from_millis(200)
                });
            } else {
                let running = rig.wait_until(Duration::from_secs(120), |r| {
                    r.tools().iter().any(|(_, input, result, ..)| {
                        result.is_none() && input.to_string().contains(LONG_MARK)
                    })
                });
                ensure!(running, "the agent didn't start the {secs}s command");
                // Let it settle into the command.
                let started = Instant::now();
                rig.wait_until(Duration::from_secs(3), |_| {
                    started.elapsed() > Duration::from_secs(2)
                });
            }
            ensure!(rig.busy(), "the turn ended before Stop");
            let stopped = Instant::now();
            rig.with_session(|s, cx| s.request_stop(cx));
            ensure!(
                rig.wait_until(Duration::from_secs(15), |r| !r.busy()),
                "still busy 15s after Stop"
            );
            let took = stopped.elapsed();
            let killed = rig.items().iter().any(|i| {
                matches!(i, ChatItem::Notice { kind: NoticeKind::Info, text, .. }
                    if text.contains("didn't respond to Stop"))
            });
            // The command shouldn't outlive the turn; give the harness a
            // moment to reap it.
            let settled = Instant::now();
            rig.wait_until(Duration::from_secs(4), |_| {
                settled.elapsed() > Duration::from_secs(3)
            });
            let orphan = std::process::Command::new("pgrep")
                .args(["-f", &long_pattern(secs)])
                .output()
                .ok()
                .filter(|o| o.status.success())
                .map(|o| {
                    // Who it belongs to now: reparented to init, or still a
                    // child of the harness's shell.
                    let pid = String::from_utf8_lossy(&o.stdout).trim().to_string();
                    let parent = std::fs::read_to_string(format!("/proc/{pid}/stat"))
                        .ok()
                        .and_then(|s| {
                            s.rsplit(')')
                                .next()?
                                .split_whitespace()
                                .nth(1)
                                .map(str::to_string)
                        })
                        .unwrap_or_default();
                    let parent_cmd = std::fs::read(format!("/proc/{parent}/cmdline"))
                        .map(|c| {
                            String::from_utf8_lossy(&c)
                                .replace('\0', " ")
                                .trim()
                                .to_string()
                        })
                        .unwrap_or_default();
                    format!(
                        "parent {parent}: {}",
                        parent_cmd.chars().take(80).collect::<String>()
                    )
                });
            if orphan.is_some() {
                std::process::Command::new("pkill")
                    .args(["-f", &long_pattern(secs)])
                    .status()
                    .ok();
            }
            rig.turn("Reply only with OK. Don't use any tools.")?;
            ensure!(
                rig.error().is_none(),
                "the next turn failed: {:?}",
                rig.error()
            );
            let mut caveats = Vec::new();
            if killed {
                caveats.push(format!(
                    "the harness ignored the interrupt; Girard killed it after {:.1}s",
                    took.as_secs_f64()
                ));
            }
            if let Some(owner) = orphan {
                caveats.push(format!(
                    "the {secs}s command kept running 3s after Stop ({owner})"
                ));
            }
            Ok(if caveats.is_empty() {
                Outcome::Pass
            } else {
                Outcome::Partial(caveats.join("; "))
            })
        },
    )
}

/// Claude Code refuses shell commands with `sleep N` in them, so the long
/// command waits in Python.
const LONG_MARK: &str = "time.sleep";

fn long_command(secs: u32) -> String {
    format!("python3 -I -c 'import sys, time; time.sleep(int(sys.argv[1]))' {secs}")
}

/// Matches the running command's process.
fn long_pattern(secs: u32) -> String {
    format!("time\\.sleep\\(int.* {secs}$")
}

fn interrupt_early(h: HarnessKind) -> Outcome {
    stop_scenario("interrupt_early", h, 61, true)
}

fn interrupt_mid(h: HarnessKind) -> Outcome {
    stop_scenario("interrupt_mid", h, 62, false)
}

fn steer(h: HarnessKind) -> Outcome {
    live(
        "steer",
        h,
        |s| s.record.setup.mode = free_mode(h).into(),
        |rig| {
            rig.auto_allow = true;
            rig.send(&format!(
                "Run this shell command exactly as written and in the foreground, then \
                     reply with the word FIRST: `{}`",
                long_command(20)
            ))?;
            ensure!(
                rig.wait_until(Duration::from_secs(120), |r| {
                    r.tools().iter().any(|(_, input, result, ..)| {
                        result.is_none() && input.to_string().contains(LONG_MARK)
                    })
                }),
                "the agent didn't start the 20s command"
            );
            // Queued while busy, then sent now, as the queue's Send now does.
            rig.send("Change of plan: when you reply, also include the code word HERON-7.")?;
            let queued = rig.read_session(|s| s.queue.len());
            ensure!(queued == 1, "the message wasn't queued ({queued})");
            rig.ws(|w, window, cx| w.steer_queued(0, window, cx));
            rig.wait_idle(Duration::from_secs(240))?;
            // An interrupt-and-resend leaves the queued message to go next.
            rig.wait_idle(Duration::from_secs(240))?;
            ensure!(
                rig.assistant_text().contains("HERON-7"),
                "the steered message never reached the agent: {}",
                rig.assistant_text()
            );
            // Steered into the running turn, the message ends one turn;
            // interrupted and resent, it ends two (a cancelled turn isn't
            // always an error).
            let turns = rig
                .items()
                .iter()
                .filter(|i| matches!(i, ChatItem::Result { .. }))
                .count();
            let interrupted = rig.read_session(|s| s.queue.is_empty()) && turns > 1;
            Ok(if interrupted {
                Outcome::Partial("delivered by interrupting the turn and resending".into())
            } else {
                Outcome::Pass
            })
        },
    )
}

fn model_switch(h: HarnessKind) -> Outcome {
    live(
        "model_switch",
        h,
        |_| {},
        |rig| {
            rig.turn("Remember the code word OTTER-5. Reply only with OK. Don't use any tools.")?;
            let provider = rig.provider.clone();
            let current = rig.model.clone();
            let other = rig.cx.update(|cx| {
                let w = rig.workspace.read(cx);
                w.hub
                    .read(cx)
                    .models_for(h)
                    .iter()
                    .filter(|c| c.provider_id == provider && c.model.id != current)
                    .map(|c| c.model.id.clone())
                    .find(|id| !id.contains("opus"))
            });
            let Some(other) = other else {
                return Ok(Outcome::Skipped("only one model available".into()));
            };
            rig.with_session(|s, cx| s.set_model(provider, other.clone(), cx));
            rig.turn(
                "What was the code word? Reply with the code word only. Don't use any tools.",
            )?;
            let model = last_result(rig).and_then(|r| r.3);
            ensure!(
                rig.last_reply().contains("OTTER-5"),
                "the conversation didn't survive the switch: {}",
                rig.last_reply()
            );
            ensure!(
                model
                    .as_deref()
                    .is_some_and(|m| m.contains(&other) || other.contains(m)),
                "the turn ran on {model:?}, not {other}"
            );
            Ok(Outcome::Pass)
        },
    )
}

fn effort_switch(h: HarnessKind) -> Outcome {
    live("effort_switch", h, |_| {}, switch_effort)
}

fn effort_switch_gateway(h: HarnessKind) -> Outcome {
    let Some(provider) = gateway_provider(h) else {
        return Outcome::Skipped(format!(
            "{} reaches the gateway only for Bedrock; set GIRARD_LIVE_{}_GATEWAY_PROVIDER",
            h.label(),
            var_name(h)
        ));
    };
    let seeded = provider.clone();
    live(
        "effort_switch_gateway",
        h,
        |s| s.record.setup.provider = seeded,
        |rig| {
            let kind = rig.cx.update(|cx| {
                let w = rig.workspace.read(cx);
                let hub = w.hub.read(cx);
                hub.providers()
                    .iter()
                    .find(|p| p.id() == provider)
                    .map(|p| p.kind())
            });
            let route = kind.and_then(|k| agent_core::route(h, k));
            // Girard's harness calls the gateway in process: no header to
            // carry, the explicit effort goes with each call.
            if route == Some(agent_core::Route::InProcess) {
                return switch_effort(rig);
            }
            if !matches!(route, Some(agent_core::Route::Gateway(_))) {
                return Ok(Outcome::Skipped(format!(
                    "{provider} isn't reached through the gateway ({route:?})"
                )));
            }
            let outcome = switch_effort(rig)?;
            if outcome != Outcome::Pass {
                return Ok(outcome);
            }
            ensure!(
                child_process_carries(agent_core::gateway_headers::EXPLICIT_EFFORT),
                "the harness wasn't told to mark the effort explicit"
            );
            Ok(Outcome::Pass)
        },
    )
}

/// Remembers a code word, switches the effort, and checks the conversation
/// and the effort survived.
fn switch_effort(rig: &mut LiveRig) -> Result<Outcome, String> {
    let h = rig.harness;
    let provider = rig.provider.clone();
    // The rig's model may take no effort (Haiku); use one that does.
    let current = rig.model.clone();
    let pick = rig.cx.update(|cx| {
        let w = rig.workspace.read(cx);
        let hub = w.hub.read(cx);
        std::iter::once(current.clone())
            .chain(
                hub.models_for(h)
                    .iter()
                    .filter(|c| c.provider_id == provider && !c.model.id.contains("opus"))
                    .map(|c| c.model.id.clone()),
            )
            .find_map(|m| {
                let levels = hub.effort_capabilities(h, &provider, Some(&m))?;
                let level = levels.levels.first()?.id.clone();
                Some((m, level))
            })
    });
    let Some((model, level)) = pick else {
        return Ok(Outcome::NotApplicable("no model takes effort".into()));
    };
    if model != current {
        rig.with_session(|s, cx| s.set_model(provider.clone(), model.clone(), cx));
    }
    rig.turn("Remember the code word LYNX-9. Reply only with OK. Don't use any tools.")?;
    rig.with_session(|s, cx| s.set_effort(Some(level.clone()), cx));
    rig.turn("What was the code word? Reply with the code word only. Don't use any tools.")?;
    ensure!(
        rig.error().is_none(),
        "the turn after the change failed: {:?}",
        rig.error()
    );
    ensure!(
        rig.last_reply().contains("LYNX-9"),
        "the conversation didn't survive the change: {}",
        rig.last_reply()
    );
    let effort = rig.read_session(|s| s.record.setup.effort.clone());
    ensure!(
        effort.as_deref() == Some(level.as_str()),
        "effort is {effort:?}, not {level}"
    );
    Ok(Outcome::Pass)
}

fn slash_clear(h: HarnessKind) -> Outcome {
    live(
        "slash_clear",
        h,
        |_| {},
        |rig| {
            rig.turn("Remember the code word BADGER-3. Reply only with OK. Don't use any tools.")?;
            let offered = rig.read_session(|s| s.commands.iter().any(|c| c.name == "clear"));
            rig.send("/clear")?;
            let cleared = rig.wait_until(Duration::from_secs(60), |r| {
                r.items().iter().any(|i| {
                matches!(i, ChatItem::Notice { text, .. } if text == "Conversation cleared")
            })
            });
            rig.wait_idle(Duration::from_secs(60))?;
            ensure!(
                cleared,
                "no Conversation cleared notice (`/clear` offered: {offered})"
            );
            rig.turn(
                "If you know a code word from earlier in this conversation, reply with it; \
             otherwise reply NONE. Don't use any tools.",
            )?;
            ensure!(
                !rig.last_reply().contains("BADGER-3"),
                "the old conversation survived /clear"
            );
            Ok(Outcome::Pass)
        },
    )
}

fn context_usage(h: HarnessKind) -> Outcome {
    live(
        "context_usage",
        h,
        |_| {},
        |rig| {
            rig.turn("Reply only with OK. Don't use any tools.")?;
            rig.with_session(|s, cx| s.request_context(cx));
            let mut state = ContextState::Unavailable;
            rig.wait_until(Duration::from_secs(30), |r| {
                state = r.read_session(|s| s.context.clone());
                matches!(state, ContextState::Ready(_) | ContextState::Failed(_))
            });
            match state {
                ContextState::Ready(usage) => {
                    ensure!(usage.used > 0, "zero tokens used");
                    if usage.categories.is_empty() {
                        Ok(Outcome::Partial(format!(
                            "a total only ({} of {:?}), no breakdown",
                            usage.used, usage.limit
                        )))
                    } else {
                        Ok(Outcome::Pass)
                    }
                }
                ContextState::Failed(e) => Err(format!("context usage failed: {e}")),
                _ => Err("no context usage".into()),
            }
        },
    )
}

fn token_tally(h: HarnessKind) -> Outcome {
    live(
        "token_tally",
        h,
        |_| {},
        |rig| {
            rig.turn("Reply only with OK. Don't use any tools.")?;
            rig.with_session(|s, cx| s.refresh_usage(cx));
            let mut usage = None;
            rig.wait_until(Duration::from_secs(30), |r| {
                usage = r.read_session(|s| s.record.usage.clone());
                usage.as_ref().is_some_and(|u| u.turns > 0)
            });
            let Some(usage) = usage else {
                return Err("no usage counted".into());
            };
            ensure!(usage.turns > 0, "no turns counted");
            ensure!(!usage.models.0.is_empty(), "no tokens by model");
            Ok(if usage.from_turn_records {
                Outcome::Partial("counted from Girard's turn footers, not the harness's log".into())
            } else {
                Outcome::Pass
            })
        },
    )
}

/// A command left running in the background past the turn: the session
/// keeps working until the agent has acted on its result.
fn background_shell(h: HarnessKind) -> Outcome {
    if !matches!(h, HarnessKind::ClaudeCode | HarnessKind::Girard) {
        return Outcome::NotApplicable("no background shell commands".into());
    }
    live(
        "background_shell",
        h,
        |s| s.record.setup.mode = free_mode(h).into(),
        |rig| {
            rig.auto_allow = true;
            rig.turn(
                "Start this shell command in the background (run_in_background) and end your \
                 turn right away without waiting for it: `python3 -c \"import time; time.sleep(8); print(40 + 2, 'bg', sep='-')\"`. When it \
                 has finished, reply with exactly what it printed.",
            )?;
            ensure!(
                rig.working(),
                "the session showed idle while the command ran in the background"
            );
            let mut idle = false;
            let replied = rig.wait_until(Duration::from_secs(120), |r| {
                let done = r.assistant_text().contains("42-bg");
                idle |= !done && !r.working();
                done
            });
            ensure!(replied, "no reply after the background command finished");
            ensure!(
                !idle,
                "the session showed idle before the agent acted on the command's result"
            );
            rig.wait_idle(Duration::from_secs(60))?;
            ensure!(
                rig.wait_until(Duration::from_secs(10), |r| !r.working()),
                "still working after the follow-up turn"
            );
            let noticed = rig.items().iter().any(|i| {
                matches!(i, ChatItem::Notice { kind: NoticeKind::Info, text, .. }
                    if text.starts_with("Background command"))
            });
            ensure!(noticed, "no notice said the background command finished");
            Ok(Outcome::Pass)
        },
    )
}
