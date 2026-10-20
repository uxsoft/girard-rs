use super::*;
use crate::github::with_account_repair;

pub(super) fn text(path: &Path, args: &[&str]) -> Result<String> {
    Ok(String::from_utf8(git(path, args)?)?.trim().to_string())
}
pub(super) fn head(path: &Path) -> Result<String> {
    text(path, &["rev-parse", "HEAD"])
}
pub(super) fn clean(path: &Path) -> Result<bool> {
    Ok(git(path, &["status", "--porcelain", "--untracked-files=all"])?.is_empty())
}
pub fn target(project: &ProjectRecord) -> Result<String> {
    let branch = if let Some(b) = &project.target_branch {
        b.clone()
    } else {
        let reference = text(&project.path, &["symbolic-ref", &format!("refs/remotes/{}/HEAD",project.remote)])
            .context("Set the merge target with the Kanban board's branch button; the remote default branch is unknown")?;
        reference
            .strip_prefix(&format!("refs/remotes/{}/", project.remote))
            .context("Invalid remote default branch")?
            .to_string()
    };
    git(&project.path, &["check-ref-format", "--branch", &branch])?;
    ensure!(!branch.starts_with('-'), "Invalid target branch");
    ensure!(
        !project.remote.starts_with('-') && !project.remote.is_empty(),
        "Invalid remote"
    );
    Ok(branch)
}
pub fn prepare(project: &ProjectRecord, ticket: &mut Ticket) -> Result<()> {
    ensure!(!ticket.deletion_pending, "Ticket is pending deletion");
    if ticket.prepared {
        ensure!(
            ticket.worktree.join(".git").exists(),
            "Ticket worktree is missing"
        );
        return Ok(());
    }
    if ticket.base.is_none() {
        let branch = target(project)?;
        // Fetch before recording the immutable starting point.
        with_account_repair(&project.path, &project.remote, || {
            git(&project.path, &["fetch", &project.remote, &branch])
        })?;
        ticket.base = Some(text(&project.path, &["rev-parse", "FETCH_HEAD"])?);
        ticket.save()?;
    }
    let path = ticket.worktree.to_str().context("Non-UTF8 worktree path")?;
    if ticket.worktree.join(".git").exists() {
        ensure!(
            text(&ticket.worktree, &["symbolic-ref", "--short", "HEAD"])? == ticket.branch,
            "Unexpected branch in ticket worktree"
        );
    } else {
        if let Some(parent) = ticket.worktree.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let reference = format!("refs/heads/{}", ticket.branch);
        if git(&project.path, &["show-ref", "--verify", &reference]).is_ok() {
            git(&project.path, &["worktree", "add", path, &ticket.branch])?;
        } else {
            git(
                &project.path,
                &[
                    "worktree",
                    "add",
                    "-b",
                    &ticket.branch,
                    path,
                    ticket
                        .base
                        .as_deref()
                        .context("Ticket has no base commit")?,
                ],
            )?;
        }
    }
    ticket.prepared = true;
    ticket.error = None;
    ticket.save()
}
pub fn orchestrator_ready(project: &ProjectRecord, branch: &str) -> Result<()> {
    ensure!(
        text(&project.path, &["symbolic-ref", "--short", "HEAD"])? == branch,
        "Orchestrator must be on {branch}; switch its branch before merging"
    );
    ensure!(
        clean(&project.path)?,
        "Orchestrator has uncommitted files; commit or move them before merging"
    );
    Ok(())
}
pub(super) fn checkpoint(ticket: &mut Ticket, step: MergeStep) -> Result<()> {
    ticket.step = step;
    ticket.save()
}
/// Each phase reconciles Git state, so a crash between a side effect and its checkpoint is safe.
pub fn merge(project: &ProjectRecord, ticket: &mut Ticket) -> Result<()> {
    ensure!(!ticket.deletion_pending, "Ticket is pending deletion");
    if ticket.target.is_none() {
        ticket.target = Some(target(project)?);
        ticket.save()?;
    }
    let branch = ticket
        .target
        .clone()
        .context("Ticket has no target branch")?;
    orchestrator_ready(project, &branch)?;
    let path = &ticket.worktree.clone();
    if ticket.step == MergeStep::Commit {
        commit(ticket, path)?;
    }
    if ticket.step == MergeStep::Integrate {
        integrate(project, ticket, path, &branch)?;
    }
    if ticket.step == MergeStep::Push {
        push(project, ticket, path, &branch)?;
    }
    if ticket.step == MergeStep::UpdateOrchestrator {
        update_orchestrator(project, ticket, &branch)?;
    }
    if ticket.step == MergeStep::Cleanup {
        cleanup(project, ticket, path)?;
    }
    Ok(())
}

fn commit(ticket: &mut Ticket, path: &Path) -> Result<()> {
    if !clean(path)? {
        git(path, &["add", "--all"])?;
        git(path, &["commit", "-m", &ticket.title])?;
    }
    checkpoint(ticket, MergeStep::Integrate)?;
    Ok(())
}

fn integrate(
    project: &ProjectRecord,
    ticket: &mut Ticket,
    path: &Path,
    branch: &str,
) -> Result<()> {
    ensure!(
        git(path, &["diff", "--name-only", "--diff-filter=U"])?.is_empty(),
        "Resolve merge conflicts in the ticket session, commit, then Retry merge"
    );
    // A pending merge needs a commit, even when all conflicts have been staged.
    if git(path, &["rev-parse", "--verify", "MERGE_HEAD"]).is_ok() {
        bail!("Finish the merge commit in the ticket session, then Retry merge");
    }
    ensure!(
        clean(path)?,
        "Commit ticket changes before retrying the merge"
    );
    // Ticket worktrees share the repository config the repair writes.
    with_account_repair(&project.path, &project.remote, || {
        git(path, &["fetch", &project.remote, branch])
    })?;
    let remote_head = text(path, &["rev-parse", "FETCH_HEAD"])?;
    // Preserve locally committed Orchestrator work without rewriting it.
    ensure!(
        git(
            path,
            &[
                "merge-base",
                "--is-ancestor",
                &head(&project.path)?,
                &remote_head
            ]
        )
        .is_ok(),
        "Orchestrator has unpublished or diverged commits; synchronize the Orchestrator first"
    );
    let ticket_head = text(path, &["rev-parse", &ticket.branch])?;
    let current = head(path)?;
    let detached = git(path, &["symbolic-ref", "--quiet", "HEAD"]).is_err();
    // Reuse a completed integration after a crash or agent conflict resolution.
    let integrated = detached
        && git(
            path,
            &["merge-base", "--is-ancestor", &ticket_head, &current],
        )
        .is_ok()
        && git(
            path,
            &["merge-base", "--is-ancestor", &remote_head, &current],
        )
        .is_ok();
    if !integrated {
        if !detached {
            git(path, &["checkout", "--detach", &remote_head])?;
        } else if git(path, &["merge-base", "--is-ancestor", &remote_head, "HEAD"]).is_err() {
            git(
                path,
                &[
                    "merge",
                    "--no-ff",
                    "-m",
                    "Update merge target",
                    &remote_head,
                ],
            )?;
        }
        git(
            path,
            &[
                "merge",
                "--no-ff",
                "-m",
                &format!("Merge ticket: {}", ticket.title),
                &ticket.branch,
            ],
        )?;
    }
    ticket.integration = Some(head(path)?);
    // Anchor detached integration commits across restarts and eventual cleanup.
    git(
        path,
        &[
            "update-ref",
            &format!("refs/wisp/merges/{}", ticket.id),
            ticket
                .integration
                .as_deref()
                .context("Ticket has no integration commit")?,
        ],
    )?;
    checkpoint(ticket, MergeStep::Push)?;
    Ok(())
}

fn push(project: &ProjectRecord, ticket: &mut Ticket, path: &Path, branch: &str) -> Result<()> {
    let commit = ticket
        .integration
        .as_deref()
        .context("Missing integration commit")?;
    let refspec = format!("{commit}:refs/heads/{branch}");
    if let Err(error) = with_account_repair(&project.path, &project.remote, || {
        git(path, &["push", &project.remote, &refspec])
    }) {
        checkpoint(ticket, MergeStep::Integrate)?;
        return Err(error);
    }
    checkpoint(ticket, MergeStep::UpdateOrchestrator)?;
    Ok(())
}

fn update_orchestrator(project: &ProjectRecord, ticket: &mut Ticket, branch: &str) -> Result<()> {
    orchestrator_ready(project, branch)?;
    with_account_repair(&project.path, &project.remote, || {
        git(
            &project.path,
            &["pull", "--ff-only", &project.remote, branch],
        )
    })?;
    ensure!(
        git(
            &project.path,
            &[
                "merge-base",
                "--is-ancestor",
                ticket
                    .integration
                    .as_deref()
                    .context("Missing integration commit")?,
                "HEAD"
            ]
        )
        .is_ok(),
        "Orchestrator does not contain the ticket merge"
    );
    checkpoint(ticket, MergeStep::Cleanup)?;
    Ok(())
}

fn cleanup(project: &ProjectRecord, ticket: &mut Ticket, path: &Path) -> Result<()> {
    if path.exists() {
        // Integration is already published and present in the Orchestrator checkout. Discard all
        // remaining ticket files, including ignored build artifacts.
        git(
            &project.path,
            &[
                "worktree",
                "remove",
                "--force",
                path.to_str().context("Non-UTF8 worktree path")?,
            ],
        )?;
    }
    // The ticket branch is merged and pushed; Done keeps only the card.
    let reference = format!("refs/heads/{}", ticket.branch);
    if ticket.branch == format!("wisp/{}", ticket.id)
        && project.target_branch.as_deref() != Some(&ticket.branch)
        && !text(
            &project.path,
            &["for-each-ref", "--format=%(refname)", &reference],
        )?
        .is_empty()
    {
        git(&project.path, &["branch", "-D", "--", &ticket.branch])
            .context("Deleting ticket branch")?;
    }
    ticket.stage = Stage::Done;
    ticket.error = None;
    checkpoint(ticket, MergeStep::Complete)?;
    Ok(())
}
/// Where the ticket's changes fork from its target branch, fetched first when
/// possible, otherwise the commit the ticket started from.
pub fn merge_base(project: &ProjectRecord, ticket: &Ticket) -> Result<String> {
    let path = &ticket.worktree;
    let fetched = ticket
        .target
        .clone()
        .map(Ok)
        .unwrap_or_else(|| target(project))
        .ok()
        .and_then(|branch| {
            with_account_repair(&project.path, &project.remote, || {
                git(path, &["fetch", &project.remote, &branch])
            })
            .ok()?;
            text(path, &["merge-base", "FETCH_HEAD", "HEAD"]).ok()
        });
    fetched
        .or_else(|| ticket.base.clone())
        .context("Cannot find where the ticket branched from its target")
}
