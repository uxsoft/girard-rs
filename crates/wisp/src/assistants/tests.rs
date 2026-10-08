use super::{
    AssistantConfig, Snapshot, Worker, dirty_fingerprint, git, initialize_files,
    migrate_repository, read_snapshot_in, render_icon, safe_file, scan, synchronize, validate_edit,
};
use crate::store;
use agent_core::HarnessKind;
use std::path::{Path, PathBuf};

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
    let mut session = store::SessionRecord::new(&project, store::SessionDefaults::default());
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
    synchronize(&r.checkout, true).unwrap();
    let head = git(&r.checkout, &["rev-parse", "HEAD"]).unwrap();
    synchronize(&r.checkout, true).unwrap();
    assert_eq!(git(&r.checkout, &["rev-parse", "HEAD"]).unwrap(), head);
    let other = r.other();
    assert_eq!(
        std::fs::read_to_string(other.join("memory/notes.md")).unwrap(),
        "I prefer Rust."
    );
    std::fs::remove_file(r.checkout.join("memory/notes.md")).unwrap();
    synchronize(&r.checkout, false).unwrap();
    git(&other, &["pull", "--ff-only"]).unwrap();
    assert!(!other.join("memory/notes.md").exists());
    assert!(dirty_fingerprint(&r.checkout).unwrap().is_none());
}

#[test]
fn clean_startup_fast_forwards_remote_configuration() {
    let r = Repos::new();
    synchronize(&r.checkout, true).unwrap();
    let other = r.other();
    let mut renamed = config();
    renamed.name = "Archivist".into();
    write(
        &other,
        "assistant.json",
        &serde_json::to_string(&renamed).unwrap(),
    );
    synchronize(&other, false).unwrap();
    synchronize(&r.checkout, true).unwrap();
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
    synchronize(&r.checkout, true).unwrap();
    // A machine still running the old version pushes `agent.json`.
    let other = r.other();
    git(&other, &["mv", "assistant.json", "agent.json"]).unwrap();
    synchronize(&other, false).unwrap();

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
    let scanned = scan(&r.checkout, &mut Worker::default(), false, true);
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
fn divergence_never_merges_or_force_pushes() {
    let r = Repos::new();
    synchronize(&r.checkout, true).unwrap();
    let other = r.other();
    write(&other, "memory/remote.md", "Remote change");
    synchronize(&other, false).unwrap();
    let remote_head = git(&other, &["rev-parse", "HEAD"]).unwrap();
    write(&r.checkout, "memory/local.md", "Local change");
    assert!(synchronize(&r.checkout, true).is_err());
    assert!(r.checkout.join("memory/local.md").exists());
    assert!(
        dirty_fingerprint(&r.checkout).unwrap().is_none(),
        "local edits must still be committed"
    );
    assert_eq!(git(&r.remote, &["rev-parse", "main"]).unwrap(), remote_head);
    assert!(!r.checkout.join(".git/MERGE_HEAD").exists());
}

#[test]
fn offline_sync_keeps_local_commit_and_retry_pushes_it() {
    let r = Repos::new();
    synchronize(&r.checkout, true).unwrap();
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
    assert!(synchronize(&r.checkout, true).is_err());
    assert!(dirty_fingerprint(&r.checkout).unwrap().is_none());
    let local_head = git(&r.checkout, &["rev-parse", "HEAD"]).unwrap();
    git(
        &r.checkout,
        &["remote", "set-url", "origin", r.remote.to_str().unwrap()],
    )
    .unwrap();
    synchronize(&r.checkout, true).unwrap();
    assert_eq!(git(&r.remote, &["rev-parse", "main"]).unwrap(), local_head);
}

#[test]
fn idle_scan_retains_actionable_sync_failure_until_retry() {
    let repos = Repos::new();
    let _data = store::TestDataDir::new(repos.root.join("app-data"));
    synchronize(&repos.checkout, true).unwrap();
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
    let first = super::scan(&repos.checkout, &mut worker, true, true);
    assert!(first.status.starts_with("Sync failed:"));
    let idle = super::scan(&repos.checkout, &mut worker, false, false);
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
        super::scan(&repos.checkout, &mut worker, true, true).status,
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
fn skill_and_memory_edits_change_runtime_revision() {
    let r = Repos::new();
    write(
        &r.checkout,
        "skills/research/SKILL.md",
        "---\nname: research\ndescription: Research\n---\nCheck primary sources.",
    );
    write(&r.checkout, "memory/index.md", "Read preferences.md first.");
    let a = r.snapshot();
    assert!(a.context.contains("skills/research/SKILL.md"));
    assert!(a.context.contains("Read preferences.md first."));
    write(&r.checkout, "skills/research/SKILL.md", "Check dates too.");
    assert_ne!(a.revision, r.snapshot().revision);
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
