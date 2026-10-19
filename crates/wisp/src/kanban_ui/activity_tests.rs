use super::{ActivitySignals, TicketActivity, resolve_activity, retry_merge_block_reason};
use crate::{
    kanban::Stage,
    session::Session,
    store::{self, AgentSetup, ProjectRecord, SessionRecord},
};
use gpui_kit::{AppContext as _, TestAppContext};

#[gpui_kit::test]
fn ticket_activity_tracks_session_requests(cx: &mut TestAppContext) {
    use store::{ChatItem, Decision};
    let project = ProjectRecord::new("Preview".into(), "/tmp".into());
    let mut record = SessionRecord::new(&project, AgentSetup::default());
    record.ticket = Some(crate::session::TicketPhase::Planning);
    record.final_plan = Some("Approved implementation outline".into());
    let session = cx.new(|cx| Session::new(record, cx));
    session.update(cx, |s, _| {
        let activity = |s: &Session| {
            resolve_activity(
                Stage::Planning,
                true,
                &ActivitySignals::from_session(Some(s)),
            )
        };
        assert_eq!(activity(s), TicketActivity::Ready);
        s.record.items.push(ChatItem::Plan {
            request_id: "plan".into(),
            input: serde_json::json!({}),
            decision: Decision::Pending,
        });
        assert_eq!(activity(s), TicketActivity::Ready);
        for request in [
            ChatItem::Question {
                request_id: "question".into(),
                input: serde_json::json!({}),
                answers: vec![],
                decision: Decision::Pending,
            },
            ChatItem::Permission {
                request_id: "permission".into(),
                tool_name: "shell".into(),
                input: serde_json::json!({}),
                reason: None,
                suggestions: serde_json::json!([]),
                decision: Decision::Pending,
            },
        ] {
            s.record.items.push(request);
            assert_eq!(activity(s), TicketActivity::Waiting);
            s.record.items.pop();
            assert_eq!(activity(s), TicketActivity::Ready);
        }
        s.record.items.clear();
        s.queue.push("One more requirement".into());
        assert_eq!(activity(s), TicketActivity::Idle);
        s.queue.clear();
        assert_eq!(activity(s), TicketActivity::Ready);
    });
}

#[test]
fn ticket_activity_readiness_and_precedence() {
    use TicketActivity::*;
    let mut s = ActivitySignals::default();
    assert_eq!(resolve_activity(Stage::Todo, false, &s), Idle);
    assert_eq!(resolve_activity(Stage::InProgress, true, &s), Idle);
    s.session_present = true;
    assert_eq!(resolve_activity(Stage::InProgress, false, &s), Idle);
    assert_eq!(resolve_activity(Stage::InProgress, true, &s), Ready);
    assert_eq!(resolve_activity(Stage::Planning, true, &s), Idle);
    s.plan_ready = true;
    assert_eq!(resolve_activity(Stage::Planning, true, &s), Ready);
    s.busy = true;
    s.needs_input = true; // Native plan approval holds the harness open.
    assert_eq!(resolve_activity(Stage::Planning, true, &s), Ready);
    s.pending_action = true; // A question or permission supersedes the plan.
    assert_eq!(resolve_activity(Stage::Planning, true, &s), Waiting);
    s.error = true;
    assert_eq!(resolve_activity(Stage::Planning, true, &s), Waiting);
    s.operation = true; // An active retry supersedes stale errors/input.
    assert_eq!(resolve_activity(Stage::Planning, true, &s), Working);
    assert_eq!(resolve_activity(Stage::Done, true, &s), Done);
    s.operation = false;
    s.pending_action = false;
    assert_eq!(resolve_activity(Stage::Planning, true, &s), Error);
    s.plan_ready = false;
    // A harness held open for a plan decision is not executing work.
    assert_eq!(resolve_activity(Stage::Planning, true, &s), Error);
    s.needs_input = false;
    assert_eq!(resolve_activity(Stage::Planning, true, &s), Working);
    s.needs_input = true;
    s.busy = false;
    assert_eq!(resolve_activity(Stage::Planning, true, &s), Error);
    s.error = false;
    assert_eq!(resolve_activity(Stage::Planning, true, &s), Waiting);
    s.busy = true;
    assert_eq!(resolve_activity(Stage::Planning, true, &s), Waiting);
    assert_eq!(resolve_activity(Stage::InProgress, true, &s), Waiting);
}

#[test]
fn ticket_activity_blockers_and_merge_readiness() {
    use TicketActivity::*;
    for stage in [Stage::Planning, Stage::InProgress, Stage::Merge] {
        let mut s = ActivitySignals {
            session_present: true,
            plan_ready: true,
            merge_ready: true,
            ..Default::default()
        };
        assert_eq!(resolve_activity(stage, true, &s), Ready);
        s.queued = true;
        assert_eq!(resolve_activity(stage, true, &s), Idle);
        s.queued = false;
        s.blocked = true; // Orchestrator, another merge, or session preparation.
        assert_eq!(resolve_activity(stage, true, &s), Idle);
        s.error = true; // Includes global workflow failures.
        assert_eq!(resolve_activity(stage, true, &s), Error);
        s.operation = true;
        assert_eq!(resolve_activity(stage, true, &s), Working);
    }
    let s = ActivitySignals {
        session_present: true,
        ..Default::default()
    };
    assert_eq!(resolve_activity(Stage::Merge, true, &s), Idle);
    assert_eq!(resolve_activity(Stage::Todo, true, &s), Idle);
}

#[gpui_kit::test]
fn retry_merge_blocked_while_merge_runs(cx: &mut TestAppContext) {
    use store::{ChatItem, Decision};
    let project = ProjectRecord::new("Preview".into(), "/tmp".into());
    let mut record = SessionRecord::new(&project, AgentSetup::default());
    record.ticket = Some(crate::session::TicketPhase::Merging);
    let session = cx.new(|cx| Session::new(record, cx));
    session.update(cx, |s, _| {
        let operation = Some("Wait for the ticket operation to finish");
        let merge = Some("Wait for the merge to finish");
        let orchestrator = Some("Wait for the Orchestrator and other merges to finish");
        assert_eq!(retry_merge_block_reason(false, Some(s), false), None);
        assert_eq!(retry_merge_block_reason(false, None, false), None);
        assert_eq!(retry_merge_block_reason(true, Some(s), true), operation);
        assert_eq!(retry_merge_block_reason(false, Some(s), true), orchestrator);
        s.queue.push("One more requirement".into());
        assert_eq!(retry_merge_block_reason(false, Some(s), true), merge);
        s.queue.clear();
        s.workflow_running = true;
        assert_eq!(retry_merge_block_reason(false, Some(s), false), merge);
        s.workflow_running = false;
        s.record.items.push(ChatItem::Question {
            request_id: "question".into(),
            input: serde_json::json!({}),
            answers: vec![],
            decision: Decision::Pending,
        });
        assert_eq!(retry_merge_block_reason(false, Some(s), false), merge);
        s.record.items.clear();
        assert_eq!(retry_merge_block_reason(false, Some(s), false), None);
    });
}
