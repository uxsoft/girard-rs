use super::*;
pub(super) use crate::git_sync::{
    SyncConflict, dirty_fingerprint, fast_forward, fetch_origin, has_unpushed, rebase_in_progress,
};

/// How long an assistant stays idle, with no new edits, before its work is synced.
pub(super) const IDLE_SYNC: Duration = Duration::from_secs(600);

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

/// Commits with the assistant's message, then syncs with origin.
pub fn synchronize(path: &Path) -> Result<()> {
    crate::git_sync::synchronize(path, "Update assistant configuration and memory")
}
