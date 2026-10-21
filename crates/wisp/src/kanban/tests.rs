#[test]
fn ticket_effort_initializes_session_and_old_tickets_default() {
    let project = ProjectRecord::new("Project".into(), "/project".into());
    let ticket = Ticket::new(
        &project,
        "Ticket".into(),
        "Prompt".into(),
        AgentSetup {
            effort: Some("high".into()),
            ..Default::default()
        },
    );
    let record = SessionRecord::new(&project, ticket.setup.clone());
    assert_eq!(record.setup.effort.as_deref(), Some("high"));
    let mut json = serde_json::to_value(&ticket).unwrap();
    json.as_object_mut().unwrap().remove("effort");
    assert!(
        serde_json::from_value::<Ticket>(json)
            .unwrap()
            .setup
            .effort
            .is_none()
    );
}

#[test]
fn ticket_flags_default_off_and_round_trip() {
    let project = ProjectRecord::new("Project".into(), "/project".into());
    let mut ticket = Ticket::new(&project, "T".into(), "P".into(), AgentSetup::default());
    let mut json = serde_json::to_value(&ticket).unwrap();
    json.as_object_mut().unwrap().remove("flagged");
    assert!(!serde_json::from_value::<Ticket>(json).unwrap().flagged);
    ticket.flagged = true;
    let json = serde_json::to_value(&ticket).unwrap();
    assert!(serde_json::from_value::<Ticket>(json).unwrap().flagged);
}

#[test]
fn tickets_keep_their_setup_fields_on_disk() {
    let project = ProjectRecord::new("Project".into(), "/project".into());
    let setup = AgentSetup {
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
fn tickets_from_before_issue_sync_load_unlinked() {
    let project = ProjectRecord::new("Project".into(), "/project".into());
    let ticket = Ticket::new(&project, "T".into(), "P".into(), AgentSetup::default());
    let mut json = serde_json::to_value(&ticket).unwrap();
    let fields = json.as_object_mut().unwrap();
    assert!(fields.remove("issue").is_some() && fields.remove("remote").is_some());
    let loaded = serde_json::from_value::<Ticket>(json).unwrap();
    assert!(loaded.issue.is_none() && !loaded.remote);
    let mut project = serde_json::to_value(&project).unwrap();
    project.as_object_mut().unwrap().remove("sync_issues");
    assert!(
        !serde_json::from_value::<ProjectRecord>(project)
            .unwrap()
            .sync_issues
    );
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
        Some(crate::session::TicketPhase::Implementing)
    );
}

#[test]
fn tickets_from_before_code_review_load_unreviewed() {
    let project = ProjectRecord::new("Project".into(), "/project".into());
    let mut ticket = Ticket::new(&project, "T".into(), "P".into(), AgentSetup::default());
    let mut json = serde_json::to_value(&ticket).unwrap();
    assert!(json.as_object_mut().unwrap().remove("review").is_some());
    assert!(
        serde_json::from_value::<Ticket>(json)
            .unwrap()
            .review
            .is_none()
    );
    ticket.stage = Stage::CodeReview;
    ticket.review = Some(Review::running("reviewer".into()));
    let loaded: Ticket = serde_json::from_value(serde_json::to_value(&ticket).unwrap()).unwrap();
    assert_eq!(loaded.stage, Stage::CodeReview);
    assert_eq!(loaded.review, ticket.review);
}

use super::*;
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
                remote.to_str().unwrap(),
                checkout.to_str().unwrap(),
            ],
        )
        .unwrap();
        git(&checkout, &["config", "user.name", "Wisp test"]).unwrap();
        git(&checkout, &["config", "user.email", "test@example.invalid"]).unwrap();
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
fn deletion_discards_dirty_worktree_and_branch_but_preserves_orchestrator() {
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
    assert!(load().unwrap().is_empty());
    assert_eq!(head(&r.project.path).unwrap(), orchestrator_head);
    assert_eq!(head(&r.remote).unwrap(), orchestrator_head);
    delete_ticket(&r.project, &t).unwrap();
}

#[test]
fn deletion_handles_unprepared_and_completed_tickets() {
    let r = Repo::new();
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
    assert!(load().unwrap().is_empty());
}

#[test]
fn deletion_protects_orchestrator_and_rejects_unmanaged_resources() {
    let mut r = Repo::new();
    let mut t = r.ticket();
    prepare(&r.project, &mut t).unwrap();
    mark_for_deletion(&mut t);
    r.project.orchestrator_session_id = Some(t.session_id.clone());
    assert!(delete_ticket(&r.project, &t).is_err());
    r.project.orchestrator_session_id = None;
    let mut record = SessionRecord::new(&r.project, AgentSetup::default());
    record.id = t.session_id.clone();
    record.project_orchestrator = true;
    store::save_session(&record).unwrap();
    assert!(delete_ticket(&r.project, &t).is_err());
    record.project_orchestrator = false;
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
    let mut restored = load().unwrap().pop().unwrap();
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
    assert!(load().unwrap()[0].deletion_pending);
    std::fs::remove_dir(session_path).unwrap();
    delete_ticket(&r.project, &restored).unwrap();
    assert!(load().unwrap().is_empty());
}

#[test]
fn deletion_refuses_unregistered_existing_directory_and_wrong_branch() {
    let r = Repo::new();
    let mut t = r.ticket();
    std::fs::create_dir_all(&t.worktree).unwrap();
    std::fs::write(t.worktree.join("keep"), "data").unwrap();
    mark_for_deletion(&mut t);
    assert!(delete_ticket(&r.project, &t).is_err());
    assert!(t.worktree.join("keep").exists());
    let mut t = r.ticket();
    prepare(&r.project, &mut t).unwrap();
    git(&t.worktree, &["switch", "-c", "different"]).unwrap();
    mark_for_deletion(&mut t);
    assert!(delete_ticket(&r.project, &t).is_err());
    assert!(t.worktree.exists());
}

#[test]
fn old_ticket_metadata_defaults_to_no_deletion() {
    let r = Repo::new();
    let mut value = serde_json::to_value(r.ticket()).unwrap();
    value.as_object_mut().unwrap().remove("deletion_pending");
    let restored: Ticket = serde_json::from_value(value).unwrap();
    assert!(!restored.deletion_pending);
}

#[test]
fn agent_prepared_merge_is_finalized_without_losing_target_changes() {
    let r = Repo::new();
    let mut t = r.ticket();
    prepare(&r.project, &mut t).unwrap();
    t.stage = Stage::Merge;
    let prompt = merge_prompt(&r.project, &t).unwrap();
    assert!(prompt.contains("branch \"main\" on remote \"origin\""));
    assert!(prompt.contains("<wisp_merge_ready/>"));
    std::fs::write(t.worktree.join("feature.txt"), "ticket").unwrap();
    git(&t.worktree, &["add", "."]).unwrap();
    git(&t.worktree, &["commit", "-m", "Agent commits ticket"]).unwrap();
    std::fs::write(r.project.path.join("target.txt"), "target").unwrap();
    git(&r.project.path, &["add", "."]).unwrap();
    git(&r.project.path, &["commit", "-m", "Target advances"]).unwrap();
    git(&r.project.path, &["push", "origin", "main"]).unwrap();
    // The chat agent performs integration before Wisp synchronizes the Orchestrator.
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
    assert_eq!(load().unwrap()[0].stage, Stage::Done);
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
            "/missing/wisp-test-remote",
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
fn migration_preserves_history_and_uncommitted_files() {
    let r = Repo::new();
    let mut old = SessionRecord::new(&r.project, AgentSetup::default());
    old.title = "Old task".into();
    old.items.push(ChatItem::User {
        presentation: None,
        text: "task".into(),
        attachments: Vec::new(),
    });
    old.harness_session_id = Some("old-resume".into());
    let recent = SessionRecord::new(&r.project, AgentSetup::default());
    let orchestrator_id = recent.id.clone();
    let old_id = old.id.clone();
    let mut records = vec![old, recent];
    let mut projects = vec![r.project.clone()];
    let mut tickets = vec![];
    std::fs::write(r.project.path.join("dirty"), "preserve").unwrap();
    migrate(
        &mut projects,
        &mut records,
        &mut tickets,
        AgentSetup::default(),
    )
    .unwrap();
    assert_eq!(
        projects[0].orchestrator_session_id.as_ref(),
        Some(&orchestrator_id)
    );
    assert_eq!(tickets.len(), 1);
    assert_eq!(tickets[0].session_id, old_id);
    assert_eq!(records[0].items.len(), 1);
    assert_eq!(records[0].harness_session_id, None);
    prepare(&projects[0], &mut tickets[0]).unwrap();
    assert!(!tickets[0].worktree.join("dirty").exists());
    assert!(r.project.path.join("dirty").exists());
    migrate(
        &mut projects,
        &mut records,
        &mut tickets,
        AgentSetup::default(),
    )
    .unwrap();
    assert_eq!(tickets.len(), 1);
    assert!(store::data_dir().join("backups/pre-kanban.json").exists());
}
#[test]
fn explicit_plan_only() {
    let extract_plan = |text| crate::plan_text::parse(text, false).plan;
    assert_eq!(extract_plan("ordinary response"), None);
    assert_eq!(extract_plan("<wisp_plan>unfinished"), None);
    assert_eq!(extract_plan("<wisp_plan> </wisp_plan>"), None);
    assert_eq!(
        extract_plan("<wisp_plan>Do the work</wisp_plan>"),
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
    fn checks(&self, _: &str) -> Result<pulls::Checks> {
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
    assert_eq!(
        text(
            &r.project.path,
            &["rev-parse", &format!("refs/wisp/merges/{}", t.id)]
        )
        .unwrap(),
        merged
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
fn pull_request_state_loads_from_older_files() {
    let project = ProjectRecord::new("Project".into(), "/project".into());
    let mut ticket = Ticket::new(&project, "T".into(), "P".into(), AgentSetup::default());
    let mut json = serde_json::to_value(&ticket).unwrap();
    assert!(
        json.as_object_mut()
            .unwrap()
            .remove("pull_request")
            .is_some()
    );
    assert!(
        serde_json::from_value::<Ticket>(json)
            .unwrap()
            .pull_request
            .is_none()
    );
    let mut project_json = serde_json::to_value(&project).unwrap();
    project_json
        .as_object_mut()
        .unwrap()
        .remove("pull_requests");
    assert!(
        !serde_json::from_value::<ProjectRecord>(project_json)
            .unwrap()
            .pull_requests
    );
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
