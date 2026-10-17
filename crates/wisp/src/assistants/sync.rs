use super::*;
use crate::github::with_account_repair;

/// How long an assistant stays idle, with no new edits, before its work is synced.
pub(super) const IDLE_SYNC: Duration = Duration::from_secs(600);

/// Local commits and the remote branch changed the same lines. The aborted
/// rebase leaves the local commits in place for the assistant to rebase.
#[derive(Debug)]
pub struct SyncConflict {
    pub branch: String,
    pub remote: String,
}

impl std::fmt::Display for SyncConflict {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "local commits conflict with origin/{}. Resolve them in the assistant chat.",
            self.branch
        )
    }
}

impl std::error::Error for SyncConflict {}

/// `quiet_since` is when the assistant last started or finished a turn.
pub(super) fn scan(
    path: &Path,
    worker: &mut Worker,
    requested: bool,
    fetch: bool,
    quiet_since: Instant,
    now: Instant,
) -> Scan {
    if requested {
        worker.conflict_prompted = None;
    }
    // The assistant is resolving conflicts; committing now would corrupt its rebase.
    if rebase_in_progress(path).unwrap_or(false) {
        return Scan {
            snapshot: read_snapshot(path).map_err(|e| format!("{e:#}")),
            status: "Rebase in progress. Finish it in the assistant chat, then Retry sync.".into(),
            conflict: None,
        };
    }
    // Startup fetch must run even if local configuration is invalid. A remote
    // repair can recover a clean checkout without the user editing files.
    // Fetch failures and diverged history surface from the sync below.
    if fetch
        && fetch_origin(path).is_ok()
        && matches!(dirty_fingerprint(path), Ok(None))
        && let Err(error) = fast_forward(path)
    {
        tracing::info!("Startup fast-forward skipped: {error:#}");
    }
    // After the fast-forward, so a repository migrated elsewhere is not renamed twice.
    if let Err(error) = migrate_repository(path) {
        tracing::warn!("{error:#}");
    }
    let snapshot = read_snapshot(path).map_err(|e| format!("{e:#}"));
    if let Err(error) = &snapshot {
        return Scan {
            status: format!("Configuration error: {error}"),
            snapshot,
            conflict: None,
        };
    }
    let result = (|| -> Result<String> {
        let dirty = dirty_fingerprint(path)?;
        if worker.dirty != dirty {
            worker.dirty = dirty;
            worker.changed_at = Some(now);
        }
        let work = dirty.is_some() || worker.pending_push || has_unpushed(path)?;
        let quiet = [Some(quiet_since), worker.changed_at, worker.last_attempt];
        if sync_due(requested || fetch, work, quiet, now) {
            worker.last_attempt = Some(now);
            let result = synchronize(path);
            worker.pending_push = result.is_err();
            result?;
            worker.dirty = None;
            worker.last_error = None;
            worker.conflict_prompted = None;
            Ok("Synced".into())
        } else if worker.pending_push {
            Ok(worker
                .last_error
                .clone()
                .unwrap_or_else(|| "Push pending. Retry sync.".into()))
        } else if work {
            Ok("Changes pending · syncs after 10 min idle".into())
        } else {
            Ok("Synced".into())
        }
    })();
    let mut conflict = None;
    let status = match result {
        Ok(status) => status,
        Err(error) => {
            // Ask the assistant once per remote head; Retry sync asks again.
            if let Some(c) = error.downcast_ref::<SyncConflict>()
                && worker.conflict_prompted.as_ref() != Some(&c.remote)
            {
                worker.conflict_prompted = Some(c.remote.clone());
                conflict = Some(c.branch.clone());
            }
            let status = format!("Sync failed: {error:#}");
            worker.last_error = Some(status.clone());
            status
        }
    };
    // Fast-forward and commits may have changed files during this scan.
    Scan {
        snapshot: read_snapshot(path).map_err(|e| format!("{e:#}")),
        status,
        conflict,
    }
}

/// Whether to sync now: on request, or once work has been quiet for [`IDLE_SYNC`].
/// `quiet` holds the times of the last turn change, edit and sync attempt.
pub(super) fn sync_due(
    forced: bool,
    work: bool,
    quiet: [Option<Instant>; 3],
    now: Instant,
) -> bool {
    if forced {
        return true;
    }
    let last = quiet.into_iter().flatten().max();
    work && last.is_none_or(|last| now.saturating_duration_since(last) >= IDLE_SYNC)
}

/// Commits and pushes on quit, if there is anything to push.
pub(super) fn sync_before_quit(path: &Path, worker: &mut Worker) -> Result<()> {
    let dirty = !git(path, &["status", "--porcelain=v1", "-z"])?.is_empty();
    if dirty || worker.pending_push || has_unpushed(path)? {
        synchronize(path)?;
        worker.pending_push = false;
    }
    Ok(())
}

pub(super) fn dirty_fingerprint(path: &Path) -> Result<Option<u64>> {
    let status = git(path, &["status", "--porcelain=v1", "-z"])?;
    if status.is_empty() {
        return Ok(None);
    }
    let mut hash = DefaultHasher::new();
    status.hash(&mut hash);
    let files = git(
        path,
        &[
            "ls-files",
            "--cached",
            "--others",
            "--exclude-standard",
            "-z",
        ],
    )?;
    for file in files.split(|b| *b == 0).filter(|f| !f.is_empty()) {
        file.hash(&mut hash);
        let file = path.join(String::from_utf8_lossy(file).as_ref());
        if let Ok(meta) = std::fs::symlink_metadata(&file) {
            meta.len().hash(&mut hash);
            meta.modified().ok().hash(&mut hash);
        }
    }
    Ok(Some(hash.finish()))
}

/// Commit, fetch, rebase onto origin, push. Dirty work is committed locally
/// even when fetch, rebase, or push fails. Never force-pushes.
pub fn synchronize(path: &Path) -> Result<()> {
    ensure!(
        !rebase_in_progress(path)?,
        "A rebase is in progress. Finish it in the assistant chat, then Retry sync."
    );
    let dirty = !git(path, &["status", "--porcelain=v1", "-z"])?.is_empty();
    if dirty {
        git(path, &["add", "--all"])?;
        git(
            path,
            &["commit", "-m", "Update assistant configuration and memory"],
        )?;
    }
    fetch_origin(path)?;
    let branch = current_branch(path)?;
    let remote_ref = format!("refs/remotes/origin/{branch}");
    if git(path, &["show-ref", "--verify", &remote_ref]).is_ok() {
        if git(path, &["rebase", &remote_ref]).is_err() {
            let _ = git(path, &["rebase", "--abort"]);
            let remote = String::from_utf8(git(path, &["rev-parse", &remote_ref])?)?;
            return Err(SyncConflict {
                branch,
                remote: remote.trim().to_string(),
            }
            .into());
        }
        let range = format!("{remote_ref}..HEAD");
        if String::from_utf8(git(path, &["rev-list", "--count", &range])?)?.trim() == "0" {
            return Ok(());
        }
    }
    with_account_repair(path, "origin", || {
        git(path, &["push", "--set-upstream", "origin", &branch])
    })?;
    Ok(())
}

fn fetch_origin(path: &Path) -> Result<()> {
    with_account_repair(path, "origin", || git(path, &["fetch", "origin"])).map(|_| ())
}

/// Local commits not yet on origin, judged from the last fetch.
pub(super) fn has_unpushed(path: &Path) -> Result<bool> {
    if git(path, &["rev-parse", "--verify", "--quiet", "HEAD"]).is_err() {
        return Ok(false);
    }
    let remote_ref = format!("refs/remotes/origin/{}", current_branch(path)?);
    if git(path, &["show-ref", "--verify", &remote_ref]).is_err() {
        return Ok(true);
    }
    let range = format!("{remote_ref}..HEAD");
    Ok(String::from_utf8(git(path, &["rev-list", "--count", &range])?)?.trim() != "0")
}

pub(super) fn rebase_in_progress(path: &Path) -> Result<bool> {
    // One process for both paths: this runs on every scan.
    let dirs = String::from_utf8(git(
        path,
        &[
            "rev-parse",
            "--git-path",
            "rebase-merge",
            "--git-path",
            "rebase-apply",
        ],
    )?)?;
    Ok(dirs
        .lines()
        .filter(|dir| !dir.trim().is_empty())
        .any(|dir| path.join(dir.trim()).exists()))
}

pub(super) fn current_branch(path: &Path) -> Result<String> {
    Ok(
        String::from_utf8(git(path, &["symbolic-ref", "--short", "HEAD"])?)?
            .trim()
            .to_string(),
    )
}

pub(super) fn fast_forward(path: &Path) -> Result<()> {
    let remote_ref = format!("refs/remotes/origin/{}", current_branch(path)?);
    if git(path, &["show-ref", "--verify", &remote_ref]).is_ok() {
        git(path, &["merge", "--ff-only", &remote_ref])?;
    }
    Ok(())
}
