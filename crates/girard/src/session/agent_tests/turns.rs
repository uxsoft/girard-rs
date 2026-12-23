//! Turns: sending, streaming, steering, the working row and what a turn reports.

use super::*;

#[gpui_kit::test]
fn effort_changes_wait_for_turn_and_survive_queue_resume_and_stages(cx: &mut TestAppContext) {
    use agent_core::EffortCapabilities;
    let (temp, _data) = data_dir();
    for kind in HarnessKind::ALL {
        let observed = Arc::new(Mutex::new(Observed::default()));
        let project = ProjectRecord::new("Project".into(), temp.path().into());
        let mut record = SessionRecord::new(
            &project,
            AgentSetup {
                harness: kind,
                effort: Some("low".into()),
                ..Default::default()
            },
        );
        record.ticket = Some(crate::session::TicketPhase::Planning);
        record.harness_session_id = Some("existing-session".into());
        let spawn = SpawnContext {
            effort: Some(EffortCapabilities::new(&["low", "high"], Some("low"))),
            ..fake_spawn(kind, &observed)
        };
        let session = cx.new(|cx| Session::new(record, cx));
        session.update(cx, |s, cx| {
            s.send("Plan", &spawn, cx);
            s.set_effort(Some("high".into()), cx);
            assert_eq!(observed.lock().unwrap().kills, 0);
            assert!(s.restart_after_turn);
            s.send("Follow up", &spawn, cx);
            s.handle_event(result(false), cx);
            s.send_queued(&spawn, cx);
            let requests = &observed.lock().unwrap().requests.clone();
            assert_eq!(requests.len(), 2);
            assert_eq!(requests[0].effort.as_deref(), Some("low"));
            assert_eq!(requests[1].effort.as_deref(), Some("high"));
            assert_eq!(requests[1].resume.as_deref(), Some("existing-session"));
            s.handle_event(result(false), cx);
            // As the Kanban transition does before approving the plan.
            s.record.ticket = Some(crate::session::TicketPhase::Implementing);
            s.implement_ticket("auto".into(), crate::kanban::IMPLEMENT_PREFIX, &spawn, cx);
            assert_eq!(s.record.setup.effort.as_deref(), Some("high"));
            s.handle_event(result(false), cx);
            s.set_effort(None, cx);
            s.send("Default", &spawn, cx);
            let requests = &observed.lock().unwrap().requests.clone();
            assert!(requests.last().unwrap().effort.is_none());
            assert_eq!(
                requests.last().unwrap().default_effort.as_deref(),
                Some("low")
            );
            s.handle_event(result(false), cx);
            // A provider refresh/model switch can change Default while the process is alive.
            let mut new_default = spawn.clone();
            new_default.effort.as_mut().unwrap().default = Some("high".into());
            s.send("Changed model default", &new_default, cx);
            assert_eq!(
                observed
                    .lock()
                    .unwrap()
                    .requests
                    .last()
                    .unwrap()
                    .default_effort
                    .as_deref(),
                Some("high")
            );
            assert!(s.record.setup.effort.is_none());
            s.handle_event(result(false), cx);
            s.set_effort(Some("high".into()), cx);
            let mut unavailable = spawn.clone();
            unavailable.effort = None;
            assert!(s.ensure_started(&unavailable, cx).is_err());
            assert_eq!(s.record.setup.effort.as_deref(), Some("high"));
            s.revalidate_effort(spawn.effort.as_ref(), cx);
            assert_eq!(s.record.setup.effort.as_deref(), Some("high"));
            s.revalidate_effort(Some(&EffortCapabilities::new(&["low"], Some("low"))), cx);
            assert!(s.record.setup.effort.is_none());
            s.stop(cx);
        });
    }
}

#[gpui_kit::test]
fn deletion_requires_idle_and_detached_sessions_cannot_recreate_records(cx: &mut TestAppContext) {
    let (temp, _data) = data_dir();
    let project = ProjectRecord::new("Project".into(), temp.path().into());
    let record = SessionRecord::new(&project, AgentSetup::default());
    let session = cx.new(|cx| Session::new(record, cx));
    session.update(cx, |s, cx| {
        assert!(s.deletion_idle());
        s.busy = true;
        assert!(!s.deletion_idle());
        s.busy = false;
        s.workflow_running = true;
        assert!(!s.deletion_idle());
        s.workflow_running = false;
        s.queue.push("next".into());
        assert!(!s.deletion_idle());
        s.queue.clear();
        s.record.items.push(ChatItem::Question {
            request_id: "pending".into(),
            input: serde_json::json!({}),
            answers: vec![],
            decision: crate::store::Decision::Pending,
        });
        assert!(!s.deletion_idle());
        s.record.items.clear();
        s.last_error = Some("Agent failed".into());
        assert!(s.deletion_idle());
        s.save();
        assert_eq!(crate::store::load_sessions().len(), 1);
        s.detach_for_deletion(cx);
        crate::store::delete_session(s.id()).unwrap();
        s.save();
        s.info("late notification".into(), cx);
        assert!(crate::store::load_sessions().is_empty());
        assert!(s.read_only());
    });
}

#[gpui_kit::test]
fn streamed_messages_replace_deltas_and_keep_nested_tools(cx: &mut TestAppContext) {
    let (temp, _data) = data_dir();
    let project = ProjectRecord::new("Test".into(), temp.path().into());
    let session =
        cx.new(|cx| Session::new(SessionRecord::new(&project, AgentSetup::default()), cx));
    session.update(cx, |s, cx| {
        for event in [
            Event::MessageStart { parent_tool_use_id: None },
            Event::ThinkingDelta { parent_tool_use_id: None, text: "think".into() },
            Event::TextDelta { parent_tool_use_id: None, text: "hel".into() },
            Event::TextDelta { parent_tool_use_id: None, text: "lo".into() },
            Event::TextDelta { parent_tool_use_id: Some("parent".into()), text: "hidden".into() },
        ] { s.handle_event(event, cx); }
        assert_eq!(s.record.items.len(), 2);
        assert!(matches!(&s.record.items[1], ChatItem::Assistant { text, .. } if text == "hello"));
        s.handle_event(Event::Assistant {
            message_id: None, parent_tool_use_id: None,
            content: vec![agent_core::ContentBlock::Thinking("finished thought".into()), agent_core::ContentBlock::Text("final answer".into())],
        }, cx);
        assert_eq!(s.record.items.len(), 2);
        assert!(matches!(&s.record.items[0], ChatItem::Thinking { text } if text == "finished thought"));
        assert!(matches!(&s.record.items[1], ChatItem::Assistant { text, .. } if text == "final answer"));
        s.handle_event(Event::Assistant {
            message_id: None, parent_tool_use_id: Some("parent".into()),
            content: vec![agent_core::ContentBlock::Text("hidden".into()), agent_core::ContentBlock::ToolUse { id: "tool".into(), name: "Read".into(), input: serde_json::json!({"file_path":"file"}) }],
        }, cx);
        s.handle_event(Event::ToolResults { parent_tool_use_id: Some("parent".into()), results: vec![agent_core::ToolResult { tool_use_id: "tool".into(), content: "contents".into(), images: vec![], is_error: false , patch: None}] }, cx);
        assert_eq!(s.record.items.len(), 3);
        assert!(matches!(&s.record.items[2], ChatItem::Tool { nested: true, result: Some(text), .. } if text == "contents"));
    });
}

#[gpui_kit::test]
fn subagents_are_followed_live_and_background_ones_stop(cx: &mut TestAppContext) {
    use crate::subagents::{Step, SubagentStatus};
    use agent_core::{ContentBlock, ToolResult};
    use serde_json::json;
    let (temp, _data) = data_dir();
    let project = ProjectRecord::new("Test".into(), temp.path().into());
    let observed = Arc::new(Mutex::new(Observed::default()));
    let spawn = fake_spawn(HarnessKind::ClaudeCode, &observed);
    let session =
        cx.new(|cx| Session::new(SessionRecord::new(&project, AgentSetup::default()), cx));
    let launch = |id: &str, input: serde_json::Value| Event::Assistant {
        message_id: None,
        parent_tool_use_id: None,
        content: vec![ContentBlock::ToolUse {
            id: id.into(),
            name: "Agent".into(),
            input,
        }],
    };
    let results = |parent: Option<&str>, id: &str, content: &str| Event::ToolResults {
        parent_tool_use_id: parent.map(str::to_string),
        results: vec![ToolResult {
            tool_use_id: id.into(),
            content: content.into(),
            images: vec![],
            is_error: false,
            patch: None,
        }],
    };
    let opened = Arc::new(Mutex::new(Vec::new()));
    let seen = opened.clone();
    let _sub = cx.update(|cx| {
        cx.subscribe(&session, move |_, event, _| {
            if let SessionEvent::OpenSubagent { launch_id } = event {
                seen.lock().unwrap().push(launch_id.clone());
            }
        })
    });
    session.update(cx, |s, cx| {
        s.send("Work", &spawn, cx);
        s.handle_event(
            launch(
                "explore",
                json!({"subagent_type": "Explore", "description": "Find checks", "prompt": "Find them"}),
            ),
            cx,
        );
        s.handle_event(
            launch(
                "tests",
                json!({"description": "Write tests", "prompt": "Write them", "run_in_background": true}),
            ),
            cx,
        );
        s.handle_event(
            Event::ThinkingDelta {
                parent_tool_use_id: Some("explore".into()),
                text: "Looking".into(),
            },
            cx,
        );
        s.handle_event(
            Event::Assistant {
                message_id: None,
                parent_tool_use_id: Some("explore".into()),
                content: vec![
                    ContentBlock::Thinking("Looking in auth".into()),
                    ContentBlock::ToolUse {
                        id: "grep".into(),
                        name: "Grep".into(),
                        input: json!({"pattern": "session_token"}),
                    },
                ],
            },
            cx,
        );
        s.handle_event(results(Some("explore"), "grep", "middleware.rs:12"), cx);
        s.handle_event(
            Event::OutputTokens {
                parent_tool_use_id: Some("explore".into()),
                tokens: 42,
            },
            cx,
        );
        assert_eq!(s.subagents.running(), 2);
        // The transcript still nests the subagent's tool call.
        assert!(s.record.items.iter().any(
            |i| matches!(i, ChatItem::Tool { name, nested: true, .. } if name == "Grep")
        ));
        s.handle_event(results(None, "explore", "It's in middleware.rs"), cx);
        s.handle_event(
            results(None, "tests", "Async agent launched successfully.\nagentId: a7f3"),
            cx,
        );
        s.handle_event(
            Event::BackgroundTasks(vec![agent_core::BackgroundTask {
                id: "a7f3".into(),
                kind: "local_agent".into(),
                description: "Write tests".into(),
            }]),
            cx,
        );
        let explore = s.subagents.get("explore").unwrap();
        assert_eq!(explore.status, SubagentStatus::Done);
        assert_eq!(explore.tokens, 42);
        assert_eq!(
            explore.steps[0],
            Step::Thinking("Looking in auth".into()),
            "the streamed thinking gives way to the message"
        );
        assert_eq!(explore.tool_count(), 1);
        s.handle_event(result(false), cx);
        // The turn ended; the background subagent runs on, and stops.
        assert!(s.subagents.get("tests").unwrap().can_stop());
        s.stop_subagent("explore", cx);
        s.stop_subagent("tests", cx);
        assert_eq!(s.subagents.get("tests").unwrap().status, SubagentStatus::Stopped);
        s.open_subagent(Some("tests".into()), cx);
    });
    cx.run_until_parked();
    assert_eq!(observed.lock().unwrap().stopped_tasks, ["a7f3"]);
    assert_eq!(*opened.lock().unwrap(), [Some("tests".to_string())]);
    // Clearing the conversation forgets them.
    session.update(cx, |s, cx| {
        s.handle_event(Event::ConversationReset, cx);
    });
    session.read_with(cx, |s, _| assert!(s.subagents.list().is_empty()));
}

#[gpui_kit::test]
fn background_tasks_keep_the_session_working(cx: &mut TestAppContext) {
    use crate::session::Status;
    let (temp, _data) = data_dir();
    let project = ProjectRecord::new("Test".into(), temp.path().into());
    let observed = Arc::new(Mutex::new(Observed::default()));
    let spawn = fake_spawn(HarnessKind::ClaudeCode, &observed);
    let session =
        cx.new(|cx| Session::new(SessionRecord::new(&project, AgentSetup::default()), cx));
    let finished = Arc::new(Mutex::new(0));
    let count = finished.clone();
    let _sub = cx.update(|cx| {
        cx.subscribe(&session, move |_, event, _| {
            if matches!(event, SessionEvent::TurnFinished) {
                *count.lock().unwrap() += 1;
            }
        })
    });
    let task = |id: &str| agent_core::BackgroundTask {
        id: id.into(),
        kind: "local_bash".into(),
        description: "Run the tests".into(),
    };
    let settle = crate::session::events::BACKGROUND_SETTLE + std::time::Duration::from_millis(100);

    let notification = |id: &str, status: &str| Event::System {
        subtype: "task_notification".into(),
        raw: serde_json::json!({
            "task_id": id,
            "status": status,
            "summary": format!("Background command \"Run the tests\" {status} (exit code 0)"),
        }),
    };
    let finished_now = || *finished.lock().unwrap();

    session.update(cx, |s, cx| {
        s.send("Work", &spawn, cx);
        s.handle_event(Event::BackgroundTasks(vec![task("t1")]), cx);
        s.handle_event(result(false), cx);
        // The turn ended, but the test run goes on.
        assert!(!s.is_busy());
        assert!(s.is_working());
        assert_eq!(s.status(), Status::Working);
        // Messages still go out at once.
        s.send("More", &spawn, cx);
        assert!(s.queue.is_empty());
        assert!(s.is_busy());
        s.handle_event(result(false), cx);
        assert_eq!(s.status(), Status::Working);
        // Stop between turns stops the background tasks.
        s.request_stop(cx);

        // The task finishes and Claude Code acts on it in a turn of its own.
        s.handle_event(notification("t1", "completed"), cx);
        assert!(matches!(
            s.record.items.last(),
            Some(ChatItem::Notice { text, .. }) if text.contains("completed (exit code 0)")
        ));
        s.handle_event(Event::BackgroundTasks(Vec::new()), cx);
        assert_eq!(s.status(), Status::Working, "its turn is about to begin");
        s.handle_event(Event::TurnStarted, cx);
        assert!(s.is_busy());
        // Its turn takes messages like any other.
        s.send("Queued", &spawn, cx);
        assert_eq!(s.queue.len(), 1);
        s.handle_event(Event::TurnStarted, cx);
        assert!(s.is_busy());
        s.handle_event(result(false), cx);
        assert_eq!(s.status(), Status::Idle);
        s.queue.clear();
    });
    cx.executor().advance_clock(settle);
    cx.run_until_parked();
    assert_eq!(finished_now(), 1, "once, when all the work is done");
    {
        let observed = observed.lock().unwrap();
        assert_eq!(observed.stopped_tasks, ["t1"]);
        assert_eq!(observed.messages.len(), 2);
    }

    // The list may drop a task before its notification, and may still
    // hold it at the end of the turn on it: one notice, one finish.
    session.update(cx, |s, cx| {
        s.send("Again", &spawn, cx);
        s.handle_event(Event::BackgroundTasks(vec![task("t2")]), cx);
        s.handle_event(result(false), cx);
        s.handle_event(Event::TurnStarted, cx);
        s.handle_event(Event::BackgroundTasks(Vec::new()), cx);
        s.handle_event(notification("t2", "completed"), cx);
        assert!(matches!(
            s.record.items.last(),
            Some(ChatItem::Notice { text, .. }) if text.contains("completed (exit code 0)")
        ));
        s.handle_event(Event::BackgroundTasks(vec![task("t3")]), cx);
        s.handle_event(result(false), cx);
        s.handle_event(Event::BackgroundTasks(Vec::new()), cx);
        assert_eq!(s.status(), Status::Working, "a turn may still follow");
    });
    assert_eq!(finished_now(), 1);
    cx.executor().advance_clock(settle);
    cx.run_until_parked();
    assert_eq!(
        finished_now(),
        2,
        "a stopped task gets no turn: its end finishes the work"
    );
    session.update(cx, |s, _| assert_eq!(s.status(), Status::Idle));

    // Stop as the last task ends stops the turn Claude Code begins on it.
    session.update(cx, |s, cx| {
        s.send("Once more", &spawn, cx);
        s.handle_event(Event::BackgroundTasks(vec![task("t4")]), cx);
        s.handle_event(result(false), cx);
        s.handle_event(Event::BackgroundTasks(Vec::new()), cx);
        s.request_stop(cx);
        assert_eq!(observed.lock().unwrap().interrupts, 0);
        s.handle_event(Event::TurnStarted, cx);
        assert_eq!(observed.lock().unwrap().interrupts, 1);
        s.handle_event(result(false), cx);
    });
    assert_eq!(finished_now(), 3);

    // A failed turn shows as one, background work or not.
    session.update(cx, |s, cx| {
        s.send("Fail", &spawn, cx);
        s.handle_event(Event::BackgroundTasks(vec![task("t5")]), cx);
        s.handle_event(result(true), cx);
        assert!(s.is_working());
        assert_eq!(s.status(), Status::Error);
    });

    // An ended process takes its background tasks with it, and finishes
    // the turn that waited for them.
    session.update(cx, |s, cx| {
        s.handle_event(
            Event::Exited {
                code: Some(0),
                signal: None,
            },
            cx,
        );
        assert!(!s.is_working());
    });
    assert_eq!(finished_now(), 4);
}

#[gpui_kit::test]
fn context_usage_follows_harness_reports(cx: &mut TestAppContext) {
    let (temp, _data) = data_dir();
    let project = ProjectRecord::new("Test".into(), temp.path().into());
    let session =
        cx.new(|cx| Session::new(SessionRecord::new(&project, AgentSetup::default()), cx));
    session.update(cx, |s, cx| {
        // Claude Code with no process to ask.
        s.request_context(cx);
        assert_eq!(s.context, ContextState::Unavailable);
        let usage = agent_core::ContextUsage {
            used: 1_000,
            limit: Some(200_000),
            ..Default::default()
        };
        s.handle_event(Event::ContextUsage(usage.clone()), cx);
        assert_eq!(s.context, ContextState::Ready(usage));
        assert!(s.record.items.is_empty());
        s.handle_event(
            Event::ContextUsageFailed {
                error: "nope".into(),
            },
            cx,
        );
        assert_eq!(s.context, ContextState::Failed("nope".into()));
        s.context = ContextState::Loading;
        s.handle_event(
            Event::Exited {
                code: Some(0),
                signal: None,
            },
            cx,
        );
        assert_eq!(s.context, ContextState::Unavailable);
        s.handle_event(Event::ContextUsage(Default::default()), cx);
        s.handle_event(Event::ConversationReset, cx);
        assert_eq!(s.context, ContextState::Unavailable);
    });
}

#[gpui_kit::test]
fn peer_messages_start_turns_steer_or_interrupt_and_respect_locks(cx: &mut TestAppContext) {
    use crate::{
        session::{Delivery, QueuedMessage},
        store::ChatPresentation,
    };
    let (temp, _data) = data_dir();
    let observed = Arc::new(Mutex::new(Observed::default()));
    let project = ProjectRecord::new("Project".into(), temp.path().into());
    let mut record = SessionRecord::new(&project, setup_for(HarnessKind::Codex));
    record.ticket = Some(crate::session::TicketPhase::Implementing);
    let spawn = fake_spawn(HarnessKind::Codex, &observed);
    let message = |text: &str| QueuedMessage {
        text: format!("[Girard message from session \"A\" (id a)]\n{text}"),
        presentation: Some(ChatPresentation::SessionMessage { from: "A".into() }),
        attachments: Vec::new(),
    };
    let session = cx.new(|cx| Session::new(record, cx));
    session.update(cx, |s, cx| {
        // Idle: the message starts a turn.
        assert_eq!(
            s.deliver(message("one"), Some(&spawn), cx),
            Ok(Delivery::StartedTurn)
        );
        assert!(s.is_busy());
        assert!(
            observed
                .lock()
                .unwrap()
                .messages
                .last()
                .unwrap()
                .ends_with("\none")
        );
        assert!(matches!(
            s.record.items.last(),
            Some(ChatItem::User {
                presentation: Some(ChatPresentation::SessionMessage { .. }),
                ..
            })
        ));

        // Busy and the harness can't steer: interrupt and send it first.
        s.queue.push("user draft".into());
        assert_eq!(
            s.deliver(message("two"), Some(&spawn), cx),
            Ok(Delivery::Queued)
        );
        assert!(s.queue[0].text.ends_with("\ntwo"));
        s.handle_event(result(false), cx);
        s.send_queued(&spawn, cx);
        assert!(
            observed
                .lock()
                .unwrap()
                .messages
                .last()
                .unwrap()
                .ends_with("\ntwo")
        );

        // Busy and the harness steers: injected into the running turn.
        observed.lock().unwrap().accepts_steering = true;
        assert_eq!(
            s.deliver(message("three"), None, cx),
            Ok(Delivery::DeliveredNow)
        );
        assert!(
            observed
                .lock()
                .unwrap()
                .messages
                .last()
                .unwrap()
                .ends_with("\nthree")
        );
        assert_eq!(s.queue.len(), 1);
        s.handle_event(result(false), cx);

        // Idle without a way to start a turn.
        s.queue.clear();
        assert!(s.deliver(message("four"), None, cx).is_err());

        s.record.workflow_blocked = true;
        assert!(s.deliver(message("five"), Some(&spawn), cx).is_err());
    });
}

#[gpui_kit::test]
fn attachments_reach_the_harness_and_the_transcript(cx: &mut TestAppContext) {
    use crate::{
        session::QueuedMessage,
        store::{SavedAttachment, SavedImage},
    };
    let (temp, _data) = data_dir();
    let observed = Arc::new(Mutex::new(Observed::default()));
    let project = ProjectRecord::new("Project".into(), temp.path().into());
    let spawn = fake_spawn(HarnessKind::ClaudeCode, &observed);
    let attachments = vec![
        SavedAttachment::Image(SavedImage {
            path: "/data/images/1.png".into(),
            width: 2,
            height: 2,
        }),
        SavedAttachment::File {
            path: "/repo/notes.pdf".into(),
        },
    ];
    let message = |text: &str| QueuedMessage {
        text: text.into(),
        presentation: None,
        attachments: attachments.clone(),
    };
    let record = SessionRecord::new(&project, AgentSetup::default());
    let session = cx.new(|cx| Session::new(record, cx));
    session.update(cx, |s, cx| {
        s.send(message(""), &spawn, cx);
        let sent = observed
            .lock()
            .unwrap()
            .attachments
            .last()
            .cloned()
            .unwrap();
        assert_eq!(
            sent,
            attachments.iter().map(|a| a.to_agent()).collect::<Vec<_>>()
        );
        assert!(matches!(
            s.record.items.last(),
            Some(ChatItem::User { attachments: a, .. }) if *a == attachments
        ));
        assert_eq!(s.record.title, "1.png");

        // Queued while busy, then taken back for editing.
        s.send(message("more"), &spawn, cx);
        assert_eq!(s.queue.len(), 1);
        let queued = s.unqueue(0, cx).unwrap();
        assert_eq!(queued.attachments, attachments);
        assert_eq!(queued.text, "more");
    });
}

#[gpui_kit::test]
fn working_row_tracks_activity_tokens_and_turn_end(cx: &mut TestAppContext) {
    use crate::session::Activity;
    use agent_core::{ContentBlock, PermissionRequest};
    use serde_json::json;
    let (temp, _data) = data_dir();
    let project = ProjectRecord::new("Test".into(), temp.path().into());
    let observed = Arc::new(Mutex::new(Observed::default()));
    let spawn = fake_spawn(HarnessKind::ClaudeCode, &observed);
    let record = SessionRecord::new(&project, AgentSetup::default());
    let session = cx.new(|cx| Session::new(record, cx));
    session.update(cx, |s, cx| {
        let rows = |s: &Session, cx: &gpui_kit::App| s.scroller.read(cx).item_count();
        let tokens = |s: &Session| s.turn_indicator().unwrap().tokens;
        let activity = |s: &Session| s.turn_indicator().unwrap().activity;
        assert!(s.turn_indicator().is_none());

        s.send("Go", &spawn, cx);
        assert_eq!((activity(s), tokens(s)), (Activity::Working, 0));
        assert_eq!(rows(s, cx), s.record.items.len() + 1);

        // Streamed characters estimate tokens until the provider counts them.
        s.handle_event(
            Event::ThinkingDelta {
                parent_tool_use_id: None,
                text: "x".repeat(40),
            },
            cx,
        );
        assert_eq!(activity(s), Activity::Thinking);
        s.handle_event(
            Event::TextDelta {
                parent_tool_use_id: None,
                text: "y".repeat(360),
            },
            cx,
        );
        assert_eq!((activity(s), tokens(s)), (Activity::Writing, 100));
        assert_eq!(rows(s, cx), s.record.items.len() + 1);
        s.handle_event(
            Event::OutputTokens {
                parent_tool_use_id: None,
                tokens: 300,
            },
            cx,
        );
        assert_eq!(tokens(s), 300);
        // A subagent's output isn't this row's.
        s.handle_event(
            Event::OutputTokens {
                parent_tool_use_id: Some("task".into()),
                tokens: 50,
            },
            cx,
        );
        assert_eq!(tokens(s), 300);

        // {"q":"…"} with 32 characters inside is 40 characters long.
        s.handle_event(
            Event::Assistant {
                message_id: None,
                parent_tool_use_id: None,
                content: vec![ContentBlock::ToolUse {
                    id: "t1".into(),
                    name: "mcp__figma__use_figma".into(),
                    input: json!({"q": "a".repeat(32)}),
                }],
            },
            cx,
        );
        assert_eq!(
            (activity(s), tokens(s)),
            (Activity::Running("use_figma".into()), 310)
        );
        s.handle_event(
            Event::PermissionRequest(PermissionRequest::new(
                "p1",
                "Bash",
                json!({"command": "ls"}),
            )),
            cx,
        );
        assert_eq!(activity(s), Activity::WaitingForYou);

        s.handle_event(result(false), cx);
        assert!(s.turn_indicator().is_none());
        assert_eq!(rows(s, cx), s.record.items.len());

        // The next turn starts from zero; stopping removes the row too.
        s.send("Again", &spawn, cx);
        assert_eq!(tokens(s), 0);
        assert_eq!(rows(s, cx), s.record.items.len() + 1);
        s.stop(cx);
        assert!(s.turn_indicator().is_none());
        assert_eq!(rows(s, cx), s.record.items.len());
    });
}

/// The task list in the summary follows `TodoWrite`, then `TaskCreate` once
/// its result names the id, then `TaskUpdate`.
#[gpui_kit::test]
fn summary_follows_the_task_list(cx: &mut TestAppContext) {
    use crate::todos::TodoStatus;
    use agent_core::ContentBlock;
    use serde_json::json;

    let (temp, _data) = data_dir();
    let project = ProjectRecord::new("Project".into(), temp.path().into());
    let record = SessionRecord::new(&project, AgentSetup::default());
    let session = cx.new(|cx| Session::new(record, cx));
    let tool = |id: &str, name: &str, input: serde_json::Value| Event::Assistant {
        message_id: None,
        parent_tool_use_id: None,
        content: vec![ContentBlock::ToolUse {
            id: id.into(),
            name: name.into(),
            input,
        }],
    };
    let done = |id: &str, content: &str| Event::ToolResults {
        parent_tool_use_id: None,
        results: vec![agent_core::ToolResult {
            tool_use_id: id.into(),
            content: content.into(),
            images: Vec::new(),
            is_error: false,
            patch: None,
        }],
    };
    session.update(cx, |s, cx| {
        assert_eq!(s.todos, None);
        s.handle_event(
            tool(
                "a",
                "TodoWrite",
                json!({"todos": [{"content": "Plan", "status": "in_progress", "activeForm": "Planning"}]}),
            ),
            cx,
        );
        let before = s.summary();
        assert_eq!(s.todos.as_ref().unwrap()[0].status, TodoStatus::InProgress);

        s.handle_event(tool("b", "TaskCreate", json!({"subject": "Build"})), cx);
        s.handle_event(done("b", "Task #7 created successfully: Build"), cx);
        s.handle_event(
            tool("c", "TaskUpdate", json!({"taskId": "7", "status": "completed"})),
            cx,
        );
        let todos = s.todos.clone().unwrap();
        assert_eq!(todos.len(), 2);
        assert_eq!(todos[1].content, "Build");
        assert_eq!(todos[1].status, TodoStatus::Completed);
        assert_ne!(s.summary(), before);
    });
}

#[gpui_kit::test]
fn started_sessions_switch_harness_after_the_turn_into_a_new_conversation(cx: &mut TestAppContext) {
    let (temp, _data) = data_dir();
    let project = ProjectRecord::new("Project".into(), temp.path().into());
    let (old, new) = (
        Arc::new(Mutex::new(Observed::default())),
        Arc::new(Mutex::new(Observed::default())),
    );
    let claude = fake_spawn(HarnessKind::ClaudeCode, &old);
    let codex = fake_spawn(HarnessKind::Codex, &new);
    let record = SessionRecord::new(&project, setup_for(HarnessKind::ClaudeCode));
    let session = cx.new(|cx| Session::new(record, cx));
    session.update(cx, |s, cx| {
        s.send("Hello", &claude, cx);
        s.handle_event(init("claude-conversation"), cx);
        assert!(!s.record.handoff_pending);

        // Mid-turn, the switch shows at once but leaves the old process alone.
        s.set_harness(HarnessKind::Codex, "test".into(), cx);
        let provider = s.record.setup.provider.clone();
        s.set_model(provider, "codex-model".into(), cx);
        assert_eq!(s.record.setup.harness, HarnessKind::Codex);
        assert!(s.record.harness_session_id.is_none());
        assert!(s.record.handoff_pending);
        assert_eq!(old.lock().unwrap().kills, 0);
        assert!(s.record.items.iter().any(|i| matches!(
            i,
            ChatItem::Notice { text, .. }
                if text.starts_with("Switched to Codex. It starts a new conversation after this turn")
        )));
        // The old CLI's conversation can't be resumed by the new one.
        s.handle_event(init("claude-conversation"), cx);
        assert!(s.record.harness_session_id.is_none());
        assert!(s.record.handoff_pending);

        s.handle_event(result(false), cx);
        assert_eq!(old.lock().unwrap().kills, 1);
        assert!(s.record.items.iter().any(|i| matches!(
            i,
            ChatItem::Result {
                harness: Some(HarnessKind::ClaudeCode),
                ..
            }
        )));

        s.send("Next", &codex, cx);
        let request = new.lock().unwrap().requests.last().cloned().unwrap();
        assert!(request.resume.is_none());
        assert_eq!(request.model.as_deref(), Some("codex-model"));
        s.handle_event(init("codex-conversation"), cx);
        assert_eq!(
            s.record.harness_session_id.as_deref(),
            Some("codex-conversation")
        );
        assert!(!s.record.handoff_pending);
        s.handle_event(result(false), cx);

        // Idle, the switch ends the process right away.
        s.set_harness(HarnessKind::ClaudeCode, "test".into(), cx);
        assert_eq!(new.lock().unwrap().kills, 1);
        assert!(s.record.harness_session_id.is_none());
        assert!(s.record.handoff_pending);
    });
}

#[gpui_kit::test]
fn turns_record_their_time_split_and_skip_subagent_launchers(cx: &mut TestAppContext) {
    use agent_core::ContentBlock;
    let (temp, _data) = data_dir();
    let project = ProjectRecord::new("Test".into(), temp.path().into());
    let observed = Arc::new(Mutex::new(Observed::default()));
    let spawn = fake_spawn(HarnessKind::ClaudeCode, &observed);
    let session =
        cx.new(|cx| Session::new(SessionRecord::new(&project, AgentSetup::default()), cx));
    session.update(cx, |s, cx| {
        let tool = |id: &str, name: &str| ContentBlock::ToolUse {
            id: id.into(),
            name: name.into(),
            input: serde_json::json!({}),
        };
        let done = |id: &str| Event::ToolResults {
            parent_tool_use_id: None,
            results: vec![agent_core::ToolResult {
                tool_use_id: id.into(),
                content: "ok".into(),
                images: vec![],
                is_error: false,
                patch: None,
            }],
        };
        s.send("Go", &spawn, cx);
        s.handle_event(
            Event::Assistant {
                message_id: None,
                parent_tool_use_id: None,
                content: vec![tool("task", "Task")],
            },
            cx,
        );
        // The subagent's model time is the model's, not a tool's.
        assert!(s.open_tools.is_empty());
        s.handle_event(
            Event::Assistant {
                message_id: None,
                parent_tool_use_id: Some("task".into()),
                content: vec![tool("bash", "Bash")],
            },
            cx,
        );
        assert_eq!(
            s.open_tools,
            std::collections::HashSet::from(["bash".to_string()])
        );
        s.handle_event(done("bash"), cx);
        s.handle_event(done("task"), cx);
        assert!(s.open_tools.is_empty());
        s.handle_event(result(false), cx);
        assert!(matches!(
            s.record.items.last(),
            Some(ChatItem::Result {
                timing: Some(_),
                ..
            })
        ));
    });
}

#[gpui_kit::test]
fn batched_events_end_as_events_handled_one_by_one(cx: &mut TestAppContext) {
    use agent_core::{ContentBlock, PermissionRequest, ToolResult};
    let (temp, _data) = data_dir();
    let project = ProjectRecord::new("Test".into(), temp.path().into());
    let script = || {
        let mut events = vec![Event::MessageStart {
            parent_tool_use_id: None,
        }];
        for ix in 0..6 {
            events.push(Event::ThinkingDelta {
                parent_tool_use_id: None,
                text: format!("think {ix} "),
            });
            events.push(Event::TextDelta {
                parent_tool_use_id: None,
                text: format!("word {ix} "),
            });
            events.push(Event::TextDelta {
                parent_tool_use_id: Some("task".into()),
                text: "nested".into(),
            });
            events.push(Event::Stderr(format!("log {ix}")));
        }
        events.extend([
            Event::OutputTokens {
                parent_tool_use_id: None,
                tokens: 40,
            },
            Event::Assistant {
                message_id: Some("m1".into()),
                parent_tool_use_id: None,
                content: vec![
                    ContentBlock::Text("Here is the list.".into()),
                    ContentBlock::ToolUse {
                        id: "todo".into(),
                        name: "TodoWrite".into(),
                        input: serde_json::json!({"todos": [
                            {"content": "Build", "status": "in_progress", "activeForm": "Building"}
                        ]}),
                    },
                ],
            },
            Event::ToolResults {
                parent_tool_use_id: None,
                results: vec![ToolResult {
                    tool_use_id: "todo".into(),
                    content: "ok".into(),
                    images: Vec::new(),
                    is_error: false,
                    patch: None,
                }],
            },
            Event::MessageStart {
                parent_tool_use_id: None,
            },
            Event::TextDelta {
                parent_tool_use_id: None,
                text: "May I run it?".into(),
            },
            Event::PermissionRequest(PermissionRequest::new(
                "p1",
                "Bash",
                serde_json::json!({"command": "cargo test"}),
            )),
            Event::System {
                subtype: "hook".into(),
                raw: serde_json::Value::Null,
            },
        ]);
        events
    };
    let run = |cx: &mut TestAppContext, batch: usize| {
        let session =
            cx.new(|cx| Session::new(SessionRecord::new(&project, AgentSetup::default()), cx));
        session.update(cx, |s, cx| {
            s.start_busy(cx);
            let events = script();
            if batch == 0 {
                for event in events {
                    s.handle_event(event, cx);
                }
            } else {
                let mut events = events.into_iter().peekable();
                while events.peek().is_some() {
                    s.handle_events(events.by_ref().take(batch).collect(), cx);
                }
            }
            let mut summary = s.summary();
            // The only difference: when it was handled.
            summary.updated_at = Default::default();
            (
                serde_json::to_value(&s.record.items).unwrap(),
                summary,
                s.scroller.read(cx).item_count(),
            )
        })
    };
    let one_by_one = run(cx, 0);
    assert!(one_by_one.1.has_todos());
    for batch in [1, 3, 7, 256] {
        assert_eq!(run(cx, batch), one_by_one, "batches of {batch}");
    }
}

/// What a session asks of the workspace, as text.
fn record_events(
    session: &gpui_kit::Entity<Session>,
    cx: &mut TestAppContext,
) -> (Arc<Mutex<Vec<String>>>, gpui_kit::Subscription) {
    let events = Arc::new(Mutex::new(Vec::new()));
    let received = events.clone();
    let sub = cx.update(|cx| {
        cx.subscribe(session, move |_, event, _| {
            let text = match event {
                SessionEvent::ArtifactPublished { url, first } => format!("artifact {url} {first}"),
                SessionEvent::FindingsReported => "findings".into(),
                SessionEvent::PushNotification { message } => format!("push {message}"),
                _ => return,
            };
            received.lock().unwrap().push(text);
        })
    });
    (events, sub)
}

#[gpui_kit::test]
fn claude_signals_reach_the_workspace(cx: &mut TestAppContext) {
    use agent_core::ContentBlock;
    use serde_json::json;
    let (temp, _data) = data_dir();
    let project = ProjectRecord::new("Project".into(), temp.path().into());
    let record = SessionRecord::new(&project, AgentSetup::default());
    let session = cx.new(|cx| Session::new(record, cx));
    let (events, _sub) = record_events(&session, cx);
    let tool = |id: &str, name: &str, input: serde_json::Value, nested: bool| Event::Assistant {
        message_id: None,
        parent_tool_use_id: nested.then(|| "task".into()),
        content: vec![ContentBlock::ToolUse {
            id: id.into(),
            name: name.into(),
            input,
        }],
    };
    let done = |id: &str, content: &str, is_error: bool| Event::ToolResults {
        parent_tool_use_id: None,
        results: vec![agent_core::ToolResult {
            tool_use_id: id.into(),
            content: content.into(),
            images: Vec::new(),
            is_error,
            patch: None,
        }],
    };
    let system = |subtype: &str, raw: serde_json::Value| Event::System {
        subtype: subtype.into(),
        raw,
    };
    session.update(cx, |s, cx| {
        let page = json!({"file_path": "/tmp/v/index.html"});
        s.handle_event(tool("a1", "Artifact", page.clone(), false), cx);
        s.handle_event(
            done("a1", "Published /tmp/v/index.html at https://claude.ai/artifact/V1 (Version 1, version id 1)", false),
            cx,
        );
        s.handle_event(tool("a2", "Artifact", page.clone(), false), cx);
        s.handle_event(
            done("a2", "Published /tmp/v/index.html at https://claude.ai/artifact/V1 (Version 2, version id 2)", false),
            cx,
        );
        // Reading an artifact, or a failed publish, shows nothing new.
        s.handle_event(
            tool("a3", "Artifact", json!({"action": "read", "url": "https://claude.ai/artifact/V1"}), false),
            cx,
        );
        s.handle_event(done("a3", "https://claude.ai/artifact/V1 …", false), cx);
        s.handle_event(tool("a4", "Artifact", page, false), cx);
        s.handle_event(done("a4", "Refused at https://claude.ai/artifact/V2", true), cx);

        let findings = json!({"findings": [
            {"file": "a.rs", "line": 3, "summary": "Off by one", "category": "correctness"},
            {"file": "b.rs", "summary": "Reuse it", "category": "reuse"}
        ]});
        s.handle_event(tool("f1", "ReportFindings", findings.clone(), false), cx);
        // A subagent's report isn't the session's.
        s.handle_event(tool("f2", "ReportFindings", findings, true), cx);
        let (ix, found) = s.reported_findings(None).unwrap();
        assert_eq!(found.len(), 2);
        assert_eq!(found[0].category.as_deref(), Some("correctness"));
        assert!(matches!(&s.record.items[ix], ChatItem::Tool { id, .. } if id == "f2"));
        assert_eq!(s.reported_findings(Some(0)), None);

        s.handle_event(
            tool("p1", "PushNotification", json!({"message": " build failed ", "status": "proactive"}), false),
            cx,
        );

        // Harness notices: a repeated key shows once, retries update one row.
        let notification = json!({"key": "k", "text": "Fast mode is off", "priority": "high"});
        s.handle_event(system("notification", notification.clone()), cx);
        s.handle_event(system("notification", notification), cx);
        s.handle_event(system("api_retry", json!({"attempt": 1, "max_retries": 3, "retry_delay_ms": 1000})), cx);
        s.handle_event(system("api_retry", json!({"attempt": 2, "max_retries": 3, "retry_delay_ms": 2000})), cx);
        s.handle_event(system("informational", json!({"content": "hidden", "level": "info"})), cx);
        s.handle_event(system("status", json!({"status": "compacting"})), cx);
        let notices: Vec<(store::NoticeKind, String)> = s
            .record
            .items
            .iter()
            .filter_map(|i| match i {
                ChatItem::Notice { kind, text, .. } => Some((*kind, text.clone())),
                _ => None,
            })
            .collect();
        assert_eq!(
            notices,
            [
                (store::NoticeKind::Warning, "Fast mode is off".to_string()),
                (
                    store::NoticeKind::Warning,
                    "Retrying the API request (attempt 2 of 3) in 2s".to_string()
                ),
            ]
        );
    });
    assert_eq!(
        *events.lock().unwrap(),
        [
            "artifact https://claude.ai/artifact/V1 true",
            "artifact https://claude.ai/artifact/V1 false",
            "findings",
            "push build failed",
        ]
    );
}

/// Only a send from the composer brings a scrolled-up transcript back to the
/// end and rises from the composer: a queued message going out at the turn's
/// end, or one from another session, leaves you reading where you were.
#[gpui_kit::test]
fn only_your_sends_scroll_a_scrolled_up_transcript(cx: &mut TestAppContext) {
    let (temp, _data) = data_dir();
    let project = ProjectRecord::new("Project".into(), temp.path().into());
    let observed = Arc::new(Mutex::new(Observed::default()));
    let spawn = fake_spawn(HarnessKind::ClaudeCode, &observed);
    let record = SessionRecord::new(&project, AgentSetup::default());
    let session = cx.new(|cx| Session::new(record, cx));
    session.update(cx, |s, cx| {
        let following = |s: &Session, cx: &gpui_kit::App| s.scroller.read(cx).is_following_tail();
        let scroll_up = |s: &mut Session, cx: &mut gpui_kit::Context<Session>| {
            s.scroller.update(cx, |s, cx| s.scroll_to_item(0, cx));
            assert!(!following(s, cx));
        };
        let last_user = |s: &Session| {
            s.record
                .items
                .iter()
                .rposition(|i| matches!(i, ChatItem::User { .. }))
                .unwrap()
        };
        s.send("First", &spawn, cx);
        s.handle_event(result(false), cx);

        scroll_up(s, cx);
        s.as_yours(cx, |s, cx| s.send("Go", &spawn, cx));
        assert!(following(s, cx), "your message slides in where you see it");
        assert!(s.fresh[&last_user(s)].sent);
        // The working row has its own arrival, not the next item's.
        let indicator = s.record.items.len();
        assert!(s.indicator_fresh.is_some());
        assert!(!s.fresh.contains_key(&indicator));

        // Written while it works, it waits for the turn's end.
        s.as_yours(cx, |s, cx| s.send("Then this", &spawn, cx));
        assert_eq!(s.queue.len(), 1);
        scroll_up(s, cx);
        s.handle_event(result(false), cx);
        s.send_queued(&spawn, cx);
        assert!(matches!(
            &s.record.items[last_user(s)],
            ChatItem::User { text, .. } if text == "Then this"
        ));
        assert!(
            !following(s, cx),
            "a queued message leaves you where you are"
        );
        assert!(!s.fresh[&last_user(s)].sent);

        s.handle_event(result(false), cx);
        scroll_up(s, cx);
        s.deliver("From another session".into(), Some(&spawn), cx)
            .unwrap();
        assert!(
            !following(s, cx),
            "a delivered message leaves you where you are"
        );
        assert!(!s.fresh[&last_user(s)].sent);
    });
}

/// A streaming reply glides as it grows, and keeps gliding a moment after it
/// stops, so the growth that came with its end eases in too.
#[gpui_kit::test]
fn a_reply_glides_until_its_last_growth_settles(cx: &mut TestAppContext) {
    let (temp, _data) = data_dir();
    let project = ProjectRecord::new("Project".into(), temp.path().into());
    let observed = Arc::new(Mutex::new(Observed::default()));
    let spawn = fake_spawn(HarnessKind::ClaudeCode, &observed);
    let record = SessionRecord::new(&project, AgentSetup::default());
    let session = cx.new(|cx| Session::new(record, cx));
    let reply = session.update(cx, |s, cx| {
        s.send("Go", &spawn, cx);
        s.handle_events(
            vec![Event::TextDelta {
                parent_tool_use_id: None,
                text: "Hello".into(),
            }],
            cx,
        );
        let reply = s.record.items.len() - 1;
        assert!(s.glides(reply, cx));
        assert!(!s.glides(0, cx), "your message doesn't stream");
        // The last delta and the turn's end, together.
        s.handle_events(
            vec![
                Event::TextDelta {
                    parent_tool_use_id: None,
                    text: " there, and three more lines".into(),
                },
                result(false),
            ],
            cx,
        );
        assert!(!s.is_busy());
        assert!(s.glides(reply, cx), "its last growth still glides");
        reply
    });
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(400));
    session.update(cx, |s, cx| assert!(!s.glides(reply, cx)));
}

#[gpui_kit::test]
fn turns_report_the_speed_of_their_responses(cx: &mut TestAppContext) {
    let (temp, _data) = data_dir();
    let project = ProjectRecord::new("Test".into(), temp.path().into());
    let observed = Arc::new(Mutex::new(Observed::default()));
    let spawn = |kind| fake_spawn(kind, &observed);
    let samples = Arc::new(Mutex::new(Vec::new()));
    let new_session = |kind: HarnessKind, provider: &str, cx: &mut TestAppContext| {
        let mut record = SessionRecord::new(
            &project,
            AgentSetup {
                harness: kind,
                provider: provider.into(),
                model: Some("model-x".into()),
                ..Default::default()
            },
        );
        record.setup.harness = kind;
        let session = cx.new(|cx| Session::new(record, cx));
        let seen = samples.clone();
        let sub = cx.update(|cx| {
            cx.subscribe(&session, move |_, event, _| {
                if let SessionEvent::SpeedSamples(got) = event {
                    seen.lock().unwrap().extend(got.iter().cloned());
                }
            })
        });
        (session, sub)
    };
    let pause = || std::thread::sleep(std::time::Duration::from_millis(300));

    // Claude Code counts each response's output tokens. Its process was
    // started for this turn: the wait for the first token starts once it's
    // ready.
    let (claude, _sub) = new_session(HarnessKind::ClaudeCode, "claude", cx);
    claude.update(cx, |s, cx| {
        s.send("Go", &spawn(HarnessKind::ClaudeCode), cx);
        s.handle_event(
            Event::Init {
                session_id: "conversation".into(),
                model: "model-x".into(),
                cwd: String::new(),
                permission_mode: "default".into(),
                tools: vec![],
                mcp_problems: vec![],
            },
            cx,
        );
        s.handle_event(
            Event::MessageStart {
                parent_tool_use_id: None,
            },
            cx,
        );
        s.handle_event(
            Event::TextDelta {
                parent_tool_use_id: None,
                text: "Hello".into(),
            },
            cx,
        );
        pause();
        // A subagent's tokens aren't this session's responses.
        s.handle_event(
            Event::OutputTokens {
                parent_tool_use_id: Some("task".into()),
                tokens: 99,
            },
            cx,
        );
        s.handle_event(
            Event::OutputTokens {
                parent_tool_use_id: None,
                tokens: 300,
            },
            cx,
        );
        s.handle_event(result(false), cx);
    });
    {
        let got = samples.lock().unwrap();
        assert_eq!(got.len(), 1, "{got:?}");
        let s = &got[0];
        assert_eq!(
            (
                s.provider.as_str(),
                s.model.as_str(),
                s.harness,
                s.output_tokens,
                s.per_turn
            ),
            ("claude", "model-x", HarnessKind::ClaudeCode, 300, false)
        );
        assert!(s.writing_ms >= 300, "{s:?}");
        assert!(s.first_token_ms.is_some());
    }
    samples.lock().unwrap().clear();

    // A model switched in place names the responses after it.
    claude.update(cx, |s, cx| {
        s.set_model("claude".into(), "model-y".into(), cx);
        s.send("Again", &spawn(HarnessKind::ClaudeCode), cx);
        s.handle_event(
            Event::TextDelta {
                parent_tool_use_id: None,
                text: "Hello".into(),
            },
            cx,
        );
        pause();
        s.handle_event(
            Event::OutputTokens {
                parent_tool_use_id: None,
                tokens: 300,
            },
            cx,
        );
        s.handle_event(result(false), cx);
    });
    {
        let got = samples.lock().unwrap();
        assert_eq!(got.len(), 1, "{got:?}");
        assert_eq!(got[0].model, "model-y");
    }
    samples.lock().unwrap().clear();

    // Copilot CLI counts only the turn's tokens: one sample for the turn.
    // Its process never said it was ready, so the first wait is unknown.
    let (copilot, _sub2) = new_session(HarnessKind::CopilotCli, "copilot", cx);
    copilot.update(cx, |s, cx| {
        s.send("Go", &spawn(HarnessKind::CopilotCli), cx);
        s.handle_event(
            Event::TextDelta {
                parent_tool_use_id: None,
                text: "Hello world, this is a reply long enough to be counted ".repeat(4),
            },
            cx,
        );
        pause();
        s.handle_event(
            Event::Result(ResultInfo {
                subtype: "success".into(),
                is_error: false,
                result: None,
                duration_ms: 1,
                num_turns: 1,
                usage: Usage {
                    output_tokens: 200,
                    ..Default::default()
                },
            }),
            cx,
        );
    });
    let got = samples.lock().unwrap();
    assert_eq!(got.len(), 1, "{got:?}");
    assert_eq!(
        (
            got[0].provider.as_str(),
            got[0].output_tokens,
            got[0].per_turn
        ),
        ("copilot", 200, true)
    );
    assert_eq!(got[0].first_token_ms, None);
}

/// The change shows as it was asked for, numbered from the file before it,
/// and a search finds it in the lines shown.
#[gpui_kit::test]
fn an_edit_shows_its_change(cx: &mut TestAppContext) {
    use crate::session::search::TextPart;
    use agent_core::{ContentBlock, PermissionRequest};
    cx.update(|cx| {
        gpui_kit::init(cx);
        crate::design::init(cx);
    });
    let (temp, _data) = data_dir();
    let (session, spawn, _) = recovery_session(HarnessKind::ClaudeCode, &temp, cx);
    let cwd = session.read_with(cx, |s, _| s.record.cwd.clone());
    std::fs::create_dir_all(&cwd).unwrap();
    let file = cwd.join("a.rs");
    std::fs::write(&file, "fn a() {\n    old();\n}\n").unwrap();
    let input = serde_json::json!({"file_path": file,
        "old_string": "    old();", "new_string": "    fresh();"});
    let (tool, card) = session.update(cx, |s, cx| {
        s.send("Fix it", &spawn, cx);
        s.handle_event(
            Event::Assistant {
                message_id: None,
                parent_tool_use_id: None,
                content: vec![ContentBlock::ToolUse {
                    id: "t1".into(),
                    name: "Edit".into(),
                    input: input.clone(),
                }],
            },
            cx,
        );
        s.handle_event(
            Event::PermissionRequest(PermissionRequest {
                tool_use_id: Some("t1".into()),
                ..PermissionRequest::new("r1", "Edit", input.clone())
            }),
            cx,
        );
        (s.record.items.len() - 2, s.record.items.len() - 1)
    });
    cx.run_until_parked();
    for ix in [tool, card] {
        session.update(cx, |s, cx| {
            assert_eq!(s.edit_paths(ix), [file.to_str().unwrap()]);
            s.edit_preview(ix, cx);
        });
        cx.run_until_parked();
        session.update(cx, |s, cx| {
            let files = s.edit_preview(ix, cx).expect("made");
            let lines = &files[0].diff.hunks[0].lines;
            assert_eq!((lines[0].old, lines[1].new), (Some(2), Some(2)));
            assert!(!s.edit_open((ix, 0)), "folded until asked for");
        });
    }
    // Once the file changed, a late report of the edit still finds it.
    std::fs::write(&file, "\nfn a() {\n    fresh();\n}\n").unwrap();
    session.update(cx, |s, cx| {
        let input = serde_json::json!({"file_path": file, "changes": [
            {"path": file, "old_text": "    old();", "new_text": "    fresh();"}]});
        s.handle_event(
            Event::ToolInput {
                tool_use_id: "t1".into(),
                input,
            },
            cx,
        );
    });
    cx.run_until_parked();
    session.update(cx, |s, cx| {
        assert!(matches!(
            s.record.items.get(tool),
            Some(ChatItem::Tool {
                edit: Some(crate::edit_diff::EditBase::Lines(lines)),
                ..
            }) if *lines == [3]
        ));
        s.set_search("fresh", false, cx);
    });
    cx.run_until_parked();
    session.update(cx, |s, cx| {
        assert_eq!(s.search_status(), Some((Some(0), 1)));
        assert!(s.edit_open((tool, 0)), "unfolded to show the match");
        assert_eq!(s.edit_search(tool).unwrap().current, Some(0));
        assert!(
            s.part_markdown(tool, TextPart::ToolInput)
                .is_some_and(|text| !text.contains("old_text")),
            "the input isn't searched as JSON"
        );
        s.close_search(cx);
        assert!(!s.edit_open((tool, 0)));
        s.stop(cx);
    });
}

#[gpui_kit::test]
fn a_turn_totals_the_files_it_edited(cx: &mut TestAppContext) {
    use agent_core::{ContentBlock, ToolResult};
    let (temp, _data) = data_dir();
    let (session, spawn, _) = recovery_session(HarnessKind::ClaudeCode, &temp, cx);
    let cwd = session.read_with(cx, |s, _| s.record.cwd.clone());
    let files = |s: &Session| match s.record.items.iter().next_back() {
        Some(ChatItem::Result { files, .. }) => files
            .iter()
            .map(|f| (f.path.clone(), f.additions, f.deletions))
            .collect::<Vec<_>>(),
        other => panic!("{other:?}"),
    };
    session.update(cx, |s, cx| {
        let edit = |s: &mut Session, id: &str, name: &str, input, is_error, cx: &mut _| {
            s.handle_event(
                Event::Assistant {
                    message_id: None,
                    parent_tool_use_id: None,
                    content: vec![ContentBlock::ToolUse {
                        id: id.into(),
                        name: name.into(),
                        input,
                    }],
                },
                cx,
            );
            s.handle_event(
                Event::ToolResults {
                    parent_tool_use_id: None,
                    results: vec![ToolResult {
                        tool_use_id: id.into(),
                        content: "ok".into(),
                        images: vec![],
                        is_error, patch: None
                    }],
                },
                cx,
            );
        };
        let change = |path: &std::path::Path| serde_json::json!({"file_path": path, "old_string": "a", "new_string": "b\nc"});
        s.send("Fix it", &spawn, cx);
        edit(s, "1", "Edit", change(&cwd.join("src/a.rs")), false, cx);
        edit(s, "2", "Edit", change(&cwd.join("src/a.rs")), false, cx);
        edit(s, "3", "Edit", change(&cwd.join("failed.rs")), true, cx);
        edit(
            s,
            "4",
            "Write",
            serde_json::json!({"file_path": "/elsewhere/b", "content": "x"}),
            false,
            cx,
        );
        s.handle_event(result(false), cx);
        assert_eq!(
            files(s),
            [
                ("src/a.rs".into(), 4, 2),
                ("/elsewhere/b".to_string(), 1, 0)
            ]
        );
        // The next turn starts over.
        s.send("Again", &spawn, cx);
        s.handle_event(result(false), cx);
        assert_eq!(files(s), []);
        s.stop(cx);
    });
}

/// A harness can write a file before its old text is read: what the harness
/// says the write changed counts then, at once and for good.
#[gpui_kit::test]
fn an_overwrite_shows_its_change_though_it_is_already_made(cx: &mut TestAppContext) {
    use agent_core::{ContentBlock, ToolResult};
    let (temp, _data) = data_dir();
    let (session, spawn, _) = recovery_session(HarnessKind::ClaudeCode, &temp, cx);
    let file = session.read_with(cx, |s, _| s.record.cwd.join("a.txt"));
    std::fs::write(&file, "one\ntwo\nthree\n").unwrap();
    let write = |s: &mut Session, cx: &mut gpui_kit::Context<Session>| {
        s.handle_event(
            Event::Assistant {
                message_id: None,
                parent_tool_use_id: None,
                content: vec![ContentBlock::ToolUse {
                    id: "w".into(),
                    name: "Write".into(),
                    input: serde_json::json!({"file_path": file, "content": "one\ntwo\nthree\n"}),
                }],
            },
            cx,
        );
    };
    let done = |s: &mut Session, cx: &mut gpui_kit::Context<Session>| {
        s.handle_event(
            Event::ToolResults {
                parent_tool_use_id: None,
                results: vec![ToolResult {
                    tool_use_id: "w".into(),
                    content: "ok".into(),
                    images: vec![],
                    is_error: false,
                    patch: Some("@@ -1,3 +1,3 @@\n one\n-2\n+two\n three\n".into()),
                }],
            },
            cx,
        );
    };
    let counts = |s: &Session| match s.record.items.iter().next_back() {
        Some(ChatItem::Result { files, .. }) => {
            assert_eq!(files.len(), 1);
            (files[0].additions, files[0].deletions)
        }
        other => panic!("{other:?}"),
    };
    let edits = |s: &Session| {
        s.record
            .items
            .iter()
            .filter_map(|item| match item {
                ChatItem::Tool { edit, .. } => Some(edit.clone()),
                _ => None,
            })
            .next_back()
            .unwrap()
    };
    session.update(cx, |s, cx| {
        s.send("Fix it", &spawn, cx);
        write(s, cx);
    });
    cx.run_until_parked();
    session.update(cx, |s, cx| {
        assert_eq!(edits(s), None, "nothing to compare with");
        done(s, cx);
        s.handle_event(result(false), cx);
        assert_eq!(counts(s), (1, 1));
    });
    // Read halfway through the write, and only after the result.
    std::fs::write(&file, "one\n").unwrap();
    session.update(cx, |s, cx| {
        s.send("Again", &spawn, cx);
        write(s, cx);
        done(s, cx);
    });
    cx.run_until_parked();
    session.update(cx, |s, cx| {
        s.handle_event(result(false), cx);
        assert_eq!(counts(s), (1, 1));
        s.stop(cx);
    });
}
