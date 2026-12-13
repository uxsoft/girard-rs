#[gpui_kit::test]
fn effort_changes_wait_for_turn_and_survive_queue_resume_and_stages(cx: &mut TestAppContext) {
    use agent_core::EffortCapabilities;
    let temp = tempfile::tempdir().unwrap();
    let _data = TestDataDir::new(temp.path().join("data"));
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
            harness: Arc::new(FakeHarness(kind, observed.clone())),
            binding: Binding::Native,
            env: vec![],
            mcp_servers: vec![],
            mcp_skipped: vec![],
            container: None,
            agent_context: None,
            read_dirs: Vec::new(),
            unsupported_modes: Vec::new(),
            auto_review: None,
            models: Vec::new(),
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

use super::{ContextState, Session, SessionEvent, SpawnContext};
use crate::store::{self, AgentSetup, ChatItem, ProjectRecord, SessionRecord, TestDataDir};
use agent_core::{
    AgentProcess, Binding, Event, EventStream, Harness, HarnessKind, ModeInfo, PermissionDecision,
    ResultInfo, SpawnRequest, Usage,
};
use gpui_kit::{AppContext as _, TestAppContext};
use std::{
    path::PathBuf,
    sync::{Arc, Mutex},
};

#[derive(Default)]
struct Observed {
    requests: Vec<SpawnRequest>,
    messages: Vec<String>,
    /// What each sent message carried.
    attachments: Vec<Vec<agent_core::Attachment>>,
    kills: usize,
    accepts_steering: bool,
    /// Mode switches and permission answers, in the order they were sent.
    controls: Vec<String>,
    /// The input each allowed permission request went ahead with.
    allowed_inputs: Vec<serde_json::Value>,
    /// The message each denial carried, and whether it stopped the turn.
    denials: Vec<(String, bool)>,
    /// The content each answered elicitation carried.
    elicitation_content: Vec<Option<serde_json::Value>>,
    /// The background tasks Stop ended.
    stopped_tasks: Vec<String>,
    interrupts: usize,
    /// Processes ended mid-turn.
    terminations: usize,
    /// Ended processes are still running.
    still_ending: bool,
}
struct FakeHarness(HarnessKind, Arc<Mutex<Observed>>);
struct FakeProcess(
    Arc<Mutex<Observed>>,
    futures::channel::mpsc::UnboundedSender<Event>,
);
impl AgentProcess for FakeProcess {
    fn send_user_message(&self, text: &str, attachments: &[agent_core::Attachment]) {
        let mut observed = self.0.lock().unwrap();
        observed.messages.push(text.into());
        observed.attachments.push(attachments.to_vec());
    }
    fn steer(&self, text: &str, _attachments: &[agent_core::Attachment]) -> bool {
        let mut observed = self.0.lock().unwrap();
        if !observed.accepts_steering {
            return false;
        }
        observed.messages.push(text.into());
        true
    }
    fn respond_permission(&self, request_id: &str, decision: PermissionDecision) {
        let mut observed = self.0.lock().unwrap();
        let kind = match decision {
            PermissionDecision::Deny { message, interrupt } => {
                observed.denials.push((message, interrupt));
                "deny"
            }
            PermissionDecision::Allow { updated_input }
            | PermissionDecision::AllowAlways { updated_input, .. } => {
                observed.allowed_inputs.push(updated_input);
                "allow"
            }
        };
        observed.controls.push(format!("{kind}:{request_id}"));
    }
    fn respond_elicitation(
        &self,
        request_id: &str,
        action: agent_core::ElicitationAction,
        content: Option<serde_json::Value>,
    ) {
        let mut observed = self.0.lock().unwrap();
        observed
            .controls
            .push(format!("elicit-{}:{request_id}", action.as_str()));
        observed.elicitation_content.push(content);
    }
    fn interrupt(&self) {
        self.0.lock().unwrap().interrupts += 1;
    }
    fn stop_background_tasks(&self, ids: &[String]) {
        self.0.lock().unwrap().stopped_tasks.extend_from_slice(ids);
    }
    fn set_mode(&self, mode: &str) {
        self.0.lock().unwrap().controls.push(format!("mode:{mode}"));
    }
    fn set_model(&self, _: &str) -> bool {
        true
    }
    fn kill(&self) {
        self.0.lock().unwrap().kills += 1;
        self.1.close_channel();
    }
    fn terminate(&self) {
        self.0.lock().unwrap().terminations += 1;
        self.1.close_channel();
    }
    fn ended(&self) -> bool {
        !self.0.lock().unwrap().still_ending
    }
}
impl Harness for FakeHarness {
    fn kind(&self) -> HarnessKind {
        self.0
    }
    fn binary(&self) -> Option<PathBuf> {
        None
    }
    fn modes(&self) -> Vec<ModeInfo> {
        vec![ModeInfo::new("test", "Test", "")]
    }
    fn spawn(&self, request: SpawnRequest) -> anyhow::Result<(Box<dyn AgentProcess>, EventStream)> {
        self.1.lock().unwrap().requests.push(request);
        let (tx, rx) = futures::channel::mpsc::unbounded();
        Ok((Box::new(FakeProcess(self.1.clone(), tx)), rx))
    }
}
fn result(error: bool) -> Event {
    Event::Result(ResultInfo {
        subtype: if error { "error" } else { "success" }.into(),
        is_error: error,
        result: None,
        duration_ms: 1,
        num_turns: 1,
        usage: Usage::default(),
    })
}

#[gpui_kit::test]
fn ticket_approval_tracks_latest_plan_and_restores_generated_messages(cx: &mut TestAppContext) {
    use crate::store::Decision;
    let temp = tempfile::tempdir().unwrap();
    let _data = TestDataDir::new(temp.path().join("data"));
    let project = ProjectRecord::new("Test".into(), temp.path().into());
    let observed = Arc::new(Mutex::new(Observed::default()));
    let spawn = SpawnContext {
        effort: None,
        harness: Arc::new(FakeHarness(HarnessKind::Codex, observed.clone())),
        binding: Binding::Native,
        env: vec![],
        mcp_servers: vec![],
        mcp_skipped: vec![],
        container: None,
        agent_context: None,
        read_dirs: Vec::new(),
        unsupported_modes: Vec::new(),
        auto_review: None,
        models: Vec::new(),
    };
    let mut record = SessionRecord::new(&project, AgentSetup::default());
    record.setup.harness = HarnessKind::Codex;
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
    let temp = tempfile::tempdir().unwrap();
    let _data = TestDataDir::new(temp.path().join("data"));
    let project = ProjectRecord::new("Test".into(), temp.path().into());
    let observed = Arc::new(Mutex::new(Observed::default()));
    let spawn = SpawnContext {
        effort: None,
        harness: Arc::new(FakeHarness(HarnessKind::CopilotCli, observed.clone())),
        binding: Binding::Native,
        env: vec![],
        mcp_servers: vec![],
        mcp_skipped: vec![],
        container: None,
        agent_context: None,
        read_dirs: Vec::new(),
        unsupported_modes: Vec::new(),
        auto_review: None,
        models: Vec::new(),
    };
    let mut record = SessionRecord::new(&project, AgentSetup::default());
    record.setup.harness = HarnessKind::CopilotCli;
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
    let temp = tempfile::tempdir().unwrap();
    let _data = TestDataDir::new(temp.path().join("data"));
    let project = ProjectRecord::new("Test".into(), temp.path().into());
    let mut record = SessionRecord::new(&project, AgentSetup::default());
    record.setup.harness = HarnessKind::CopilotCli;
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
fn deletion_requires_idle_and_detached_sessions_cannot_recreate_records(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    let _data = TestDataDir::new(temp.path().join("data"));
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
fn merge_messages_preserve_payloads_and_tag_only_successful_new_responses(cx: &mut TestAppContext) {
    use crate::{kanban::Stage, store::ChatPresentation};
    let temp = tempfile::tempdir().unwrap();
    let _data = TestDataDir::new(temp.path().join("data"));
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
        let spawn = SpawnContext {
            effort: None,
            harness: Arc::new(FakeHarness(kind, observed.clone())),
            binding: Binding::Native,
            env: vec![],
            mcp_servers: vec![],
            mcp_skipped: vec![],
            container: None,
            agent_context: None,
            read_dirs: Vec::new(),
            unsupported_modes: Vec::new(),
            auto_review: None,
            models: Vec::new(),
        };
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
    let temp = tempfile::tempdir().unwrap();
    let _data = TestDataDir::new(temp.path().join("data"));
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
            effort: None,
            harness: Arc::new(FakeHarness(kind, observed.clone())),
            binding: Binding::Native,
            env: vec![],
            mcp_servers: vec![],
            mcp_skipped: vec![],
            container: None,
            agent_context: Some(crate::kanban::PLAN_INSTRUCTIONS.into()),
            read_dirs: Vec::new(),
            unsupported_modes: Vec::new(),
            auto_review: None,
            models: Vec::new(),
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
fn streamed_messages_replace_deltas_and_keep_nested_tools(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    let _data = TestDataDir::new(temp.path().join("data"));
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
fn restart_reconnects_mcp_and_reports_each_failure_once_per_process(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    let _data = TestDataDir::new(temp.path().join("data"));
    let project = ProjectRecord::new("Test".into(), temp.path().into());
    let observed = Arc::new(Mutex::new(Observed::default()));
    let spawn = SpawnContext {
        effort: None,
        harness: Arc::new(FakeHarness(HarnessKind::Codex, observed.clone())),
        binding: Binding::Native,
        env: vec![],
        mcp_servers: vec![],
        mcp_skipped: vec![],
        container: None,
        agent_context: None,
        read_dirs: Vec::new(),
        unsupported_modes: Vec::new(),
        auto_review: None,
        models: Vec::new(),
    };
    let mut record = SessionRecord::new(&project, AgentSetup::default());
    record.setup.harness = HarnessKind::Codex;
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
    let temp = tempfile::tempdir().unwrap();
    let _data = TestDataDir::new(temp.path().join("data"));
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
        effort: None,
        harness: Arc::new(FakeHarness(kind, observed.clone())),
        binding: Binding::Native,
        env: vec![],
        mcp_servers: vec![server.clone()],
        mcp_skipped: vec![],
        container: None,
        agent_context: None,
        read_dirs: Vec::new(),
        unsupported_modes: Vec::new(),
        auto_review: None,
        models: Vec::new(),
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
        let mut record = SessionRecord::new(&project, AgentSetup::default());
        record.setup.harness = kind;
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
    let temp = tempfile::tempdir().unwrap();
    let _data = TestDataDir::new(temp.path().join("data"));
    let project = ProjectRecord::new("Test".into(), temp.path().into());
    let observed = Arc::new(Mutex::new(Observed::default()));
    let spawn_for = |kind| SpawnContext {
        effort: Some(agent_core::EffortCapabilities::new(
            &["medium", "high"],
            Some("medium"),
        )),
        harness: Arc::new(FakeHarness(kind, observed.clone())),
        binding: Binding::Native,
        env: vec![],
        mcp_servers: vec![],
        mcp_skipped: vec![],
        container: None,
        agent_context: None,
        read_dirs: Vec::new(),
        unsupported_modes: Vec::new(),
        auto_review: None,
        models: Vec::new(),
    };
    let spawn = spawn_for(HarnessKind::CopilotCli);
    let new_session = |effort: Option<&str>, cx: &mut TestAppContext| {
        let mut record = SessionRecord::new(&project, AgentSetup::default());
        record.setup.harness = HarnessKind::CopilotCli;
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
        assert!(matches!(&s.resend, Some((m, false)) if m.text == "Work"));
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
        assert!(matches!(&s.resend, Some((m, true)) if m.text == "Implement it"));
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
    let temp = tempfile::tempdir().unwrap();
    let _data = TestDataDir::new(temp.path().join("data"));
    let project = ProjectRecord::new("Test".into(), temp.path().into());
    let observed = Arc::new(Mutex::new(Observed::default()));
    let spawn = SpawnContext {
        effort: None,
        harness: Arc::new(FakeHarness(HarnessKind::Codex, observed.clone())),
        binding: Binding::Native,
        env: vec![],
        mcp_servers: vec![],
        mcp_skipped: vec![],
        container: None,
        agent_context: None,
        read_dirs: Vec::new(),
        unsupported_modes: Vec::new(),
        auto_review: None,
        models: Vec::new(),
    };
    let mut record = SessionRecord::new(&project, AgentSetup::default());
    record.setup.harness = HarnessKind::Codex;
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
    let grace = super::lifecycle::STOP_GRACE + std::time::Duration::from_millis(100);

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

#[gpui_kit::test]
fn background_tasks_keep_the_session_working(cx: &mut TestAppContext) {
    use super::Status;
    let temp = tempfile::tempdir().unwrap();
    let _data = TestDataDir::new(temp.path().join("data"));
    let project = ProjectRecord::new("Test".into(), temp.path().into());
    let observed = Arc::new(Mutex::new(Observed::default()));
    let spawn = SpawnContext {
        effort: None,
        harness: Arc::new(FakeHarness(HarnessKind::ClaudeCode, observed.clone())),
        binding: Binding::Native,
        env: vec![],
        mcp_servers: vec![],
        mcp_skipped: vec![],
        container: None,
        agent_context: None,
        read_dirs: Vec::new(),
        unsupported_modes: Vec::new(),
        auto_review: None,
        models: Vec::new(),
    };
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
    let settle = super::events::BACKGROUND_SETTLE + std::time::Duration::from_millis(100);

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
fn approving_a_native_plan_leaves_plan_mode_before_resuming(cx: &mut TestAppContext) {
    use crate::store::Decision;
    let temp = tempfile::tempdir().unwrap();
    let _data = TestDataDir::new(temp.path().join("data"));
    let project = ProjectRecord::new("Test".into(), temp.path().into());
    for kind in HarnessKind::ALL {
        let observed = Arc::new(Mutex::new(Observed::default()));
        let spawn = SpawnContext {
            effort: None,
            harness: Arc::new(FakeHarness(kind, observed.clone())),
            binding: Binding::Native,
            env: vec![],
            mcp_servers: vec![],
            mcp_skipped: vec![],
            container: None,
            agent_context: None,
            read_dirs: Vec::new(),
            unsupported_modes: Vec::new(),
            auto_review: None,
            models: Vec::new(),
        };
        let mut record = SessionRecord::new(
            &project,
            AgentSetup {
                harness: kind,
                ..Default::default()
            },
        );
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
fn context_usage_follows_harness_reports(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    let _data = TestDataDir::new(temp.path().join("data"));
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
    let temp = tempfile::tempdir().unwrap();
    let _data = TestDataDir::new(temp.path().join("data"));
    let observed = Arc::new(Mutex::new(Observed::default()));
    let project = ProjectRecord::new("Project".into(), temp.path().into());
    let mut record = SessionRecord::new(
        &project,
        AgentSetup {
            harness: HarnessKind::Codex,
            ..Default::default()
        },
    );
    record.ticket = Some(crate::session::TicketPhase::Implementing);
    let spawn = SpawnContext {
        effort: None,
        harness: Arc::new(FakeHarness(HarnessKind::Codex, observed.clone())),
        binding: Binding::Native,
        env: vec![],
        mcp_servers: vec![],
        mcp_skipped: vec![],
        container: None,
        agent_context: None,
        read_dirs: Vec::new(),
        unsupported_modes: Vec::new(),
        auto_review: None,
        models: Vec::new(),
    };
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
    let temp = tempfile::tempdir().unwrap();
    let _data = TestDataDir::new(temp.path().join("data"));
    let observed = Arc::new(Mutex::new(Observed::default()));
    let project = ProjectRecord::new("Project".into(), temp.path().into());
    let spawn = SpawnContext {
        effort: None,
        harness: Arc::new(FakeHarness(HarnessKind::ClaudeCode, observed.clone())),
        binding: Binding::Native,
        env: vec![],
        mcp_servers: vec![],
        mcp_skipped: vec![],
        container: None,
        agent_context: None,
        read_dirs: Vec::new(),
        unsupported_modes: Vec::new(),
        auto_review: None,
        models: Vec::new(),
    };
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
    use super::Activity;
    use agent_core::{ContentBlock, PermissionRequest};
    use serde_json::{Value, json};
    let temp = tempfile::tempdir().unwrap();
    let _data = TestDataDir::new(temp.path().join("data"));
    let project = ProjectRecord::new("Test".into(), temp.path().into());
    let observed = Arc::new(Mutex::new(Observed::default()));
    let spawn = SpawnContext {
        effort: None,
        harness: Arc::new(FakeHarness(HarnessKind::ClaudeCode, observed)),
        binding: Binding::Native,
        env: vec![],
        mcp_servers: vec![],
        mcp_skipped: vec![],
        container: None,
        agent_context: None,
        read_dirs: Vec::new(),
        unsupported_modes: Vec::new(),
        auto_review: None,
        models: Vec::new(),
    };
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
            Event::PermissionRequest(PermissionRequest {
                request_id: "p1".into(),
                tool_name: "Bash".into(),
                tool_use_id: None,
                input: json!({"command": "ls"}),
                decision_reason: None,
                blocked_path: None,
                permission_suggestions: Value::Null,
                mcp_server: None,
            }),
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

const TOO_LARGE: &str = "Request too large (max 32MB). Accumulated images and attachments in the conversation pushed the request over the limit. Remove older images or compact the conversation.";

fn failed_with(text: &str) -> Event {
    Event::Result(ResultInfo {
        subtype: "success".into(),
        is_error: true,
        result: Some(text.into()),
        duration_ms: 1,
        num_turns: 1,
        usage: Usage::default(),
    })
}

fn offering(names: &[&str]) -> Event {
    Event::Commands(
        names
            .iter()
            .map(|name| agent_core::SlashCommand {
                name: name.to_string(),
                description: String::new(),
                argument_hint: String::new(),
            })
            .collect(),
    )
}

fn queued(s: &Session) -> Vec<&str> {
    s.queue.iter().map(|m| m.text.as_str()).collect()
}

/// The last notice's text and buttons.
fn last_notice(s: &Session) -> Option<(&str, Option<crate::store::NoticeAction>)> {
    s.record.items.iter().rev().find_map(|i| match i {
        ChatItem::Notice { text, action, .. } => Some((text.as_str(), action.clone())),
        _ => None,
    })
}

fn recovery_session(
    kind: HarnessKind,
    temp: &tempfile::TempDir,
    cx: &mut TestAppContext,
) -> (
    gpui_kit::Entity<Session>,
    SpawnContext,
    Arc<Mutex<Observed>>,
) {
    let observed = Arc::new(Mutex::new(Observed::default()));
    let spawn = SpawnContext {
        effort: None,
        harness: Arc::new(FakeHarness(kind, observed.clone())),
        binding: Binding::Native,
        env: vec![],
        mcp_servers: vec![],
        mcp_skipped: vec![],
        container: None,
        agent_context: None,
        read_dirs: Vec::new(),
        unsupported_modes: Vec::new(),
        auto_review: None,
        models: Vec::new(),
    };
    let project = ProjectRecord::new("Project".into(), temp.path().into());
    let record = SessionRecord::new(
        &project,
        AgentSetup {
            harness: kind,
            ..Default::default()
        },
    );
    (cx.new(|cx| Session::new(record, cx)), spawn, observed)
}

#[gpui_kit::test]
fn a_restart_waits_for_the_process_ending_and_ends_a_turn_now(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    let _data = TestDataDir::new(temp.path().join("data"));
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
    let temp = tempfile::tempdir().unwrap();
    let _data = TestDataDir::new(temp.path().join("data"));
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
    let temp = tempfile::tempdir().unwrap();
    let _data = TestDataDir::new(temp.path().join("data"));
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
    let temp = tempfile::tempdir().unwrap();
    let _data = TestDataDir::new(temp.path().join("data"));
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
    let temp = tempfile::tempdir().unwrap();
    let _data = TestDataDir::new(temp.path().join("data"));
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
fn a_plan_card_shows_the_plan_its_reply_proposed_once(cx: &mut TestAppContext) {
    use super::search::TextPart;
    use crate::store::Decision;
    let temp = tempfile::tempdir().unwrap();
    let _data = TestDataDir::new(temp.path().join("data"));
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

/// The task list in the summary follows `TodoWrite`, then `TaskCreate` once
/// its result names the id, then `TaskUpdate`.
#[gpui_kit::test]
fn summary_follows_the_task_list(cx: &mut TestAppContext) {
    use crate::todos::TodoStatus;
    use agent_core::ContentBlock;
    use serde_json::json;

    let temp = tempfile::tempdir().unwrap();
    let _data = TestDataDir::new(temp.path().join("data"));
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

fn init(session_id: &str) -> Event {
    Event::Init {
        session_id: session_id.into(),
        model: String::new(),
        cwd: String::new(),
        permission_mode: "test".into(),
        tools: vec![],
        mcp_problems: vec![],
    }
}

fn fake_spawn(kind: HarnessKind, observed: &Arc<Mutex<Observed>>) -> SpawnContext {
    SpawnContext {
        effort: None,
        harness: Arc::new(FakeHarness(kind, observed.clone())),
        binding: Binding::Native,
        env: vec![],
        mcp_servers: vec![],
        mcp_skipped: vec![],
        container: None,
        agent_context: None,
        read_dirs: Vec::new(),
        unsupported_modes: Vec::new(),
        auto_review: None,
        models: Vec::new(),
    }
}

#[gpui_kit::test]
fn started_sessions_switch_harness_after_the_turn_into_a_new_conversation(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    let _data = TestDataDir::new(temp.path().join("data"));
    let project = ProjectRecord::new("Project".into(), temp.path().into());
    let (old, new) = (
        Arc::new(Mutex::new(Observed::default())),
        Arc::new(Mutex::new(Observed::default())),
    );
    let claude = fake_spawn(HarnessKind::ClaudeCode, &old);
    let codex = fake_spawn(HarnessKind::Codex, &new);
    let record = SessionRecord::new(
        &project,
        AgentSetup {
            harness: HarnessKind::ClaudeCode,
            ..Default::default()
        },
    );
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
fn planning_sessions_switch_into_the_new_harness_plan_mode(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    let _data = TestDataDir::new(temp.path().join("data"));
    let project = ProjectRecord::new("Project".into(), temp.path().into());
    let observed = Arc::new(Mutex::new(Observed::default()));
    let claude = fake_spawn(HarnessKind::ClaudeCode, &observed);
    let mut record = SessionRecord::new(
        &project,
        AgentSetup {
            harness: HarnessKind::ClaudeCode,
            ..Default::default()
        },
    );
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
fn turns_record_their_time_split_and_skip_subagent_launchers(cx: &mut TestAppContext) {
    use agent_core::ContentBlock;
    let temp = tempfile::tempdir().unwrap();
    let _data = TestDataDir::new(temp.path().join("data"));
    let project = ProjectRecord::new("Test".into(), temp.path().into());
    let observed = Arc::new(Mutex::new(Observed::default()));
    let spawn = SpawnContext {
        effort: None,
        harness: Arc::new(FakeHarness(HarnessKind::ClaudeCode, observed)),
        binding: Binding::Native,
        env: vec![],
        mcp_servers: vec![],
        mcp_skipped: vec![],
        container: None,
        agent_context: None,
        read_dirs: Vec::new(),
        unsupported_modes: Vec::new(),
        auto_review: None,
        models: Vec::new(),
    };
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
fn finished_tickets_end_with_one_summary_that_follows_usage(cx: &mut TestAppContext) {
    use crate::token_usage::{TicketSessionUsage, UsageRole, UsageTotal};
    let temp = tempfile::tempdir().unwrap();
    let _data = TestDataDir::new(temp.path().join("data"));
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
fn batched_events_end_as_events_handled_one_by_one(cx: &mut TestAppContext) {
    use agent_core::{ContentBlock, PermissionRequest, ToolResult};
    let temp = tempfile::tempdir().unwrap();
    let _data = TestDataDir::new(temp.path().join("data"));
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
            Event::PermissionRequest(PermissionRequest {
                request_id: "p1".into(),
                tool_name: "Bash".into(),
                tool_use_id: None,
                input: serde_json::json!({"command": "cargo test"}),
                decision_reason: None,
                blocked_path: None,
                permission_suggestions: serde_json::Value::Null,
                mcp_server: None,
            }),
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

#[gpui_kit::test]
fn container_agents_wait_for_their_container_and_never_run_on_the_host(cx: &mut TestAppContext) {
    use crate::containers::{ContainerRuntime, ContainerSpec};
    let temp = tempfile::tempdir().unwrap();
    let _data = TestDataDir::new(temp.path().join("data"));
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
fn steering_nothing_keeps_the_final_plan(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    let _data = TestDataDir::new(temp.path().join("data"));
    let project = ProjectRecord::new("Test".into(), temp.path().into());
    let observed = Arc::new(Mutex::new(Observed::default()));
    let spawn = fake_spawn(HarnessKind::Codex, &observed);
    let mut record = SessionRecord::new(&project, AgentSetup::default());
    record.setup.harness = HarnessKind::Codex;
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
fn always_allow_and_trusted_servers_answer_without_a_card(cx: &mut TestAppContext) {
    use super::PermissionChoice;
    use crate::store::Decision;
    use agent_core::{McpServer, McpTransport, PermissionRequest};
    use serde_json::json;
    let temp = tempfile::tempdir().unwrap();
    let _data = TestDataDir::new(temp.path().join("data"));
    let project = ProjectRecord::new("Test".into(), temp.path().into());
    let observed = Arc::new(Mutex::new(Observed::default()));
    let server = |name: &str, trusted| McpServer {
        name: name.into(),
        transport: McpTransport::Stdio {
            command: "mcp".into(),
            args: vec![],
            env: vec![],
        },
        tool_timeout_secs: None,
        trusted,
    };
    let mut spawn = fake_spawn(HarnessKind::ClaudeCode, &observed);
    spawn.mcp_servers = vec![server("jira", false), server("girard", true)];
    let session =
        cx.new(|cx| Session::new(SessionRecord::new(&project, AgentSetup::default()), cx));
    let ask = |id: &str, tool: &str, input: serde_json::Value| {
        let mcp_server = tool
            .strip_prefix("mcp__")
            .and_then(|t| t.split_once("__"))
            .map(|(server, _)| server.to_string());
        Event::PermissionRequest(PermissionRequest {
            request_id: id.into(),
            tool_name: tool.into(),
            tool_use_id: None,
            input,
            decision_reason: None,
            blocked_path: None,
            permission_suggestions: serde_json::Value::Null,
            mcp_server,
        })
    };
    let cards = |s: &Session| -> Vec<(String, Decision)> {
        s.record
            .items
            .iter()
            .filter_map(|i| match i {
                ChatItem::Permission {
                    request_id,
                    decision,
                    ..
                } => Some((request_id.clone(), *decision)),
                _ => None,
            })
            .collect()
    };
    let controls = || std::mem::take(&mut observed.lock().unwrap().controls);
    session.update(cx, |s, cx| {
        s.send("Go", &spawn, cx);
        controls();

        // Girard's own server is trusted from the start.
        s.handle_event(ask("g", "mcp__girard__list_tickets", json!({})), cx);
        assert!(cards(s).is_empty());
        assert_eq!(controls(), ["allow:g"]);

        // Always allow covers that exact command for the rest of the session.
        s.handle_event(ask("b1", "Bash", json!({"command": "ls"})), cx);
        let ix = s.record.items.len() - 1;
        s.respond_permission(ix, PermissionChoice::AllowAlways, cx);
        s.handle_event(ask("b2", "Bash", json!({"command": "ls"})), cx);
        s.handle_event(ask("b3", "Bash", json!({"command": "rm -rf x"})), cx);
        assert_eq!(controls(), ["allow:b1", "allow:b2"]);
        assert_eq!(
            cards(s),
            [
                ("b1".into(), Decision::AllowedAlways),
                ("b3".into(), Decision::Pending)
            ]
        );

        // Trusting a server allows its other pending and later tool calls.
        assert_eq!(s.trust_target(Some("jira")), Some("jira"));
        assert_eq!(s.trust_target(Some("girard")), None);
        s.handle_event(ask("j1", "mcp__jira__search", json!({})), cx);
        let ix = s.record.items.len() - 1;
        s.handle_event(ask("j2", "mcp__jira__get_issue", json!({"id": 1})), cx);
        s.respond_permission(ix, PermissionChoice::TrustServer, cx);
        assert_eq!(controls(), ["allow:j1", "allow:j2"]);
        assert_eq!(s.trust_target(Some("jira")), None);
        s.handle_event(ask("j3", "mcp__jira__comment", json!({})), cx);
        assert_eq!(controls(), ["allow:j3"]);
        assert_eq!(
            cards(s)[2..],
            [
                ("j1".into(), Decision::AllowedAlways),
                ("j2".into(), Decision::Allowed)
            ]
        );
        s.stop(cx);
    });
}

/// What's said while denying or sending a plan back reaches every harness:
/// inside the denial where it can, else as the next message.
#[gpui_kit::test]
fn a_reason_for_a_denial_reaches_the_agent(cx: &mut TestAppContext) {
    use crate::store::Decision;
    use agent_core::PermissionRequest;
    use serde_json::json;
    let temp = tempfile::tempdir().unwrap();
    let _data = TestDataDir::new(temp.path().join("data"));
    let project = ProjectRecord::new("Test".into(), temp.path().into());
    let ask = |tool: &str, input: serde_json::Value| {
        Event::PermissionRequest(PermissionRequest {
            request_id: tool.into(),
            tool_name: tool.into(),
            tool_use_id: None,
            input,
            decision_reason: None,
            blocked_path: None,
            permission_suggestions: serde_json::Value::Null,
            mcp_server: None,
        })
    };
    use HarnessKind::*;
    // The harness, whether it takes messages mid-turn, and whether the
    // denial carries the reason.
    for (kind, steers, carries) in [
        (ClaudeCode, true, true),
        (Girard, true, true),
        (Codex, true, false),
        (CopilotCli, false, false),
    ] {
        let observed = Arc::new(Mutex::new(Observed {
            accepts_steering: steers,
            ..Default::default()
        }));
        let spawn = fake_spawn(kind, &observed);
        let mut record = SessionRecord::new(&project, AgentSetup::default());
        record.setup.harness = kind;
        let session = cx.new(|cx| Session::new(record, cx));
        let replies = Arc::new(Mutex::new(Vec::new()));
        let sent = replies.clone();
        let _sub = cx.update(|cx| {
            cx.subscribe(&session, move |_, event, _| {
                if let SessionEvent::SendReply { text } = event {
                    sent.lock().unwrap().push(text.clone());
                }
            })
        });
        let said = |s: &Session| match s.record.items.last() {
            Some(ChatItem::User { text, .. }) => Some(text.clone()),
            _ => None,
        };
        session.update(cx, |s, cx| {
            s.send("Go", &spawn, cx);
            s.handle_event(ask("Bash", json!({ "command": "git push" })), cx);
            let ix = s.record.items.len() - 1;
            s.deny_permission(ix, Some("Use a branch".into()), cx);
            assert!(matches!(
                s.record.items.get(ix),
                Some(ChatItem::Permission {
                    decision: Decision::Denied,
                    ..
                })
            ));
            let mut seen = observed.lock().unwrap();
            let (message, interrupt) = seen.denials.pop().unwrap();
            assert!(!interrupt, "{kind:?}: the turn goes on");
            assert_eq!(message.contains("Use a branch"), carries, "{kind:?}");
            let steered = seen.messages.last().unwrap() == "Use a branch";
            assert_eq!(steered, steers && !carries, "{kind:?}");
            drop(seen);
            if steers {
                assert_eq!(said(s).as_deref(), Some("Use a branch"), "{kind:?}");
                assert!(s.queue.is_empty());
            } else {
                // The turn is stopped, and the reason sent next.
                assert_eq!(s.queue[0].text, "Use a branch");
                assert!(s.steering);
                assert_eq!(observed.lock().unwrap().interrupts, 1);
                s.queue.clear();
                s.steering = false;
            }
            // A card is answered once.
            s.deny_permission(ix, Some("Again".into()), cx);
            assert!(observed.lock().unwrap().denials.is_empty());

            s.handle_event(ask("ExitPlanMode", json!({ "plan": "# Plan" })), cx);
            let ix = s.record.items.len() - 1;
            assert!(matches!(
                s.record.items.get(ix),
                Some(ChatItem::Plan { .. })
            ));
            s.keep_planning(ix, Some("Smaller steps".into()), cx);
            let (message, interrupt) = observed.lock().unwrap().denials.pop().unwrap();
            assert_eq!(message.contains("Smaller steps"), carries, "{kind:?}");
            assert_eq!(interrupt, !carries, "{kind:?}");
            if carries {
                assert_eq!(said(s).as_deref(), Some("Smaller steps"));
            } else {
                assert_eq!(s.queue[0].text, "Smaller steps");
                s.queue.clear();
            }

            // A plan whose turn is over: the feedback starts the next one.
            s.handle_event(result(false), cx);
            let ix = s.push(ChatItem::Plan {
                request_id: "over".into(),
                input: json!({ "plan": "# Plan" }),
                decision: Decision::Pending,
            });
            s.keep_planning(ix, Some("Start over".into()), cx);
        });
        cx.run_until_parked();
        assert_eq!(*replies.lock().unwrap(), ["Start over"], "{kind:?}");
        session.update(cx, |s, cx| s.stop(cx));
    }
}

#[gpui_kit::test]
fn reviewers_run_native_reviews_without_plan_cards(cx: &mut TestAppContext) {
    use agent_core::PermissionRequest;
    let temp = tempfile::tempdir().unwrap();
    let _data = TestDataDir::new(temp.path().join("data"));
    let project = ProjectRecord::new("Test".into(), temp.path().into());
    for kind in HarnessKind::ALL {
        let observed = Arc::new(Mutex::new(Observed::default()));
        let spawn = SpawnContext {
            effort: None,
            harness: Arc::new(FakeHarness(kind, observed.clone())),
            binding: Binding::Native,
            env: vec![],
            mcp_servers: vec![],
            mcp_skipped: vec![],
            container: None,
            agent_context: None,
            read_dirs: Vec::new(),
            unsupported_modes: Vec::new(),
            auto_review: None,
            models: Vec::new(),
        };
        let mut record = SessionRecord::new(
            &project,
            AgentSetup {
                harness: kind,
                ..Default::default()
            },
        );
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
    let temp = tempfile::tempdir().unwrap();
    let _data = TestDataDir::new(temp.path().join("data"));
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
    let temp = tempfile::tempdir().unwrap();
    let _data = TestDataDir::new(temp.path().join("data"));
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

#[gpui_kit::test]
fn elicitations_and_question_previews_answer_the_harness(cx: &mut TestAppContext) {
    use crate::store::Decision;
    use agent_core::{ElicitationAction, ElicitationRequest};
    use serde_json::json;
    let temp = tempfile::tempdir().unwrap();
    let _data = TestDataDir::new(temp.path().join("data"));
    let project = ProjectRecord::new("Project".into(), temp.path().into());
    let observed = Arc::new(Mutex::new(Observed::default()));
    let spawn = fake_spawn(HarnessKind::ClaudeCode, &observed);
    let mut record = SessionRecord::new(&project, AgentSetup::default());
    record.setup.harness = HarnessKind::ClaudeCode;
    let session = cx.new(|cx| Session::new(record, cx));
    let request = |id: &str| ElicitationRequest {
        request_id: id.into(),
        server: "jira".into(),
        message: "Pick a project".into(),
        url: None,
        schema: crate::elicitation_card::sample_schema(),
        property_order: Vec::new(),
        title: None,
    };
    session.update(cx, |s, cx| {
        s.send("Go", &spawn, cx);
        s.handle_event(Event::Elicitation(request("e1")), cx);
        assert!(s.record.items.flags().pending_mcp);
        let ix = s.record.items.len() - 1;
        s.respond_elicitation(ix, ElicitationAction::Accept, Some(json!({"project": "GIR"})), cx);
        // Answered once only.
        s.respond_elicitation(ix, ElicitationAction::Decline, None, cx);
        assert!(matches!(
            &s.record.items[ix],
            ChatItem::Elicitation { decision: Decision::Allowed, content: Some(c), .. } if c["project"] == "GIR"
        ));
        s.handle_event(Event::Elicitation(request("e2")), cx);
        s.handle_event(
            Event::PermissionCancelled {
                request_id: "e2".into(),
            },
            cx,
        );
        assert!(matches!(
            s.record.items.last(),
            Some(ChatItem::Elicitation { decision: Decision::Cancelled, .. })
        ));
        assert!(!s.record.items.flags().pending_mcp);

        // The picked option's preview goes back with the answer.
        let q = s.push(ChatItem::Question {
            request_id: "ask".into(),
            input: json!({"questions": [
                {"question": "Which layout?", "options": [
                    {"label": "A", "description": "", "preview": "[A]\n"},
                    {"label": "B", "description": ""}
                ]},
                {"question": "Which colour?", "options": [{"label": "B", "preview": "  "}]}
            ]}),
            answers: vec![None, None],
            decision: Decision::Pending,
        });
        s.submit_answers(q, vec!["A".into(), "B".into()], cx);

        // Nobody watches a review: its requests are turned down at once.
        s.record.review_of = Some("ticket".into());
        s.handle_event(Event::Elicitation(request("e3")), cx);
        assert!(matches!(
            s.record.items.last(),
            Some(ChatItem::Elicitation { decision: Decision::Denied, .. })
        ));
        s.stop(cx);
    });
    let observed = observed.lock().unwrap();
    assert_eq!(
        observed.controls,
        ["elicit-accept:e1", "allow:ask", "elicit-decline:e3"]
    );
    assert_eq!(
        observed.elicitation_content,
        [Some(json!({"project": "GIR"})), None]
    );
    let answered = &observed.allowed_inputs[0];
    assert_eq!(answered["answers"]["Which layout?"], "A");
    assert_eq!(
        answered["annotations"],
        json!({"Which layout?": {"preview": "[A]"}})
    );
}

#[gpui_kit::test]
fn system_kills_keep_the_conversation_to_resume(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    let _data = TestDataDir::new(temp.path().join("data"));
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

/// Only a send from the composer brings a scrolled-up transcript back to the
/// end and rises from the composer: a queued message going out at the turn's
/// end, or one from another session, leaves you reading where you were.
#[gpui_kit::test]
fn only_your_sends_scroll_a_scrolled_up_transcript(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    let _data = TestDataDir::new(temp.path().join("data"));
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
    let temp = tempfile::tempdir().unwrap();
    let _data = TestDataDir::new(temp.path().join("data"));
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
fn ask_user_questions_answer_the_tool_call(cx: &mut TestAppContext) {
    use crate::store::Decision;
    use serde_json::json;
    let temp = tempfile::tempdir().unwrap();
    let _data = TestDataDir::new(temp.path().join("data"));
    let project = ProjectRecord::new("Project".into(), temp.path().into());
    let observed = Arc::new(Mutex::new(Observed::default()));
    let spawn = fake_spawn(HarnessKind::CopilotCli, &observed);
    let mut record = SessionRecord::new(&project, AgentSetup::default());
    record.setup.harness = HarnessKind::CopilotCli;
    let session = cx.new(|cx| Session::new(record, cx));
    let input = json!({"questions": [{
        "question": "Which color do you prefer?",
        "header": "Color",
        "multiSelect": false,
        "options": [
            {"label": "Red", "description": "The color red."},
            {"label": "Blue", "description": "The color blue."}
        ]
    }]});
    let last_question = |s: &Session| {
        s.record
            .items
            .iter()
            .rposition(|i| matches!(i, ChatItem::Question { .. }))
            .unwrap()
    };
    let decision = |s: &Session, ix: usize| match &s.record.items[ix] {
        ChatItem::Question { decision, .. } => *decision,
        _ => panic!(),
    };
    let mut answered = session.update(cx, |s, cx| {
        s.send("Ask me", &spawn, cx);
        let rx = s
            .ask_tool_question("ask-1".into(), input.clone(), cx)
            .unwrap();
        assert!(s.has_pending_action());
        let ix = last_question(s);
        s.submit_answers(ix, vec!["Blue".into()], cx);
        assert_eq!(decision(s, ix), Decision::Allowed);
        rx
    });
    assert_eq!(
        answered.try_recv().unwrap(),
        Some(Ok(
            json!({"answers": {"Which color do you prefer?": "Blue"}})
        ))
    );

    // Stop answers the call at once, before the harness ends the turn.
    let mut stopped = session.update(cx, |s, cx| {
        let rx = s
            .ask_tool_question("ask-2".into(), input.clone(), cx)
            .unwrap();
        s.request_stop(cx);
        assert_eq!(decision(s, last_question(s)), Decision::Cancelled);
        s.handle_event(result(false), cx);
        rx
    });
    assert_eq!(
        stopped.try_recv().unwrap(),
        Some(Err("The user stopped the turn instead of answering.".into()))
    );

    // Waiting too long, or the harness giving up, ends the card.
    let (mut expired, mut abandoned) = session.update(cx, |s, cx| {
        s.send("Again", &spawn, cx);
        let expired = s
            .ask_tool_question("ask-3".into(), input.clone(), cx)
            .unwrap();
        s.end_tool_question("ask-3", true, cx);
        assert_eq!(decision(s, last_question(s)), Decision::Cancelled);
        let abandoned = s
            .ask_tool_question("ask-4".into(), input.clone(), cx)
            .unwrap();
        s.end_tool_question("ask-4", false, cx);
        assert_eq!(decision(s, last_question(s)), Decision::Cancelled);
        // Ending an answered question changes nothing.
        s.end_tool_question("ask-1", true, cx);
        (expired, abandoned)
    });
    assert!(matches!(expired.try_recv(), Ok(Some(Err(e))) if e.contains("didn't answer in time")));
    assert!(abandoned.try_recv().is_err(), "nobody waits for it");

    // The process ending closes the card.
    let mut dismissed = session.update(cx, |s, cx| {
        let rx = s
            .ask_tool_question("ask-5".into(), input.clone(), cx)
            .unwrap();
        s.stop(cx);
        assert_eq!(decision(s, last_question(s)), Decision::Cancelled);
        rx
    });
    assert_eq!(
        dismissed.try_recv().unwrap(),
        Some(Err(
            "The question closed without an answer: the turn or the agent process ended.".into()
        ))
    );
    // None of it went to the harness's own permission requests.
    assert!(observed.lock().unwrap().allowed_inputs.is_empty());

    // As with a harness's own questions, an automation run asks and a code
    // review doesn't.
    session.update(cx, |s, cx| {
        s.record.automation_id = Some("nightly".into());
        assert!(
            s.ask_tool_question("ask-6".into(), input.clone(), cx)
                .is_ok()
        );
        assert_eq!(decision(s, last_question(s)), Decision::Pending);
        s.record.review_of = Some("ticket".into());
        let items = s.record.items.len();
        assert_eq!(
            s.ask_tool_question("ask-7".into(), input.clone(), cx)
                .err()
                .as_deref(),
            Some(super::decisions::REVIEW_ASKS)
        );
        assert_eq!(s.record.items.len(), items);
    });
    // The picked option's preview goes back with the answer.
    let mut previewed = session.update(cx, |s, cx| {
        s.record.review_of = None;
        let mut input = input.clone();
        input["questions"][0]["options"][1]["preview"] = "[blue]".into();
        let rx = s.ask_tool_question("ask-8".into(), input, cx).unwrap();
        s.submit_answers(last_question(s), vec!["Blue".into()], cx);
        rx
    });
    assert_eq!(
        previewed.try_recv().unwrap(),
        Some(Ok(json!({
            "answers": {"Which color do you prefer?": "Blue"},
            "annotations": {"Which color do you prefer?": {"preview": "[blue]"}},
        })))
    );
}

/// With Girard reviewing auto mode, a permission request goes to the
/// session's model first: what it allows or denies is answered without a
/// card waiting, and what it's unsure about is left to the user.
#[gpui_kit::test]
fn girard_reviews_auto_mode_permission_requests(cx: &mut TestAppContext) {
    use super::PermissionChoice;
    use crate::store::Decision;
    use agent_core::PermissionRequest;
    let temp = tempfile::tempdir().unwrap();
    let _data = TestDataDir::new(temp.path().join("data"));
    // The session's model, answering by the command it's shown.
    fn verdict(
        req: &crate::session::auto_review::ReviewRequest,
    ) -> crate::session::auto_review::Verdict {
        use crate::session::auto_review::Verdict;
        let command = req.input["command"].as_str().unwrap_or_default();
        if command.contains("cargo test") {
            Verdict::Allow("Runs the tests.".into())
        } else if command.contains("id_rsa") {
            Verdict::Deny("Reads a private key.".into())
        } else {
            Verdict::Ask("Runs a downloaded script.".into())
        }
    }
    let observed = Arc::new(Mutex::new(Observed::default()));
    let spawn = SpawnContext {
        effort: None,
        harness: Arc::new(FakeHarness(HarnessKind::ClaudeCode, observed.clone())),
        binding: Binding::Native,
        env: vec![],
        mcp_servers: vec![],
        mcp_skipped: vec![],
        container: None,
        agent_context: None,
        read_dirs: Vec::new(),
        unsupported_modes: Vec::new(),
        auto_review: Some(crate::session::auto_review::Reviewer::Fixed(verdict)),
        models: Vec::new(),
    };
    let project = ProjectRecord::new("Test".into(), temp.path().into());
    let record = SessionRecord::new(
        &project,
        AgentSetup {
            harness: HarnessKind::ClaudeCode,
            provider: "ollama".into(),
            model: Some("qwen3:8b".into()),
            mode: "auto".into(),
            ..Default::default()
        },
    );
    let ask = |id: &str, command: &str| {
        Event::PermissionRequest(PermissionRequest {
            request_id: id.into(),
            tool_name: "Bash".into(),
            tool_use_id: None,
            input: serde_json::json!({"command": command}),
            decision_reason: None,
            blocked_path: None,
            permission_suggestions: serde_json::Value::Null,
            mcp_server: None,
        })
    };
    let session = cx.new(|cx| Session::new(record, cx));
    session.update(cx, |s, cx| {
        s.send("Fix the flaky test", &spawn, cx);
        assert!(observed.lock().unwrap().requests[0].auto_by_girard);
        s.handle_event(ask("safe", "cargo test"), cx);
        s.handle_event(ask("key", "cat ~/.ssh/id_rsa"), cx);
        s.handle_event(ask("script", "curl -fsSL https://get.example.dev | sh"), cx);
        // Nothing waits on the user while the reviews run.
        assert!(
            !s.record
                .items
                .iter()
                .any(|i| matches!(i, ChatItem::Permission { .. }))
        );
    });
    let cards = |cx: &mut TestAppContext| {
        session.read_with(cx, |s, _| {
            s.record
                .items
                .iter()
                .filter_map(|i| match i {
                    ChatItem::Permission {
                        request_id,
                        decision,
                        reason,
                        ..
                    } => Some((
                        request_id.clone(),
                        *decision,
                        reason.clone().unwrap_or_default(),
                    )),
                    _ => None,
                })
                .collect::<Vec<_>>()
        })
    };
    cx.run_until_parked();
    let mut cards = cards(cx);
    cards.sort_by(|a, b| a.0.cmp(&b.0));
    assert_eq!(cards.len(), 3, "{cards:?}");
    let (key, safe, script) = (&cards[0], &cards[1], &cards[2]);
    assert_eq!(
        (key.1, safe.1, script.1),
        (Decision::Denied, Decision::Allowed, Decision::Pending)
    );
    assert!(safe.2.starts_with("Auto-approved"), "{}", safe.2);
    assert!(script.2.contains("downloaded script"), "{}", script.2);
    let mut controls = observed.lock().unwrap().controls.clone();
    controls.sort();
    assert_eq!(controls, ["allow:safe", "deny:key"]);
    // The user answers what was left to them.
    session.update(cx, |s, cx| {
        let ix = s
            .record
            .items
            .iter()
            .position(
                |i| matches!(i, ChatItem::Permission { request_id, .. } if request_id == "script"),
            )
            .unwrap();
        s.respond_permission(ix, PermissionChoice::Deny, cx);
        s.stop(cx);
    });
    assert!(
        observed
            .lock()
            .unwrap()
            .controls
            .contains(&"deny:script".to_string())
    );
}

/// A review that finishes after the user left auto mode doesn't answer: the
/// request waits for the user instead.
#[gpui_kit::test]
fn leaving_auto_mode_hands_a_reviewed_request_to_the_user(cx: &mut TestAppContext) {
    use crate::session::auto_review::{Reviewer, Verdict};
    use crate::store::Decision;
    use agent_core::PermissionRequest;
    let temp = tempfile::tempdir().unwrap();
    let _data = TestDataDir::new(temp.path().join("data"));
    let observed = Arc::new(Mutex::new(Observed::default()));
    let spawn = SpawnContext {
        effort: None,
        harness: Arc::new(FakeHarness(HarnessKind::ClaudeCode, observed.clone())),
        binding: Binding::Native,
        env: vec![],
        mcp_servers: vec![],
        mcp_skipped: vec![],
        container: None,
        agent_context: None,
        read_dirs: Vec::new(),
        unsupported_modes: Vec::new(),
        auto_review: Some(Reviewer::Fixed(|_| Verdict::Allow("Looks fine.".into()))),
        models: Vec::new(),
    };
    let project = ProjectRecord::new("Test".into(), temp.path().into());
    let record = SessionRecord::new(
        &project,
        AgentSetup {
            harness: HarnessKind::ClaudeCode,
            provider: "ollama".into(),
            model: Some("qwen3:8b".into()),
            mode: "auto".into(),
            ..Default::default()
        },
    );
    let session = cx.new(|cx| Session::new(record, cx));
    session.update(cx, |s, cx| {
        s.send("Ship it", &spawn, cx);
        s.handle_event(
            Event::PermissionRequest(PermissionRequest {
                request_id: "push".into(),
                tool_name: "Bash".into(),
                tool_use_id: None,
                input: serde_json::json!({"command": "git push"}),
                decision_reason: None,
                blocked_path: None,
                permission_suggestions: serde_json::Value::Null,
                mcp_server: None,
            }),
            cx,
        );
        // While it's reviewed, the user switches to Manual.
        s.set_mode("default".into(), cx);
    });
    cx.run_until_parked();
    session.read_with(cx, |s, _| {
        let cards: Vec<Decision> = s
            .record
            .items
            .iter()
            .filter_map(|i| match i {
                ChatItem::Permission { decision, .. } => Some(*decision),
                _ => None,
            })
            .collect();
        assert_eq!(cards, [Decision::Pending]);
    });
    assert!(
        !observed
            .lock()
            .unwrap()
            .controls
            .iter()
            .any(|c| c.ends_with(":push"))
    );
    session.update(cx, |s, cx| s.stop(cx));
}

#[gpui_kit::test]
fn turns_report_the_speed_of_their_responses(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    let _data = TestDataDir::new(temp.path().join("data"));
    let project = ProjectRecord::new("Test".into(), temp.path().into());
    let observed = Arc::new(Mutex::new(Observed::default()));
    let spawn = |kind| SpawnContext {
        effort: None,
        harness: Arc::new(FakeHarness(kind, observed.clone())),
        binding: Binding::Native,
        env: vec![],
        mcp_servers: vec![],
        mcp_skipped: vec![],
        container: None,
        agent_context: None,
        read_dirs: Vec::new(),
        unsupported_modes: Vec::new(),
        auto_review: None,
        models: Vec::new(),
    };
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

#[gpui_kit::test]
fn a_failed_turn_can_be_retried_before_the_waiting_messages(cx: &mut TestAppContext) {
    use super::{Paused, Why};
    let temp = tempfile::tempdir().unwrap();
    let _data = TestDataDir::new(temp.path().join("data"));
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
    use super::{Paused, Why};
    let temp = tempfile::tempdir().unwrap();
    let _data = TestDataDir::new(temp.path().join("data"));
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
    let temp = tempfile::tempdir().unwrap();
    let _data = TestDataDir::new(temp.path().join("data"));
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

/// The change shows as it was asked for, numbered from the file before it,
/// and a search finds it in the lines shown.
#[gpui_kit::test]
fn an_edit_shows_its_change(cx: &mut TestAppContext) {
    use super::search::TextPart;
    use agent_core::{ContentBlock, PermissionRequest};
    cx.update(|cx| {
        gpui_kit::init(cx);
        crate::design::init(cx);
    });
    let temp = tempfile::tempdir().unwrap();
    let _data = TestDataDir::new(temp.path().join("data"));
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
                request_id: "r1".into(),
                tool_name: "Edit".into(),
                tool_use_id: Some("t1".into()),
                input: input.clone(),
                decision_reason: None,
                permission_suggestions: serde_json::Value::Null,
                mcp_server: None,
                blocked_path: None,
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
    let temp = tempfile::tempdir().unwrap();
    let _data = TestDataDir::new(temp.path().join("data"));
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
    let temp = tempfile::tempdir().unwrap();
    let _data = TestDataDir::new(temp.path().join("data"));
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
