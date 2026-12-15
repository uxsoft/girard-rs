//! Plans, plan cards, tickets and reviews.

use super::*;

#[gpui_kit::test]
fn ticket_approval_tracks_latest_plan_and_restores_generated_messages(cx: &mut TestAppContext) {
    use crate::store::Decision;
    let (temp, _data) = data_dir();
    let project = ProjectRecord::new("Test".into(), temp.path().into());
    let observed = Arc::new(Mutex::new(Observed::default()));
    let spawn = fake_spawn(HarnessKind::Codex, &observed);
    let mut record = SessionRecord::new(&project, setup_for(HarnessKind::Codex));
    record.ticket = Some(crate::session::TicketPhase::Planning);
    record.final_plan = Some("# Plan\nDo it".into());
    record.items.push(ChatItem::Assistant {
        text: "<proposed_plan>\n<girard_plan>\n# Plan\nDo it\n</girard_plan>\n</proposed_plan>"
            .into(),
        presentation: None,
    });
    let session = cx.new(|cx| Session::new(record, cx));
    let requests = Arc::new(Mutex::new(Vec::new()));
    let received = requests.clone();
    let _sub = cx.update(|cx| {
        cx.subscribe(&session, move |_, event, _| {
            if let SessionEvent::ApprovePlan { item } = event {
                received.lock().unwrap().push(*item);
            }
        })
    });
    session.update(cx, |s, cx| {
        assert_eq!(s.plan_approval_item(), Some(0));
        s.busy = true;
        s.request_plan_approval(0, cx);
        s.busy = false;
        s.queue.push("feedback".into());
        s.request_plan_approval(0, cx);
        s.queue.clear();
        s.record.workflow_blocked = true;
        s.request_plan_approval(0, cx);
        s.record.workflow_blocked = false;
        let native = s.push(ChatItem::Plan {
            request_id: "native".into(),
            input: serde_json::json!({"plan":"# Plan\nDo it"}),
            decision: Decision::Cancelled, // A native proposal reopened from disk.
        });
        assert_eq!(s.plan_approval_item(), Some(native));
        s.request_plan_approval(0, cx); // The duplicate assistant proposal is not actionable.
        s.request_plan_approval(native, cx);
        assert_eq!(s.record.ticket, Some(crate::session::TicketPhase::Planning)); // Requests alone do not transition.
    });
    cx.run_until_parked();
    assert_eq!(*requests.lock().unwrap(), vec![1]);
    session.update(cx, |s, cx| {
        s.send("Revise it", &spawn, cx);
        assert_eq!(s.plan_approval_item(), None);
        s.push(ChatItem::Assistant { text: "<girard_plan>incomplete".into(), presentation: None });
        s.handle_event(result(false), cx);
        assert!(!s.plan_ready());
        let revised = s.push(ChatItem::Assistant { text: "<girard_plan>Revised</girard_plan>".into(), presentation: None });
        s.handle_event(result(false), cx);
        assert_eq!(s.plan_approval_item(), Some(revised));
        // As the Kanban transition does before approving the plan.
        s.record.ticket = Some(crate::session::TicketPhase::Implementing);
        s.implement_ticket("auto".into(), crate::kanban::IMPLEMENT_PREFIX, &spawn, cx);
        assert_eq!(s.record.approved_plan_item, Some(revised));
        assert_eq!(s.plan_approval_item(), None);
        s.request_plan_approval(revised, cx); // A repeated chat click cannot restart implementation.
        assert!(matches!(s.record.items.last(), Some(ChatItem::ImplementationRequest { text }) if *text == format!("{}Revised", crate::kanban::IMPLEMENT_PREFIX)));
        assert_eq!(*observed.lock().unwrap().messages.last().unwrap(), format!("{}Revised", crate::kanban::IMPLEMENT_PREFIX));
        let ix = s.record.items.len() - 1;
        assert!(!s.expanded.contains(&ix));
        s.toggle_expanded(ix, cx);
        assert!(s.expanded.contains(&ix));
        s.handle_event(result(false), cx);
        s.stop(cx);
    });
    cx.run_until_parked();
    assert_eq!(*requests.lock().unwrap(), vec![1]);
    let restored = store::load_sessions().pop().unwrap();
    assert!(restored.approved_plan_item.is_some());
    assert_eq!(
        restored
            .items
            .iter()
            .filter(|i| matches!(i, ChatItem::ImplementationRequest { .. }))
            .count(),
        1
    );
    assert_eq!(
        restored
            .items
            .iter()
            .filter(|i| matches!(i, ChatItem::User { .. }))
            .count(),
        1
    );
    let reopened = cx.new(|cx| Session::new(restored, cx));
    reopened.update(cx, |s, cx| {
        assert!(s.expanded.is_empty());
        s.handle_event(Event::ImplementationRequest { text: "Implement the plan.".into() }, cx);
        assert!(matches!(s.record.items.last(), Some(ChatItem::ImplementationRequest { text }) if text == "Implement the plan."));
    });
}

#[gpui_kit::test]
fn copilot_plan_mode_turns_proposed_plans_into_cards(cx: &mut TestAppContext) {
    use crate::plan_text::{IMPLEMENT_PLAN_PREFIX, PROPOSE_INSTRUCTIONS};
    use crate::store::Decision;
    let (temp, _data) = data_dir();
    let project = ProjectRecord::new("Test".into(), temp.path().into());
    let observed = Arc::new(Mutex::new(Observed::default()));
    let spawn = fake_spawn(HarnessKind::CopilotCli, &observed);
    let mut record = SessionRecord::new(&project, setup_for(HarnessKind::CopilotCli));
    record.setup.mode = "plan".into();
    let session = cx.new(|cx| Session::new(record, cx));
    let implement = Arc::new(Mutex::new(Vec::new()));
    let received = implement.clone();
    let _sub = cx.update(|cx| {
        cx.subscribe(&session, move |_, event, _| {
            if let SessionEvent::ImplementPlan { item } = event {
                received.lock().unwrap().push(*item);
            }
        })
    });
    let pending_plans = |s: &Session| {
        s.record
            .items
            .iter()
            .enumerate()
            .filter_map(|(ix, item)| {
                matches!(
                    item,
                    ChatItem::Plan {
                        decision: Decision::Pending,
                        ..
                    }
                )
                .then_some(ix)
            })
            .collect::<Vec<_>>()
    };
    let reply = |s: &mut Session, text: &str| {
        s.push(ChatItem::Assistant {
            text: text.into(),
            presentation: None,
        });
    };
    session.update(cx, |s, cx| {
        // Plan mode asks for the plan in tags.
        s.send("Plan it", &spawn, cx);
        assert_eq!(
            *observed.lock().unwrap().messages.last().unwrap(),
            format!("{PROPOSE_INSTRUCTIONS}\nUser request:\nPlan it")
        );
        // A reply without a plan, or an interrupted turn, leaves no card.
        reply(s, "Which file?");
        s.handle_event(result(false), cx);
        assert!(pending_plans(s).is_empty());
        s.send("PLAN.txt", &spawn, cx);
        reply(s, "<proposed_plan>\nWrite it\n</proposed_plan>");
        let mut interrupted = result(false);
        if let Event::Result(info) = &mut interrupted {
            info.subtype = "interrupted".into();
        }
        s.handle_event(interrupted, cx);
        assert!(pending_plans(s).is_empty());

        // A proposed plan becomes a card; rejecting it keeps planning.
        s.send("Go on", &spawn, cx);
        reply(s, "Here it is.\n<proposed_plan>\n# Plan\nWrite PLAN.txt\n</proposed_plan>");
        s.handle_event(result(false), cx);
        let card = pending_plans(s)[0];
        assert!(matches!(&s.record.items[card], ChatItem::Plan { input, .. } if input["plan"] == "# Plan\nWrite PLAN.txt"));
        assert!(s.plan_shown_in_card(card - 1));
        s.respond_plan(card, None, cx);
        assert!(matches!(s.record.items[card], ChatItem::Plan { decision: Decision::Denied, .. }));
        assert_eq!(s.record.setup.mode, "plan");

        // Writing back declines a pending card too.
        s.send("Revise it", &spawn, cx);
        reply(s, "<proposed_plan>\nWrite PLAN.txt twice\n</proposed_plan>");
        s.handle_event(result(false), cx);
        let stale = pending_plans(s)[0];
        s.send("Once is enough", &spawn, cx);
        assert!(matches!(s.record.items[stale], ChatItem::Plan { decision: Decision::Denied, .. }));
        // No harness request stands behind these cards.
        assert!(!observed.lock().unwrap().controls.iter().any(|c| c.starts_with("allow:") || c.starts_with("deny:")));

        // Approving switches the mode and starts the implementation.
        reply(s, "<proposed_plan>\nWrite PLAN.txt once\n</proposed_plan>");
        s.handle_event(result(false), cx);
        let approved = pending_plans(s)[0];
        s.respond_plan(approved, Some("autopilot".into()), cx);
        assert_eq!(s.record.setup.mode, "autopilot");
        assert!(observed.lock().unwrap().controls.contains(&"mode:autopilot".to_string()));
    });
    cx.run_until_parked();
    let approved = *implement.lock().unwrap().last().unwrap();
    session.update(cx, |s, cx| {
        s.implement_plan(approved, &spawn, cx);
        let text = format!("{IMPLEMENT_PLAN_PREFIX}Write PLAN.txt once");
        assert!(matches!(s.record.items.last(), Some(ChatItem::ImplementationRequest { text: sent }) if *sent == text));
        // Out of plan mode, nothing asks for tags.
        assert_eq!(*observed.lock().unwrap().messages.last().unwrap(), text);
        // Only an approved card starts an implementation.
        let sent = observed.lock().unwrap().messages.len();
        s.implement_plan(approved + 1, &spawn, cx);
        assert_eq!(observed.lock().unwrap().messages.len(), sent);
        s.handle_event(result(false), cx);
        s.stop(cx);
    });
    assert_eq!(implement.lock().unwrap().len(), 1);
}

#[gpui_kit::test]
fn text_plans_need_plan_mode_outside_tickets_on_copilot(cx: &mut TestAppContext) {
    let (temp, _data) = data_dir();
    let project = ProjectRecord::new("Test".into(), temp.path().into());
    let mut record = SessionRecord::new(&project, setup_for(HarnessKind::CopilotCli));
    record.setup.mode = "plan".into();
    let session = cx.new(|cx| Session::new(record, cx));
    session.update(cx, |s, _| {
        assert!(s.text_plans());
        s.record.setup.mode = "agent".into();
        assert!(!s.text_plans());
        s.record.setup.mode = "plan".into();
        s.record.ticket = Some(crate::session::TicketPhase::Planning);
        assert!(!s.text_plans());
        s.record.ticket = None;
        s.record.review_of = Some("other".into());
        assert!(!s.text_plans());
        s.record.review_of = None;
        // Codex proposes its plans itself.
        s.record.setup.harness = HarnessKind::Codex;
        s.record.setup.mode = harnesses_plan_mode(HarnessKind::Codex);
        assert!(!s.text_plans());
    });
}

fn harnesses_plan_mode(kind: HarnessKind) -> String {
    crate::harnesses::get(kind).plan_mode().unwrap()
}

#[gpui_kit::test]
fn merge_messages_preserve_payloads_and_tag_only_successful_new_responses(cx: &mut TestAppContext) {
    use crate::{kanban::Stage, store::ChatPresentation};
    let (temp, _data) = data_dir();
    for kind in HarnessKind::ALL {
        let observed = Arc::new(Mutex::new(Observed::default()));
        let project = ProjectRecord::new("Project".into(), temp.path().into());
        let mut record = SessionRecord::new(
            &project,
            AgentSetup {
                agent: None,
                effort: None,
                harness: kind,
                provider: "test".into(),
                model: None,
                mode: "auto".into(),
            },
        );
        record.ticket = Some(crate::session::TicketPhase::Merging);
        record.items.push(ChatItem::Assistant {
            text: "Old <girard_merge_ready/>".into(),
            presentation: None,
        });
        let spawn = fake_spawn(kind, &observed);
        let session = cx.new(|cx| Session::new(record, cx));
        session.update(cx, |s, cx| {
            // A result without a newly dispatched turn must not restyle history.
            s.handle_event(result(false), cx);
            assert!(matches!(s.record.items[0], ChatItem::Assistant { presentation: None, .. }));
            let prompt = "Merge prompt with **literal** instructions";
            s.send_merge_instructions(prompt.into(), &spawn, cx);
            assert_eq!(observed.lock().unwrap().messages.last().unwrap(), prompt);
            assert!(matches!(s.record.items.last(), Some(ChatItem::User { presentation: Some(ChatPresentation::MergeInstructions), .. })));
            s.send_merge_instructions("Retry instructions".into(), &spawn, cx);
            assert_eq!(s.queue[0].presentation, Some(ChatPresentation::MergeInstructions));
            // FakeProcess cannot steer, so the tagged message stays queued until dispatch.
            s.steer(0, &spawn, cx);
            assert_eq!(s.queue[0].presentation, Some(ChatPresentation::MergeInstructions));
            s.handle_event(result(false), cx);
            s.send_queued(&spawn, cx);
            assert_eq!(observed.lock().unwrap().messages.last().unwrap(), "Retry instructions");
            assert!(matches!(s.record.items.last(), Some(ChatItem::User { presentation: Some(ChatPresentation::MergeInstructions), .. })));
            s.handle_event(Event::TextDelta { parent_tool_use_id: None, text: "Checked. <girard_merge_".into() }, cx);
            s.handle_event(Event::TextDelta { parent_tool_use_id: None, text: "ready/> \n".into() }, cx);
            let ready_ix = s.record.items.len() - 1;
            assert!(matches!(s.record.items[ready_ix], ChatItem::Assistant { presentation: None, .. }));
            s.handle_event(Event::Assistant {
                message_id: None, parent_tool_use_id: None,
                content: vec![agent_core::ContentBlock::Text("Checked. <girard_merge_ready/> \n".into())],
            }, cx);
            assert_eq!(s.record.items.len() - 1, ready_ix);
            s.handle_event(result(false), cx);
            assert!(matches!(s.record.items[ready_ix], ChatItem::Assistant { presentation: Some(ChatPresentation::MergeReady), .. }));
            assert!(s.merge_ready());
            assert!(!s.expanded.contains(&ready_ix));
            s.toggle_expanded(ready_ix, cx);
            assert!(s.expanded.contains(&ready_ix));
            s.toggle_expanded(ready_ix, cx);
            assert!(!s.expanded.contains(&ready_ix));

            observed.lock().unwrap().accepts_steering = true;
            s.send("Check again", &spawn, cx);
            let conflict_prompt = format!("Resolve this pending merge in this chat. {}", crate::kanban::MERGE_INSTRUCTIONS);
            s.send_merge_instructions(conflict_prompt.clone(), &spawn, cx);
            s.steer(0, &spawn, cx);
            assert!(s.queue.is_empty());
            assert_eq!(observed.lock().unwrap().messages.last(), Some(&conflict_prompt));
            assert!(matches!(s.record.items.last(), Some(ChatItem::User { presentation: Some(ChatPresentation::MergeInstructions), .. })));
            s.handle_event(result(false), cx);
            assert!(!s.merge_ready());

            for (text, error, interrupted, stage, expected) in [
                ("<girard_merge_ready/>", false, false, Stage::Merge, true),
                ("<girard_merge_ready/>", true, false, Stage::Merge, false),
                ("<girard_merge_ready/>", false, true, Stage::Merge, false),
                ("Quoted <girard_merge_ready/> marker", false, false, Stage::Merge, false),
                ("<girard_merge_ready/>", false, false, Stage::InProgress, false),
            ] {
                s.record.ticket = Some(stage.phase());
                s.send(prompt, &spawn, cx);
                assert!(matches!(s.record.items.last(), Some(ChatItem::User { presentation: None, .. })));
                let ix = s.push(ChatItem::Assistant { text: text.into(), presentation: None });
                let mut event = result(error);
                if interrupted && let Event::Result(info) = &mut event { info.subtype = "interrupted".into(); }
                s.handle_event(event, cx);
                assert!(matches!(&s.record.items[ix], ChatItem::Assistant { presentation, .. } if presentation.is_some() == expected));
            }
            s.stop(cx);
        });
    }
}

#[gpui_kit::test]
fn kanban_plan_gate_and_read_only_sessions(cx: &mut TestAppContext) {
    use crate::store::Decision;
    let (temp, _data) = data_dir();
    for kind in HarnessKind::ALL {
        let observed = Arc::new(Mutex::new(Observed::default()));
        let project = ProjectRecord::new("Project".into(), temp.path().into());
        let mut record = SessionRecord::new(
            &project,
            AgentSetup {
                agent: None,
                effort: None,
                harness: kind,
                provider: "test".into(),
                model: Some("model".into()),
                mode: "plan".into(),
            },
        );
        record.ticket = Some(crate::session::TicketPhase::Planning);
        record.title = "Ticket title".into();
        let spawn = SpawnContext {
            agent_context: Some(crate::kanban::PLAN_INSTRUCTIONS.into()),
            ..fake_spawn(kind, &observed)
        };
        let session = cx.new(|cx| Session::new(record, cx));
        session.update(cx, |s, cx| {
            s.send("Plan this work", &spawn, cx);
            assert_eq!(s.record.title, "Ticket title");
            s.push(ChatItem::Assistant {
                presentation: None,
                text: "I am still investigating".into(),
            });
            s.handle_event(result(false), cx);
            assert!(!s.plan_ready());
            s.send("Produce a final plan", &spawn, cx);
            s.push(ChatItem::Assistant {
                presentation: None,
                text: "<girard_plan>Build it, then test it.</girard_plan>".into(),
            });
            s.handle_event(result(false), cx);
            assert!(s.plan_ready());
            s.set_mode("auto".into(), cx);
            assert_eq!(s.record.setup.mode, "plan");
            let ix = s.push(ChatItem::Plan {
                request_id: "approval".into(),
                input: serde_json::json!({"plan":"Build it"}),
                decision: Decision::Pending,
            });
            s.respond_plan(ix, Some("auto".into()), cx);
            assert_eq!(s.record.ticket, Some(crate::session::TicketPhase::Planning));
            assert_eq!(s.record.setup.mode, "plan");
            s.send("Revise the scope", &spawn, cx);
            assert!(!s.plan_ready());
            s.handle_event(result(false), cx);
            s.push(ChatItem::Assistant {
                presentation: None,
                text: "<girard_plan>Revised plan</girard_plan>".into(),
            });
            s.handle_event(result(false), cx);
            assert!(s.plan_ready());
            let q = s.push(ChatItem::Question {
                request_id: "question".into(),
                input: serde_json::json!({"questions":[{"question":"Which?"}]}),
                answers: vec![None],
                decision: Decision::Pending,
            });
            assert!(!s.plan_ready());
            s.submit_answers(q, vec!["One".into()], cx);
            assert!(!s.plan_ready());
            s.push(ChatItem::Assistant {
                presentation: None,
                text: "<girard_plan>Confirmed plan</girard_plan>".into(),
            });
            s.handle_event(result(false), cx);
            assert!(s.plan_ready());
            // As the Kanban transition does before approving the plan.
            s.record.ticket = Some(crate::session::TicketPhase::Implementing);
            s.implement_ticket("auto".into(), crate::kanban::IMPLEMENT_PREFIX, &spawn, cx);
            assert_eq!(s.record.setup.mode, "auto");
            s.handle_event(result(false), cx);
            s.stop(cx);
            s.record.ticket = Some(crate::session::TicketPhase::Merging);
            s.record.workflow_blocked = false;
            s.send("Merge this ticket in this chat", &spawn, cx);
            assert!(!s.read_only());
            s.push(ChatItem::Assistant {
                presentation: None,
                text: "Which side should I keep?".into(),
            });
            s.handle_event(result(false), cx);
            assert!(
                !s.merge_ready(),
                "a question must not trigger synchronization"
            );
            s.send("Keep the new implementation", &spawn, cx);
            s.push(ChatItem::Assistant {
                presentation: None,
                text: "Resolved and checked. <girard_merge_ready/>".into(),
            });
            s.handle_event(result(false), cx);
            assert!(s.merge_ready());
            s.queue.push("One more correction".into());
            assert!(
                !s.merge_ready(),
                "user feedback takes precedence over finalization"
            );
            s.queue.clear();
            s.stop(cx);
            s.workflow_running = true;
            let before = observed.lock().unwrap().messages.len();
            s.send("Check the resolution again", &spawn, cx);
            assert!(
                !s.read_only(),
                "Git synchronization must not disable the chat"
            );
            assert_eq!(s.queue, ["Check the resolution again".into()]);
            s.send_queued(&spawn, cx);
            s.steer(0, &spawn, cx);
            assert_eq!(observed.lock().unwrap().messages.len(), before);
            assert_eq!(
                s.queue.len(),
                1,
                "messages wait while Git owns the checkout"
            );
            s.workflow_running = false;
            s.send_queued(&spawn, cx);
            assert!(s.queue.is_empty());
            assert_eq!(observed.lock().unwrap().messages.len(), before + 1);
            s.handle_event(result(false), cx);
            assert!(
                !s.merge_ready(),
                "an earlier ready marker cannot approve a new turn"
            );
            s.stop(cx);
            s.record.ticket = Some(crate::session::TicketPhase::Done);
            let before = observed.lock().unwrap().messages.len();
            s.send("Do more", &spawn, cx);
            assert_eq!(observed.lock().unwrap().messages.len(), before);
            assert!(!s.has_process());
        });
    }
}

#[gpui_kit::test]
fn clearing_a_ticket_session_keeps_its_transcript(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    let _data = TestDataDir::new(temp.path().into());
    let project = ProjectRecord::new("Project".into(), temp.path().into());
    let mut record = SessionRecord::new(&project, AgentSetup::default());
    record.ticket = Some(crate::session::TicketPhase::Implementing);
    record.items.push(ChatItem::User {
        text: "Implement it".into(),
        presentation: None,
        attachments: Vec::new(),
        at: None,
    });
    let session = cx.new(|cx| Session::new(record, cx));
    session.update(cx, |s, cx| {
        s.handle_event(Event::ConversationReset, cx);
        assert!(
            s.record
                .items
                .iter()
                .any(|i| matches!(i, ChatItem::User { text, .. } if text == "Implement it"))
        );
    });
}

#[gpui_kit::test]
fn approving_a_native_plan_leaves_plan_mode_before_resuming(cx: &mut TestAppContext) {
    use crate::store::Decision;
    let (temp, _data) = data_dir();
    let project = ProjectRecord::new("Test".into(), temp.path().into());
    for kind in HarnessKind::ALL {
        let observed = Arc::new(Mutex::new(Observed::default()));
        let spawn = fake_spawn(kind, &observed);
        let mut record = SessionRecord::new(&project, setup_for(kind));
        record.ticket = Some(crate::session::TicketPhase::Planning);
        let session = cx.new(|cx| Session::new(record, cx));
        session.update(cx, |s, cx| {
            s.send("Plan", &spawn, cx);
            s.push(ChatItem::Plan {
                request_id: "plan".into(),
                input: serde_json::json!({"plan": "# Plan\nDo it"}),
                decision: Decision::Pending,
            });
            // As the Kanban transition does before approving the plan.
            s.record.ticket = Some(crate::session::TicketPhase::Implementing);
            s.implement_ticket("auto".into(), crate::kanban::IMPLEMENT_PREFIX, &spawn, cx);
            assert_eq!(
                observed.lock().unwrap().controls,
                ["mode:auto", "allow:plan"],
                "{kind:?}"
            );
            s.stop(cx);
        });
    }
}

#[gpui_kit::test]
fn a_plan_card_shows_the_plan_its_reply_proposed_once(cx: &mut TestAppContext) {
    use crate::session::search::TextPart;
    use crate::store::Decision;
    let (temp, _data) = data_dir();
    let project = ProjectRecord::new("Test".into(), temp.path().into());
    let mut record = SessionRecord::new(&project, AgentSetup::default());
    record.ticket = Some(crate::session::TicketPhase::Planning);
    record.items.push(ChatItem::Assistant {
        text: "Here's the plan.\n\n<girard_plan>\n# Plan\nDo it\n</girard_plan>".into(),
        presentation: None,
    });
    let session = cx.new(|cx| Session::new(record, cx));
    session.update(cx, |s, _| {
        s.capture_plan();
        // Without a card, the reply is the proposal.
        assert!(!s.plan_shown_in_card(0));
        assert!(
            s.part_markdown(0, TextPart::Body)
                .unwrap()
                .contains("Do it")
        );
        assert_eq!(s.plan_approval_item(), Some(0));

        let card = s.push(ChatItem::Plan {
            request_id: "native".into(),
            input: serde_json::json!({"plan": "<girard_plan>\n# Plan\nDo it\n</girard_plan>"}),
            decision: Decision::Pending,
        });
        assert!(s.plan_shown_in_card(0));
        assert_eq!(
            &*s.part_markdown(0, TextPart::Body).unwrap(),
            "Here's the plan."
        );
        assert_eq!(s.plan_approval_item(), Some(card));

        // A reply that is only the plan shows nothing.
        let only = s.push(ChatItem::Assistant {
            text: "<girard_plan>\n# Plan\nAgain\n</girard_plan>".into(),
            presentation: None,
        });
        s.push(ChatItem::Plan {
            request_id: "again".into(),
            input: serde_json::json!({"plan": "# Plan\nAgain"}),
            decision: Decision::Denied,
        });
        assert!(s.plan_shown_in_card(only));
        assert!(
            s.part_markdown(only, TextPart::Body)
                .unwrap()
                .trim()
                .is_empty()
        );

        // A card in a later turn does not cover an earlier reply.
        let earlier = s.push(ChatItem::Assistant {
            text: "<girard_plan>Earlier</girard_plan>".into(),
            presentation: None,
        });
        s.push(ChatItem::User {
            text: "Revise".into(),
            presentation: None,
            attachments: vec![],
            at: None,
        });
        s.push(ChatItem::Plan {
            request_id: "later".into(),
            input: serde_json::json!({"plan": "Later"}),
            decision: Decision::Pending,
        });
        assert!(!s.plan_shown_in_card(earlier));
        assert_eq!(
            &*s.part_markdown(earlier, TextPart::Body).unwrap(),
            "Earlier"
        );
    });
}

#[gpui_kit::test]
fn planning_sessions_switch_into_the_new_harness_plan_mode(cx: &mut TestAppContext) {
    let (temp, _data) = data_dir();
    let project = ProjectRecord::new("Project".into(), temp.path().into());
    let observed = Arc::new(Mutex::new(Observed::default()));
    let claude = fake_spawn(HarnessKind::ClaudeCode, &observed);
    let mut record = SessionRecord::new(&project, setup_for(HarnessKind::ClaudeCode));
    record.ticket = Some(crate::session::TicketPhase::Planning);
    let session = cx.new(|cx| Session::new(record, cx));
    session.update(cx, |s, cx| {
        s.send("Plan it", &claude, cx);
        s.set_harness(HarnessKind::Codex, "test".into(), cx);
        assert_eq!(s.record.setup.harness, HarnessKind::Codex);
        assert_eq!(
            Some(s.record.setup.mode.clone()),
            crate::harnesses::get(HarnessKind::Codex).plan_mode()
        );
    });
}

#[gpui_kit::test]
fn finished_tickets_end_with_one_summary_that_follows_usage(cx: &mut TestAppContext) {
    use crate::token_usage::{TicketSessionUsage, UsageRole, UsageTotal};
    let (temp, _data) = data_dir();
    let project = ProjectRecord::new("Test".into(), temp.path().into());
    let session =
        cx.new(|cx| Session::new(SessionRecord::new(&project, AgentSetup::default()), cx));
    let usage = |turns| {
        std::collections::BTreeMap::from([(
            "main".to_string(),
            TicketSessionUsage {
                role: UsageRole::Implementation,
                usage: UsageTotal {
                    turns,
                    ..Default::default()
                },
            },
        )])
    };
    session.update(cx, |s, cx| {
        s.finish_ticket(usage(1), cx);
        s.finish_ticket(usage(1), cx);
        assert!(s.read_only());
        let summaries = || {
            s.record
                .items
                .iter()
                .filter_map(|item| match item {
                    ChatItem::TicketSummary { usage, .. } => Some(usage["main"].usage.turns),
                    _ => None,
                })
                .collect::<Vec<_>>()
        };
        assert_eq!(summaries(), vec![1]);
    });
    session.update(cx, |s, cx| {
        s.update_ticket_summary(&usage(4), cx);
        let loaded = store::load_sessions()
            .into_iter()
            .find(|r| r.id == s.record.id)
            .unwrap();
        assert!(matches!(
            loaded.items.last(),
            Some(ChatItem::TicketSummary { usage, .. }) if usage["main"].usage.turns == 4
        ));
    });
}

#[gpui_kit::test]
fn steering_nothing_keeps_the_final_plan(cx: &mut TestAppContext) {
    let (temp, _data) = data_dir();
    let project = ProjectRecord::new("Test".into(), temp.path().into());
    let observed = Arc::new(Mutex::new(Observed::default()));
    let spawn = fake_spawn(HarnessKind::Codex, &observed);
    let mut record = SessionRecord::new(&project, setup_for(HarnessKind::Codex));
    record.ticket = Some(crate::session::TicketPhase::Planning);
    record.final_plan = Some("# Plan\nDo it".into());
    let session = cx.new(|cx| Session::new(record, cx));
    session.update(cx, |s, cx| {
        // Nothing queued to steer.
        s.steer(0, &spawn, cx);
        assert!(s.record.final_plan.is_some());
        // A workflow operation holds the queue.
        s.queue.push("Change it".into());
        s.workflow_running = true;
        s.steer(0, &spawn, cx);
        assert!(s.record.final_plan.is_some());
        assert_eq!(s.queue.len(), 1);
        // Sent: the plan it answers is no longer final.
        s.workflow_running = false;
        s.steer(0, &spawn, cx);
        assert!(s.queue.is_empty());
        assert_eq!(s.record.final_plan, None);
    });
}

#[gpui_kit::test]
fn reviewers_run_native_reviews_without_plan_cards(cx: &mut TestAppContext) {
    use agent_core::PermissionRequest;
    let (temp, _data) = data_dir();
    let project = ProjectRecord::new("Test".into(), temp.path().into());
    for kind in HarnessKind::ALL {
        let observed = Arc::new(Mutex::new(Observed::default()));
        let spawn = fake_spawn(kind, &observed);
        let mut record = SessionRecord::new(&project, setup_for(kind));
        record.review_of = Some("ticket".into());
        let session = cx.new(|cx| Session::new(record, cx));
        session.update(cx, |s, cx| {
            s.send("/review now", &spawn, cx);
            s.handle_event(
                Event::PermissionRequest(PermissionRequest {
                    request_id: "plan".into(),
                    tool_name: "ExitPlanMode".into(),
                    tool_use_id: None,
                    input: serde_json::json!({"plan": "Fix it"}),
                    decision_reason: None,
                    blocked_path: None,
                    permission_suggestions: serde_json::Value::Null,
                    mcp_server: None,
                }),
                cx,
            );
            s.handle_event(
                Event::PermissionRequest(PermissionRequest {
                    request_id: "ask".into(),
                    tool_name: "AskUserQuestion".into(),
                    tool_use_id: None,
                    input: serde_json::json!({"questions": [{"question": "Next?"}]}),
                    decision_reason: None,
                    blocked_path: None,
                    permission_suggestions: serde_json::Value::Null,
                    mcp_server: None,
                }),
                cx,
            );
            assert!(
                !s.record
                    .items
                    .iter()
                    .any(|i| matches!(i, ChatItem::Plan { .. } | ChatItem::Question { .. }))
            );
            s.stop(cx);
        });
        let observed = observed.lock().unwrap();
        assert_eq!(observed.messages, ["/review now"]);
        assert_eq!(observed.controls, ["deny:plan", "deny:ask"]);
        let review_env = observed.requests[0]
            .env
            .contains(&("CLAUDE_CODE_REPORT_FINDINGS".into(), "1".into()));
        assert_eq!(review_env, kind == HarnessKind::ClaudeCode, "{kind:?}");
    }
}

#[gpui_kit::test]
fn review_findings_come_from_the_latest_attempt(cx: &mut TestAppContext) {
    let (temp, _data) = data_dir();
    let project = ProjectRecord::new("Test".into(), temp.path().into());
    let user = || ChatItem::User {
        text: "/code-review high the changes since abc".into(),
        presentation: None,
        attachments: Vec::new(),
        at: None,
    };
    let report = ChatItem::Tool {
        id: "t1".into(),
        name: "ReportFindings".into(),
        input: serde_json::json!({"findings": [{"file": "a.rs", "line": 3, "summary": "Off by one", "failure_scenario": "Skips the last row.", "category": "correctness"}]}),
        result: Some("1 finding reported.".into()),
        images: Vec::new(),
        is_error: false,
        nested: false,
        edit: None,
    };
    let mut record = SessionRecord::new(&project, AgentSetup::default());
    record.review_of = Some("ticket".into());
    record.items = vec![user(), report.clone()].into();
    let session = cx.new(|cx| Session::new(record, cx));
    session.update(cx, |s, _| {
        let findings = s.review_findings().unwrap();
        assert_eq!(
            findings[0].text(),
            "Off by one (a.rs:3)\nSkips the last row."
        );
        // A retry that never reported doesn't return the first attempt's findings.
        s.record.items.push(user());
        s.record.items.push(ChatItem::Assistant {
            text: "Done.".into(),
            presentation: None,
        });
        assert_eq!(s.review_findings(), None);
        s.record.items.push(report);
        assert_eq!(s.review_findings().map(|f| f.len()), Some(1));
        // Codex and Copilot read the reply of the latest attempt only.
        s.record.setup.harness = HarnessKind::CopilotCli;
        s.record.items = vec![
            ChatItem::Assistant {
                text: "No significant issues found in the reviewed changes.".into(),
                presentation: None,
            },
            user(),
        ]
        .into();
        assert_eq!(s.review_findings(), None);
    });
}
