use super::*;
use crate::github::with_account_repair;
use pulls::{Checks, PullRequests, PullState};
use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex},
};

pub(super) fn text(path: &Path, args: &[&str]) -> Result<String> {
    Ok(String::from_utf8(git_stdout(path, args)?)?
        .trim()
        .to_string())
}
pub(super) fn head(path: &Path) -> Result<String> {
    text(path, &["rev-parse", "HEAD"])
}
pub(super) fn clean(path: &Path) -> Result<bool> {
    Ok(git_stdout(path, &["status", "--porcelain", "--untracked-files=all"])?.is_empty())
}
/// Whether `project`'s tickets merge into a local branch: it was set to no
/// remote, or its remote doesn't exist.
pub fn local(project: &ProjectRecord) -> bool {
    project.remote.is_empty()
        || git(&project.path, &["remote", "get-url", "--", &project.remote]).is_err()
}

/// Where `project`'s tickets merge, for its settings.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Destination {
    pub local: bool,
    /// The target branch; `None` when it can't be found.
    pub branch: Option<String>,
}

pub fn destination(project: &ProjectRecord) -> Destination {
    let local = local(project);
    Destination {
        local,
        branch: target_for(project, local).ok(),
    }
}

/// The commit `branch` points at in the repository, for a local project.
fn local_head(path: &Path, branch: &str) -> Result<String> {
    text(
        path,
        &[
            "rev-parse",
            "--verify",
            &format!("refs/heads/{branch}^{{commit}}"),
        ],
    )
    .with_context(|| format!("Target branch {branch} doesn't exist"))
}

/// The branch `project`'s tickets merge into, as the repository knows it:
/// nothing is fetched.
pub fn target(project: &ProjectRecord) -> Result<String> {
    target_for(project, local(project))
}

/// [`target`], knowing whether the project is [`local`].
pub(super) fn target_for(project: &ProjectRecord, local: bool) -> Result<String> {
    let branch = if let Some(b) = &project.target_branch {
        b.clone()
    } else if local {
        text(&project.path, &["symbolic-ref", "--short", "HEAD"]).context(
            "Check out a branch in the Orchestrator, or set the merge target with the Kanban board's branch button",
        )?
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
        local || (!project.remote.starts_with('-') && !project.remote.is_empty()),
        "Invalid remote"
    );
    Ok(branch)
}

/// Held while `repo`'s remote is asked for its default branch.
fn lookup_lock(repo: &Path) -> Arc<Mutex<()>> {
    static LOCKS: Mutex<BTreeMap<PathBuf, Arc<Mutex<()>>>> = Mutex::new(BTreeMap::new());
    let mut locks = LOCKS.lock().unwrap_or_else(|e| e.into_inner());
    locks.entry(repo.to_owned()).or_default().clone()
}

/// The branch to start `ticket`'s merge into, nothing fetched: the project's
/// until the merge has begun changing Git state, so a merge started on the
/// wrong branch can be redirected; the one it began with after that, or when
/// the project's can't be found.
pub fn merge_target(project: &ProjectRecord, ticket: &Ticket) -> Result<String> {
    match &ticket.target {
        Some(begun) if ticket.step != MergeStep::Commit => Ok(begun.clone()),
        begun => target(project).or_else(|error| begun.clone().ok_or(error)),
    }
}

/// [`target`], asking the remote for its default branch when the repository
/// never recorded it: only a clone does, not a remote added later. Blocking.
pub fn resolve_target(project: &ProjectRecord) -> Result<String> {
    let known = target(project);
    if known.is_ok() || project.target_branch.is_some() || local(project) {
        return known;
    }
    let (path, remote) = (&project.path, &project.remote);
    ensure!(!remote.starts_with('-'), "Invalid remote");
    // Two lookups at once would fail on each other's ref locks.
    let lookup = lookup_lock(path);
    let _running = lookup.lock().unwrap_or_else(|e| e.into_inner());
    if let Ok(found) = target(project) {
        return Ok(found);
    }
    let set_head = || {
        with_account_repair(path, remote, || {
            git(path, &["remote", "set-head", remote, "--auto"])
        })
    };
    set_head()
        .or_else(|_| {
            // It can only name a branch that was fetched.
            with_account_repair(path, remote, || git(path, &["fetch", "--quiet", remote]))?;
            set_head()
        })
        .and_then(|_| target(project))
        // Another git process may have recorded it meanwhile.
        .or_else(|error| target(project).map_err(|_| error))
        .with_context(|| {
            format!(
                "Couldn't find {remote}'s default branch; choose the merge target with the Kanban board's branch button"
            )
        })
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
        let branch = resolve_target(project)?;
        ticket.base = Some(if local(project) {
            local_head(&project.path, &branch)?
        } else {
            // Fetch before recording the immutable starting point.
            with_account_repair(&project.path, &project.remote, || {
                git(&project.path, &["fetch", &project.remote, &branch])
            })?;
            text(&project.path, &["rev-parse", "FETCH_HEAD"])?
        });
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
    ticket.error = None;
    // The agent waits for the worktree's setup, which the workspace runs.
    if !ticket
        .worktree_setup
        .as_ref()
        .is_some_and(SetupState::settled)
        && hooks::setup_configured(project, &ticket.worktree)
    {
        ticket.worktree_setup.get_or_insert(SetupState {
            status: store::SetupStatus::Running,
            error: None,
        });
        return ticket.save();
    }
    ticket.prepared = true;
    ticket.save()
}

/// Whether `ticket`'s worktree is ready but its setup still has to run, or
/// to run again.
pub fn setup_due(ticket: &Ticket) -> bool {
    !ticket.prepared
        && ticket.worktree.join(".git").exists()
        && ticket
            .worktree_setup
            .as_ref()
            .is_some_and(|setup| !setup.settled())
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
/// A pull request ticket whose checks still run returns on [`MergeStep::PullRequest`]
/// without an error; run it again to check again.
pub fn merge(project: &ProjectRecord, ticket: &mut Ticket) -> Result<()> {
    merge_with(project, ticket, None)
}

/// [`merge`], calling GitHub through `pulls`, else the project's repository.
pub(super) fn merge_with(
    project: &ProjectRecord,
    ticket: &mut Ticket,
    pulls: Option<&dyn PullRequests>,
) -> Result<()> {
    ensure!(!ticket.deletion_pending, "Ticket is pending deletion");
    if ticket.target.is_none() {
        ticket.target = Some(resolve_target(project)?);
        ticket.save()?;
    }
    let branch = ticket
        .target
        .clone()
        .context("Ticket has no target branch")?;
    orchestrator_ready(project, &branch)?;
    let path = &ticket.worktree.clone();
    let via_pr = via_pull_request(project, ticket);
    let local = local(project);
    if ticket.step == MergeStep::Commit {
        commit(ticket, path)?;
    }
    if ticket.step == MergeStep::Integrate {
        if via_pr {
            integrate_branch(project, ticket, path, &branch)?;
        } else {
            integrate(project, ticket, path, &branch, local)?;
        }
    }
    if ticket.step == MergeStep::Push {
        if via_pr {
            push_branch(project, ticket, path)?;
        } else if local {
            // The Orchestrator takes the integration itself.
            checkpoint(ticket, MergeStep::UpdateOrchestrator)?;
        } else {
            push(project, ticket, path, &branch)?;
        }
    }
    if ticket.step == MergeStep::PullRequest {
        let repo;
        let api = match pulls {
            Some(api) => api,
            None => {
                repo = pulls::Repo::open(project)?;
                &repo
            }
        };
        merge_pull_request(ticket, path, &branch, api)?;
        if ticket.step == MergeStep::PullRequest {
            // Its checks are still running.
            return Ok(());
        }
    }
    if ticket.step == MergeStep::UpdateOrchestrator {
        update_orchestrator(project, ticket, &branch, local)?;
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

/// Checks the worktree has no unfinished merge or uncommitted changes, then
/// fetches the target, or reads it when `local`: its commit, once the
/// Orchestrator has nothing the target lacks.
fn fetch_target(project: &ProjectRecord, path: &Path, branch: &str, local: bool) -> Result<String> {
    ensure!(
        git_stdout(path, &["diff", "--name-only", "--diff-filter=U"])?.is_empty(),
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
    let remote_head = if local {
        local_head(path, branch)?
    } else {
        // Ticket worktrees share the repository config the repair writes.
        with_account_repair(&project.path, &project.remote, || {
            git(path, &["fetch", &project.remote, branch])
        })?;
        text(path, &["rev-parse", "FETCH_HEAD"])?
    };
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
    Ok(remote_head)
}

fn integrate(
    project: &ProjectRecord,
    ticket: &mut Ticket,
    path: &Path,
    branch: &str,
    local: bool,
) -> Result<()> {
    let remote_head = fetch_target(project, path, branch, local)?;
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
            &format!("refs/girard/merges/{}", ticket.id),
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

/// Merges the target into the ticket branch itself, for its pull request.
fn integrate_branch(
    project: &ProjectRecord,
    ticket: &mut Ticket,
    path: &Path,
    branch: &str,
) -> Result<()> {
    let remote_head = fetch_target(project, path, branch, false)?;
    ensure!(
        text(path, &["symbolic-ref", "--quiet", "--short", "HEAD"])
            .ok()
            .as_deref()
            == Some(ticket.branch.as_str()),
        "Check out {} in the ticket worktree, then Retry merge",
        ticket.branch
    );
    if git(path, &["merge-base", "--is-ancestor", &remote_head, "HEAD"]).is_err() {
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
    checkpoint(ticket, MergeStep::Push)?;
    Ok(())
}

/// Pushes the ticket branch, never forced, to update its pull request.
fn push_branch(project: &ProjectRecord, ticket: &mut Ticket, path: &Path) -> Result<()> {
    let refspec = format!("HEAD:refs/heads/{}", ticket.branch);
    if let Err(error) = with_account_repair(&project.path, &project.remote, || {
        git(path, &["push", &project.remote, &refspec])
    }) {
        checkpoint(ticket, MergeStep::Integrate)?;
        return Err(error);
    }
    checkpoint(ticket, MergeStep::PullRequest)?;
    Ok(())
}

/// Squash-merges the ticket's pull request once the checks its target branch
/// requires pass; stays on [`MergeStep::PullRequest`] while they run.
fn merge_pull_request(
    ticket: &mut Ticket,
    path: &Path,
    branch: &str,
    api: &dyn PullRequests,
) -> Result<()> {
    let pull = pulls::ensure(api, ticket, branch, None, false)?;
    let number = pull.link.number;
    if ticket.pull_request.as_ref() != Some(&pull.link) {
        ticket.pull_request = Some(pull.link.clone());
        ticket.save()?;
    }
    let merged = match pull.state {
        // Merged before a crash, or by hand.
        PullState::Merged(sha) => sha,
        _ => {
            let local = head(path)?;
            if pull.head_sha != local {
                // GitHub hasn't seen the push yet, or the branch has new commits: push again.
                checkpoint(ticket, MergeStep::Push)?;
                return Ok(());
            }
            if pull.draft {
                api.mark_ready(&pull.link)?;
            }
            match api.checks(&local, branch)? {
                Checks::Pending => return Ok(()),
                Checks::Failed(names) => {
                    checkpoint(ticket, MergeStep::Integrate)?;
                    bail!("Checks failed on PR #{number}: {}", names.join(", "));
                }
                Checks::Passed => {}
            }
            match api.merge_squash(number, &local, &ticket.title) {
                Ok(sha) => sha,
                Err(error) => {
                    // Not mergeable, or its branch moved: back to the ticket's agent.
                    let message = format!("{error:#}");
                    if message.contains("HTTP 405") || message.contains("HTTP 409") {
                        checkpoint(ticket, MergeStep::Integrate)?;
                    }
                    return Err(error.context(format!("Merging PR #{number}")));
                }
            }
        }
    };
    ensure!(
        !merged.is_empty(),
        "GitHub didn't say how PR #{number} was merged"
    );
    ticket.integration = Some(merged);
    checkpoint(ticket, MergeStep::UpdateOrchestrator)?;
    Ok(())
}

/// Whether `ticket` waits for its pull request's required checks before
/// merging it.
pub fn waiting_for_checks(ticket: &Ticket) -> bool {
    ticket.stage == Stage::Merge && ticket.step == MergeStep::PullRequest && ticket.error.is_none()
}

/// Gives a ticket starting implementation a commit when it has none yet:
/// GitHub opens no pull request without one, and the squash merge folds it in.
pub fn start_commit(ticket: &Ticket) -> Result<()> {
    let base = ticket
        .base
        .as_deref()
        .context("Ticket has no base commit")?;
    if text(
        &ticket.worktree,
        &["rev-list", "--count", &format!("{base}..HEAD")],
    )? == "0"
    {
        git(
            &ticket.worktree,
            &[
                "commit",
                "--allow-empty",
                "-m",
                &format!("Start: {}", ticket.title),
            ],
        )?;
    }
    Ok(())
}

/// Opens `ticket`'s pull request, or the one it has, and returns it: pushes
/// its branch first when `push`, and marks a draft ready unless `draft`.
pub fn open_pull_request(
    project: &ProjectRecord,
    ticket: &Ticket,
    plan: Option<&str>,
    push: bool,
    draft: bool,
) -> Result<PullRequest> {
    open_pull_request_with(
        project,
        ticket,
        plan,
        push,
        draft,
        &pulls::Repo::open(project)?,
    )
}

pub(super) fn open_pull_request_with(
    project: &ProjectRecord,
    ticket: &Ticket,
    plan: Option<&str>,
    push: bool,
    draft: bool,
    api: &dyn PullRequests,
) -> Result<PullRequest> {
    let branch = ticket
        .target
        .clone()
        .map(Ok)
        .unwrap_or_else(|| resolve_target(project))?;
    if push {
        let refspec = format!("HEAD:refs/heads/{}", ticket.branch);
        with_account_repair(&project.path, &project.remote, || {
            git(&ticket.worktree, &["push", "-u", &project.remote, &refspec])
        })?;
    }
    let pull = pulls::ensure(api, ticket, &branch, plan, draft)?;
    if !draft && pull.draft && pull.state == PullState::Open {
        api.mark_ready(&pull.link)?;
    }
    Ok(pull.link)
}

fn update_orchestrator(
    project: &ProjectRecord,
    ticket: &mut Ticket,
    branch: &str,
    local: bool,
) -> Result<()> {
    orchestrator_ready(project, branch)?;
    if local {
        let integration = ticket
            .integration
            .clone()
            .context("Missing integration commit")?;
        if git(&project.path, &["merge", "--ff-only", &integration]).is_err() {
            checkpoint(ticket, MergeStep::Integrate)?;
            bail!("The Orchestrator's branch moved during the merge; Retry merge");
        }
    } else {
        with_account_repair(&project.path, &project.remote, || {
            git(
                &project.path,
                &["pull", "--ff-only", &project.remote, branch],
            )
        })?;
    }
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
    if ticket.pull_request.is_some() {
        // GitHub made the merge commit; anchor it now that it is here.
        git(
            &project.path,
            &[
                "update-ref",
                &format!("refs/girard/merges/{}", ticket.id),
                ticket
                    .integration
                    .as_deref()
                    .context("Missing integration commit")?,
            ],
        )?;
    }
    checkpoint(ticket, MergeStep::Cleanup)?;
    Ok(())
}

fn cleanup(project: &ProjectRecord, ticket: &mut Ticket, path: &Path) -> Result<()> {
    if path.exists() {
        hooks::run_teardown(project, ticket)?;
        hooks::ensure_no_processes(path)?;
    }
    // Integration is already published and present in the Orchestrator checkout. Discard all
    // remaining ticket files, including ignored build artifacts.
    trash::remove_worktree(&project.path, path)?;
    // The ticket branch is merged and pushed; Done keeps only the card.
    let reference = format!("refs/heads/{}", ticket.branch);
    if ticket.pull_request.is_some() && ticket.owns_branch() {
        // Its pull request is merged; GitHub may have deleted the branch already.
        let deleted = with_account_repair(&project.path, &project.remote, || {
            git(
                &project.path,
                &["push", &project.remote, "--delete", &ticket.branch],
            )
        });
        if let Err(error) = deleted {
            tracing::debug!("Not deleting the remote ticket branch: {error:#}");
        }
    }
    if ticket.owns_branch()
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
    delete_merge_anchor(&project.path, &ticket.id)?;
    ticket.set_stage(Stage::Done);
    ticket.error = None;
    checkpoint(ticket, MergeStep::Complete)?;
    Ok(())
}
/// Deletes the ref that kept ticket `ticket_id`'s integration commit, once
/// the commit is on its target or no longer wanted.
pub(super) fn delete_merge_anchor(repo: &Path, ticket_id: &str) -> Result<()> {
    let reference = format!("refs/girard/merges/{ticket_id}");
    if !text(repo, &["for-each-ref", "--format=%(refname)", &reference])?.is_empty() {
        git(repo, &["update-ref", "-d", &reference]).context("Deleting the merge reference")?;
    }
    Ok(())
}

/// Where the ticket's changes fork from its target branch, fetched first when
/// possible (or local), otherwise the commit the ticket started from. An
/// unrecorded default branch isn't asked for: an unreachable remote would
/// hold up the review.
pub fn merge_base(project: &ProjectRecord, ticket: &Ticket) -> Result<String> {
    let path = &ticket.worktree;
    let fetched = ticket
        .target
        .clone()
        .map(Ok)
        .unwrap_or_else(|| target(project))
        .ok()
        .and_then(|branch| {
            if local(project) {
                let head = format!("refs/heads/{branch}");
                return text(path, &["merge-base", &head, "HEAD"]).ok();
            }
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
