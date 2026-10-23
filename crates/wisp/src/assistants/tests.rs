use super::files::allow_skill;
use super::{
    AssistantConfig, IDLE_SYNC, Snapshot, SyncConflict, Worker, dirty_fingerprint, git,
    has_unpushed, initialize_files, migrate_repository, read_snapshot_in, rebase_in_progress,
    render_icon, safe_file, scan, sync_due, synchronize, validate_edit,
};
use crate::store;
use agent_core::HarnessKind;
use std::{
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

struct Repos {
    _temp: tempfile::TempDir,
    root: PathBuf,
    remote: PathBuf,
    checkout: PathBuf,
}
impl Repos {
    fn new() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().to_path_buf();
        let remote = root.join("remote.git");
        git(
            &root,
            &[
                "init",
                "--bare",
                "--initial-branch=main",
                remote.to_str().unwrap(),
            ],
        )
        .unwrap();
        let checkout = root.join("assistant");
        git(
            &root,
            &[
                "clone",
                remote.to_str().unwrap(),
                checkout.to_str().unwrap(),
            ],
        )
        .unwrap();
        identity(&checkout);
        initialize_files(&checkout, &config()).unwrap();
        Self {
            _temp: temp,
            root,
            remote,
            checkout,
        }
    }
    fn other(&self) -> PathBuf {
        let other = self.root.join("other");
        git(
            &self.root,
            &[
                "clone",
                self.remote.to_str().unwrap(),
                other.to_str().unwrap(),
            ],
        )
        .unwrap();
        identity(&other);
        other
    }
    fn snapshot(&self) -> Snapshot {
        read_snapshot_in(&self.checkout, &self.root.join("icons")).unwrap()
    }
}
fn identity(path: &Path) {
    git(path, &["config", "user.name", "Assistant Test"]).unwrap();
    git(path, &["config", "user.email", "assistant@example.invalid"]).unwrap();
}
fn config() -> AssistantConfig {
    AssistantConfig {
        name: "Researcher".into(),
        harness: HarnessKind::ClaudeCode,
        provider: None,
        model: None,
        mode: None,
        skills: None,
    }
}
fn write(root: &Path, file: &str, text: &str) {
    store::write_atomic(&root.join(file), text.as_bytes()).unwrap();
}

#[gpui_kit::test]
async fn editor_save_conflict_busy_guard_and_removal_preserve_local_work(
    cx: &mut gpui_kit::TestAppContext,
) {
    use gpui_kit::AppContext as _;
    let repos = Repos::new();
    let data = repos.root.join("app-data");
    let _data = store::TestDataDir::new(data);
    let project = store::ProjectRecord::new("Researcher".into(), repos.checkout.clone());
    let mut session = store::SessionRecord::new(&project, store::AgentSetup::default());
    session.project_id = None;
    session.assistant_id = Some("test-assistant".into());
    store::save_session(&session).unwrap();
    let record = super::AssistantRecord {
        id: "test-assistant".into(),
        path: repos.checkout.clone(),
        session_id: session.id.clone(),
        removed: false,
    };
    super::save_registry(&[record]).unwrap();
    let hub = cx.new(super::AssistantHub::new);
    cx.run_until_parked();
    let original = std::fs::read_to_string(repos.checkout.join("instructions.md")).unwrap();
    hub.update(cx, |h, cx| h.set_busy("test-assistant", true, cx));
    let task = hub.update(cx, |h, cx| {
        h.save_file(
            "test-assistant",
            "instructions.md".into(),
            "Busy edit".into(),
            Some(original.clone()),
            cx,
        )
    });
    assert!(task.await.is_err());
    assert_eq!(
        std::fs::read_to_string(repos.checkout.join("instructions.md")).unwrap(),
        original
    );
    hub.update(cx, |h, cx| h.set_busy("test-assistant", false, cx));
    write(&repos.checkout, "instructions.md", "External edit");
    let task = hub.update(cx, |h, cx| {
        h.save_file(
            "test-assistant",
            "instructions.md".into(),
            "Stale edit".into(),
            Some(original),
            cx,
        )
    });
    assert!(task.await.is_err());
    assert_eq!(
        std::fs::read_to_string(repos.checkout.join("instructions.md")).unwrap(),
        "External edit"
    );
    let task = hub.update(cx, |h, cx| {
        h.save_file(
            "test-assistant",
            "instructions.md".into(),
            "Saved edit".into(),
            Some("External edit".into()),
            cx,
        )
    });
    task.await.unwrap();
    cx.run_until_parked();
    cx.update(|cx| {
        let entry = hub.read(cx).entry_for("test-assistant").unwrap();
        assert_eq!(entry.snapshot.as_ref().unwrap().instructions, "Saved edit");
        assert_eq!(entry.sync_status, "Synced");
    });
    assert!(dirty_fingerprint(&repos.checkout).unwrap().is_none());
    hub.update(cx, |h, cx| h.remove("test-assistant", cx))
        .unwrap();
    assert!(super::load_registry()[0].removed);
    assert!(repos.checkout.join("instructions.md").exists());
    assert!(store::load_sessions().iter().any(|r| r.id == session.id));
}

#[gpui_kit::test]
async fn startup_sync_is_shown_and_idle_scans_notify_for_queued_messages(
    cx: &mut gpui_kit::TestAppContext,
) {
    use gpui_kit::AppContext as _;
    let repos = Repos::new();
    let _data = store::TestDataDir::new(repos.root.join("app-data"));
    let record = super::AssistantRecord {
        id: "test-assistant".into(),
        path: repos.checkout.clone(),
        session_id: "session".into(),
        removed: false,
    };
    super::save_registry(&[record]).unwrap();
    let hub = cx.new(super::AssistantHub::new);
    hub.update(cx, |h, cx| h.tick(cx));
    cx.update(|cx| {
        let entry = hub.read(cx).entry_for("test-assistant").unwrap();
        assert!(entry.syncing && entry.remote_sync);
    });
    cx.run_until_parked();
    cx.update(|cx| {
        let entry = hub.read(cx).entry_for("test-assistant").unwrap();
        assert!(!entry.syncing && !entry.remote_sync);
        assert_eq!(entry.sync_status, "Synced");
    });

    // A routine scan isn't shown and, finding nothing new, stays silent
    // unless a message waits on it.
    let notified = std::rc::Rc::new(std::cell::Cell::new(0));
    let _observe = cx.update(|cx| {
        let notified = notified.clone();
        cx.observe(&hub, move |_, _| notified.set(notified.get() + 1))
    });
    for queued in [false, true] {
        hub.update(cx, |h, cx| {
            h.entries[0].rescan = true;
            h.tick(cx);
            assert!(h.entries[0].syncing && !h.entries[0].remote_sync);
            if queued {
                h.notify_when_synced("test-assistant");
            }
        });
        notified.set(0);
        cx.run_until_parked();
        assert_eq!(notified.get() > 0, queued);
    }
}

#[test]
fn initialization_preserves_existing_identity_and_instructions() {
    let r = Repos::new();
    write(&r.checkout, "instructions.md", "Remember my preferences.");
    let mut changed = config();
    changed.name = "Other".into();
    initialize_files(&r.checkout, &changed).unwrap();
    let snapshot = r.snapshot();
    assert_eq!(snapshot.config.name, "Researcher");
    assert_eq!(snapshot.instructions, "Remember my preferences.");
    assert!(snapshot.icon.is_some());
    assert!(snapshot.context.contains("memory/README.md"));
    assert!(snapshot.context.contains("Remember my preferences."));
}

#[test]
fn commits_pushes_memory_deletions_and_skips_empty_commits() {
    let r = Repos::new();
    write(&r.checkout, "memory/notes.md", "I prefer Rust.");
    synchronize(&r.checkout).unwrap();
    let head = git(&r.checkout, &["rev-parse", "HEAD"]).unwrap();
    synchronize(&r.checkout).unwrap();
    assert_eq!(git(&r.checkout, &["rev-parse", "HEAD"]).unwrap(), head);
    let other = r.other();
    assert_eq!(
        std::fs::read_to_string(other.join("memory/notes.md")).unwrap(),
        "I prefer Rust."
    );
    std::fs::remove_file(r.checkout.join("memory/notes.md")).unwrap();
    synchronize(&r.checkout).unwrap();
    git(&other, &["pull", "--ff-only"]).unwrap();
    assert!(!other.join("memory/notes.md").exists());
    assert!(dirty_fingerprint(&r.checkout).unwrap().is_none());
}

#[test]
fn clean_startup_fast_forwards_remote_configuration() {
    let r = Repos::new();
    synchronize(&r.checkout).unwrap();
    let other = r.other();
    let mut renamed = config();
    renamed.name = "Archivist".into();
    write(
        &other,
        "assistant.json",
        &serde_json::to_string(&renamed).unwrap(),
    );
    synchronize(&other).unwrap();
    synchronize(&r.checkout).unwrap();
    assert_eq!(r.snapshot().config.name, "Archivist");
    assert_eq!(
        git(&other, &["rev-parse", "HEAD"]).unwrap(),
        git(&r.checkout, &["rev-parse", "HEAD"]).unwrap()
    );
}

#[test]
fn repositories_from_before_the_rename_get_assistant_json() {
    let r = Repos::new();
    let _data = store::TestDataDir::new(r.root.join("app-data"));
    synchronize(&r.checkout).unwrap();
    // A machine still running the old version pushes `agent.json`.
    let other = r.other();
    git(&other, &["mv", "assistant.json", "agent.json"]).unwrap();
    synchronize(&other).unwrap();

    // Cloning such a repository renames the file instead of adding a second one.
    let clone = r.root.join("clone");
    git(
        &r.root,
        &["clone", r.remote.to_str().unwrap(), clone.to_str().unwrap()],
    )
    .unwrap();
    let mut fresh = config();
    fresh.name = "Fresh".into();
    initialize_files(&clone, &fresh).unwrap();
    assert!(!clone.join("agent.json").exists());
    assert!(
        std::fs::read_to_string(clone.join("assistant.json"))
            .unwrap()
            .contains("Researcher")
    );

    // The startup scan fast-forwards, renames, then commits and pushes the rename.
    let now = Instant::now();
    let scanned = scan(&r.checkout, &mut Worker::default(), false, true, now, now);
    assert_eq!(scanned.snapshot.unwrap().config.name, "Researcher");
    assert_eq!(scanned.status, "Synced");
    assert!(!r.checkout.join("agent.json").exists());
    git(&other, &["pull", "--ff-only"]).unwrap();
    assert!(other.join("assistant.json").is_file());
    assert!(!other.join("agent.json").exists());

    // Where both exist, `assistant.json` stays the configuration.
    write(&r.checkout, "agent.json", "stale");
    migrate_repository(&r.checkout).unwrap();
    assert_eq!(
        std::fs::read_to_string(r.checkout.join("agent.json")).unwrap(),
        "stale"
    );
    assert_eq!(r.snapshot().config.name, "Researcher");
}

#[test]
fn divergence_rebases_non_conflicting_commits() {
    let r = Repos::new();
    synchronize(&r.checkout).unwrap();
    let other = r.other();
    write(&other, "memory/remote.md", "Remote change");
    synchronize(&other).unwrap();
    let remote_head = git(&other, &["rev-parse", "HEAD"]).unwrap();
    write(&r.checkout, "memory/local.md", "Local change");
    synchronize(&r.checkout).unwrap();
    let head = git(&r.checkout, &["rev-parse", "HEAD"]).unwrap();
    assert_eq!(git(&r.remote, &["rev-parse", "main"]).unwrap(), head);
    // Linear: the local commit sits directly on the remote one.
    assert_eq!(
        git(&r.checkout, &["rev-parse", "HEAD~1"]).unwrap(),
        remote_head
    );
    assert!(r.checkout.join("memory/remote.md").exists());
    assert!(r.checkout.join("memory/local.md").exists());
    assert!(!r.checkout.join(".git/MERGE_HEAD").exists());
}

/// Edits the same memory file on both sides, so rebasing conflicts.
fn conflicting_divergence(r: &Repos) -> (PathBuf, Vec<u8>) {
    synchronize(&r.checkout).unwrap();
    let other = r.other();
    write(&other, "memory/shared.md", "Remote version");
    synchronize(&other).unwrap();
    let remote_head = git(&other, &["rev-parse", "HEAD"]).unwrap();
    write(&r.checkout, "memory/shared.md", "Local version");
    (other, remote_head)
}

#[test]
fn conflicting_divergence_aborts_rebase_and_reports_conflict() {
    let r = Repos::new();
    let _data = store::TestDataDir::new(r.root.join("app-data"));
    let (_other, remote_head) = conflicting_divergence(&r);
    let error = synchronize(&r.checkout).unwrap_err();
    let conflict = error.downcast_ref::<SyncConflict>().unwrap();
    assert_eq!(conflict.branch, "main");
    assert!(!rebase_in_progress(&r.checkout).unwrap());
    assert!(dirty_fingerprint(&r.checkout).unwrap().is_none());
    assert_eq!(
        std::fs::read_to_string(r.checkout.join("memory/shared.md")).unwrap(),
        "Local version"
    );
    assert_eq!(git(&r.remote, &["rev-parse", "main"]).unwrap(), remote_head);

    // The assistant is asked once per remote head; Retry sync asks again.
    let mut worker = Worker::default();
    let now = Instant::now();
    let first = scan(&r.checkout, &mut worker, false, true, now, now);
    assert_eq!(first.conflict.as_deref(), Some("main"));
    assert!(first.status.starts_with("Sync failed:"));
    let later = now + IDLE_SYNC * 2;
    let again = scan(&r.checkout, &mut worker, false, false, now, later);
    assert!(again.status.starts_with("Sync failed:"));
    assert!(again.conflict.is_none());
    let retry = scan(&r.checkout, &mut worker, true, true, now, later);
    assert_eq!(retry.conflict.as_deref(), Some("main"));
}

#[test]
fn scan_refuses_while_rebase_in_progress() {
    let r = Repos::new();
    let _data = store::TestDataDir::new(r.root.join("app-data"));
    conflicting_divergence(&r);
    assert!(synchronize(&r.checkout).is_err());
    // The assistant starts resolving and leaves the rebase open.
    assert!(git(&r.checkout, &["rebase", "origin/main"]).is_err());
    assert!(rebase_in_progress(&r.checkout).unwrap());
    let status = git(&r.checkout, &["status", "--porcelain=v1"]).unwrap();
    let head = git(&r.checkout, &["rev-parse", "HEAD"]).unwrap();
    let now = Instant::now();
    let scanned = scan(&r.checkout, &mut Worker::default(), true, true, now, now);
    assert!(scanned.status.starts_with("Rebase in progress"));
    assert!(scanned.conflict.is_none());
    assert_eq!(git(&r.checkout, &["rev-parse", "HEAD"]).unwrap(), head);
    assert_eq!(
        git(&r.checkout, &["status", "--porcelain=v1"]).unwrap(),
        status
    );
    assert!(synchronize(&r.checkout).is_err());
}

#[test]
fn push_after_remote_advanced_fetches_first() {
    let r = Repos::new();
    synchronize(&r.checkout).unwrap();
    let other = r.other();
    write(&other, "memory/remote.md", "Remote change");
    synchronize(&other).unwrap();
    // No fetch since: the local remote-tracking ref is stale.
    write(&r.checkout, "memory/local.md", "Local change");
    synchronize(&r.checkout).unwrap();
    assert_eq!(
        git(&r.remote, &["rev-parse", "main"]).unwrap(),
        git(&r.checkout, &["rev-parse", "HEAD"]).unwrap()
    );
    assert!(!has_unpushed(&r.checkout).unwrap());
}

#[test]
fn idle_sync_waits_for_quiet_work() {
    let start = Instant::now();
    let quiet = |turn: Instant, edit: Option<Instant>, attempt: Option<Instant>| {
        [Some(turn), edit, attempt]
    };
    let soon = start + IDLE_SYNC - Duration::from_secs(1);
    let later = start + IDLE_SYNC;
    assert!(!sync_due(false, true, quiet(start, None, None), soon));
    assert!(sync_due(false, true, quiet(start, None, None), later));
    assert!(!sync_due(false, false, quiet(start, None, None), later));
    assert!(sync_due(true, false, quiet(start, None, None), start));
    // A later edit or failed attempt restarts the wait.
    assert!(!sync_due(
        false,
        true,
        quiet(start, Some(soon), None),
        later
    ));
    assert!(!sync_due(
        false,
        true,
        quiet(start, None, Some(soon)),
        later
    ));
    assert!(sync_due(
        false,
        true,
        quiet(start, None, Some(start)),
        start + IDLE_SYNC * 2
    ));
}

#[test]
fn scan_defers_turn_edits_until_idle() {
    let r = Repos::new();
    let _data = store::TestDataDir::new(r.root.join("app-data"));
    synchronize(&r.checkout).unwrap();
    let mut worker = Worker::default();
    let turn_end = Instant::now();
    write(&r.checkout, "memory/turn.md", "Learned something");
    let pending = scan(&r.checkout, &mut worker, false, false, turn_end, turn_end);
    assert_eq!(pending.status, "Changes pending · syncs after 10 min idle");
    assert!(dirty_fingerprint(&r.checkout).unwrap().is_some());
    let idle = turn_end + IDLE_SYNC;
    assert_eq!(
        scan(&r.checkout, &mut worker, false, false, turn_end, idle).status,
        "Synced"
    );
    assert!(dirty_fingerprint(&r.checkout).unwrap().is_none());
    assert!(!has_unpushed(&r.checkout).unwrap());
}

#[test]
fn quit_sync_pushes_unpushed_work() {
    let r = Repos::new();
    synchronize(&r.checkout).unwrap();
    write(&r.checkout, "memory/late.md", "Before quitting");
    super::sync_before_quit(&r.checkout, &mut Worker::default()).unwrap();
    assert_eq!(
        git(&r.remote, &["rev-parse", "main"]).unwrap(),
        git(&r.checkout, &["rev-parse", "HEAD"]).unwrap()
    );
}

#[test]
fn offline_sync_keeps_local_commit_and_retry_pushes_it() {
    let r = Repos::new();
    synchronize(&r.checkout).unwrap();
    git(
        &r.checkout,
        &[
            "remote",
            "set-url",
            "origin",
            "/nonexistent/wisp-test-remote",
        ],
    )
    .unwrap();
    write(&r.checkout, "memory/offline.md", "Offline memory");
    assert!(synchronize(&r.checkout).is_err());
    assert!(dirty_fingerprint(&r.checkout).unwrap().is_none());
    let local_head = git(&r.checkout, &["rev-parse", "HEAD"]).unwrap();
    git(
        &r.checkout,
        &["remote", "set-url", "origin", r.remote.to_str().unwrap()],
    )
    .unwrap();
    synchronize(&r.checkout).unwrap();
    assert_eq!(git(&r.remote, &["rev-parse", "main"]).unwrap(), local_head);
}

#[test]
fn idle_scan_retains_actionable_sync_failure_until_retry() {
    let repos = Repos::new();
    let _data = store::TestDataDir::new(repos.root.join("app-data"));
    synchronize(&repos.checkout).unwrap();
    git(
        &repos.checkout,
        &[
            "remote",
            "set-url",
            "origin",
            "/nonexistent/wisp-test-remote",
        ],
    )
    .unwrap();
    write(&repos.checkout, "memory/offline.md", "Offline memory");
    let mut worker = super::Worker::default();
    let now = Instant::now();
    let first = super::scan(&repos.checkout, &mut worker, true, true, now, now);
    assert!(first.status.starts_with("Sync failed:"));
    let idle = super::scan(&repos.checkout, &mut worker, false, false, now, now);
    assert_eq!(idle.status, first.status);
    git(
        &repos.checkout,
        &[
            "remote",
            "set-url",
            "origin",
            repos.remote.to_str().unwrap(),
        ],
    )
    .unwrap();
    assert_eq!(
        super::scan(&repos.checkout, &mut worker, true, true, now, now).status,
        "Synced"
    );
}

#[test]
fn rejects_invalid_config_and_paths_and_falls_back_for_bad_svg() {
    let r = Repos::new();
    assert!(validate_edit(&r.checkout, "assistant.json", "{}").is_err());
    assert!(
        validate_edit(
            &r.checkout,
            "mcp.json",
            r#"{"servers":[],"token":"secret"}"#
        )
        .is_err()
    );
    assert!(safe_file(&r.checkout, "../outside.md").is_err());
    assert!(safe_file(&r.checkout, "/outside.md").is_err());
    write(&r.checkout, "icon.svg", "broken");
    let s = r.snapshot();
    assert!(s.icon.is_none());
    assert!(s.icon_error.is_some());
    write(&r.checkout, "assistant.json", "broken");
    assert!(read_snapshot_in(&r.checkout, &r.root.join("icons")).is_err());
}

#[test]
fn memory_and_skill_list_edits_change_runtime_revision() {
    let r = Repos::new();
    write(&r.checkout, "memory/index.md", "Read preferences.md first.");
    let a = r.snapshot();
    assert!(a.context.contains("Read preferences.md first."));
    write(&r.checkout, "memory/index.md", "Check dates too.");
    let b = r.snapshot();
    assert_ne!(a.revision, b.revision);
    // Picking global skills restarts the harness too.
    assert!(allow_skill(&r.checkout, "research").is_ok_and(|changed| !changed));
    let mut config = config();
    config.skills = Some(Default::default());
    write(
        &r.checkout,
        "assistant.json",
        &serde_json::to_string_pretty(&config).unwrap(),
    );
    let c = r.snapshot();
    assert_ne!(b.revision, c.revision);
    assert!(allow_skill(&r.checkout, "research").unwrap());
    assert!(!allow_skill(&r.checkout, "research").unwrap());
    let d = r.snapshot();
    assert_eq!(
        d.config.skills,
        Some(["research".to_string()].into_iter().collect())
    );
    assert_ne!(c.revision, d.revision);
}

#[test]
fn repository_skills_are_no_longer_read() {
    let r = Repos::new();
    assert!(!r.checkout.join("skills").exists());
    write(
        &r.checkout,
        "skills/research/SKILL.md",
        "---\nname: research\ndescription: Research\n---\nCheck primary sources.",
    );
    let a = r.snapshot();
    assert!(!a.context.contains("skills/research"));
    assert!(!a.files.iter().any(|f| f.starts_with("skills/")));
    assert!(validate_edit(&r.checkout, "skills/research/SKILL.md", "x").is_err());
    // Assistants without a list, from before lists existed, may use every skill.
    let legacy: AssistantConfig = serde_json::from_str(r#"{"name":"Old"}"#).unwrap();
    assert_eq!(legacy.skills, None);
    assert!(!serde_json::to_string(&legacy).unwrap().contains("skills"));
}

#[test]
fn svg_does_not_load_external_or_embedded_images() {
    let external = r#"<svg xmlns="http://www.w3.org/2000/svg" width="64" height="64"><image href="/etc/passwd" width="64" height="64"/></svg>"#;
    let empty = r#"<svg xmlns="http://www.w3.org/2000/svg" width="64" height="64"/>"#;
    assert_eq!(
        render_icon(external.as_bytes()).unwrap(),
        render_icon(empty.as_bytes()).unwrap()
    );
    assert!(render_icon(b"not SVG").is_err());
}

#[cfg(unix)]
#[test]
fn refuses_symlink_configuration() {
    let r = Repos::new();
    let outside = r.root.join("outside.md");
    std::fs::write(&outside, "untouched").unwrap();
    std::os::unix::fs::symlink(&outside, r.checkout.join("memory/linked.md")).unwrap();
    assert!(safe_file(&r.checkout, "memory/linked.md").is_err());
    assert!(read_snapshot_in(&r.checkout, &r.root.join("icons")).is_err());
    assert_eq!(std::fs::read_to_string(outside).unwrap(), "untouched");
}
