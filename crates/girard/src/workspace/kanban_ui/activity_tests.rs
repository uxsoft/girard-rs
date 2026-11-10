use super::{
    ActionSignals, ActivitySignals, CardAction, TicketActivity, card_actions, resolve_activity,
    retry_merge_block_reason, review_activity,
};
use crate::{
    kanban::{Review, ReviewStatus, Stage, Ticket},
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
                mcp_server: None,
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
        // Background work between turns isn't done yet.
        let implementing = |s: &Session| {
            resolve_activity(
                Stage::InProgress,
                true,
                &ActivitySignals::from_session(Some(s)),
            )
        };
        assert_eq!(implementing(s), TicketActivity::Ready);
        s.preview_background_tasks(vec![agent_core::BackgroundTask {
            id: "t".into(),
            kind: "local_agent".into(),
            description: "Review the diff".into(),
        }]);
        assert_eq!(implementing(s), TicketActivity::Working);
        // A failed turn shows, though the background work goes on.
        s.preview_status(crate::session::Status::Error);
        assert_eq!(implementing(s), TicketActivity::Error);
        s.preview_status(crate::session::Status::Idle);
        s.preview_background_tasks(Vec::new());
        assert_eq!(implementing(s), TicketActivity::Ready);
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
    for stage in [
        Stage::Planning,
        Stage::InProgress,
        Stage::CodeReview,
        Stage::Merge,
    ] {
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

#[gpui_kit::test]
fn code_review_badges_follow_the_review(cx: &mut TestAppContext) {
    use TicketActivity::*;
    use store::{ChatItem, Decision};
    let project = ProjectRecord::new("Preview".into(), "/tmp".into());
    let mut ticket = Ticket::new(&project, "T".into(), "P".into(), AgentSetup::default());
    ticket.stage = Stage::CodeReview;
    let reviewer =
        cx.new(|cx| Session::new(SessionRecord::new(&project, AgentSetup::default()), cx));
    // Without a review yet, the ticket's own session decides.
    assert!(review_activity(&ticket, None, false).is_none());
    ticket.review = Some(Review::running("reviewer".into()));
    let activity = |ticket: &Ticket, cx: &mut TestAppContext| {
        reviewer.read_with(cx, |s, _| {
            review_activity(ticket, Some(s), false).map(|p| p.activity)
        })
    };
    // Collecting the changes, then the reviewer's turn.
    assert_eq!(
        review_activity(&ticket, None, true).map(|p| p.activity),
        Some(Working)
    );
    reviewer.update(cx, |s, _| s.queue.push("Review".into()));
    assert_eq!(activity(&ticket, cx), Some(Working));
    reviewer.update(cx, |s, _| s.queue.clear());
    // An idle reviewer without findings stopped; it can be retried.
    assert_eq!(activity(&ticket, cx), Some(Error));
    reviewer.update(cx, |s, _| {
        s.record.items.push(ChatItem::Permission {
            request_id: "permission".into(),
            tool_name: "shell".into(),
            input: serde_json::json!({}),
            reason: None,
            suggestions: serde_json::json!([]),
            mcp_server: None,
            decision: Decision::Pending,
        })
    });
    assert_eq!(activity(&ticket, cx), Some(Waiting));
    let set = |ticket: &mut Ticket, status| ticket.review.as_mut().unwrap().status = status;
    set(&mut ticket, ReviewStatus::Findings);
    assert_eq!(activity(&ticket, cx), Some(Waiting));
    set(&mut ticket, ReviewStatus::Failed);
    assert_eq!(activity(&ticket, cx), Some(Error));
    for settled in [ReviewStatus::Sent, ReviewStatus::Dismissed] {
        set(&mut ticket, settled);
        assert_eq!(activity(&ticket, cx), None);
    }
    ticket.stage = Stage::Merge;
    set(&mut ticket, ReviewStatus::Running);
    assert_eq!(activity(&ticket, cx), None);
}

fn signals(stage: Stage) -> ActionSignals {
    ActionSignals {
        stage,
        retry: false,
        working: false,
        setting_up: false,
        setup_stalled: false,
        setup_failed: false,
        move_blocked: false,
        skip_blocked: false,
        retry_blocked: false,
        retry_review: None,
        review_status: None,
        reviewer: false,
        resumable: false,
        deletion_pending: false,
        teardown_failed: false,
        processes_running: false,
        waiting: false,
        deleting: false,
        delete_blocked: false,
    }
}

#[test]
fn every_stage_offers_its_moves_after_delete() {
    use CardAction::*;
    let delete = (Delete, false);
    assert_eq!(
        card_actions(&signals(Stage::Todo)),
        [
            delete.clone(),
            (Move(Stage::Planning), false),
            (Move(Stage::Backlog), false)
        ]
    );
    // A Backlog ticket may start without queueing.
    assert_eq!(
        card_actions(&signals(Stage::Backlog)),
        [
            delete.clone(),
            (Move(Stage::Todo), false),
            (Move(Stage::Planning), false)
        ]
    );
    assert_eq!(
        card_actions(&signals(Stage::Planning)),
        [delete.clone(), (Move(Stage::InProgress), false)]
    );
    // In Progress may skip the optional Code Review.
    assert_eq!(
        card_actions(&ActionSignals {
            skip_blocked: true,
            ..signals(Stage::InProgress)
        }),
        [
            delete.clone(),
            (Move(Stage::CodeReview), false),
            (Move(Stage::Merge), true)
        ]
    );
    assert_eq!(
        card_actions(&signals(Stage::CodeReview)),
        [delete.clone(), (Move(Stage::Merge), false)]
    );
    // A merge only retries, and a finished ticket only keeps its review.
    assert_eq!(
        card_actions(&ActionSignals {
            retry: true,
            retry_blocked: true,
            ..signals(Stage::Merge)
        }),
        [delete.clone(), (RetryMerge, true)]
    );
    assert_eq!(
        card_actions(&signals(Stage::Done)),
        std::slice::from_ref(&delete)
    );
    // The reviewer goes when the ticket is Done; until then there's nothing
    // to open.
    assert_eq!(
        card_actions(&ActionSignals {
            reviewer: true,
            ..signals(Stage::Done)
        }),
        [delete]
    );
}

#[test]
fn a_waiting_ticket_offers_answer_unless_it_is_recovering() {
    use CardAction::*;
    let waiting = |s: ActionSignals| ActionSignals { waiting: true, ..s };
    let answers = |s: &ActionSignals| card_actions(s).iter().any(|(a, _)| *a == Answer);

    assert_eq!(
        card_actions(&waiting(signals(Stage::Planning))),
        [
            (Delete, false),
            (Answer, false),
            (Move(Stage::InProgress), false)
        ]
    );
    assert!(!answers(&signals(Stage::Planning)), "only while waiting");
    // Another ticket's deletion stops conversations from opening.
    assert!(
        card_actions(&waiting(ActionSignals {
            deleting: true,
            ..signals(Stage::Planning)
        }))
        .contains(&(Answer, true))
    );
    for recovering in [
        ActionSignals {
            setting_up: true,
            ..signals(Stage::Planning)
        },
        ActionSignals {
            setup_stalled: true,
            ..signals(Stage::Planning)
        },
        ActionSignals {
            retry: true,
            ..signals(Stage::Planning)
        },
        ActionSignals {
            deletion_pending: true,
            ..signals(Stage::Planning)
        },
    ] {
        assert!(!answers(&waiting(recovering.clone())), "{recovering:?}");
    }
    // A merge's agent may ask while its retry waits.
    assert_eq!(
        card_actions(&waiting(ActionSignals {
            retry: true,
            retry_blocked: true,
            ..signals(Stage::Merge)
        })),
        [(Delete, false), (Answer, false), (RetryMerge, true)]
    );
    // A review opens its own conversation, even when that's gone.
    for reviewer in [true, false] {
        let review = waiting(ActionSignals {
            review_status: Some(ReviewStatus::Findings),
            reviewer,
            ..signals(Stage::CodeReview)
        });
        assert!(!answers(&review));
        assert!(card_actions(&review).contains(&(OpenReview, !reviewer)));
    }
}

#[test]
fn recovery_actions_follow_their_state() {
    use CardAction::*;
    assert_eq!(
        card_actions(&ActionSignals {
            setting_up: true,
            ..signals(Stage::Planning)
        }),
        [(Delete, false), (StopSetup, false)]
    );
    assert_eq!(
        card_actions(&ActionSignals {
            setup_stalled: true,
            setup_failed: true,
            working: true,
            ..signals(Stage::Planning)
        }),
        [
            (Delete, false),
            (RetrySetup, true),
            (ContinueWithoutSetup, true)
        ]
    );
    assert_eq!(
        card_actions(&ActionSignals {
            retry: true,
            ..signals(Stage::Planning)
        }),
        [(Delete, false), (Prepare, false)]
    );
    assert_eq!(
        card_actions(&ActionSignals {
            retry_review: Some(true),
            review_status: Some(ReviewStatus::Failed),
            ..signals(Stage::CodeReview)
        }),
        [
            (Delete, false),
            (Move(Stage::Merge), false),
            (RetryReview, true)
        ]
    );
    assert_eq!(
        card_actions(&ActionSignals {
            resumable: true,
            ..signals(Stage::InProgress)
        })
        .last(),
        Some(&(ResumeImplementation, false))
    );
    assert_eq!(
        card_actions(&ActionSignals {
            resumable: true,
            ..signals(Stage::Planning)
        })
        .last(),
        Some(&(ResumePlanning, false))
    );
    // A pending deletion replaces the workflow, but not what stopped it.
    assert_eq!(
        card_actions(&ActionSignals {
            deletion_pending: true,
            teardown_failed: true,
            processes_running: true,
            ..signals(Stage::InProgress)
        }),
        [
            (RetryDeletion, false),
            (RemoveWithoutTeardown, false),
            (ShowProcesses, false)
        ]
    );
    assert_eq!(
        card_actions(&ActionSignals {
            deletion_pending: true,
            teardown_failed: true,
            processes_running: true,
            working: true,
            ..signals(Stage::InProgress)
        }),
        [(RetryDeletion, false)]
    );
}
