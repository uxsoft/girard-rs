use super::*;

/// How many files in `worktree` aren't committed (changed or untracked), or
/// `None` when it's gone or git can't tell.
pub fn uncommitted_files(worktree: &Path) -> Option<usize> {
    let status = git(
        worktree,
        &["status", "--porcelain", "--untracked-files=all"],
    )
    .ok()?;
    Some(String::from_utf8_lossy(&status).lines().count())
}

/// Cleanup is deliberately idempotent: the pending ticket is the recovery record,
/// and is removed only after Git resources and the transcript are gone.
pub fn delete_ticket(project: &ProjectRecord, ticket: &Ticket) -> Result<()> {
    ensure!(ticket.deletion_pending, "Deletion has not been confirmed");
    ensure!(
        project.id == ticket.project_id,
        "Ticket belongs to another project"
    );
    ensure!(
        project.orchestrator_session_id.as_deref() != Some(&ticket.session_id),
        "Orchestrator cannot be deleted"
    );
    ensure!(
        !store::load_sessions()
            .iter()
            .any(|s| s.id == ticket.session_id && s.project_orchestrator),
        "Orchestrator cannot be deleted"
    );
    // UUIDs prevent path traversal even when persisted metadata was edited.
    uuid::Uuid::parse_str(&ticket.id).context("Invalid ticket ID")?;
    uuid::Uuid::parse_str(&ticket.project_id).context("Invalid project ID")?;
    uuid::Uuid::parse_str(&ticket.session_id).context("Invalid session ID")?;
    let expected = store::data_dir()
        .join("worktrees")
        .join(&project.id)
        .join(&ticket.id);
    ensure!(
        ticket.worktree == expected,
        "Refusing to remove an unmanaged worktree"
    );
    ensure!(
        ticket.owns_branch(),
        "Refusing to delete an unmanaged branch"
    );
    ensure!(
        project.target_branch.as_deref() != Some(&ticket.branch),
        "Cannot delete the merge target branch"
    );
    let path = ticket.worktree.to_str().context("Non-UTF8 worktree path")?;
    let listing = text(&project.path, &["worktree", "list", "--porcelain", "-z"])?;
    let entry = listing.split("\0\0").find(|entry| {
        entry
            .split('\0')
            .next()
            .and_then(|line| line.strip_prefix("worktree "))
            .is_some_and(|registered| same_path(Path::new(registered), &ticket.worktree))
    });
    if let Some(entry) = entry {
        ensure!(
            entry
                .split('\0')
                .any(|line| line == format!("branch refs/heads/{}", ticket.branch)),
            "Worktree does not own the ticket branch"
        );
        if ticket.worktree.try_exists()? {
            let actual = ticket.worktree.canonicalize()?;
            ensure!(
                actual != project.path.canonicalize()?,
                "Cannot remove the Orchestrator checkout"
            );
            ensure!(
                actual
                    == store::data_dir()
                        .canonicalize()?
                        .join("worktrees")
                        .join(&project.id)
                        .join(&ticket.id),
                "Refusing to remove a redirected worktree"
            );
            super::hooks::run_teardown(project, ticket)?;
        }
        git(&project.path, &["worktree", "remove", "--force", path])
            .context("Removing ticket worktree")?;
    } else {
        ensure!(
            !ticket.worktree.try_exists()?,
            "Worktree path exists but is not registered to this repository"
        );
    }
    let reference = format!("refs/heads/{}", ticket.branch);
    if !text(
        &project.path,
        &["for-each-ref", "--format=%(refname)", &reference],
    )?
    .is_empty()
    {
        git(&project.path, &["branch", "-D", "--", &ticket.branch])
            .context("Deleting ticket branch")?;
    }
    store::delete_session(&ticket.session_id).context("Deleting ticket session")?;
    if let Some(review) = &ticket.review {
        uuid::Uuid::parse_str(&review.session_id).context("Invalid reviewer session ID")?;
        store::delete_session(&review.session_id).context("Deleting reviewer session")?;
    }
    if let Some(link) = issue_to_close(project, ticket) {
        super::issues::close_deleted(project, link.number)
            .with_context(|| format!("Closing issue #{}", link.number))?;
    }
    remove(&ticket.id)
}

/// The issue deleting `ticket` closes as not planned: an open one of a
/// synced project's own, unfinished ticket.
pub fn issue_to_close<'a>(project: &ProjectRecord, ticket: &'a Ticket) -> Option<&'a IssueLink> {
    ticket
        .issue
        .as_ref()
        .filter(|link| project.sync_issues && !ticket.remote && !link.closed)
        .filter(|_| ticket.stage != Stage::Done)
}

/// Git reports worktrees by their resolved path (e.g. `/private/var` on macOS),
/// so symlinked prefixes must not hide a registered worktree.
fn same_path(a: &Path, b: &Path) -> bool {
    a == b
        || match (a.canonicalize(), b.canonicalize()) {
            (Ok(a), Ok(b)) => a == b,
            _ => false,
        }
}
