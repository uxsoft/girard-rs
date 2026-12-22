//! Failures, restarts and what a session offers to recover from them.

use super::*;

#[gpui_kit::test]
fn restart_reconnects_mcp_and_reports_each_failure_once_per_process(cx: &mut TestAppContext) {
    let (temp, _data) = data_dir();
    let project = ProjectRecord::new("Test".into(), temp.path().into());
    let observed = Arc::new(Mutex::new(Observed::default()));
    let spawn = fake_spawn(HarnessKind::Codex, &observed);
    let record = SessionRecord::new(&project, setup_for(HarnessKind::Codex));
    let session = cx.new(|cx| Session::new(record, cx));
    let init = || Event::Init {
        session_id: "thread".into(),
        model: String::new(),
        cwd: String::new(),
        permission_mode: "test".into(),
        tools: vec![],
        mcp_problems: vec![("docs".into(), "failed to connect".into())],
    };
    let mcp_notices = |s: &Session| {
        s.record
            .items
            .iter()
            .filter(
                |i| matches!(i, ChatItem::Notice { text, .. } if text.contains("MCP server docs")),
            )
            .count()
    };

    session.update(cx, |s, cx| {
        s.send("Work", &spawn, cx);
        s.handle_event(init(), cx);
        s.handle_event(init(), cx);
        assert_eq!(mcp_notices(s), 1, "init repeats every turn");
        // Harnesses that learn of failures after init report them later.
        let late = || Event::McpProblems(vec![("docs".into(), "failed to start".into())]);
        s.handle_event(late(), cx);
        assert_eq!(mcp_notices(s), 1, "a late report of the same server");
        s.handle_event(
            Event::McpProblems(vec![("search".into(), "failed to start".into())]),
            cx,
        );
        assert!(s.record.items.iter().any(|i| matches!(i,
            ChatItem::Notice { kind: store::NoticeKind::Error, text, .. }
            if text.contains("MCP server search is unavailable: failed to start"))));
        s.handle_event(result(false), cx);

        s.restart_harness(cx);
        assert!(!s.has_process());
        s.send("Again", &spawn, cx);
        s.handle_event(init(), cx);
        assert_eq!(mcp_notices(s), 2, "a new process reports again");

        s.restart_harness(cx);
        assert!(s.has_process(), "a running turn finishes first");
        s.handle_event(result(false), cx);
        assert!(!s.has_process());
    });
    let observed = observed.lock().unwrap();
    assert_eq!(observed.kills, 2);
    assert_eq!(observed.requests.len(), 2);
    assert_eq!(observed.requests[1].resume.as_deref(), Some("thread"));
}

#[gpui_kit::test]
fn a_stdio_server_whose_command_is_missing_is_reported_at_launch(cx: &mut TestAppContext) {
    let (temp, _data) = data_dir();
    let project = ProjectRecord::new("Test".into(), temp.path().into());
    let observed = Arc::new(Mutex::new(Observed::default()));
    let server = agent_core::McpServer {
        name: "broken".into(),
        transport: agent_core::McpTransport::Stdio {
            command: "/nonexistent/live-mcp-server".into(),
            args: vec![],
            env: vec![],
        },
        tool_timeout_secs: None,
        trusted: false,
    };
    let spawn = |kind| SpawnContext {
        mcp_servers: vec![server.clone()],
        ..fake_spawn(kind, &observed)
    };
    let notices = |s: &Session| {
        s.record
            .items
            .iter()
            .filter(|i| {
                matches!(i,
                ChatItem::Notice { kind: store::NoticeKind::Error, text, .. }
                if text.contains("MCP server broken is unavailable"))
            })
            .count()
    };
    let session_for = |kind, cx: &mut TestAppContext| {
        let record = SessionRecord::new(&project, setup_for(kind));
        cx.new(|cx| Session::new(record, cx))
    };

    // Copilot CLI says nothing about it: Girard looks, off the UI thread.
    let session = session_for(HarnessKind::CopilotCli, cx);
    let copilot = spawn(HarnessKind::CopilotCli);
    session.update(cx, |s, cx| s.send("Work", &copilot, cx));
    cx.run_until_parked();
    session.update(cx, |s, cx| {
        assert_eq!(notices(s), 1, "reported before the harness says anything");
        assert!(s.record.items.iter().any(|i| matches!(i,
            ChatItem::Notice { text, .. }
            if text.contains("`/nonexistent/live-mcp-server` doesn't exist"))));
        // The harness's own report of it isn't shown again.
        s.handle_event(
            Event::Init {
                session_id: "session".into(),
                model: String::new(),
                cwd: String::new(),
                permission_mode: "test".into(),
                tools: vec![],
                mcp_problems: vec![("broken".into(), "failed to spawn".into())],
            },
            cx,
        );
        assert_eq!(notices(s), 1);
    });
    // The server still goes to the harness.
    assert_eq!(observed.lock().unwrap().requests[0].mcp_servers.len(), 1);

    // Codex reports it itself.
    let session = session_for(HarnessKind::Codex, cx);
    let codex = spawn(HarnessKind::Codex);
    session.update(cx, |s, cx| s.send("Work", &codex, cx));
    cx.run_until_parked();
    session.read_with(cx, |s, _| assert_eq!(notices(s), 0));
}

#[gpui_kit::test]
fn a_refused_effort_is_dropped_and_the_message_sent_again(cx: &mut TestAppContext) {
    let (temp, _data) = data_dir();
    let project = ProjectRecord::new("Test".into(), temp.path().into());
    let observed = Arc::new(Mutex::new(Observed::default()));
    let spawn_for = |kind| SpawnContext {
        effort: Some(agent_core::EffortCapabilities::new(
            &["medium", "high"],
            Some("medium"),
        )),
        ..fake_spawn(kind, &observed)
    };
    let spawn = spawn_for(HarnessKind::CopilotCli);
    let new_session = |effort: Option<&str>, cx: &mut TestAppContext| {
        let mut record = SessionRecord::new(&project, setup_for(HarnessKind::CopilotCli));
        record.setup.model = Some("claude-sonnet-4.5".into());
        record.setup.effort = effort.map(str::to_string);
        cx.new(|cx| Session::new(record, cx))
    };
    let why = "session/new failed: Model 'claude-sonnet-4.5' does not support reasoning effort configuration.";
    let refuse = |s: &mut Session, cx: &mut gpui_kit::Context<Session>| {
        s.handle_event(Event::EffortRefused(why.into()), cx);
        s.handle_event(Event::Stderr(why.into()), cx);
        s.handle_event(
            Event::Exited {
                code: None,
                signal: Some(9),
            },
            cx,
        );
    };
    let info = |s: &Session| {
        s.record
            .items
            .iter()
            .filter_map(|i| match i {
                ChatItem::Notice {
                    kind: store::NoticeKind::Info,
                    text,
                    ..
                } => Some(text.clone()),
                _ => None,
            })
            .collect::<Vec<_>>()
    };
    let errors = |s: &Session| {
        s.record
            .items
            .iter()
            .filter(|i| {
                matches!(
                    i,
                    ChatItem::Notice {
                        kind: store::NoticeKind::Error,
                        ..
                    }
                )
            })
            .count()
    };

    let session = new_session(Some("high"), cx);
    let resend = Arc::new(Mutex::new(0));
    let count = resend.clone();
    let _sub = cx.update(|cx| {
        cx.subscribe(&session, move |_, event, _| {
            if matches!(event, SessionEvent::SendQueued) {
                *count.lock().unwrap() += 1;
            }
        })
    });
    session.update(cx, |s, cx| {
        s.send("Work", &spawn, cx);
        refuse(s, cx);
        assert_eq!(s.record.setup.effort, None);
        assert!(s.record.no_effort.is_some(), "kept with the session");
        assert!(!s.is_busy());
        assert!(matches!(&s.resend, Some(t) if t.message.text == "Work" && !t.implementation));
        assert!(s.can_continue_queue(), "the message goes again at once");
        assert!(
            !s.record
                .items
                .iter()
                .any(|i| matches!(i, ChatItem::User { .. })),
            "shown again once sent"
        );
        assert_eq!(errors(s), 0);
        assert!(
            info(s)
                .iter()
                .any(|t| t.contains("effort is back to Default")
                    && t.ends_with("The message was sent again."))
        );
        s.send_queued(&spawn, cx);
        assert!(s.is_busy());
        assert!(s.resend.is_none());
        assert!(
            matches!(s.record.items.last(), Some(ChatItem::User { text, .. }) if text == "Work")
        );
    });
    assert_eq!(*resend.lock().unwrap(), 1);
    {
        let observed = observed.lock().unwrap();
        assert_eq!(observed.requests.len(), 2);
        assert_eq!(observed.requests[0].effort.as_deref(), Some("high"));
        // Not even the model's default.
        assert_eq!(observed.requests[1].effort, None);
        assert_eq!(observed.requests[1].default_effort, None);
    }
    session.update(cx, |s, cx| {
        // No restart while it runs without one.
        s.handle_event(result(false), cx);
        s.send("More", &spawn, cx);
        assert!(s.has_process());
        s.handle_event(result(false), cx);
        // Picking an effort again passes it again.
        s.set_effort(Some("high".into()), cx);
        assert!(s.record.no_effort.is_none());
        s.send("Harder", &spawn, cx);
        s.handle_event(result(false), cx);
    });
    assert_eq!(
        observed.lock().unwrap().requests[2].effort.as_deref(),
        Some("high")
    );

    // Another harness takes its model's default effort again.
    session.update(cx, |s, cx| {
        refuse(s, cx);
        s.record.no_effort = Some(s.effort_key());
        s.set_harness(HarnessKind::ClaudeCode, "test".into(), cx);
        s.ensure_started(&spawn_for(HarnessKind::ClaudeCode), cx)
            .unwrap();
    });
    assert_eq!(
        observed
            .lock()
            .unwrap()
            .requests
            .last()
            .unwrap()
            .default_effort
            .as_deref(),
        Some("medium")
    );

    // A refused implementation request is sent again as one.
    let session = new_session(Some("high"), cx);
    session.update(cx, |s, cx| {
        s.dispatch_message("Implement it".to_string().into(), true, &spawn, cx);
        refuse(s, cx);
        assert!(
            matches!(&s.resend, Some(t) if t.message.text == "Implement it" && t.implementation)
        );
        s.send_queued(&spawn, cx);
        assert!(matches!(s.record.items.last(),
            Some(ChatItem::ImplementationRequest { text }) if text == "Implement it"));
    });

    // Refused at a prestart (typing `/`): nothing was sent, so nothing is
    // sent again, and the user's Default stays as it was.
    let session = new_session(None, cx);
    session.update(cx, |s, cx| {
        s.ensure_started(&spawn, cx).unwrap();
        refuse(s, cx);
        assert!(s.resend.is_none());
        assert!(!s.can_continue_queue());
        let notes = info(s);
        assert_eq!(notes.len(), 1, "{notes:?}");
        assert!(notes[0].ends_with("it starts without one, not even the model's default."));
        assert!(s.record.no_effort.is_some());
    });
}

#[gpui_kit::test]
fn stop_kills_a_harness_that_ignores_the_interrupt(cx: &mut TestAppContext) {
    let (temp, _data) = data_dir();
    let project = ProjectRecord::new("Test".into(), temp.path().into());
    let observed = Arc::new(Mutex::new(Observed::default()));
    let spawn = fake_spawn(HarnessKind::Codex, &observed);
    let record = SessionRecord::new(&project, setup_for(HarnessKind::Codex));
    let session = cx.new(|cx| Session::new(record, cx));
    let finished = Arc::new(Mutex::new(0));
    let count = finished.clone();
    let _sub = cx.update(|cx| {
        cx.subscribe(&session, move |_, event, _| {
            if matches!(event, SessionEvent::TurnFinished) {
                *count.lock().unwrap() += 1;
            }
        })
    });
    let grace = crate::session::lifecycle::STOP_GRACE + std::time::Duration::from_millis(100);

    // A turn that ends in time after the interrupt is left alone.
    session.update(cx, |s, cx| {
        s.send("Work", &spawn, cx);
        s.request_stop(cx);
        s.handle_event(result(false), cx);
    });
    cx.executor().advance_clock(grace);
    cx.run_until_parked();
    assert_eq!(observed.lock().unwrap().kills, 0);
    assert_eq!(*finished.lock().unwrap(), 1);

    // An ignored interrupt ends the process after the grace period.
    session.update(cx, |s, cx| {
        s.send("Hang", &spawn, cx);
        s.queue.push("Queued".to_string().into());
        s.request_stop(cx);
        assert!(s.is_busy(), "the interrupt gets a chance first");
    });
    cx.executor().advance_clock(grace);
    cx.run_until_parked();
    session.update(cx, |s, _| {
        assert!(!s.is_busy());
        assert!(!s.has_process());
        assert_eq!(s.queue.len(), 1, "queued messages wait for the user");
        assert!(!s.can_continue_queue());
        assert!(matches!(
            s.record.items.last(),
            Some(ChatItem::Notice { text, .. }) if text.contains("didn't respond to Stop")
        ));
    });
    // Ended now, mid-turn, not left to finish it.
    assert_eq!(observed.lock().unwrap().kills, 0);
    assert_eq!(observed.lock().unwrap().terminations, 1);
    assert_eq!(*finished.lock().unwrap(), 2);

    // Busy without a process (nothing left to interrupt) clears at once.
    session.update(cx, |s, cx| {
        s.busy = true;
        s.request_stop(cx);
        assert!(!s.is_busy());
    });
}

const TOO_LARGE: &str = "Request too large (max 32MB). Accumulated images and attachments in the conversation pushed the request over the limit. Remove older images or compact the conversation.";
#[gpui_kit::test]
fn a_restart_waits_for_the_process_ending_and_ends_a_turn_now(cx: &mut TestAppContext) {
    let (temp, _data) = data_dir();
    let (session, spawn, observed) = recovery_session(HarnessKind::ClaudeCode, &temp, cx);
    let sends = Arc::new(Mutex::new(0));
    let counted = sends.clone();
    let _sub = cx.update(|cx| {
        cx.subscribe(&session, move |_, event, _| {
            if matches!(event, SessionEvent::SendQueued) {
                *counted.lock().unwrap() += 1;
            }
        })
    });
    session.update(cx, |s, cx| {
        s.send("First", &spawn, cx);
        // Restarts once the turn ends: idle, it ends at end of input.
        s.configuration_changed(cx);
        observed.lock().unwrap().still_ending = true;
        s.handle_event(result(false), cx);
        s.send("Second", &spawn, cx);
        s.send("Third", &spawn, cx);
    });
    {
        let o = observed.lock().unwrap();
        assert_eq!(o.kills, 1);
        assert_eq!(o.terminations, 0);
        // Held back while the old process still runs.
        assert_eq!(o.messages, ["First"]);
        assert_eq!(o.requests.len(), 1);
    }
    observed.lock().unwrap().still_ending = false;
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(200));
    cx.run_until_parked();
    assert_eq!(*sends.lock().unwrap(), 1);
    session.update(cx, |s, cx| {
        s.send_queued(&spawn, cx);
        // In order, once it ended.
        assert_eq!(queued(s), ["Third"]);
        assert!(s.is_busy());
        // Mid-turn, ending the process ends the turn now.
        s.stop(cx);
    });
    let o = observed.lock().unwrap();
    assert_eq!(o.messages, ["First", "Second"]);
    assert_eq!(o.requests.len(), 2);
    assert_eq!(o.terminations, 1);
}

const SIGNED_OUT: &str = "Failed to authenticate: OAuth session expired and could not be refreshed";

#[gpui_kit::test]
fn a_failed_sign_in_offers_to_sign_in_then_sends_again(cx: &mut TestAppContext) {
    use crate::store::NoticeAction::ProviderSignIn;
    let (temp, _data) = data_dir();
    let (session, spawn, observed) = recovery_session(HarnessKind::ClaudeCode, &temp, cx);
    session.update(cx, |s, cx| {
        s.record.setup.provider = providers::CLAUDE_ID.into();
        s.send("Fix the bug", &spawn, cx);
        s.handle_event(failed_with(SIGNED_OUT), cx);
        assert_eq!(
            last_notice(s),
            Some((
                SIGNED_OUT,
                Some(ProviderSignIn {
                    provider: "claude".into()
                })
            ))
        );
        // Another provider's sign-in changes nothing here.
        s.provider_signed_in(providers::CHATGPT_ID, cx);
        assert!(last_notice(s).unwrap().1.is_some());
        s.provider_signed_in(providers::CLAUDE_ID, cx);
        assert_eq!(last_notice(s), Some((SIGNED_OUT, None)));
        assert!(s.process.is_none(), "restarts with the new sign-in");
        s.send_queued(&spawn, cx);
        let users = s
            .record
            .items
            .iter()
            .filter(|i| matches!(i, ChatItem::User { .. }))
            .count();
        assert_eq!(users, 1, "sent again, not shown twice");
    });
    cx.run_until_parked();
    assert_eq!(
        observed.lock().unwrap().messages,
        ["Fix the bug", "Fix the bug"]
    );
}

#[gpui_kit::test]
fn a_gateway_sessions_sign_in_failure_has_no_button(cx: &mut TestAppContext) {
    let (temp, _data) = data_dir();
    let (session, spawn, _) = recovery_session(HarnessKind::ClaudeCode, &temp, cx);
    session.update(cx, |s, cx| {
        s.record.setup.provider = providers::COPILOT_ID.into();
        s.send("Fix the bug", &spawn, cx);
        s.handle_event(failed_with(SIGNED_OUT), cx);
        assert_eq!(last_notice(s), Some((SIGNED_OUT, None)));
    });
}

#[gpui_kit::test]
fn oversized_conversations_compact_once_then_offer_buttons(cx: &mut TestAppContext) {
    use crate::store::NoticeAction::Oversized;
    let (temp, _data) = data_dir();
    let (session, spawn, observed) = recovery_session(HarnessKind::ClaudeCode, &temp, cx);
    let sends = Arc::new(Mutex::new(0));
    let counted = sends.clone();
    let _sub = cx.update(|cx| {
        cx.subscribe(&session, move |_, event, _| {
            if matches!(event, SessionEvent::SendQueued) {
                *counted.lock().unwrap() += 1;
            }
        })
    });
    session.update(cx, |s, cx| {
        s.handle_event(offering(&["clear", "compact"]), cx);
        s.send("Compare these screenshots", &spawn, cx);
        s.send("Later", &spawn, cx);
        s.handle_event(failed_with(TOO_LARGE), cx);
        // Compacting goes first; the user's own message waits behind it.
        assert_eq!(queued(s), ["/compact", "Later"]);
        assert!(last_notice(s).unwrap().0.contains("Compacting it"));
        s.send_queued(&spawn, cx);
        s.handle_event(
            Event::System {
                subtype: "compact_boundary".into(),
                raw: serde_json::Value::Null,
            },
            cx,
        );
        s.handle_event(result(false), cx);
        assert_eq!(queued(s), ["Continue where you left off.", "Later"]);
        s.send_queued(&spawn, cx);
        // Failing again doesn't loop: it offers the buttons.
        s.handle_event(failed_with(TOO_LARGE), cx);
        assert_eq!(queued(s), ["Later"]);
        assert!(!s.can_continue_queue());
        assert_eq!(
            last_notice(s),
            Some((
                TOO_LARGE,
                Some(Oversized {
                    compact: true,
                    clear: true
                })
            ))
        );

        s.compact_and_continue(cx);
        assert_eq!(queued(s), ["/compact", "Later"]);
        s.send_queued(&spawn, cx);
        // The buttons can't act while the turn runs.
        assert!(!s.can_recover());
        s.start_new_conversation(cx);
        assert_eq!(queued(s), ["Later"]);
        // Claude Code reports a failed compaction as text, not an error.
        s.handle_event(result(false), cx);
        assert_eq!(queued(s), ["Later"]);
        assert!(!s.can_continue_queue());
        let (text, action) = last_notice(s).unwrap();
        assert!(text.starts_with("Compacting didn't"));
        assert_eq!(
            action,
            Some(Oversized {
                compact: false,
                clear: true
            })
        );
        s.start_new_conversation(cx);
        assert_eq!(queued(s), ["/clear", "Later"]);
    });
    cx.run_until_parked();
    assert_eq!(
        observed.lock().unwrap().messages,
        [
            "Compare these screenshots",
            "/compact",
            "Continue where you left off.",
            "/compact"
        ]
    );
    // Two automatic steps and two buttons.
    assert_eq!(*sends.lock().unwrap(), 4);
}

#[gpui_kit::test]
fn oversized_conversations_compaction_cannot_help_offer_a_new_one(cx: &mut TestAppContext) {
    use crate::store::NoticeAction::Oversized;
    let (temp, _data) = data_dir();
    // A harness without /compact only offers a new conversation.
    let (session, spawn, _) = recovery_session(HarnessKind::Codex, &temp, cx);
    session.update(cx, |s, cx| {
        s.handle_event(offering(&["clear"]), cx);
        s.send("Hi", &spawn, cx);
        s.handle_event(failed_with(TOO_LARGE), cx);
        assert!(s.queue.is_empty());
        assert_eq!(
            last_notice(s).unwrap().1,
            Some(Oversized {
                compact: false,
                clear: true
            })
        );
    });
    let (session, spawn, _) = recovery_session(HarnessKind::ClaudeCode, &temp, cx);
    session.update(cx, |s, cx| {
        s.handle_event(offering(&["clear", "compact"]), cx);
        // Too much text to compact.
        s.send("Hi", &spawn, cx);
        s.handle_event(failed_with("Request too large for the API's 32MB request limit: this conversation is about 33MB, and none of it is images or documents that could be removed, so removing attachments or compacting cannot make it fit."), cx);
        assert!(s.queue.is_empty());
        assert_eq!(
            last_notice(s).unwrap().1,
            Some(Oversized {
                compact: false,
                clear: true
            })
        );
        // Stopping the automatic compaction stops recovery.
        s.send("Again", &spawn, cx);
        s.handle_event(failed_with(TOO_LARGE), cx);
        s.send_queued(&spawn, cx);
        s.handle_event(
            Event::Result(ResultInfo {
                subtype: "interrupted".into(),
                is_error: false,
                result: None,
                duration_ms: 1,
                num_turns: 0,
                usage: Usage::default(),
            }),
            cx,
        );
        assert!(s.queue.is_empty());
        assert!(last_notice(s).unwrap().0.contains("Compacting it"));
        // Unrelated failures are left alone.
        s.send("Once more", &spawn, cx);
        s.handle_event(failed_with("Overloaded"), cx);
        assert_eq!(last_notice(s), Some(("Overloaded", None)));
    });
}

#[gpui_kit::test]
fn container_agents_wait_for_their_container_and_never_run_on_the_host(cx: &mut TestAppContext) {
    use crate::containers::{ContainerRuntime, ContainerSpec};
    let (temp, _data) = data_dir();
    let observed = Arc::new(Mutex::new(Observed::default()));
    let project = ProjectRecord::new("Project".into(), temp.path().into());
    let record = SessionRecord::new(&project, AgentSetup::default());
    let spec = ContainerSpec {
        agent_id: "dev".into(),
        sandbox_id: "node".into(),
        sandbox_name: "Node".into(),
        dockerfile: "FROM alpine\n".into(),
        runtime: ContainerRuntime::Container,
        harness: record.setup.harness,
        session_id: record.id.clone(),
        cwd: record.cwd.clone(),
        mounts: Default::default(),
        skills: Vec::new(),
    };
    let mut spawn = fake_spawn(record.setup.harness, &observed);
    spawn.container = Some(spec.clone());
    let session = cx.new(|cx| Session::new(record, cx));
    session.update(cx, |s, cx| {
        s.send("Hello", &spawn, cx);
        assert!(s.preparing_container());
        assert!(observed.lock().unwrap().requests.is_empty());
        // More messages wait behind the held one.
        s.send("And this", &spawn, cx);
        assert_eq!(s.queue.len(), 1);
    });
    // Without podman the image can't be built: the card says so and the
    // message stays held, never sent to a harness on the host.
    cx.run_until_parked();
    session.update(cx, |s, cx| {
        assert!(s.preparing_container());
        assert!(!s.container_preparing_now());
        assert!(observed.lock().unwrap().requests.is_empty());
        let card = s.last_container_item().expect("a container card");
        match s.record.items.get(card) {
            Some(ChatItem::ContainerPrep { status, error, .. }) => {
                assert_eq!(*status, crate::store::SetupStatus::Failed);
                assert!(error.as_deref().unwrap_or_default().contains("Podman"));
            }
            other => panic!("{other:?}"),
        }
        // Once the container runs, the held message goes to the harness in it.
        let exec = agent_core::container::ContainerExec {
            podman: "/usr/bin/podman".into(),
            container: spec.name(),
        };
        crate::containers::sessions::hub(cx)
            .update(cx, |hub, _| hub.mark_running(&spec, exec.clone()));
        s.continue_after_container(&spawn, cx);
        assert!(!s.preparing_container());
        let requests = observed.lock().unwrap().requests.clone();
        assert_eq!(requests.len(), 1);
        assert_eq!(requests[0].container.as_ref(), Some(&exec));
        s.handle_event(result(false), cx);
    });
}

#[gpui_kit::test]
fn system_kills_keep_the_conversation_to_resume(cx: &mut TestAppContext) {
    let (temp, _data) = data_dir();
    let project = ProjectRecord::new("Project".into(), temp.path().into());
    let observed = Arc::new(Mutex::new(Observed::default()));
    let claude = fake_spawn(HarnessKind::ClaudeCode, &observed);
    let mut record = SessionRecord::new(&project, AgentSetup::default());
    record.harness_session_id = Some("existing-session".into());
    let session = cx.new(|cx| Session::new(record, cx));
    session.update(cx, |s, cx| {
        // SIGKILLed while resuming, as the out-of-memory killer does.
        s.send("Hello", &claude, cx);
        s.handle_event(
            Event::Exited {
                code: None,
                signal: Some(9),
            },
            cx,
        );
        assert_eq!(
            s.record.harness_session_id.as_deref(),
            Some("existing-session")
        );
        assert!(s.record.items.iter().any(|i| matches!(
            i,
            ChatItem::Notice { text, .. } if text.contains("ran out of memory")
        )));
        // A resume that fails on its own still starts over.
        s.send("Again", &claude, cx);
        s.handle_event(
            Event::Exited {
                code: Some(1),
                signal: None,
            },
            cx,
        );
        assert!(s.record.harness_session_id.is_none());
    });
    assert!(crate::session::events::killed_by_system(
        Some(137),
        None,
        true
    ));
    assert!(!crate::session::events::killed_by_system(
        Some(137),
        None,
        false
    ));
    assert!(!crate::session::events::killed_by_system(
        None,
        Some(15),
        false
    ));
}

#[gpui_kit::test]
fn a_failed_turn_can_be_retried_before_the_waiting_messages(cx: &mut TestAppContext) {
    use crate::session::{Paused, Why};
    let (temp, _data) = data_dir();
    let (session, spawn, observed) = recovery_session(HarnessKind::ClaudeCode, &temp, cx);
    let sent = || observed.lock().unwrap().messages.clone();
    session.update(cx, |s, cx| {
        // Nothing waits: the notice offers to retry, not the card.
        s.send("Fix it", &spawn, cx);
        s.handle_event(failed_with("API Error: 529 Overloaded"), cx);
        let notice = s.record.items.len() - 2;
        assert!(s.retries_at(notice), "{:?}", s.record.items.last());
        assert_eq!(s.paused(), None);
        s.retry_turn(&spawn, cx);
        assert_eq!(sent().iter().filter(|m| *m == "Fix it").count(), 2);
        assert!(!s.retries_at(notice), "another turn runs");

        // With messages waiting, the card does.
        s.send("Then test", &spawn, cx);
        s.handle_event(failed_with("API Error: 529 Overloaded"), cx);
        let failed = |waiting| {
            Some(Paused {
                why: Why::Failed,
                retry: true,
                waiting,
            })
        };
        assert_eq!(s.paused(), failed(1));
        assert!((0..s.record.items.len()).all(|ix| !s.retries_at(ix)));
        s.retry_turn(&spawn, cx);
        assert_eq!(sent().last().unwrap(), "Fix it");
        assert_eq!(s.paused(), None);
        s.handle_event(result(false), cx);
        assert!(s.can_continue_queue(), "the queue follows a good retry");

        // Skipping the failed one sends the queue.
        s.send_queued(&spawn, cx);
        s.send("And commit", &spawn, cx);
        s.handle_event(failed_with("API Error: 529 Overloaded"), cx);
        s.resume_queue(&spawn, cx);
        assert_eq!(sent().last().unwrap(), "And commit");
        s.stop(cx);
    });
}

#[gpui_kit::test]
fn a_stopped_or_restarted_queue_waits_for_the_user(cx: &mut TestAppContext) {
    use crate::session::{Paused, Why};
    let (temp, _data) = data_dir();
    let (session, spawn, observed) = recovery_session(HarnessKind::ClaudeCode, &temp, cx);
    session.update(cx, |s, cx| {
        let waits = |why, waiting| {
            Some(Paused {
                why,
                retry: false,
                waiting,
            })
        };
        s.send("Start", &spawn, cx);
        s.send("Next", &spawn, cx);
        let mut stopped = result(false);
        if let Event::Result(info) = &mut stopped {
            info.subtype = "interrupted".into();
        }
        s.handle_event(stopped, cx);
        assert_eq!(s.paused(), waits(Why::Stopped, 1));
        s.resume_queue(&spawn, cx);
        s.handle_event(result(false), cx);
        assert_eq!(s.paused(), None);

        // From before a restart: another turn doesn't let them out.
        s.restore_queue(vec!["Old".into(), "Older".into()]);
        assert_eq!(s.paused(), waits(Why::Restarted, 2));
        s.send("Something else", &spawn, cx);
        s.handle_event(result(false), cx);
        assert_eq!(s.paused(), waits(Why::Restarted, 2));
        assert_eq!(
            observed.lock().unwrap().messages.last().unwrap(),
            "Something else"
        );
        s.resume_queue(&spawn, cx);
        assert_eq!(observed.lock().unwrap().messages.last().unwrap(), "Old");
        s.stop(cx);
    });
}

#[gpui_kit::test]
fn a_failure_with_a_way_out_of_its_own_offers_no_retry(cx: &mut TestAppContext) {
    let (temp, _data) = data_dir();
    let (session, spawn, _) = recovery_session(HarnessKind::ClaudeCode, &temp, cx);
    session.update(cx, |s, cx| {
        s.handle_event(offering(&["clear"]), cx);
        s.send("Fix it", &spawn, cx);
        s.send("Next", &spawn, cx);
        s.handle_event(failed_with(TOO_LARGE), cx);
        assert!(last_notice(s).unwrap().1.is_some());
        let paused = s.paused().unwrap();
        assert!(!paused.retry);
        s.stop(cx);
    });
}
