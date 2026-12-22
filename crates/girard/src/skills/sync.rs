//! Syncing the skills folder with a Git remote, so computers share skills.
//! Local work is committed, rebased onto the remote branch and pushed; a
//! rebase that conflicts is left for a chat to resolve.

use std::path::Path;

use anyhow::{Context as _, Result, ensure};

use crate::git::git;
use crate::git_sync::{self, SyncConflict};
use crate::github::with_account_repair;

const COMMIT_MESSAGE: &str = "Update skills";

/// What survives between syncs of the skills folder.
#[derive(Default)]
pub(super) struct Worker {
    /// The last push failed, so the next sync retries it.
    pending_push: bool,
    /// The remote head a chat was last asked to rebase onto.
    conflict_prompted: Option<String>,
}

/// The outcome of a sync.
pub(super) struct Outcome {
    pub status: String,
    /// The branch to rebase, while local commits conflict with the remote.
    pub conflict: Option<String>,
    /// A chat should be asked to resolve the conflict: it is new.
    pub prompt: bool,
}

/// Whether `dir` is the top of a Git repository of its own, not a folder
/// inside some other repository (a dotfiles repository in the home folder).
pub fn is_repo(dir: &Path) -> bool {
    let Ok(top) = git(dir, &["rev-parse", "--show-toplevel"]) else {
        return false;
    };
    let top = String::from_utf8_lossy(&top);
    match (
        std::fs::canonicalize(top.trim()),
        std::fs::canonicalize(dir),
    ) {
        (Ok(top), Ok(dir)) => top == dir,
        _ => false,
    }
}

/// Makes `dir` a Git repository of its own, if it isn't one.
pub(super) fn ensure_repo(dir: &Path) -> Result<()> {
    std::fs::create_dir_all(dir).context("Creating the skills folder")?;
    if !is_repo(dir) {
        git(dir, &["init"])?;
    }
    // Marketplace skills stay on this computer.
    crate::skill_install::write_exclude(dir)
}

/// The remote's default branch; `None` while it has no commits.
fn remote_default_branch(dir: &Path) -> Result<Option<String>> {
    let out = with_account_repair(dir, "origin", || {
        git(dir, &["ls-remote", "--symref", "origin", "HEAD"])
    })?;
    Ok(String::from_utf8_lossy(&out).lines().find_map(|line| {
        line.strip_prefix("ref: refs/heads/")
            .and_then(|rest| rest.split_whitespace().next())
            .map(str::to_string)
    }))
}

fn has_head(dir: &Path) -> bool {
    git(dir, &["rev-parse", "--verify", "--quiet", "HEAD"]).is_ok()
}

fn has_remote_branch(dir: &Path, branch: &str) -> bool {
    let reference = format!("refs/remotes/origin/{branch}");
    git(dir, &["show-ref", "--verify", "--quiet", &reference]).is_ok()
}

/// The remote branch to sync with, judged from the last fetch: the remote's
/// default branch, else one named like the local branch, else any. With an
/// empty remote it is the remote's default name, which doesn't exist yet.
fn target_branch(dir: &Path) -> Result<Option<String>> {
    let default = remote_default_branch(dir)?;
    if let Some(branch) = default.as_deref().filter(|b| has_remote_branch(dir, b)) {
        return Ok(Some(branch.to_string()));
    }
    if has_head(dir)
        && let Ok(branch) = git_sync::current_branch(dir)
        && has_remote_branch(dir, &branch)
    {
        return Ok(Some(branch));
    }
    let branches = git(
        dir,
        &[
            "for-each-ref",
            "--format=%(refname:strip=3)",
            "refs/remotes/origin",
        ],
    )?;
    let any = String::from_utf8_lossy(&branches)
        .lines()
        .map(str::trim)
        .find(|b| !b.is_empty() && *b != "HEAD")
        .map(str::to_string);
    Ok(any.or(default))
}

/// A folder without commits takes the remote's branch as it is; true when
/// the folder has commits now.
fn adopt_remote_branch(dir: &Path) -> Result<bool> {
    if has_head(dir) {
        return Ok(true);
    }
    match target_branch(dir)? {
        Some(branch) if has_remote_branch(dir, &branch) => {
            git(
                dir,
                &["checkout", "-B", &branch, &format!("origin/{branch}")],
            )?;
            Ok(true)
        }
        _ => Ok(false),
    }
}

/// Points the skills folder at `url` and syncs: local skills are committed
/// and rebased onto the remote's, then pushed. A folder without commits
/// takes the remote's branch as it is.
pub(super) fn connect(dir: &Path, url: &str) -> Result<()> {
    let url = url.trim();
    ensure!(!url.is_empty(), "Enter the repository's URL.");
    ensure_repo(dir)?;
    if git(dir, &["remote", "get-url", "origin"]).is_ok() {
        git(dir, &["remote", "set-url", "origin", url])?;
    } else {
        git(dir, &["remote", "add", "origin", url])?;
    }
    if !git(dir, &["status", "--porcelain=v1", "-z"])?.is_empty() {
        git(dir, &["add", "--all"])?;
        git(dir, &["commit", "-m", "Add skills"])?;
    }
    git_sync::fetch_origin(dir)?;
    if !adopt_remote_branch(dir)? {
        // Neither side has skills yet.
        return Ok(());
    }
    // Local skills go onto the remote's branch, under its name.
    if let Some(branch) = target_branch(dir)?
        && git_sync::current_branch(dir)? != branch
    {
        git(dir, &["branch", "-M", &branch])?;
    }
    git_sync::synchronize(dir, COMMIT_MESSAGE)
}

/// Stops syncing: forgets the remote, keeping the history.
pub(super) fn disconnect(dir: &Path) -> Result<()> {
    if is_repo(dir) && git(dir, &["remote", "get-url", "origin"]).is_ok() {
        git(dir, &["remote", "remove", "origin"])?;
    }
    Ok(())
}

/// Points `origin` back at `previous` after connecting elsewhere failed, or
/// removes it when there was none.
pub(super) fn restore_remote(dir: &Path, previous: Option<&str>) -> Result<()> {
    if !is_repo(dir) {
        return Ok(());
    }
    match previous {
        Some(url) => git(dir, &["remote", "set-url", "origin", url]).map(|_| ()),
        None => disconnect(dir),
    }
}

/// Syncs when `force`d or when there is local work. `fetch` first catches
/// up with the remote while the folder is clean.
pub(super) fn run(dir: &Path, worker: &mut Worker, fetch: bool, force: bool) -> Outcome {
    let outcome = |status: String| Outcome {
        status,
        conflict: None,
        prompt: false,
    };
    if !is_repo(dir) {
        return outcome("The skills folder is no longer a Git repository. Connect again.".into());
    }
    if let Err(error) = crate::skill_install::write_exclude(dir) {
        tracing::warn!("Cannot keep marketplace skills out of the skills sync: {error:#}");
    }
    match git_sync::rebase_in_progress(dir) {
        Ok(true) => {
            return outcome(
                "Rebase in progress. Finish it in the Skills sync chat, then Sync now.".into(),
            );
        }
        Ok(false) => {}
        Err(error) => return outcome(format!("Sync failed: {error:#}")),
    }
    if fetch
        && git_sync::fetch_origin(dir).is_ok()
        && matches!(git_sync::dirty_fingerprint(dir), Ok(None))
        && let Err(error) = git_sync::fast_forward(dir)
    {
        tracing::info!("Skills fast-forward skipped: {error:#}");
    }
    // A folder without commits waits for the remote's, or its own, first skill.
    if !has_head(dir) && matches!(git_sync::dirty_fingerprint(dir), Ok(None)) {
        match adopt_remote_branch(dir) {
            Ok(true) => {}
            Ok(false) => return outcome("Synced".into()),
            Err(error) => return outcome(format!("Sync failed: {error:#}")),
        }
    }
    let work = || -> Result<bool> {
        Ok(git_sync::dirty_fingerprint(dir)?.is_some()
            || worker.pending_push
            || git_sync::has_unpushed(dir)?)
    };
    let result = match work() {
        Ok(work) if force || work => git_sync::synchronize(dir, COMMIT_MESSAGE),
        Ok(_) => Ok(()),
        Err(error) => Err(error),
    };
    match result {
        Ok(()) => {
            worker.pending_push = false;
            worker.conflict_prompted = None;
            outcome("Synced".into())
        }
        Err(error) => {
            worker.pending_push = true;
            if let Some(c) = error.downcast_ref::<SyncConflict>() {
                // Ask a chat once per remote head; Sync now asks again.
                let prompt = worker.conflict_prompted.as_ref() != Some(&c.remote);
                worker.conflict_prompted = Some(c.remote.clone());
                return Outcome {
                    status: format!(
                        "Your skills and origin/{} changed the same files.",
                        c.branch
                    ),
                    conflict: Some(c.branch.clone()),
                    prompt,
                };
            }
            outcome(format!("Sync failed: {error:#}"))
        }
    }
}

/// Forgets the conflict already put to a chat, so the next one is asked again.
pub(super) fn reset_prompt(worker: &mut Worker) {
    worker.conflict_prompted = None;
}

/// Commits and pushes on quit, if there is anything to push.
pub(super) fn before_quit(dir: &Path, worker: &mut Worker) -> Result<()> {
    if !is_repo(dir) || git_sync::rebase_in_progress(dir)? {
        return Ok(());
    }
    let dirty = git_sync::dirty_fingerprint(dir)?.is_some();
    if dirty || worker.pending_push || git_sync::has_unpushed(dir)? {
        git_sync::synchronize(dir, COMMIT_MESSAGE)?;
        worker.pending_push = false;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn identity(path: &Path) {
        git(path, &["config", "user.name", "Skills Test"]).unwrap();
        git(path, &["config", "user.email", "skills@example.invalid"]).unwrap();
    }

    /// A bare remote and two skills folders, made repositories with an identity.
    struct Fixture {
        _temp: tempfile::TempDir,
        remote: String,
        a: PathBuf,
        b: PathBuf,
    }

    impl Fixture {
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
            let (a, b) = (root.join("a"), root.join("b"));
            for dir in [&a, &b] {
                ensure_repo(dir).unwrap();
                identity(dir);
            }
            Self {
                remote: remote.to_string_lossy().into_owned(),
                _temp: temp,
                a,
                b,
            }
        }
    }

    fn write(dir: &Path, file: &str, text: &str) {
        let path = dir.join(file);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    fn read(dir: &Path, file: &str) -> String {
        std::fs::read_to_string(dir.join(file)).unwrap()
    }

    #[test]
    fn connecting_shares_skills_both_ways() {
        let f = Fixture::new();
        write(&f.a, "alpha/SKILL.md", "A");
        write(&f.a, "alpha/scripts/run.sh", "echo a");
        // An empty remote takes the first folder's skills.
        connect(&f.a, &f.remote).unwrap();
        // A folder with skills of its own rebases them onto the remote's.
        write(&f.b, "beta/SKILL.md", "B");
        connect(&f.b, &f.remote).unwrap();
        assert_eq!(read(&f.b, "alpha/scripts/run.sh"), "echo a");
        assert_eq!(read(&f.b, "beta/SKILL.md"), "B");
        let mut worker = Worker::default();
        let outcome = run(&f.a, &mut worker, true, true);
        assert_eq!(outcome.status, "Synced");
        assert_eq!(read(&f.a, "beta/SKILL.md"), "B");
    }

    #[test]
    fn an_empty_folder_takes_the_remote_branch() {
        let f = Fixture::new();
        write(&f.a, "alpha/SKILL.md", "A");
        connect(&f.a, &f.remote).unwrap();
        connect(&f.b, &f.remote).unwrap();
        assert_eq!(read(&f.b, "alpha/SKILL.md"), "A");
        assert_eq!(
            git_sync::current_branch(&f.b).unwrap(),
            git_sync::current_branch(&f.a).unwrap()
        );
        assert!(!git_sync::has_unpushed(&f.b).unwrap());
    }

    #[test]
    fn edits_on_two_computers_conflict_once() {
        let f = Fixture::new();
        write(&f.a, "alpha/SKILL.md", "A");
        connect(&f.a, &f.remote).unwrap();
        connect(&f.b, &f.remote).unwrap();
        write(&f.a, "alpha/SKILL.md", "From A");
        let mut a = Worker::default();
        assert_eq!(run(&f.a, &mut a, false, false).status, "Synced");
        write(&f.b, "alpha/SKILL.md", "From B");
        let mut b = Worker::default();
        let outcome = run(&f.b, &mut b, false, false);
        assert!(outcome.conflict.is_some());
        assert!(outcome.prompt);
        assert!(!git_sync::rebase_in_progress(&f.b).unwrap());
        // The same remote head isn't put to a chat twice.
        let again = run(&f.b, &mut b, false, true);
        assert!(again.conflict.is_some());
        assert!(!again.prompt);
        reset_prompt(&mut b);
        assert!(run(&f.b, &mut b, false, true).prompt);
    }

    #[test]
    fn disconnecting_keeps_history() {
        let f = Fixture::new();
        write(&f.a, "alpha/SKILL.md", "A");
        connect(&f.a, &f.remote).unwrap();
        disconnect(&f.a).unwrap();
        assert!(git(&f.a, &["remote", "get-url", "origin"]).is_err());
        assert!(git(&f.a, &["rev-parse", "HEAD"]).is_ok());
    }

    #[test]
    fn a_folder_inside_another_repository_is_not_one() {
        let f = Fixture::new();
        let nested = f.a.join("nested");
        std::fs::create_dir_all(&nested).unwrap();
        assert!(is_repo(&f.a));
        assert!(!is_repo(&nested));
    }
}
