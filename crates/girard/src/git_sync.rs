//! Keeping a folder's Git repository in step with its `origin`: commit local
//! work, rebase onto the remote branch and push. Keeps the global skills in
//! sync.

use std::{
    collections::hash_map::DefaultHasher,
    hash::{Hash, Hasher},
    path::Path,
};

use anyhow::{Result, ensure};

use crate::git::{git, git_stdout};
use crate::github::with_account_repair;

/// Local commits and the remote branch changed the same lines. The aborted
/// rebase leaves the local commits in place to be rebased in a chat.
#[derive(Debug)]
pub struct SyncConflict {
    pub branch: String,
    pub remote: String,
}

impl std::fmt::Display for SyncConflict {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "local commits conflict with origin/{}. Resolve them in a chat.",
            self.branch
        )
    }
}

impl std::error::Error for SyncConflict {}

/// A fingerprint of the uncommitted changes; `None` when the tree is clean.
pub fn dirty_fingerprint(path: &Path) -> Result<Option<u64>> {
    let status = git_stdout(path, &["status", "--porcelain=v1", "-z"])?;
    if status.is_empty() {
        return Ok(None);
    }
    let mut hash = DefaultHasher::new();
    status.hash(&mut hash);
    let files = git_stdout(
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
/// with `message` even when fetch, rebase, or push fails. Never force-pushes.
pub fn synchronize(path: &Path, message: &str) -> Result<()> {
    ensure!(
        !rebase_in_progress(path)?,
        "A rebase is in progress. Finish it in the chat, then Retry sync."
    );
    let dirty = !git_stdout(path, &["status", "--porcelain=v1", "-z"])?.is_empty();
    if dirty {
        git(path, &["add", "--all"])?;
        git(path, &["commit", "-m", message])?;
    }
    fetch_origin(path)?;
    let branch = current_branch(path)?;
    let remote_ref = format!("refs/remotes/origin/{branch}");
    if git(path, &["show-ref", "--verify", &remote_ref]).is_ok() {
        if git(path, &["rebase", &remote_ref]).is_err() {
            let _ = git(path, &["rebase", "--abort"]);
            let remote = String::from_utf8(git_stdout(path, &["rev-parse", &remote_ref])?)?;
            return Err(SyncConflict {
                branch,
                remote: remote.trim().to_string(),
            }
            .into());
        }
        let range = format!("{remote_ref}..HEAD");
        if String::from_utf8(git_stdout(path, &["rev-list", "--count", &range])?)?.trim() == "0" {
            return Ok(());
        }
    }
    with_account_repair(path, "origin", || {
        git(path, &["push", "--set-upstream", "origin", &branch])
    })?;
    Ok(())
}

pub fn fetch_origin(path: &Path) -> Result<()> {
    with_account_repair(path, "origin", || git(path, &["fetch", "origin"])).map(|_| ())
}

/// Local commits not yet on origin, judged from the last fetch.
pub fn has_unpushed(path: &Path) -> Result<bool> {
    if git(path, &["rev-parse", "--verify", "--quiet", "HEAD"]).is_err() {
        return Ok(false);
    }
    let remote_ref = format!("refs/remotes/origin/{}", current_branch(path)?);
    if git(path, &["show-ref", "--verify", &remote_ref]).is_err() {
        return Ok(true);
    }
    let range = format!("{remote_ref}..HEAD");
    Ok(String::from_utf8(git_stdout(path, &["rev-list", "--count", &range])?)?.trim() != "0")
}

pub fn rebase_in_progress(path: &Path) -> Result<bool> {
    // One process for both paths: this runs on every scan.
    let dirs = String::from_utf8(git_stdout(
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

pub fn current_branch(path: &Path) -> Result<String> {
    Ok(
        String::from_utf8(git_stdout(path, &["symbolic-ref", "--short", "HEAD"])?)?
            .trim()
            .to_string(),
    )
}

pub fn fast_forward(path: &Path) -> Result<()> {
    let remote_ref = format!("refs/remotes/origin/{}", current_branch(path)?);
    if git(path, &["show-ref", "--verify", &remote_ref]).is_ok() {
        git(path, &["merge", "--ff-only", &remote_ref])?;
    }
    Ok(())
}
