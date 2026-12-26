/// Ticket and project files from before a field existed load with its
/// default; tickets keep what they set.
#[test]
fn older_files_load_with_defaults() {
    let project = ProjectRecord::new("Project".into(), "/project".into());
    let mut ticket = Ticket::new(
        &project,
        "Ticket".into(),
        "Prompt".into(),
        AgentSetup {
            effort: Some("high".into()),
            ..Default::default()
        },
    );
    // A ticket's session starts with its effort.
    let record = SessionRecord::new(&project, ticket.setup.clone());
    assert_eq!(record.setup.effort.as_deref(), Some("high"));
    ticket.flagged = true;
    ticket.deletion_pending = true;
    ticket.stage = Stage::CodeReview;
    ticket.review = Some(Review::running("reviewer".into()));
    let loaded: Ticket = serde_json::from_value(serde_json::to_value(&ticket).unwrap()).unwrap();
    assert!(loaded.flagged && loaded.deletion_pending);
    assert_eq!(loaded.stage, Stage::CodeReview);
    assert_eq!(loaded.review, ticket.review);
    let without = |fields: &[&str]| -> Ticket {
        let mut json = serde_json::to_value(&ticket).unwrap();
        for field in fields {
            assert!(
                json.as_object_mut().unwrap().remove(*field).is_some(),
                "{field}"
            );
        }
        serde_json::from_value(json).unwrap()
    };
    assert!(without(&["effort"]).setup.effort.is_none());
    assert!(!without(&["flagged"]).flagged);
    assert!(!without(&["deletion_pending"]).deletion_pending);
    let unlinked = without(&["issue", "remote"]);
    assert!(unlinked.issue.is_none() && !unlinked.remote);
    assert!(without(&["pull_request"]).pull_request.is_none());
    assert!(without(&["review"]).review.is_none());
    for field in ["sync_issues", "pull_requests"] {
        let mut json = serde_json::to_value(&project).unwrap();
        assert!(
            json.as_object_mut().unwrap().remove(field).is_some(),
            "{field}"
        );
        let loaded: ProjectRecord = serde_json::from_value(json).unwrap();
        assert!(!loaded.sync_issues && !loaded.pull_requests, "{field}");
    }
}

#[test]
fn tickets_log_the_stages_they_enter() {
    let project = ProjectRecord::new("Project".into(), "/project".into());
    let mut ticket = Ticket::new(&project, "T".into(), "".into(), AgentSetup::default());
    ticket.set_stage(Stage::Planning);
    ticket.set_stage(Stage::Planning);
    ticket.set_stage(Stage::InProgress);
    let logged: Vec<Stage> = ticket.stages.iter().map(|e| e.stage).collect();
    assert_eq!(logged, [Stage::Backlog, Stage::Planning, Stage::InProgress]);
    assert!(ticket.stages.windows(2).all(|w| w[0].at <= w[1].at));

    let json = serde_json::to_value(&ticket).unwrap();
    let loaded: Ticket = serde_json::from_value(json.clone()).unwrap();
    assert_eq!(loaded.stages, ticket.stages);
    // Tickets from before the log load without one.
    let mut old = json;
    old.as_object_mut().unwrap().remove("stages");
    let mut old: Ticket = serde_json::from_value(old).unwrap();
    assert!(old.stages.is_empty());
    old.set_stage(Stage::CodeReview);
    assert_eq!(old.stages.len(), 1);
}

#[test]
fn merge_ready_marker_ends_the_reply() {
    assert_eq!(
        strip_merge_ready("Done.\n\n<girard_merge_ready/>\n"),
        Some("Done.\n\n")
    );
    assert_eq!(
        strip_merge_ready("Not yet: <girard_merge_ready/> later."),
        None
    );
}

#[test]
fn tickets_keep_their_setup_fields_on_disk() {
    let project = ProjectRecord::new("Project".into(), "/project".into());
    let setup = AgentSetup {
        agent: None,
        harness: agent_core::HarnessKind::Codex,
        provider: "chatgpt".into(),
        model: Some("gpt-5".into()),
        effort: Some("high".into()),
        mode: "auto".into(),
    };
    let ticket = Ticket::new(&project, "T".into(), "P".into(), setup.clone());
    let json = serde_json::to_value(&ticket).unwrap();
    assert_eq!(json["harness"], "codex");
    assert_eq!(json["provider"], "chatgpt");
    assert_eq!(json["model"], "gpt-5");
    assert_eq!(json["effort"], "high");
    assert_eq!(json["execution_mode"], "auto");
    assert!(json.get("mode").is_none() && json.get("setup").is_none());
    assert_eq!(serde_json::from_value::<Ticket>(json).unwrap().setup, setup);
}

#[test]
fn unreadable_ticket_files_are_skipped_and_kept() {
    let temp = tempfile::tempdir().unwrap();
    let _data = store::TestDataDir::new(temp.path().to_path_buf());
    let project = ProjectRecord::new("Project".into(), "/project".into());
    let ticket = Ticket::new(&project, "T".into(), "P".into(), AgentSetup::default());
    ticket.save().unwrap();
    let bad = temp.path().join("tickets").join("x.json");
    std::fs::write(&bad, b"{ not a ticket").unwrap();
    let loaded = load().unwrap();
    assert_eq!(loaded.tickets.len(), 1);
    assert_eq!(loaded.tickets[0].id, ticket.id);
    assert_eq!(loaded.skipped, ["x"]);
    assert_eq!(std::fs::read(&bad).unwrap(), b"{ not a ticket");
}

#[test]
fn an_operation_keeps_what_changed_meanwhile() {
    use crate::token_usage::{TicketSessionUsage, UsageRole, UsageTotal};
    let project = ProjectRecord::new("Project".into(), "/project".into());
    let mut live = Ticket::new(&project, "T".into(), "P".into(), AgentSetup::default());
    live.pull_request = Some(PullRequest {
        number: 4,
        url: "https://example.invalid/4".into(),
        node_id: String::new(),
    });
    // The operation works on a copy and prepares the ticket.
    let mut copy = live.clone();
    copy.base = Some("abc".into());
    copy.prepared = true;
    copy.set_stage(Stage::Planning);
    copy.pull_request = None;
    copy.title = "Not this".into();
    // Meanwhile the board's ticket is flagged, reviewed and used.
    live.flagged = true;
    live.review = Some(Review::running("reviewer".into()));
    let usage = TicketSessionUsage {
        role: UsageRole::Implementation,
        usage: UsageTotal::default(),
    };
    live.usage.insert("s".into(), usage.clone());

    WorkflowFields::of(&copy).apply(&mut live);
    assert!(live.flagged);
    assert_eq!(live.review, Some(Review::running("reviewer".into())));
    assert_eq!(live.usage.get("s"), Some(&usage));
    assert_eq!(live.base.as_deref(), Some("abc"));
    assert!(live.prepared);
    assert_eq!(live.stage, Stage::Planning);
    assert_eq!(live.stages.len(), 2);
    // A link the operation didn't see stays; the title changes only for an
    // issue started elsewhere.
    assert_eq!(live.pull_request.as_ref().map(|p| p.number), Some(4));
    assert_eq!(live.title, "T");
    copy.remote = true;
    WorkflowFields::of(&copy).apply(&mut live);
    assert!(live.remote);
    assert_eq!(live.title, "Not this");
}

#[test]
fn stage_ids_round_trip() {
    for stage in Stage::ALL {
        assert_eq!(Stage::from_id(stage.id()), Some(stage));
    }
    assert_eq!(Stage::InProgress.id(), "in_progress");
    assert_eq!(Stage::CodeReview.id(), "code_review");
    assert_eq!(Stage::from_id("In Progress"), None);
}

#[test]
fn backlog_tickets_queue_and_unqueue_before_they_start() {
    use Stage::*;
    assert_eq!(Stage::ALL[0], Backlog);
    assert_eq!(Backlog.next(), Some(Todo));
    assert!(Backlog.can_move_to(Todo) && Todo.can_move_to(Backlog));
    assert!(Backlog.can_move_to(Planning) && Todo.can_move_to(Planning));
    assert!(!Planning.can_move_to(Backlog) && !Planning.can_move_to(Todo));
    assert!(!Backlog.can_move_to(InProgress));
    // Only the Backlog and In Progress skip a stage.
    let skips: Vec<_> = Stage::ALL
        .into_iter()
        .filter_map(|s| Some((s, s.skip()?)))
        .collect();
    assert_eq!(skips, [(Backlog, Planning), (InProgress, Merge)]);
    assert!(Backlog.is_unstarted() && Todo.is_unstarted() && !Planning.is_unstarted());
    assert_eq!(Backlog.phase(), crate::session::TicketPhase::Planning);
    let project = ProjectRecord::new("Project".into(), "/project".into());
    let ticket = Ticket::new(&project, "T".into(), "".into(), AgentSetup::default());
    assert_eq!(ticket.stage, Backlog);
}

#[test]
fn code_review_is_optional_and_forward_only() {
    use Stage::*;
    assert_eq!(InProgress.next(), Some(CodeReview));
    assert_eq!(CodeReview.next(), Some(Merge));
    assert!(InProgress.can_move_to(CodeReview) && InProgress.can_move_to(Merge));
    assert!(CodeReview.can_move_to(Merge));
    assert!(!CodeReview.can_move_to(InProgress) && !Planning.can_move_to(CodeReview));
    assert!(!Merge.can_move_to(Done) && !InProgress.can_move_to(Done));
    // The ticket's agent fixes findings in its implementation chat.
    assert_eq!(
        CodeReview.phase(),
        crate::session::TicketPhase::Implementing
    );
}

use super::*;
use crate::store::SessionRecord;
use git_workflow::head;
struct Repo {
    _temp: tempfile::TempDir,
    _data: store::TestDataDir,
    project: ProjectRecord,
    remote: PathBuf,
}
impl Repo {
    fn new() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let data = store::TestDataDir::new(root.join("data"));
        let remote = root.join("remote.git");
        let checkout = root.join("checkout");
        git(
            root,
            &[
                "init",
                "--bare",
                "--initial-branch=main",
                remote.to_str().unwrap(),
            ],
        )
        .unwrap();
        git(
            root,
            &[
                "clone",
                "--config=user.name=Girard test",
                "--config=user.email=test@example.invalid",
                remote.to_str().unwrap(),
                checkout.to_str().unwrap(),
            ],
        )
        .unwrap();
        std::fs::write(checkout.join("file.txt"), "original\n").unwrap();
        git(&checkout, &["add", "."]).unwrap();
        git(&checkout, &["commit", "-m", "initial"]).unwrap();
        git(&checkout, &["push", "-u", "origin", "main"]).unwrap();
        git(&checkout, &["remote", "set-head", "origin", "main"]).unwrap();
        let project = ProjectRecord::new("Test".into(), checkout);
        Self {
            _temp: temp,
            _data: data,
            project,
            remote,
        }
    }
    fn ticket(&self) -> Ticket {
        Ticket::new(
            &self.project,
            "Build feature".into(),
            "Implement feature".into(),
            AgentSetup::default(),
        )
    }
}
#[test]
fn prepare_and_merge_without_git_state_error_instead_of_panicking() {
    let temp = tempfile::tempdir().unwrap();
    let _data = store::TestDataDir::new(temp.path().join("data"));
    let project = ProjectRecord::new("Test".into(), temp.path().join("not-a-repo"));
    let mut ticket = Ticket::new(
        &project,
        "Ticket".into(),
        "Prompt".into(),
        AgentSetup::default(),
    );
    assert!(ticket.base.is_none());
    assert!(prepare(&project, &mut ticket).is_err());
    assert!(merge(&project, &mut ticket).is_err());
}
fn mark_for_deletion(t: &mut Ticket) {
    t.deletion_pending = true;
    t.save().unwrap();
}

#[test]
fn deletion_discards_worktrees_in_any_state_but_preserves_orchestrator() {
    let r = Repo::new();
    let mut t = r.ticket();
    prepare(&r.project, &mut t).unwrap();
    let orchestrator_head = head(&r.project.path).unwrap();
    let mut record = SessionRecord::new(&r.project, AgentSetup::default());
    record.id = t.session_id.clone();
    store::save_session(&record).unwrap();
    std::fs::write(t.worktree.join(".gitignore"), "ignored\n").unwrap();
    std::fs::write(t.worktree.join("ignored"), "build output").unwrap();
    std::fs::write(t.worktree.join("untracked"), "unfinished").unwrap();
    mark_for_deletion(&mut t);
    delete_ticket(&r.project, &t).unwrap();
    assert!(!t.worktree.exists());
    assert!(
        text(
            &r.project.path,
            &[
                "for-each-ref",
                "--format=%(refname)",
                &format!("refs/heads/{}", t.branch)
            ]
        )
        .unwrap()
        .is_empty()
    );
    assert!(store::load_sessions().is_empty());
    assert!(load().unwrap().tickets.is_empty());
    assert_eq!(head(&r.project.path).unwrap(), orchestrator_head);
    assert_eq!(head(&r.remote).unwrap(), orchestrator_head);
    delete_ticket(&r.project, &t).unwrap();
    // Tickets that never started, or whose worktree is already gone.
    let mut t = r.ticket();
    mark_for_deletion(&mut t);
    delete_ticket(&r.project, &t).unwrap();
    let mut t = r.ticket();
    prepare(&r.project, &mut t).unwrap();
    git(
        &r.project.path,
        &["worktree", "remove", t.worktree.to_str().unwrap()],
    )
    .unwrap();
    t.stage = Stage::Done;
    mark_for_deletion(&mut t);
    delete_ticket(&r.project, &t).unwrap();
    assert!(load().unwrap().tickets.is_empty());
}

#[test]
fn deletion_refuses_the_orchestrator_and_what_it_does_not_own() {
    let mut r = Repo::new();
    let mut t = r.ticket();
    prepare(&r.project, &mut t).unwrap();
    mark_for_deletion(&mut t);
    r.project.orchestrator_session_id = Some(t.session_id.clone());
    assert!(delete_ticket(&r.project, &t).is_err());
    r.project.orchestrator_session_id = None;
    let mut record = SessionRecord::new(&r.project, AgentSetup::default());
    record.id = t.session_id.clone();
    store::save_session(&record).unwrap();
    let original = t.worktree.clone();
    t.worktree = r.project.path.clone();
    assert!(delete_ticket(&r.project, &t).is_err());
    t.worktree = original;
    t.branch = "main".into();
    assert!(delete_ticket(&r.project, &t).is_err());
    assert!(t.worktree.exists());
    assert!(r.project.path.exists());
    assert_eq!(store::load_sessions().len(), 1);
    // A folder git doesn't know as the ticket's worktree.
    let mut t = r.ticket();
    std::fs::create_dir_all(&t.worktree).unwrap();
    std::fs::write(t.worktree.join("keep"), "data").unwrap();
    mark_for_deletion(&mut t);
    assert!(delete_ticket(&r.project, &t).is_err());
    assert!(t.worktree.join("keep").exists());
    // A worktree switched to another branch.
    let mut t = r.ticket();
    prepare(&r.project, &mut t).unwrap();
    git(&t.worktree, &["switch", "-c", "different"]).unwrap();
    mark_for_deletion(&mut t);
    assert!(delete_ticket(&r.project, &t).is_err());
    assert!(t.worktree.exists());
}

#[test]
fn deletion_failure_remains_pending_and_can_retry_after_restart() {
    let r = Repo::new();
    let mut t = r.ticket();
    prepare(&r.project, &mut t).unwrap();
    mark_for_deletion(&mut t);
    git(
        &r.project.path,
        &["worktree", "lock", t.worktree.to_str().unwrap()],
    )
    .unwrap();
    assert!(delete_ticket(&r.project, &t).is_err());
    assert!(t.worktree.exists());
    let mut restored = load().unwrap().tickets.pop().unwrap();
    assert!(restored.deletion_pending);
    assert!(prepare(&r.project, &mut restored).is_err());
    assert!(merge(&r.project, &mut restored).is_err());
    git(
        &r.project.path,
        &["worktree", "unlock", t.worktree.to_str().unwrap()],
    )
    .unwrap();
    // Force a metadata failure after Git cleanup using a directory at the session path.
    let session_path = store::data_dir()
        .join("sessions")
        .join(format!("{}.json", t.session_id));
    std::fs::create_dir_all(&session_path).unwrap();
    assert!(delete_ticket(&r.project, &restored).is_err());
    assert!(!t.worktree.exists());
    assert!(load().unwrap().tickets[0].deletion_pending);
    std::fs::remove_dir(session_path).unwrap();
    delete_ticket(&r.project, &restored).unwrap();
    assert!(load().unwrap().tickets.is_empty());
}

#[test]
fn agent_prepared_merge_is_finalized_without_losing_target_changes() {
    let r = Repo::new();
    let mut t = r.ticket();
    prepare(&r.project, &mut t).unwrap();
    t.stage = Stage::Merge;
    let prompt = merge_prompt(&r.project, &t).unwrap();
    assert!(prompt.contains("branch \"main\" on remote \"origin\""));
    assert!(prompt.contains("<girard_merge_ready/>"));
    std::fs::write(t.worktree.join("feature.txt"), "ticket").unwrap();
    git(&t.worktree, &["add", "."]).unwrap();
    git(&t.worktree, &["commit", "-m", "Agent commits ticket"]).unwrap();
    std::fs::write(r.project.path.join("target.txt"), "target").unwrap();
    git(&r.project.path, &["add", "."]).unwrap();
    git(&r.project.path, &["commit", "-m", "Target advances"]).unwrap();
    git(&r.project.path, &["push", "origin", "main"]).unwrap();
    // The chat agent performs integration before Girard synchronizes the Orchestrator.
    git(&t.worktree, &["fetch", "origin", "main"]).unwrap();
    git(&t.worktree, &["merge", "--no-edit", "FETCH_HEAD"]).unwrap();
    let prepared = head(&t.worktree).unwrap();
    merge(&r.project, &mut t).unwrap();
    assert_eq!(t.stage, Stage::Done);
    git(
        &r.project.path,
        &["merge-base", "--is-ancestor", &prepared, "HEAD"],
    )
    .unwrap();
    assert!(r.project.path.join("feature.txt").exists());
    assert!(r.project.path.join("target.txt").exists());
}

#[test]
fn full_workflow_is_isolated_and_retryable() {
    let r = Repo::new();
    let mut t = r.ticket();
    prepare(&r.project, &mut t).unwrap();
    let initial = head(&t.worktree).unwrap();
    prepare(&r.project, &mut t).unwrap();
    assert_eq!(head(&t.worktree).unwrap(), initial);
    std::fs::write(t.worktree.join("feature.txt"), "done").unwrap();
    assert!(!r.project.path.join("feature.txt").exists());
    t.stage = Stage::Merge;
    merge(&r.project, &mut t).unwrap();
    assert_eq!(t.stage, Stage::Done);
    assert!(!t.worktree.exists());
    assert!(
        text(&r.project.path, &["branch", "--list", &t.branch])
            .unwrap()
            .is_empty()
    );
    assert!(
        text(&r.project.path, &["for-each-ref", "refs/girard"])
            .unwrap()
            .is_empty()
    );
    assert!(r.project.path.join("feature.txt").exists());
    let merged = head(&r.project.path).unwrap();
    assert_eq!(text(&r.remote, &["rev-parse", "main"]).unwrap(), merged);
    assert_eq!(
        text(
            &r.project.path,
            &["rev-list", "--parents", "-n", "1", "HEAD"]
        )
        .unwrap()
        .split_whitespace()
        .count(),
        3
    );
    merge(&r.project, &mut t).unwrap();
    assert_eq!(head(&r.project.path).unwrap(), merged);
    assert_eq!(load().unwrap().tickets[0].stage, Stage::Done);
}
#[test]
fn dirty_orchestrator_blocks_without_touching_work() {
    let r = Repo::new();
    let mut t = r.ticket();
    prepare(&r.project, &mut t).unwrap();
    std::fs::write(r.project.path.join("local.txt"), "keep").unwrap();
    let original = head(&r.project.path).unwrap();
    assert!(
        merge(&r.project, &mut t)
            .unwrap_err()
            .to_string()
            .contains("uncommitted")
    );
    assert_eq!(head(&r.project.path).unwrap(), original);
    assert_eq!(
        std::fs::read_to_string(r.project.path.join("local.txt")).unwrap(),
        "keep"
    );
    assert!(t.worktree.exists());
}
#[test]
fn conflicts_preserve_worktree_and_accept_agent_resolution() {
    let r = Repo::new();
    let mut t = r.ticket();
    prepare(&r.project, &mut t).unwrap();
    std::fs::write(t.worktree.join("file.txt"), "ticket\n").unwrap();
    std::fs::write(r.project.path.join("file.txt"), "main\n").unwrap();
    git(&r.project.path, &["commit", "-am", "main change"]).unwrap();
    git(&r.project.path, &["push"]).unwrap();
    t.stage = Stage::Merge;
    assert!(merge(&r.project, &mut t).is_err());
    assert_eq!(t.step, MergeStep::Integrate);
    assert!(
        !git(&t.worktree, &["diff", "--name-only", "--diff-filter=U"])
            .unwrap()
            .is_empty()
    );
    std::fs::write(t.worktree.join("file.txt"), "resolved\n").unwrap();
    git(&t.worktree, &["add", "file.txt"]).unwrap();
    git(&t.worktree, &["commit", "-m", "resolve conflict"]).unwrap();
    merge(&r.project, &mut t).unwrap();
    assert_eq!(
        std::fs::read_to_string(r.project.path.join("file.txt")).unwrap(),
        "resolved\n"
    );
}
#[test]
fn push_failure_is_resumable_and_ignored_files_are_removed() {
    let r = Repo::new();
    let mut t = r.ticket();
    prepare(&r.project, &mut t).unwrap();
    std::fs::write(t.worktree.join("new.txt"), "feature").unwrap();
    git(
        &r.project.path,
        &[
            "remote",
            "set-url",
            "--push",
            "origin",
            "/missing/girard-test-remote",
        ],
    )
    .unwrap();
    assert!(merge(&r.project, &mut t).is_err());
    assert_eq!(t.step, MergeStep::Integrate);
    let integration = head(&t.worktree).unwrap();
    git(
        &r.project.path,
        &[
            "remote",
            "set-url",
            "--push",
            "origin",
            r.remote.to_str().unwrap(),
        ],
    )
    .unwrap();
    std::fs::write(t.worktree.join(".gitignore"), "cache/\n").unwrap();
    git(&t.worktree, &["add", ".gitignore"]).unwrap();
    git(&t.worktree, &["commit", "-m", "ignore cache"]).unwrap();
    std::fs::create_dir(t.worktree.join("cache")).unwrap();
    std::fs::write(t.worktree.join("cache/output"), "keep").unwrap();
    merge(&r.project, &mut t).unwrap();
    assert_eq!(t.stage, Stage::Done);
    assert_eq!(t.step, MergeStep::Complete);
    assert!(!t.worktree.exists());
    assert_eq!(
        std::fs::read_to_string(r.project.path.join("new.txt")).unwrap(),
        "feature"
    );
    assert_eq!(
        head(&r.project.path).unwrap(),
        text(&r.remote, &["rev-parse", "main"]).unwrap()
    );
    assert!(
        git(
            &r.project.path,
            &["merge-base", "--is-ancestor", &integration, "HEAD"]
        )
        .is_ok()
    );
}
#[test]
fn cleanup_discards_remaining_files_and_retries_removal_failure() {
    let r = Repo::new();
    let mut t = r.ticket();
    prepare(&r.project, &mut t).unwrap();
    t.stage = Stage::Merge;
    let path = t.worktree.to_str().unwrap().to_owned();
    git(&r.project.path, &["worktree", "lock", &path]).unwrap();
    assert!(merge(&r.project, &mut t).is_err());
    assert_eq!(t.step, MergeStep::Cleanup);
    assert_eq!(t.stage, Stage::Merge);
    assert!(t.worktree.exists());
    let merged = head(&r.project.path).unwrap();
    std::fs::write(t.worktree.join("file.txt"), "discard tracked edits").unwrap();
    std::fs::write(t.worktree.join("untracked.txt"), "discard untracked").unwrap();
    // Use the repository exclude file so the Orchestrator checkout stays clean during cleanup.
    let exclude = text(&t.worktree, &["rev-parse", "--git-path", "info/exclude"]).unwrap();
    std::fs::write(exclude, "cache/\n").unwrap();
    std::fs::create_dir_all(t.worktree.join("cache/nested")).unwrap();
    std::fs::write(t.worktree.join("cache/nested/output"), "discard ignored").unwrap();
    git(&r.project.path, &["worktree", "unlock", &path]).unwrap();
    merge(&r.project, &mut t).unwrap();
    assert_eq!(t.stage, Stage::Done);
    assert_eq!(t.step, MergeStep::Complete);
    assert!(!t.worktree.exists());
    assert!(
        !text(&r.project.path, &["worktree", "list", "--porcelain"])
            .unwrap()
            .contains(&path)
    );
    assert_eq!(
        std::fs::read_to_string(r.project.path.join("file.txt")).unwrap(),
        "original\n"
    );
    assert!(!r.project.path.join("untracked.txt").exists());
    assert!(!r.project.path.join("cache").exists());
    assert_eq!(head(&r.project.path).unwrap(), merged);
    merge(&r.project, &mut t).unwrap();
    assert_eq!(head(&r.project.path).unwrap(), merged);
}
/// A dev server left running in `dir`.
#[cfg(unix)]
fn leftover_process(dir: &Path) -> std::process::Child {
    std::process::Command::new("sleep")
        .arg("300")
        .current_dir(dir)
        .spawn()
        .unwrap()
}

#[cfg(unix)]
#[test]
fn merge_stops_while_processes_run_in_the_worktree() {
    let r = Repo::new();
    let mut t = r.ticket();
    prepare(&r.project, &mut t).unwrap();
    t.stage = Stage::Merge;
    let mut server = leftover_process(&t.worktree);
    let error = format!("{:#}", merge(&r.project, &mut t).unwrap_err());
    assert!(error.contains(hooks::PROCESSES_RUNNING), "{error}");
    assert!(
        error.contains(&format!("sleep ({})", server.id())),
        "{error}"
    );
    assert_eq!(t.step, MergeStep::Cleanup);
    assert!(t.worktree.exists());
    server.kill().unwrap();
    server.wait().unwrap();
    merge(&r.project, &mut t).unwrap();
    assert_eq!(t.stage, Stage::Done);
    assert!(!t.worktree.exists());
}

#[cfg(unix)]
#[test]
fn deletion_stops_while_processes_run_in_the_worktree() {
    let r = Repo::new();
    let mut t = r.ticket();
    prepare(&r.project, &mut t).unwrap();
    mark_for_deletion(&mut t);
    let mut server = leftover_process(&t.worktree.join("."));
    let error = format!("{:#}", delete_ticket(&r.project, &t).unwrap_err());
    assert!(error.contains(hooks::PROCESSES_RUNNING), "{error}");
    assert!(t.worktree.exists());
    server.kill().unwrap();
    server.wait().unwrap();
    delete_ticket(&r.project, &t).unwrap();
    assert!(!t.worktree.exists());
}

#[test]
fn cleanup_finishes_when_worktree_was_already_removed() {
    let r = Repo::new();
    let mut t = r.ticket();
    prepare(&r.project, &mut t).unwrap();
    t.stage = Stage::Merge;
    let path = t.worktree.to_str().unwrap().to_owned();
    git(&r.project.path, &["worktree", "lock", &path]).unwrap();
    assert!(merge(&r.project, &mut t).is_err());
    assert_eq!(t.step, MergeStep::Cleanup);
    let merged = head(&r.project.path).unwrap();
    git(&r.project.path, &["worktree", "unlock", &path]).unwrap();
    git(&r.project.path, &["worktree", "remove", &path]).unwrap();
    merge(&r.project, &mut t).unwrap();
    assert_eq!(t.stage, Stage::Done);
    assert_eq!(t.step, MergeStep::Complete);
    assert_eq!(head(&r.project.path).unwrap(), merged);
}
#[test]
fn two_tickets_integrate_sequentially_from_the_same_base() {
    let r = Repo::new();
    let mut a = r.ticket();
    let mut b = r.ticket();
    prepare(&r.project, &mut a).unwrap();
    prepare(&r.project, &mut b).unwrap();
    std::fs::write(a.worktree.join("a"), "a").unwrap();
    std::fs::write(b.worktree.join("b"), "b").unwrap();
    merge(&r.project, &mut a).unwrap();
    merge(&r.project, &mut b).unwrap();
    assert!(r.project.path.join("a").exists());
    assert!(r.project.path.join("b").exists());
}
#[test]
fn explicit_plan_only() {
    let extract_plan = |text| crate::plan_text::parse(text, false).plan;
    assert_eq!(extract_plan("ordinary response"), None);
    assert_eq!(extract_plan("<girard_plan>unfinished"), None);
    assert_eq!(extract_plan("<girard_plan> </girard_plan>"), None);
    assert_eq!(
        extract_plan("<girard_plan>Do the work</girard_plan>"),
        Some("Do the work".into())
    );
}

/// GitHub as far as a ticket's pull request goes, over the test remote.
struct FakeGitHub {
    remote: PathBuf,
    pull: std::cell::RefCell<Option<pulls::Pull>>,
    /// The branch the pull request is from.
    branch: std::cell::RefCell<String>,
    /// The answers to the next check requests; passed once they run out.
    checks: std::cell::RefCell<Vec<pulls::Checks>>,
    readied: std::cell::Cell<bool>,
}

impl FakeGitHub {
    fn new(remote: &Path, checks: Vec<pulls::Checks>) -> Self {
        Self {
            remote: remote.into(),
            pull: Default::default(),
            branch: Default::default(),
            checks: std::cell::RefCell::new(checks),
            readied: Default::default(),
        }
    }

    fn head(&self, branch: &str) -> String {
        text(
            &self.remote,
            &["rev-parse", &format!("refs/heads/{branch}")],
        )
        .unwrap_or_default()
    }

    fn current(&self) -> Option<pulls::Pull> {
        let mut pull = self.pull.borrow().clone()?;
        if pull.state == pulls::PullState::Open {
            pull.head_sha = self.head(&self.branch.borrow());
        }
        Some(pull)
    }
}

impl pulls::PullRequests for FakeGitHub {
    fn get(&self, number: u64) -> Result<Option<pulls::Pull>> {
        Ok(self.current().filter(|p| p.link.number == number))
    }
    fn find_open(&self, _: &str) -> Result<Option<pulls::Pull>> {
        Ok(self.current().filter(|p| p.state == pulls::PullState::Open))
    }
    fn create(&self, new: &pulls::NewPull) -> Result<pulls::Pull> {
        ensure!(!self.head(&new.head).is_empty(), "No such branch");
        *self.branch.borrow_mut() = new.head.clone();
        *self.pull.borrow_mut() = Some(pulls::Pull {
            link: PullRequest {
                number: 1,
                url: "https://github.com/o/r/pull/1".into(),
                node_id: "PR_1".into(),
            },
            draft: new.draft,
            state: pulls::PullState::Open,
            head_sha: String::new(),
        });
        Ok(self.current().unwrap())
    }
    fn mark_ready(&self, _: &PullRequest) -> Result<()> {
        self.readied.set(true);
        if let Some(pull) = self.pull.borrow_mut().as_mut() {
            pull.draft = false;
        }
        Ok(())
    }
    fn checks(&self, _: &str, _: &str) -> Result<pulls::Checks> {
        let mut checks = self.checks.borrow_mut();
        Ok(if checks.is_empty() {
            pulls::Checks::Passed
        } else {
            checks.remove(0)
        })
    }
    fn merge_squash(&self, number: u64, sha: &str, title: &str) -> Result<String> {
        let pull = self.current().unwrap();
        ensure!(pull.head_sha == sha, "HTTP 409: Head branch was modified");
        let tree = text(&self.remote, &["rev-parse", &format!("{sha}^{{tree}}")])?;
        let squash = text(
            &self.remote,
            &[
                "-c",
                "user.name=GitHub",
                "-c",
                "user.email=noreply@github.com",
                "commit-tree",
                &tree,
                "-p",
                "main",
                "-m",
                &format!("{title} (#{number})"),
            ],
        )?;
        git(&self.remote, &["update-ref", "refs/heads/main", &squash])?;
        self.pull.borrow_mut().as_mut().unwrap().state = pulls::PullState::Merged(squash.clone());
        Ok(squash)
    }
}

fn pr_ticket(r: &mut Repo) -> Ticket {
    r.project.pull_requests = true;
    let mut t = r.ticket();
    prepare(&r.project, &mut t).unwrap();
    t
}

#[test]
fn start_commit_is_made_only_on_an_empty_branch() {
    let mut r = Repo::new();
    let t = pr_ticket(&mut r);
    let count = || {
        text(
            &t.worktree,
            &[
                "rev-list",
                "--count",
                &format!("{}..HEAD", t.base.as_deref().unwrap()),
            ],
        )
        .unwrap()
    };
    start_commit(&t).unwrap();
    assert_eq!(count(), "1");
    start_commit(&t).unwrap();
    assert_eq!(count(), "1");
}

#[test]
fn opening_the_pull_request_pushes_the_branch_as_a_draft() {
    let mut r = Repo::new();
    let t = pr_ticket(&mut r);
    start_commit(&t).unwrap();
    let github = FakeGitHub::new(&r.remote, vec![]);
    let link =
        git_workflow::open_pull_request_with(&r.project, &t, Some("Plan"), true, true, &github)
            .unwrap();
    assert_eq!(link.number, 1);
    assert_eq!(github.head(&t.branch), head(&t.worktree).unwrap());
    assert!(github.current().unwrap().draft && !github.readied.get());
    // Moving on marks it ready, and finds the same pull request again.
    let mut t = t;
    t.pull_request = Some(link.clone());
    let again =
        git_workflow::open_pull_request_with(&r.project, &t, None, false, false, &github).unwrap();
    assert_eq!(again, link);
    assert!(github.readied.get());
}

#[test]
fn pull_request_merge_waits_for_checks_then_squashes() {
    let mut r = Repo::new();
    let mut t = pr_ticket(&mut r);
    start_commit(&t).unwrap();
    std::fs::write(t.worktree.join("feature.txt"), "ticket").unwrap();
    git(&t.worktree, &["add", "."]).unwrap();
    git(&t.worktree, &["commit", "-m", "Agent commits ticket"]).unwrap();
    std::fs::write(r.project.path.join("target.txt"), "target").unwrap();
    git(&r.project.path, &["add", "."]).unwrap();
    git(&r.project.path, &["commit", "-m", "Target advances"]).unwrap();
    git(&r.project.path, &["push", "origin", "main"]).unwrap();
    let target = text(&r.remote, &["rev-parse", "main"]).unwrap();
    t.stage = Stage::Merge;
    let prompt = merge_prompt(&r.project, &t).unwrap();
    assert!(prompt.contains(&format!("git push origin HEAD:{}", t.branch)));
    assert!(prompt.contains(MERGE_PR_INSTRUCTIONS));
    let github = FakeGitHub::new(&r.remote, vec![pulls::Checks::Pending]);
    git_workflow::merge_with(&r.project, &mut t, Some(&github)).unwrap();
    // Integrated on the branch itself and pushed; the target is untouched.
    assert!(waiting_for_checks(&t));
    assert_eq!(
        text(&t.worktree, &["symbolic-ref", "--short", "HEAD"]).unwrap(),
        t.branch
    );
    git(
        &t.worktree,
        &["merge-base", "--is-ancestor", &target, "HEAD"],
    )
    .unwrap();
    assert_eq!(github.head(&t.branch), head(&t.worktree).unwrap());
    assert_eq!(text(&r.remote, &["rev-parse", "main"]).unwrap(), target);
    assert_eq!(t.pull_request.as_ref().unwrap().number, 1);
    git_workflow::merge_with(&r.project, &mut t, Some(&github)).unwrap();
    assert_eq!(t.stage, Stage::Done);
    let merged = text(&r.remote, &["rev-parse", "main"]).unwrap();
    assert_eq!(t.integration.as_deref(), Some(merged.as_str()));
    assert_eq!(head(&r.project.path).unwrap(), merged);
    assert_eq!(
        text(&r.project.path, &["log", "-1", "--format=%s %P"]).unwrap(),
        format!("Build feature (#1) {target}")
    );
    assert!(r.project.path.join("feature.txt").exists());
    assert!(github.head(&t.branch).is_empty());
    // The merge is on main, so its anchor is gone with the branch.
    assert!(
        text(&r.project.path, &["for-each-ref", "refs/girard"])
            .unwrap()
            .is_empty()
    );
}

#[test]
fn failed_checks_send_the_merge_back_to_the_agent() {
    let mut r = Repo::new();
    let mut t = pr_ticket(&mut r);
    start_commit(&t).unwrap();
    t.stage = Stage::Merge;
    let github = FakeGitHub::new(
        &r.remote,
        vec![pulls::Checks::Failed(vec!["build".into(), "lint".into()])],
    );
    let error = git_workflow::merge_with(&r.project, &mut t, Some(&github)).unwrap_err();
    assert_eq!(error.to_string(), "Checks failed on PR #1: build, lint");
    assert_eq!(t.step, MergeStep::Integrate);
    assert_eq!(
        text(&r.remote, &["rev-parse", "main"]).unwrap(),
        t.base.clone().unwrap()
    );
    t.error = Some(error.to_string());
    assert!(
        merge_prompt(&r.project, &t)
            .unwrap()
            .contains("The last merge attempt failed: Checks failed on PR #1: build, lint")
    );
}

#[test]
fn pull_request_steps_save_and_ask_for_a_push() {
    let project = ProjectRecord::new("Project".into(), "/project".into());
    let mut ticket = Ticket::new(&project, "T".into(), "P".into(), AgentSetup::default());
    ticket.step = MergeStep::PullRequest;
    let json = serde_json::to_value(&ticket).unwrap();
    assert_eq!(json["step"], "PullRequest");
    assert_eq!(
        serde_json::from_value::<Ticket>(json).unwrap().step,
        MergeStep::PullRequest
    );
    assert_eq!(implement_prefix(&project, &ticket), IMPLEMENT_PREFIX);
    let mut pr_project = project.clone();
    pr_project.pull_requests = true;
    assert!(
        implement_prefix(&pr_project, &ticket)
            .contains(&format!("git push origin HEAD:{}", ticket.branch))
    );
}

#[test]
fn attachments_go_with_the_ticket_and_its_messages() {
    let project = ProjectRecord::new("Project".into(), "/project".into());
    let mut ticket = Ticket::new(&project, "T".into(), "P".into(), AgentSetup::default());
    // Tickets from before attachments load, and none are written.
    let mut json = serde_json::to_value(&ticket).unwrap();
    assert!(json.get("attachments").is_none());
    json.as_object_mut().unwrap().remove("attachments");
    assert!(
        serde_json::from_value::<Ticket>(json)
            .unwrap()
            .attachments
            .is_empty()
    );
    assert!(ticket_message(&ticket, "P".into()).attachments.is_empty());

    let file = store::SavedAttachment::File {
        path: "/data/ticket-files/t/crash.log".into(),
    };
    ticket.attachments.push(TicketAttachment {
        name: "crash.log".into(),
        file: file.clone(),
        size: Some(5),
        source: None,
    });
    let back: Ticket = serde_json::from_value(serde_json::to_value(&ticket).unwrap()).unwrap();
    assert_eq!(back.attachments, ticket.attachments);
    let message = ticket_message(&ticket, "Plan it".into());
    assert_eq!(message.text, "Plan it");
    assert_eq!(message.attachments, [file]);
    let prefix = implement_prefix(&project, &ticket);
    assert!(prefix.starts_with("Attached files:\n- /data/ticket-files/t/crash.log\n\n"));
    assert!(prefix.ends_with(IMPLEMENT_PREFIX));
}

mod worktree_hooks {
    use super::*;
    use hooks::{CopyMatcher, Hook, OutputTail, Script};
    use std::sync::atomic::AtomicBool;

    /// Ignores `.env*` and `node_modules/` in `r`'s main checkout and puts
    /// such files there.
    fn ignored_files(r: &Repo) {
        let checkout = &r.project.path;
        let exclude = text(checkout, &["rev-parse", "--git-path", "info/exclude"]).unwrap();
        std::fs::write(checkout.join(exclude), ".env*\nnode_modules/\nbuild/\n").unwrap();
        std::fs::write(checkout.join(".env.local"), "SECRET=1\n").unwrap();
        std::fs::create_dir_all(checkout.join("node_modules/pkg")).unwrap();
        std::fs::write(checkout.join("node_modules/pkg/index.js"), "x").unwrap();
        std::fs::create_dir_all(checkout.join("build")).unwrap();
        std::fs::write(checkout.join("build/out"), "y").unwrap();
    }

    #[test]
    fn copy_patterns_match_like_gitignore() {
        let m = CopyMatcher::new(&[".env*", "/config/local.json", "node_modules/"]).unwrap();
        assert!(m.matches(".env") && m.matches(".env.local") && m.matches("app/.env"));
        assert!(m.matches("config/local.json") && !m.matches("app/config/local.json"));
        assert!(m.matches("node_modules/") && !m.matches("node_modules"));
        assert!(!m.matches("src/main.rs") && !m.matches("env"));
        assert!(CopyMatcher::new(&["a[b"]).is_err());
    }

    #[test]
    fn output_drops_escapes_and_redrawn_lines() {
        assert_eq!(
            hooks::strip_escapes("\x1b[1;32mok\x1b[0m done"),
            ("ok done".into(), 0)
        );
        assert_eq!(hooks::strip_escapes("a\x1b]0;title\x07b"), ("ab".into(), 0));
        assert_eq!(hooks::strip_escapes("a\x1b[3"), ("a".into(), 3));
        let mut tail = OutputTail::default();
        tail.push("start\n10%\r");
        tail.push("50%\r100%\r");
        tail.push("\nend\r\n");
        assert_eq!(tail.text, "start\n100%\nend\n");
        let mut tail = OutputTail::default();
        tail.push(&"line\n".repeat(hooks::MAX_OUTPUT / 4));
        assert!(tail.text.len() <= hooks::MAX_OUTPUT && tail.text.starts_with("line\n"));
    }

    #[test]
    fn repository_scripts_run_only_when_opted_in() {
        let mut r = Repo::new();
        let checkout = r.project.path.clone();
        std::fs::create_dir_all(checkout.join(".girard")).unwrap();
        std::fs::write(checkout.join(".girard/setup.sh"), "true\n").unwrap();
        assert_eq!(hooks::resolve(&r.project, &checkout, Hook::Setup), None);
        assert!(!hooks::setup_configured(&r.project, &checkout));
        r.project.worktree.repo_scripts = true;
        assert_eq!(
            hooks::resolve(&r.project, &checkout, Hook::Setup),
            Some(Script::File(checkout.join(".girard/setup.sh")))
        );
        assert_eq!(hooks::resolve(&r.project, &checkout, Hook::Teardown), None);
        r.project.worktree.setup = "make".into();
        assert_eq!(
            hooks::resolve(&r.project, &checkout, Hook::Setup),
            Some(Script::Inline("make".into()))
        );
    }

    #[test]
    fn repository_scripts_run_from_the_girard_folder() {
        let mut r = Repo::new();
        let checkout = r.project.path.clone();
        r.project.worktree.repo_scripts = true;
        assert_eq!(hooks::resolve(&r.project, &checkout, Hook::Teardown), None);
        std::fs::create_dir_all(checkout.join(".girard")).unwrap();
        std::fs::write(checkout.join(".girard/teardown.sh"), "true\n").unwrap();
        assert_eq!(
            hooks::resolve(&r.project, &checkout, Hook::Teardown),
            Some(Script::File(checkout.join(".girard/teardown.sh")))
        );
    }

    #[test]
    fn ticket_branches_named_by_wisp_are_still_owned() {
        let r = Repo::new();
        let mut ticket = Ticket::new(&r.project, "T".into(), String::new(), AgentSetup::default());
        assert_eq!(ticket.branch, format!("girard/{}", ticket.id));
        assert!(ticket.owns_branch());
        ticket.branch = format!("wisp/{}", ticket.id);
        assert!(ticket.owns_branch());
        for other in [
            "main".to_string(),
            format!("feature/{}", ticket.id),
            "girard/x".into(),
        ] {
            ticket.branch = other;
            assert!(!ticket.owns_branch());
        }
    }

    #[test]
    fn prepare_waits_for_a_configured_setup() {
        let mut r = Repo::new();
        let mut plain = r.ticket();
        prepare(&r.project, &mut plain).unwrap();
        assert!(plain.prepared && plain.worktree_setup.is_none());
        r.project.worktree.copy = vec![".env*".into()];
        let mut t = r.ticket();
        prepare(&r.project, &mut t).unwrap();
        assert!(!t.prepared && setup_due(&t));
        assert_eq!(
            t.worktree_setup.as_ref().map(|s| s.status),
            Some(store::SetupStatus::Running)
        );
        // A setup the user skipped no longer holds it back.
        t.worktree_setup.as_mut().unwrap().status = store::SetupStatus::Skipped;
        prepare(&r.project, &mut t).unwrap();
        assert!(t.prepared && !setup_due(&t));
    }

    #[cfg(unix)]
    #[test]
    fn setup_copies_ignored_files_then_runs_its_script() {
        let mut r = Repo::new();
        ignored_files(&r);
        r.project.worktree.copy = vec!["# secrets".into(), ".env*".into(), "node_modules/".into()];
        r.project.worktree.setup =
            "echo \"main=$GIRARD_MAIN_PATH\" > setup.out\necho \"branch=$GIRARD_BRANCH\" >> setup.out\necho \"port=$GIRARD_PORT\" >> setup.out\necho done".into();
        let mut t = r.ticket();
        prepare(&r.project, &mut t).unwrap();
        let mut output = String::new();
        let end = hooks::run_setup(
            &r.project,
            &t,
            &mut |c| output.push_str(c),
            &AtomicBool::new(false),
            None,
        );
        assert_eq!(
            end,
            hooks::SetupEnd {
                exit: Some(0),
                error: None
            }
        );
        assert_eq!(
            std::fs::read_to_string(t.worktree.join(".env.local")).unwrap(),
            "SECRET=1\n"
        );
        assert!(t.worktree.join("node_modules/pkg/index.js").is_file());
        assert!(!t.worktree.join("build").exists());
        let written = std::fs::read_to_string(t.worktree.join("setup.out")).unwrap();
        assert!(written.contains(&format!("main={}", r.project.path.display())));
        assert!(written.contains(&format!("branch={}", t.branch)));
        assert!(written.contains(&format!("port={}", hooks::port(&t.id))));
        assert!(output.contains("Copied .env.local") && output.contains("done"));
        assert!(output.contains("Copied 2 files ("), "{output}");
    }

    #[test]
    fn ticket_ports_are_stable_and_in_range() {
        let id = "7934b513-04d7-4e61-96dd-1cd3c0a96a6d";
        assert_eq!(hooks::port(id), hooks::port(id));
        assert!((10_000..20_000).contains(&hooks::port(id)));
        // FNV-1a of "a", so the port never changes between Rust releases.
        assert_eq!(
            hooks::port("a"),
            10_000 + (0xaf63_dc4c_8601_ec8c_u64 % 10_000) as u16
        );
        assert_ne!(hooks::port(id), hooks::port("another ticket"));
    }

    #[cfg(unix)]
    #[test]
    fn worktreeinclude_adds_copy_patterns() {
        let r = Repo::new();
        ignored_files(&r);
        let checkout = &r.project.path;
        std::fs::write(
            hooks::include_file(checkout),
            "# dependencies\nnode_modules/\n!node_modules/pkg\n\n",
        )
        .unwrap();
        assert_eq!(hooks::copy_patterns(&r.project), ["node_modules/"]);
        assert!(hooks::setup_configured(&r.project, checkout));
        let mut t = r.ticket();
        prepare(&r.project, &mut t).unwrap();
        assert!(setup_due(&t));
        let mut output = String::new();
        let end = hooks::run_setup(
            &r.project,
            &t,
            &mut |c| output.push_str(c),
            &AtomicBool::new(false),
            None,
        );
        assert_eq!(end.error, None, "{output}");
        assert!(t.worktree.join("node_modules/pkg/index.js").is_file());
        assert!(!t.worktree.join(".env.local").exists());
    }

    #[test]
    fn copies_leave_out_other_worktrees() {
        let mut r = Repo::new();
        let checkout = r.project.path.clone();
        let exclude = text(&checkout, &["rev-parse", "--git-path", "info/exclude"]).unwrap();
        std::fs::write(checkout.join(exclude), ".worktrees/\n").unwrap();
        let nested = checkout.join(".worktrees/other");
        git(
            &checkout,
            &["worktree", "add", "-b", "other", nested.to_str().unwrap()],
        )
        .unwrap();
        r.project.worktree.copy = vec![".worktrees/".into()];
        let mut t = r.ticket();
        prepare(&r.project, &mut t).unwrap();
        let mut output = String::new();
        hooks::copy_ignored(&r.project, &t.worktree, &mut |c| output.push_str(c)).unwrap();
        assert!(output.contains("Skipped .worktrees/"), "{output}");
        assert!(!t.worktree.join(".worktrees").exists());
    }

    #[cfg(unix)]
    #[test]
    fn copies_keep_links_modes_and_times() {
        use std::os::unix::fs::PermissionsExt as _;
        let mut r = Repo::new();
        let checkout = r.project.path.clone();
        let exclude = text(&checkout, &["rev-parse", "--git-path", "info/exclude"]).unwrap();
        std::fs::write(checkout.join(exclude), "target/\n").unwrap();
        let target = checkout.join("target");
        // Enough files that they copy in parallel.
        for i in 0..100 {
            let dir = target.join(format!("deps/{}", i % 7));
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(dir.join(format!("{i}.rlib")), i.to_string()).unwrap();
        }
        let tool = target.join("tool");
        std::fs::write(&tool, "#!/bin/sh\n").unwrap();
        std::fs::set_permissions(&tool, std::fs::Permissions::from_mode(0o755)).unwrap();
        let old = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_600_000_000);
        std::fs::set_times(&tool, std::fs::FileTimes::new().set_modified(old)).unwrap();
        std::os::unix::fs::symlink("deps/0/0.rlib", target.join("latest")).unwrap();
        let fifo = std::ffi::CString::new(target.join("pipe").to_str().unwrap()).unwrap();
        assert_eq!(unsafe { libc::mkfifo(fifo.as_ptr(), 0o644) }, 0);
        let sealed = target.join("sealed");
        std::fs::create_dir_all(&sealed).unwrap();
        std::fs::write(sealed.join("file"), "x").unwrap();
        std::fs::set_permissions(&sealed, std::fs::Permissions::from_mode(0o555)).unwrap();
        r.project.worktree.copy = vec!["target/".into()];
        let mut t = r.ticket();
        prepare(&r.project, &mut t).unwrap();
        for _ in 0..2 {
            let mut output = String::new();
            hooks::copy_ignored(&r.project, &t.worktree, &mut |c| output.push_str(c)).unwrap();
            assert!(output.contains("Copied 103 files ("), "{output}");
        }
        let copy = t.worktree.join("target");
        for i in 0..100 {
            let file = copy.join(format!("deps/{}/{i}.rlib", i % 7));
            assert_eq!(std::fs::read_to_string(file).unwrap(), i.to_string());
        }
        let copied_tool = std::fs::metadata(copy.join("tool")).unwrap();
        assert_eq!(copied_tool.permissions().mode() & 0o777, 0o755);
        assert_eq!(copied_tool.modified().unwrap(), old);
        assert_eq!(
            std::fs::read_link(copy.join("latest")).unwrap(),
            Path::new("deps/0/0.rlib")
        );
        assert!(!copy.join("pipe").exists());
        assert_eq!(
            std::fs::read_to_string(copy.join("sealed/file")).unwrap(),
            "x"
        );
        let sealed_copy = std::fs::metadata(copy.join("sealed")).unwrap();
        assert_eq!(sealed_copy.permissions().mode() & 0o777, 0o555);
        // Read-only folders would strand the temporary directories.
        trash::remove_tree(&sealed).unwrap();
        trash::remove_tree(&copy).unwrap();
    }

    #[test]
    fn copy_summaries_say_how_files_were_copied() {
        let stats = |files, reflinked, bytes| hooks::CopyStats {
            files,
            reflinked,
            bytes,
        };
        assert_eq!(
            stats(3, 3, 0).summary(),
            "Copied 3 files (reflinked, no extra disk)"
        );
        assert_eq!(
            stats(1, 0, 3 << 20).summary(),
            "Copied 1 file (full copy, 3 MB)"
        );
        assert_eq!(
            stats(4, 2, 2048).summary(),
            "Copied 4 files (2 KB copied, the rest reflinked)"
        );
        assert_eq!(stats(2, 0, 0).summary(), "Copied 2 files");
    }

    #[cfg(unix)]
    #[test]
    fn setup_reports_failures_and_stops() {
        let mut r = Repo::new();
        r.project.worktree.setup = "echo before\nfalse\necho after".into();
        let mut t = r.ticket();
        prepare(&r.project, &mut t).unwrap();
        let mut output = String::new();
        let end = hooks::run_setup(
            &r.project,
            &t,
            &mut |c| output.push_str(c),
            &AtomicBool::new(false),
            None,
        );
        assert_eq!(end.exit, Some(1));
        assert!(end.error.unwrap().starts_with(hooks::SETUP_FAILED));
        // `sh -e` stops at the first failing line.
        assert!(output.contains("before") && !output.contains("after"));
        r.project.worktree.setup = "sleep 30".into();
        let started = std::time::Instant::now();
        let end = hooks::run_setup(&r.project, &t, &mut |_| {}, &AtomicBool::new(true), None);
        assert_eq!(end.error.as_deref(), Some("Worktree setup failed: stopped"));
        assert!(started.elapsed() < std::time::Duration::from_secs(10));
    }

    #[cfg(unix)]
    #[test]
    fn failed_teardown_keeps_the_worktree_until_skipped() {
        let mut r = Repo::new();
        let mut t = r.ticket();
        prepare(&r.project, &mut t).unwrap();
        r.project.worktree.teardown = "echo cleaning\nexit 3".into();
        mark_for_deletion(&mut t);
        let error = format!("{:#}", delete_ticket(&r.project, &t).unwrap_err());
        assert!(error.starts_with(hooks::TEARDOWN_FAILED), "{error}");
        assert!(error.contains("exit 3") && error.contains("cleaning"));
        assert!(t.worktree.exists());
        t.skip_teardown = true;
        delete_ticket(&r.project, &t).unwrap();
        assert!(!t.worktree.exists());
    }

    #[cfg(unix)]
    #[test]
    fn merge_cleanup_runs_the_teardown_first() {
        let mut r = Repo::new();
        let mut t = r.ticket();
        prepare(&r.project, &mut t).unwrap();
        t.stage = Stage::Merge;
        let marker = r._temp.path().join("torn-down");
        r.project.worktree.teardown = "exit 1".into();
        assert!(merge(&r.project, &mut t).is_err());
        assert_eq!(t.step, MergeStep::Cleanup);
        assert!(t.worktree.exists());
        r.project.worktree.teardown = format!("pwd > '{}'", marker.display());
        merge(&r.project, &mut t).unwrap();
        assert_eq!(t.step, MergeStep::Complete);
        assert!(!t.worktree.exists());
        // It ran in the worktree, which was removed after it.
        let ran_in = std::fs::read_to_string(&marker).unwrap();
        assert!(ran_in.trim().ends_with(&t.id), "{ran_in}");
    }
}

/// A repository without a remote, as a project made on this computer only.
fn local_repo() -> Repo {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().to_path_buf();
    let data = store::TestDataDir::new(root.join("data"));
    let checkout = root.join("checkout");
    git(
        &root,
        &["init", "--initial-branch=main", checkout.to_str().unwrap()],
    )
    .unwrap();
    // The identity in the repository's own config, without two more gits.
    let mut config = std::fs::OpenOptions::new()
        .append(true)
        .open(checkout.join(".git/config"))
        .unwrap();
    std::io::Write::write_all(
        &mut config,
        b"[user]\n\tname = Girard test\n\temail = test@example.invalid\n",
    )
    .unwrap();
    std::fs::write(checkout.join("file.txt"), "original\n").unwrap();
    git(&checkout, &["add", "."]).unwrap();
    git(&checkout, &["commit", "-m", "initial"]).unwrap();
    let project = ProjectRecord::new("Test".into(), checkout);
    Repo {
        _temp: temp,
        _data: data,
        project,
        remote: root.join("no-remote"),
    }
}

#[test]
fn local_project_runs_the_full_workflow() {
    let r = local_repo();
    assert!(local(&r.project));
    let mut t = r.ticket();
    prepare(&r.project, &mut t).unwrap();
    assert_eq!(
        t.base.as_deref(),
        Some(head(&r.project.path).unwrap().as_str())
    );
    std::fs::write(t.worktree.join("feature.txt"), "done").unwrap();
    t.stage = Stage::Merge;
    merge(&r.project, &mut t).unwrap();
    assert_eq!(t.stage, Stage::Done);
    assert_eq!(t.step, MergeStep::Complete);
    assert!(!t.worktree.exists());
    assert!(
        text(&r.project.path, &["branch", "--list", &t.branch])
            .unwrap()
            .is_empty()
    );
    assert!(r.project.path.join("feature.txt").exists());
    assert_eq!(
        t.integration.as_deref(),
        Some(head(&r.project.path).unwrap().as_str())
    );
    assert!(
        git(&r.project.path, &["status", "--porcelain"])
            .unwrap()
            .is_empty()
    );
}

/// A local project's ticket follows the local branch: its prompt names no
/// remote, its fork point moves when it takes the target in, and its merge
/// integrates what the orchestrator committed since it started.
#[test]
fn local_tickets_follow_the_local_branch() {
    let r = local_repo();
    let mut t = r.ticket();
    prepare(&r.project, &mut t).unwrap();
    let prompt = merge_prompt(&r.project, &t).unwrap();
    assert!(prompt.contains("local branch \"main\""));
    assert!(prompt.contains("no remote"));
    assert!(!prompt.contains("on remote"));
    assert!(prompt.contains("<girard_merge_ready/>"));
    std::fs::write(t.worktree.join("feature.txt"), "ticket").unwrap();
    git(&t.worktree, &["add", "."]).unwrap();
    git(&t.worktree, &["commit", "-m", "Ticket work"]).unwrap();
    std::fs::write(r.project.path.join("target.txt"), "target").unwrap();
    git(&r.project.path, &["add", "."]).unwrap();
    git(&r.project.path, &["commit", "-m", "Target advances"]).unwrap();
    assert_eq!(merge_base(&r.project, &t).unwrap(), t.base.clone().unwrap());
    // The ticket takes the target in: the fork point moves with it.
    git(&t.worktree, &["merge", "--no-edit", "main"]).unwrap();
    assert_eq!(
        merge_base(&r.project, &t).unwrap(),
        head(&r.project.path).unwrap()
    );
    // More work on both sides, the ticket's uncommitted.
    std::fs::write(t.worktree.join("more.txt"), "ticket").unwrap();
    std::fs::write(r.project.path.join("later.txt"), "target").unwrap();
    git(&r.project.path, &["add", "."]).unwrap();
    git(&r.project.path, &["commit", "-m", "Target advances again"]).unwrap();
    let advanced = head(&r.project.path).unwrap();
    t.stage = Stage::Merge;
    merge(&r.project, &mut t).unwrap();
    assert_eq!(t.stage, Stage::Done);
    git(
        &r.project.path,
        &["merge-base", "--is-ancestor", &advanced, "HEAD"],
    )
    .unwrap();
    for file in ["feature.txt", "target.txt", "more.txt", "later.txt"] {
        assert!(r.project.path.join(file).exists(), "{file}");
    }
}

#[test]
fn explicit_local_project_never_pushes() {
    let mut r = Repo::new();
    r.project.remote = String::new();
    r.project.pull_requests = true;
    let published = text(&r.remote, &["rev-parse", "main"]).unwrap();
    let mut t = r.ticket();
    assert!(!via_pull_request(&r.project, &t));
    prepare(&r.project, &mut t).unwrap();
    std::fs::write(t.worktree.join("feature.txt"), "done").unwrap();
    t.stage = Stage::Merge;
    merge(&r.project, &mut t).unwrap();
    assert_eq!(t.stage, Stage::Done);
    assert!(r.project.path.join("feature.txt").exists());
    assert_eq!(text(&r.remote, &["rev-parse", "main"]).unwrap(), published);
}

#[test]
fn local_target_defaults_to_orchestrator_branch() {
    let mut r = local_repo();
    assert_eq!(target(&r.project).unwrap(), "main");
    git(&r.project.path, &["switch", "-c", "next"]).unwrap();
    assert_eq!(target(&r.project).unwrap(), "next");
    assert_eq!(
        destination(&r.project),
        Destination {
            local: true,
            branch: Some("next".into())
        }
    );
    r.project.target_branch = Some("main".into());
    assert_eq!(target(&r.project).unwrap(), "main");
    // A remote added later switches to it.
    let bare = r.project.path.parent().unwrap().join("remote.git");
    git(
        &r.project.path,
        &["init", "--bare", "--quiet", bare.to_str().unwrap()],
    )
    .unwrap();
    git(
        &r.project.path,
        &["remote", "add", "origin", bare.to_str().unwrap()],
    )
    .unwrap();
    assert!(!local(&r.project));
}

/// A repository whose remote was added by hand records no default branch.
#[test]
fn a_missing_remote_default_is_looked_up() {
    let mut r = Repo::new();
    let path = r.project.path.clone();
    let forget = || git(&path, &["remote", "set-head", "origin", "--delete"]).unwrap();
    forget();
    assert!(target(&r.project).is_err());
    assert_eq!(resolve_target(&r.project).unwrap(), "main");
    assert_eq!(target(&r.project).unwrap(), "main");

    // Nothing fetched yet either: tickets still start and merge.
    forget();
    git(&path, &["update-ref", "-d", "refs/remotes/origin/main"]).unwrap();
    let mut t = r.ticket();
    prepare(&r.project, &mut t).unwrap();
    std::fs::write(t.worktree.join("feature.txt"), "done").unwrap();
    forget();
    t.stage = Stage::Merge;
    merge(&r.project, &mut t).unwrap();
    assert_eq!(t.stage, Stage::Done);

    // Unreachable: says what to do, and a chosen branch needs no remote.
    forget();
    std::fs::rename(&r.remote, r.remote.with_extension("gone")).unwrap();
    let error = format!("{:#}", resolve_target(&r.project).unwrap_err());
    assert!(
        error.starts_with("Couldn't find origin's default branch; choose the merge target"),
        "{error}"
    );
    r.project.target_branch = Some("dev".into());
    assert_eq!(resolve_target(&r.project).unwrap(), "dev");
}

/// Tickets started at once on a remote never fetched all find its default.
#[test]
fn lookups_at_once_find_the_same_default() {
    let r = Repo::new();
    let path = &r.project.path;
    for _ in 0..3 {
        git(path, &["remote", "set-head", "origin", "--delete"]).unwrap();
        git(path, &["update-ref", "-d", "refs/remotes/origin/main"]).unwrap();
        std::thread::scope(|scope| {
            let lookups: Vec<_> = (0..6)
                .map(|_| scope.spawn(|| resolve_target(&r.project)))
                .collect();
            for lookup in lookups {
                assert_eq!(lookup.join().unwrap().unwrap(), "main");
            }
        });
    }
}

/// A review starts from the ticket's base at once, asking no remote.
#[test]
fn a_fork_point_doesnt_look_up_the_default_branch() {
    let r = Repo::new();
    let mut t = r.ticket();
    prepare(&r.project, &mut t).unwrap();
    git(
        &r.project.path,
        &["remote", "set-head", "origin", "--delete"],
    )
    .unwrap();
    assert_eq!(merge_base(&r.project, &t).unwrap(), t.base.clone().unwrap());
    assert!(target(&r.project).is_err());
}

#[test]
fn a_merge_can_be_redirected_until_it_changes_git_state() {
    let r = local_repo();
    git(&r.project.path, &["switch", "-c", "experiment"]).unwrap();
    let mut t = r.ticket();
    assert_eq!(merge_target(&r.project, &t).unwrap(), "experiment");
    t.target = Some("experiment".into());
    git(&r.project.path, &["switch", "main"]).unwrap();
    assert_eq!(merge_target(&r.project, &t).unwrap(), "main");
    // No branch to read: the one it started with stays.
    git(&r.project.path, &["checkout", "--detach"]).unwrap();
    assert_eq!(merge_target(&r.project, &t).unwrap(), "experiment");
    git(&r.project.path, &["switch", "main"]).unwrap();
    t.step = MergeStep::Integrate;
    assert_eq!(merge_target(&r.project, &t).unwrap(), "experiment");
}

#[test]
fn instructions_ask_for_the_markers_girard_reads() {
    for instructions in [MERGE_INSTRUCTIONS, MERGE_PR_INSTRUCTIONS] {
        assert!(strip_merge_ready(instructions.trim_end_matches('.')).is_some());
    }
    for plan in [PLAN_INSTRUCTIONS, PLAN_INSTRUCTIONS_ASK_USER] {
        assert!(plan.contains("inside <girard_plan> and </girard_plan> tags,"));
    }
    // Only a session offered `ask_user` hears of it.
    assert!(
        PLAN_INSTRUCTIONS
            .contains("Do not implement. Ask questions through the harness question tool. Once")
    );
    assert!(!PLAN_INSTRUCTIONS.contains("ask_user"));
    assert!(
        PLAN_INSTRUCTIONS_ASK_USER
            .contains("Ask questions through the girard MCP server's `ask_user` tool. Once")
    );
    let plan = crate::plan_text::parse("<girard_plan>\nDo it\n</girard_plan>", false);
    assert_eq!(plan.plan.as_deref().map(str::trim), Some("Do it"));
}

mod worktree_trash {
    use super::*;

    /// Waits up to 10 s for trash folder `dir` to empty.
    fn wait_until_empty(dir: &Path) -> bool {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while std::time::Instant::now() < deadline {
            if std::fs::read_dir(dir).map_or(true, |mut e| e.next().is_none()) {
                return true;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        false
    }

    #[test]
    fn removal_moves_the_worktree_to_the_trash_and_git_forgets_it() {
        let r = Repo::new();
        let mut t = r.ticket();
        prepare(&r.project, &mut t).unwrap();
        let outside = r.project.path.parent().unwrap().join("outside");
        std::fs::create_dir_all(&outside).unwrap();
        std::fs::write(outside.join("keep"), "x").unwrap();
        let store = t.worktree.join("node_modules/.pnpm");
        std::fs::create_dir_all(store.join("pkg")).unwrap();
        std::fs::write(store.join("pkg/index.js"), "x").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            std::os::unix::fs::symlink(&outside, t.worktree.join("link")).unwrap();
            std::fs::set_permissions(&store, std::fs::Permissions::from_mode(0o555)).unwrap();
        }
        let anchor = format!("refs/girard/merges/{}", t.id);
        git(&r.project.path, &["update-ref", &anchor, "HEAD"]).unwrap();
        mark_for_deletion(&mut t);
        delete_ticket(&r.project, &t).unwrap();
        assert!(!t.worktree.exists());
        let listing = text(&r.project.path, &["worktree", "list", "--porcelain"]).unwrap();
        assert!(!listing.contains(&t.id), "{listing}");
        // Deletion removes the merge anchor too.
        let refs = text(&r.project.path, &["for-each-ref", "refs/girard"]).unwrap();
        assert!(refs.is_empty(), "{refs}");
        assert!(wait_until_empty(&trash::dir()), "the trash wasn't emptied");
        assert!(outside.join("keep").exists());
    }

    #[test]
    fn locked_worktrees_are_not_moved() {
        let r = Repo::new();
        let mut t = r.ticket();
        prepare(&r.project, &mut t).unwrap();
        let path = t.worktree.to_str().unwrap();
        git(&r.project.path, &["worktree", "lock", path]).unwrap();
        mark_for_deletion(&mut t);
        assert!(delete_ticket(&r.project, &t).is_err());
        assert!(t.worktree.exists());
        assert!(!trash::dir().exists());
    }

    #[test]
    fn trash_left_over_is_emptied() {
        let temp = tempfile::tempdir().unwrap();
        let _data = store::TestDataDir::new(temp.path().to_path_buf());
        let dir = trash::dir();
        let stuck = dir.join("ticket-1/target/debug");
        std::fs::create_dir_all(&stuck).unwrap();
        std::fs::write(stuck.join("bin"), "x").unwrap();
        std::fs::write(dir.join("stray"), "x").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            std::fs::set_permissions(&stuck, std::fs::Permissions::from_mode(0o555)).unwrap();
        }
        trash::empty(&dir);
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 0);
    }
}

mod git_status {
    use super::*;

    fn commit(path: &Path, file: &str, contents: &str) {
        std::fs::write(path.join(file), contents).unwrap();
        git(path, &["add", file]).unwrap();
        git(path, &["commit", "-m", file]).unwrap();
    }

    #[test]
    fn status_counts_commits_changes_and_conflicts() {
        let r = Repo::new();
        let mut t = r.ticket();
        prepare(&r.project, &mut t).unwrap();
        commit(&t.worktree, "file.txt", "ticket\n");
        commit(&t.worktree, "a.txt", "a\n");
        std::fs::write(t.worktree.join("a.txt"), "a\nb\n").unwrap();
        std::fs::write(t.worktree.join("untracked.txt"), "u\n").unwrap();
        commit(&r.project.path, "file.txt", "main\n");
        git(&r.project.path, &["push", "origin", "main"]).unwrap();
        let status = git_status(&r.project, false, &t, None).unwrap();
        assert_eq!(status.target, "origin/main");
        assert_eq!((status.ahead, status.behind), (2, 1));
        assert_eq!(status.uncommitted, 2);
        assert_eq!((status.added, status.removed), (3, 1));
        assert_eq!(status.conflicts, Some(vec!["file.txt".to_string()]));
        // Neither side moved, so the conflict check is kept.
        assert_eq!(
            git_status(&r.project, false, &t, Some(&status)).unwrap(),
            status
        );
    }

    #[test]
    fn local_status_compares_with_the_local_branch() {
        let r = local_repo();
        let mut t = r.ticket();
        prepare(&r.project, &mut t).unwrap();
        let fresh = git_status(&r.project, true, &t, None).unwrap();
        assert_eq!(fresh.target, "main");
        assert_eq!((fresh.ahead, fresh.behind, fresh.uncommitted), (0, 0, 0));
        assert_eq!(fresh.conflicts, Some(Vec::new()));
        commit(&r.project.path, "other.txt", "other\n");
        commit(&t.worktree, "mine.txt", "mine\n");
        let status = git_status(&r.project, true, &t, Some(&fresh)).unwrap();
        assert_eq!((status.ahead, status.behind), (1, 1));
        assert_eq!((status.added, status.removed), (1, 0));
        assert_eq!(status.conflicts, Some(Vec::new()));
    }

    #[test]
    fn status_never_writes_the_index() {
        let r = Repo::new();
        let mut t = r.ticket();
        prepare(&r.project, &mut t).unwrap();
        commit(&t.worktree, "a.txt", "a\n");
        // Changed to git's eye but not in content, here or since the base:
        // `git diff` would refresh the index and write it.
        let past = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_000_000_000);
        std::fs::set_times(
            t.worktree.join("file.txt"),
            std::fs::FileTimes::new().set_modified(past),
        )
        .unwrap();
        let index = text(&t.worktree, &["rev-parse", "--git-path", "index"]).unwrap();
        let index = t.worktree.join(index);
        let written = std::fs::metadata(&index).unwrap().modified().unwrap();
        let status = git_status(&r.project, false, &t, None).unwrap();
        assert_eq!(
            (status.added, status.removed, status.uncommitted),
            (1, 0, 0)
        );
        assert_eq!(
            std::fs::metadata(&index).unwrap().modified().unwrap(),
            written
        );
    }

    #[test]
    fn parses_rev_list_shortstat_and_merge_tree() {
        assert_eq!(status::parse_left_right("1\t2\n"), Some((1, 2)));
        assert_eq!(status::parse_left_right("1\n"), None);
        assert_eq!(
            status::parse_shortstat(" 2 files changed, 3 insertions(+), 1 deletion(-)\n"),
            (3, 1)
        );
        assert_eq!(
            status::parse_shortstat(" 1 file changed, 1 insertion(+)"),
            (1, 0)
        );
        assert_eq!(
            status::parse_shortstat(" 1 file changed, 2 deletions(-)"),
            (0, 2)
        );
        assert_eq!(status::parse_shortstat(""), (0, 0));
        assert_eq!(
            status::parse_conflicts("4b825dc\nfile.txt\nfile.txt\nsrc/b.rs\n\nCONFLICT"),
            ["file.txt", "src/b.rs"]
        );
    }
}
