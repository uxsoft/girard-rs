use super::*;
use crate::github::with_account_repair;

pub(super) fn scan(path: &Path, worker: &mut Worker, requested: bool, fetch: bool) -> Scan {
    // Startup fetch must run even if local configuration is invalid. A remote
    // repair can recover a clean checkout without the user editing files.
    let fetch_error = if fetch {
        let result = fetch_origin(path).and_then(|_| {
            if dirty_fingerprint(path)?.is_none() {
                fast_forward(path)?;
            }
            Ok(())
        });
        result.err()
    } else {
        None
    };
    // After the fast-forward, so a repository migrated elsewhere is not renamed twice.
    if let Err(error) = migrate_repository(path) {
        tracing::warn!("{error:#}");
    }
    let snapshot = read_snapshot(path).map_err(|e| format!("{e:#}"));
    if let Err(error) = &snapshot {
        return Scan {
            status: format!("Configuration error: {error}"),
            snapshot,
        };
    }
    let result = (|| -> Result<String> {
        let dirty = dirty_fingerprint(path)?;
        let stable = dirty.is_some() && worker.dirty == dirty;
        worker.dirty = dirty;
        if requested || fetch || stable {
            let result = synchronize(path, false);
            worker.pending_push = result.is_err();
            result?;
            worker.dirty = None;
            worker.last_error = None;
            if let Some(error) = fetch_error {
                worker.pending_push = true;
                return Err(error);
            }
            Ok("Synced".into())
        } else if dirty.is_some() {
            Ok("Changes pending".into())
        } else if worker.pending_push {
            Ok(worker
                .last_error
                .clone()
                .unwrap_or_else(|| "Push pending. Retry sync.".into()))
        } else {
            Ok("Synced".into())
        }
    })();
    let status = match result {
        Ok(status) => status,
        Err(error) => {
            let status = format!("Sync failed: {error:#}");
            worker.last_error = Some(status.clone());
            status
        }
    };
    // Fast-forward and commits may have changed files during this scan.
    Scan {
        snapshot: read_snapshot(path).map_err(|e| format!("{e:#}")),
        status,
    }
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

/// Fast-forward only. Dirty work is committed locally even when fetch/push fails.
pub fn synchronize(path: &Path, fetch: bool) -> Result<()> {
    let fetch_result = if fetch { fetch_origin(path) } else { Ok(()) };
    let dirty = !git(path, &["status", "--porcelain=v1", "-z"])?.is_empty();
    if dirty {
        git(path, &["add", "--all"])?;
        git(
            path,
            &["commit", "-m", "Update assistant configuration and memory"],
        )?;
    }
    fetch_result?;
    fast_forward(path)?;
    let branch = current_branch(path)?;
    let remote_ref = format!("refs/remotes/origin/{branch}");
    if git(path, &["show-ref", "--verify", &remote_ref]).is_ok() {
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
