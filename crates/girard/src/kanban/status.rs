//! What a ticket's worktree has next to its merge target, for its card.

use super::*;
use crate::git::git_answer;

/// A started ticket's worktree next to its merge target.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct GitStatus {
    /// The target as the card names it: `main`, or `origin/main` as last
    /// fetched.
    pub target: String,
    /// The target is a remote's branch, known as of its last fetch.
    pub fetched: bool,
    /// Commits on the ticket's branch that the target doesn't have.
    pub ahead: usize,
    /// Commits on the target that the ticket's branch doesn't have.
    pub behind: usize,
    /// Files changed or untracked and not committed.
    pub uncommitted: usize,
    /// Lines added and removed since the branch forked from the target,
    /// uncommitted edits included.
    pub added: usize,
    pub removed: usize,
    /// The files merging the target in would conflict in; `None` when git
    /// can't tell.
    pub conflicts: Option<Vec<String>>,
    /// The commits compared, so an unchanged pair keeps its conflict check.
    head: String,
    target_commit: String,
}

/// `ticket`'s status against its target, as last fetched: nothing is
/// fetched. `previous` spares the conflict check when neither side moved.
/// Blocking.
pub fn git_status(
    project: &ProjectRecord,
    local: bool,
    ticket: &Ticket,
    previous: Option<&GitStatus>,
) -> Result<GitStatus> {
    let path = &ticket.worktree;
    let branch = match &ticket.target {
        Some(branch) => branch.clone(),
        None => git_workflow::target_for(project, local)?,
    };
    let (reference, target) = if local {
        (format!("refs/heads/{branch}"), branch)
    } else {
        let remote = &project.remote;
        (
            format!("refs/remotes/{remote}/{branch}"),
            format!("{remote}/{branch}"),
        )
    };
    let target_commit = text(
        path,
        &["rev-parse", "--verify", &format!("{reference}^{{commit}}")],
    )
    .with_context(|| format!("{target} doesn't exist"))?;
    let head = git_workflow::head(path)?;
    let counts = text(
        path,
        &[
            "rev-list",
            "--left-right",
            "--count",
            &format!("{target_commit}...{head}"),
        ],
    )?;
    let (behind, ahead) = parse_left_right(&counts).context("Unexpected rev-list output")?;
    // Never takes the index lock from under the agent.
    let status = git_stdout(path, &["--no-optional-locks", "status", "--porcelain"])?;
    let uncommitted = String::from_utf8_lossy(&status).lines().count();
    let base = text(path, &["merge-base", &target_commit, &head])
        .ok()
        .or_else(|| ticket.base.clone());
    let (added, removed) = match &base {
        Some(base) => parse_shortstat(&text(path, &["diff", "--shortstat", base])?),
        None => (0, 0),
    };
    let conflicts = match previous {
        Some(p) if p.head == head && p.target_commit == target_commit => p.conflicts.clone(),
        // Nothing to merge in can't conflict.
        _ if behind == 0 => Some(Vec::new()),
        _ => conflicts(path, &target_commit, &head),
    };
    Ok(GitStatus {
        target,
        fetched: !local,
        ahead,
        behind,
        uncommitted,
        added,
        removed,
        conflicts,
        head,
        target_commit,
    })
}

/// The files merging `target` into `head` would conflict in, without
/// touching the worktree; `None` when this git can't tell.
fn conflicts(path: &Path, target: &str, head: &str) -> Option<Vec<String>> {
    let args = [
        "merge-tree",
        "--write-tree",
        "--name-only",
        "--no-messages",
        target,
        head,
    ];
    match git_answer(path, &args) {
        Ok((true, _)) => Some(Vec::new()),
        Ok((false, out)) => Some(parse_conflicts(&String::from_utf8_lossy(&out))),
        Err(error) => {
            tracing::debug!("Checking for merge conflicts: {error:#}");
            None
        }
    }
}

/// `rev-list --left-right --count`'s two counts.
pub(super) fn parse_left_right(out: &str) -> Option<(usize, usize)> {
    let mut counts = out.split_whitespace().map(str::parse);
    match (counts.next(), counts.next(), counts.next()) {
        (Some(Ok(left)), Some(Ok(right)), None) => Some((left, right)),
        _ => None,
    }
}

/// The insertions and deletions in `diff --shortstat`'s line.
pub(super) fn parse_shortstat(out: &str) -> (usize, usize) {
    let (mut added, mut removed) = (0, 0);
    for part in out.split(',') {
        let mut words = part.split_whitespace();
        let (Some(Ok(n)), Some(word)) = (words.next().map(str::parse), words.next()) else {
            continue;
        };
        if word.starts_with("insertion") {
            added = n;
        } else if word.starts_with("deletion") {
            removed = n;
        }
    }
    (added, removed)
}

/// The conflicted files in `merge-tree --write-tree --name-only`'s output:
/// the lines after the tree's id, up to the first blank one.
pub(super) fn parse_conflicts(out: &str) -> Vec<String> {
    let mut files: Vec<String> = Vec::new();
    for line in out.lines().skip(1).take_while(|l| !l.is_empty()) {
        if !files.iter().any(|f| f == line) {
            files.push(line.to_string());
        }
    }
    files
}
