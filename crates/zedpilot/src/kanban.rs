//! Persisted ticket state and restartable Git operations. No UI or model calls.
#[path = "kanban_order.rs"]
pub mod order;

use crate::{
    agents::git,
    store::{self, ChatItem, ProjectRecord, SessionDefaults, SessionRecord},
};
use agent_core::HarnessKind;
use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

pub const MERGE_INSTRUCTIONS: &str = "Prepare this ticket for merging in its current worktree. Commit the ticket changes, fetch the configured target branch, and merge that target into the current checkout. If a merge is already pending, resolve it and commit it first. Run relevant checks. Discuss ambiguous conflicts with the user in this chat and wait for their answer. Do not push, switch branches, modify the Master checkout, or remove the worktree; Wisp handles final integration and synchronization. Only when all conflicts are resolved, checks pass, and the worktree is clean, finish your response with <wisp_merge_ready/>.";

pub fn merge_prompt(project: &ProjectRecord, ticket: &Ticket) -> Result<String> {
    let branch = ticket
        .target
        .clone()
        .map(Ok)
        .unwrap_or_else(|| target(project))?;
    Ok(format!(
        "Merge this ticket using this chat. The target is branch {branch:?} on remote {:?}. You are working in {}.\n\n{MERGE_INSTRUCTIONS}",
        project.remote,
        ticket.worktree.display()
    ))
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Stage {
    #[default]
    Todo,
    Planning,
    InProgress,
    Merge,
    Done,
}
impl Stage {
    pub const ALL: [Self; 5] = [
        Self::Todo,
        Self::Planning,
        Self::InProgress,
        Self::Merge,
        Self::Done,
    ];
    pub fn index(self) -> usize {
        Self::ALL.iter().position(|stage| *stage == self).unwrap()
    }
    pub fn label(self) -> &'static str {
        match self {
            Self::Todo => "To Do",
            Self::Planning => "Planning",
            Self::InProgress => "In Progress",
            Self::Merge => "Merge",
            Self::Done => "Done",
        }
    }
    pub fn next(self) -> Option<Self> {
        match self {
            Self::Todo => Some(Self::Planning),
            Self::Planning => Some(Self::InProgress),
            Self::InProgress => Some(Self::Merge),
            _ => None,
        }
    }
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum MergeStep {
    #[default]
    Commit,
    Integrate,
    Push,
    UpdateMaster,
    Cleanup,
    Complete,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Ticket {
    pub id: String,
    pub project_id: String,
    pub title: String,
    pub prompt: String,
    pub harness: HarnessKind,
    pub provider: String,
    pub model: Option<String>,
    #[serde(default)]
    pub effort: Option<String>,
    pub execution_mode: String,
    pub stage: Stage,
    pub session_id: String,
    #[serde(default)]
    pub deletion_pending: bool,
    pub worktree: PathBuf,
    pub branch: String,
    pub base: Option<String>,
    pub prepared: bool,
    pub initial_sent: bool,
    #[serde(default)]
    pub conflict_prompt_sent: bool,
    pub step: MergeStep,
    pub integration: Option<String>,
    pub target: Option<String>,
    pub error: Option<String>,
}
impl Ticket {
    pub fn new(
        project: &ProjectRecord,
        title: String,
        prompt: String,
        defaults: SessionDefaults,
    ) -> Self {
        let id = uuid::Uuid::new_v4().to_string();
        Self {
            worktree: store::data_dir()
                .join("worktrees")
                .join(&project.id)
                .join(&id),
            branch: format!("wisp/{id}"),
            id,
            project_id: project.id.clone(),
            title,
            prompt,
            harness: defaults.harness,
            provider: defaults.provider,
            model: defaults.model,
            effort: defaults.effort,
            execution_mode: defaults.mode,
            stage: Stage::Todo,
            session_id: uuid::Uuid::new_v4().to_string(),
            deletion_pending: false,
            base: None,
            prepared: false,
            initial_sent: false,
            conflict_prompt_sent: false,
            step: MergeStep::Commit,
            integration: None,
            target: None,
            error: None,
        }
    }
    pub fn defaults(&self) -> SessionDefaults {
        SessionDefaults {
            effort: self.effort.clone(),
            harness: self.harness,
            provider: self.provider.clone(),
            model: self.model.clone(),
            mode: self.execution_mode.clone(),
        }
    }
    pub fn save(&self) -> Result<()> {
        store::write_atomic(&ticket_path(&self.id), &serde_json::to_vec_pretty(self)?)
    }
}
fn ticket_path(id: &str) -> PathBuf {
    store::data_dir().join("tickets").join(format!("{id}.json"))
}
pub fn load() -> Result<Vec<Ticket>> {
    let dir = store::data_dir().join("tickets");
    if !dir.exists() {
        return Ok(vec![]);
    }
    let mut out = vec![];
    for entry in std::fs::read_dir(dir)? {
        let p = entry?.path();
        if p.extension().is_some_and(|e| e == "json") {
            out.push(
                serde_json::from_slice(&std::fs::read(&p)?)
                    .with_context(|| format!("Reading {}", p.display()))?,
            );
        }
    }
    out.sort_by(|a: &Ticket, b| a.id.cmp(&b.id));
    Ok(out)
}
pub fn remove(id: &str) -> Result<()> {
    match std::fs::remove_file(ticket_path(id)) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        result => result.context("Removing ticket metadata"),
    }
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
        project.master_session_id.as_deref() != Some(&ticket.session_id),
        "Master cannot be deleted"
    );
    ensure!(
        !store::load_sessions()
            .iter()
            .any(|s| s.id == ticket.session_id && s.project_master),
        "Master cannot be deleted"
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
        ticket.branch == format!("wisp/{}", ticket.id),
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
            .is_some_and(|registered| Path::new(registered) == ticket.worktree)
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
                "Cannot remove Master checkout"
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
    remove(&ticket.id)
}

fn text(path: &Path, args: &[&str]) -> Result<String> {
    Ok(String::from_utf8(git(path, args)?)?.trim().to_string())
}
fn head(path: &Path) -> Result<String> {
    text(path, &["rev-parse", "HEAD"])
}
fn clean(path: &Path) -> Result<bool> {
    Ok(git(path, &["status", "--porcelain", "--untracked-files=all"])?.is_empty())
}
pub fn target(project: &ProjectRecord) -> Result<String> {
    let branch = if let Some(b) = &project.target_branch {
        b.clone()
    } else {
        let reference = text(&project.path, &["symbolic-ref", &format!("refs/remotes/{}/HEAD",project.remote)])
            .context("Set the merge target in Kanban → Repository settings; the remote default branch is unknown")?;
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
        git(&project.path, &["fetch", &project.remote, &branch])?;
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
pub fn master_ready(project: &ProjectRecord, branch: &str) -> Result<()> {
    ensure!(
        text(&project.path, &["symbolic-ref", "--short", "HEAD"])? == branch,
        "Master must be on {branch}; switch its branch before merging"
    );
    ensure!(
        clean(&project.path)?,
        "Master has uncommitted files; commit or move them before merging"
    );
    Ok(())
}
fn checkpoint(ticket: &mut Ticket, step: MergeStep) -> Result<()> {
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
    master_ready(project, &branch)?;
    let path = &ticket.worktree.clone();
    if ticket.step == MergeStep::Commit {
        if !clean(path)? {
            git(path, &["add", "--all"])?;
            git(path, &["commit", "-m", &ticket.title])?;
        }
        checkpoint(ticket, MergeStep::Integrate)?;
    }
    if ticket.step == MergeStep::Integrate {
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
        git(path, &["fetch", &project.remote, &branch])?;
        let remote_head = text(path, &["rev-parse", "FETCH_HEAD"])?;
        // Preserve locally committed Master work without rewriting it.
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
            "Master has unpublished or diverged commits; synchronize Master first"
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
    }
    if ticket.step == MergeStep::Push {
        let commit = ticket
            .integration
            .as_deref()
            .context("Missing integration commit")?;
        if let Err(error) = git(
            path,
            &[
                "push",
                &project.remote,
                &format!("{commit}:refs/heads/{branch}"),
            ],
        ) {
            checkpoint(ticket, MergeStep::Integrate)?;
            return Err(error);
        }
        checkpoint(ticket, MergeStep::UpdateMaster)?;
    }
    if ticket.step == MergeStep::UpdateMaster {
        master_ready(project, &branch)?;
        git(
            &project.path,
            &["pull", "--ff-only", &project.remote, &branch],
        )?;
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
            "Master does not contain the ticket merge"
        );
        checkpoint(ticket, MergeStep::Cleanup)?;
    }
    if ticket.step == MergeStep::Cleanup {
        if path.exists() {
            // Integration is already published and present in Master. Discard all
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
    }
    Ok(())
}

pub const PLAN_INSTRUCTIONS: &str = "This is a Kanban planning session. Investigate, interrogate the user about material uncertainties, and prepare a decision-complete plan. Do not implement. Ask questions through the harness question tool. Once all questions are resolved, return the complete final plan inside <wisp_plan> and </wisp_plan> tags, and use the native plan proposal mechanism if available. Remain in plan mode until the user moves the ticket to In Progress in Wisp. Every subsequent planning discussion requires a new final plan.";
pub fn extract_plan(text: &str) -> Option<String> {
    crate::plan_text::parse(text, false).plan
}

/// Metadata migration; the UI prepares converted worktrees in the background before chats can run.
pub fn migrate(
    projects: &mut [ProjectRecord],
    records: &mut Vec<SessionRecord>,
    tickets: &mut Vec<Ticket>,
    defaults: SessionDefaults,
) -> Result<()> {
    if !projects.iter().any(|p| p.master_session_id.is_none()) {
        return Ok(());
    }
    let backup = store::data_dir().join("backups/pre-kanban.json");
    if !backup.exists() {
        store::write_atomic(
            &backup,
            &serde_json::to_vec_pretty(&(projects.to_vec(), records.clone()))?,
        )?;
    }
    for project in projects
        .iter_mut()
        .filter(|p| p.master_session_id.is_none())
    {
        let master = records
            .iter()
            .filter(|r| {
                r.project_id.as_deref() == Some(&project.id)
                    && r.ticket_stage.is_none()
                    && !tickets
                        .iter()
                        .any(|t| t.deletion_pending && t.session_id == r.id)
            })
            .max_by_key(|r| r.updated_at)
            .map(|r| r.id.clone());
        let master = master.unwrap_or_else(|| {
            let r = SessionRecord::new(project, defaults.clone());
            let id = r.id.clone();
            records.push(r);
            id
        });
        for record in records
            .iter_mut()
            .filter(|r| r.project_id.as_deref() == Some(&project.id))
        {
            if tickets
                .iter()
                .any(|t| t.deletion_pending && t.session_id == record.id)
            {
                continue;
            }
            if record.id == master {
                record.title = "Master".into();
                record.project_master = true;
                record.workflow_blocked = false;
            } else {
                if !tickets.iter().any(|t| t.session_id == record.id) {
                    let prompt = record
                        .items
                        .iter()
                        .find_map(|i| {
                            if let ChatItem::User { text, .. } = i {
                                Some(text.clone())
                            } else {
                                None
                            }
                        })
                        .unwrap_or_else(|| record.title.clone());
                    let mut ticket = Ticket::new(
                        project,
                        record.title.clone(),
                        prompt,
                        SessionDefaults {
                            effort: record.effort.clone(),
                            harness: record.harness,
                            provider: record.provider.clone(),
                            model: record.model.clone(),
                            mode: record.mode.clone(),
                        },
                    );
                    if Some(ticket.execution_mode.clone())
                        == crate::harnesses::get(ticket.harness).plan_mode()
                    {
                        ticket.execution_mode =
                            crate::harnesses::get(ticket.harness).default_mode();
                    }
                    ticket.stage = Stage::InProgress;
                    ticket.session_id = record.id.clone();
                    ticket.initial_sent = true;
                    ticket.base = head(&project.path).ok();
                    if ticket.base.is_none() {
                        ticket.error = Some("Migration requires a committed Git checkout".into());
                    }
                    ticket.save()?;
                    tickets.push(ticket);
                }
                let ticket = tickets
                    .iter()
                    .find(|t| t.session_id == record.id)
                    .context("Migrated ticket is missing")?;
                record.cwd = ticket.worktree.clone();
                record.ticket_stage = Some(Stage::InProgress);
                record.workflow_blocked = true;
                record.harness_session_id = None;
                record.mode = ticket.execution_mode.clone();
            }
            store::save_session(record)?;
        }
        project.master_session_id = Some(master);
    }
    store::save_projects(projects)
}

#[cfg(test)]
mod tests {

    #[test]
    fn ticket_effort_initializes_session_and_old_tickets_default() {
        let project = ProjectRecord::new("Project".into(), "/project".into());
        let ticket = Ticket::new(
            &project,
            "Ticket".into(),
            "Prompt".into(),
            SessionDefaults {
                effort: Some("high".into()),
                ..Default::default()
            },
        );
        let record = SessionRecord::new(&project, ticket.defaults());
        assert_eq!(record.effort.as_deref(), Some("high"));
        let mut json = serde_json::to_value(&ticket).unwrap();
        json.as_object_mut().unwrap().remove("effort");
        assert!(
            serde_json::from_value::<Ticket>(json)
                .unwrap()
                .effort
                .is_none()
        );
    }

    use super::*;
    struct Repo {
        _temp: tempfile::TempDir,
        _data: store::TestDataDir,
        project: ProjectRecord,
        remote: PathBuf,
    }
    impl Repo {
        fn new() -> Self {
            let temp = tempfile::tempdir().unwrap();
            let root = temp.path();
            let data = store::TestDataDir::new(root.join("data"));
            let remote = root.join("remote.git");
            let checkout = root.join("checkout");
            git(
                root,
                &[
                    "init",
                    "--bare",
                    "--initial-branch=main",
                    remote.to_str().unwrap(),
                ],
            )
            .unwrap();
            git(
                root,
                &[
                    "clone",
                    remote.to_str().unwrap(),
                    checkout.to_str().unwrap(),
                ],
            )
            .unwrap();
            git(&checkout, &["config", "user.name", "Wisp test"]).unwrap();
            git(&checkout, &["config", "user.email", "test@example.invalid"]).unwrap();
            std::fs::write(checkout.join("file.txt"), "original\n").unwrap();
            git(&checkout, &["add", "."]).unwrap();
            git(&checkout, &["commit", "-m", "initial"]).unwrap();
            git(&checkout, &["push", "-u", "origin", "main"]).unwrap();
            git(&checkout, &["remote", "set-head", "origin", "main"]).unwrap();
            let project = ProjectRecord::new("Test".into(), checkout);
            Self {
                _temp: temp,
                _data: data,
                project,
                remote,
            }
        }
        fn ticket(&self) -> Ticket {
            Ticket::new(
                &self.project,
                "Build feature".into(),
                "Implement feature".into(),
                SessionDefaults::default(),
            )
        }
    }
    #[test]
    fn prepare_and_merge_without_git_state_error_instead_of_panicking() {
        let temp = tempfile::tempdir().unwrap();
        let _data = store::TestDataDir::new(temp.path().join("data"));
        let project = ProjectRecord::new("Test".into(), temp.path().join("not-a-repo"));
        let mut ticket = Ticket::new(
            &project,
            "Ticket".into(),
            "Prompt".into(),
            SessionDefaults::default(),
        );
        assert!(ticket.base.is_none());
        assert!(prepare(&project, &mut ticket).is_err());
        assert!(merge(&project, &mut ticket).is_err());
    }
    fn mark_for_deletion(t: &mut Ticket) {
        t.deletion_pending = true;
        t.save().unwrap();
    }

    #[test]
    fn deletion_discards_dirty_worktree_and_branch_but_preserves_master() {
        let r = Repo::new();
        let mut t = r.ticket();
        prepare(&r.project, &mut t).unwrap();
        let master_head = head(&r.project.path).unwrap();
        let mut record = SessionRecord::new(&r.project, SessionDefaults::default());
        record.id = t.session_id.clone();
        store::save_session(&record).unwrap();
        std::fs::write(t.worktree.join(".gitignore"), "ignored\n").unwrap();
        std::fs::write(t.worktree.join("ignored"), "build output").unwrap();
        std::fs::write(t.worktree.join("untracked"), "unfinished").unwrap();
        mark_for_deletion(&mut t);
        delete_ticket(&r.project, &t).unwrap();
        assert!(!t.worktree.exists());
        assert!(
            text(
                &r.project.path,
                &[
                    "for-each-ref",
                    "--format=%(refname)",
                    &format!("refs/heads/{}", t.branch)
                ]
            )
            .unwrap()
            .is_empty()
        );
        assert!(store::load_sessions().is_empty());
        assert!(load().unwrap().is_empty());
        assert_eq!(head(&r.project.path).unwrap(), master_head);
        assert_eq!(head(&r.remote).unwrap(), master_head);
        delete_ticket(&r.project, &t).unwrap();
    }

    #[test]
    fn deletion_handles_unprepared_and_completed_tickets() {
        let r = Repo::new();
        let mut t = r.ticket();
        mark_for_deletion(&mut t);
        delete_ticket(&r.project, &t).unwrap();
        let mut t = r.ticket();
        prepare(&r.project, &mut t).unwrap();
        git(
            &r.project.path,
            &["worktree", "remove", t.worktree.to_str().unwrap()],
        )
        .unwrap();
        t.stage = Stage::Done;
        mark_for_deletion(&mut t);
        delete_ticket(&r.project, &t).unwrap();
        assert!(load().unwrap().is_empty());
    }

    #[test]
    fn deletion_protects_master_and_rejects_unmanaged_resources() {
        let mut r = Repo::new();
        let mut t = r.ticket();
        prepare(&r.project, &mut t).unwrap();
        mark_for_deletion(&mut t);
        r.project.master_session_id = Some(t.session_id.clone());
        assert!(delete_ticket(&r.project, &t).is_err());
        r.project.master_session_id = None;
        let mut record = SessionRecord::new(&r.project, SessionDefaults::default());
        record.id = t.session_id.clone();
        record.project_master = true;
        store::save_session(&record).unwrap();
        assert!(delete_ticket(&r.project, &t).is_err());
        record.project_master = false;
        store::save_session(&record).unwrap();
        let original = t.worktree.clone();
        t.worktree = r.project.path.clone();
        assert!(delete_ticket(&r.project, &t).is_err());
        t.worktree = original;
        t.branch = "main".into();
        assert!(delete_ticket(&r.project, &t).is_err());
        assert!(t.worktree.exists());
        assert!(r.project.path.exists());
        assert_eq!(store::load_sessions().len(), 1);
    }

    #[test]
    fn deletion_failure_remains_pending_and_can_retry_after_restart() {
        let r = Repo::new();
        let mut t = r.ticket();
        prepare(&r.project, &mut t).unwrap();
        mark_for_deletion(&mut t);
        git(
            &r.project.path,
            &["worktree", "lock", t.worktree.to_str().unwrap()],
        )
        .unwrap();
        assert!(delete_ticket(&r.project, &t).is_err());
        assert!(t.worktree.exists());
        let mut restored = load().unwrap().pop().unwrap();
        assert!(restored.deletion_pending);
        assert!(prepare(&r.project, &mut restored).is_err());
        assert!(merge(&r.project, &mut restored).is_err());
        git(
            &r.project.path,
            &["worktree", "unlock", t.worktree.to_str().unwrap()],
        )
        .unwrap();
        // Force a metadata failure after Git cleanup using a directory at the session path.
        let session_path = store::data_dir()
            .join("sessions")
            .join(format!("{}.json", t.session_id));
        std::fs::create_dir_all(&session_path).unwrap();
        assert!(delete_ticket(&r.project, &restored).is_err());
        assert!(!t.worktree.exists());
        assert!(load().unwrap()[0].deletion_pending);
        std::fs::remove_dir(session_path).unwrap();
        delete_ticket(&r.project, &restored).unwrap();
        assert!(load().unwrap().is_empty());
    }

    #[test]
    fn deletion_refuses_unregistered_existing_directory_and_wrong_branch() {
        let r = Repo::new();
        let mut t = r.ticket();
        std::fs::create_dir_all(&t.worktree).unwrap();
        std::fs::write(t.worktree.join("keep"), "data").unwrap();
        mark_for_deletion(&mut t);
        assert!(delete_ticket(&r.project, &t).is_err());
        assert!(t.worktree.join("keep").exists());
        let mut t = r.ticket();
        prepare(&r.project, &mut t).unwrap();
        git(&t.worktree, &["switch", "-c", "different"]).unwrap();
        mark_for_deletion(&mut t);
        assert!(delete_ticket(&r.project, &t).is_err());
        assert!(t.worktree.exists());
    }

    #[test]
    fn old_ticket_metadata_defaults_to_no_deletion() {
        let r = Repo::new();
        let mut value = serde_json::to_value(r.ticket()).unwrap();
        value.as_object_mut().unwrap().remove("deletion_pending");
        let restored: Ticket = serde_json::from_value(value).unwrap();
        assert!(!restored.deletion_pending);
    }

    #[test]
    fn agent_prepared_merge_is_finalized_without_losing_target_changes() {
        let r = Repo::new();
        let mut t = r.ticket();
        prepare(&r.project, &mut t).unwrap();
        t.stage = Stage::Merge;
        let prompt = merge_prompt(&r.project, &t).unwrap();
        assert!(prompt.contains("branch \"main\" on remote \"origin\""));
        assert!(prompt.contains("<wisp_merge_ready/>"));
        std::fs::write(t.worktree.join("feature.txt"), "ticket").unwrap();
        git(&t.worktree, &["add", "."]).unwrap();
        git(&t.worktree, &["commit", "-m", "Agent commits ticket"]).unwrap();
        std::fs::write(r.project.path.join("target.txt"), "target").unwrap();
        git(&r.project.path, &["add", "."]).unwrap();
        git(&r.project.path, &["commit", "-m", "Target advances"]).unwrap();
        git(&r.project.path, &["push", "origin", "main"]).unwrap();
        // The chat agent performs integration before Wisp synchronizes Master.
        git(&t.worktree, &["fetch", "origin", "main"]).unwrap();
        git(&t.worktree, &["merge", "--no-edit", "FETCH_HEAD"]).unwrap();
        let prepared = head(&t.worktree).unwrap();
        merge(&r.project, &mut t).unwrap();
        assert_eq!(t.stage, Stage::Done);
        git(
            &r.project.path,
            &["merge-base", "--is-ancestor", &prepared, "HEAD"],
        )
        .unwrap();
        assert!(r.project.path.join("feature.txt").exists());
        assert!(r.project.path.join("target.txt").exists());
    }

    #[test]
    fn full_workflow_is_isolated_and_retryable() {
        let r = Repo::new();
        let mut t = r.ticket();
        prepare(&r.project, &mut t).unwrap();
        let initial = head(&t.worktree).unwrap();
        prepare(&r.project, &mut t).unwrap();
        assert_eq!(head(&t.worktree).unwrap(), initial);
        std::fs::write(t.worktree.join("feature.txt"), "done").unwrap();
        assert!(!r.project.path.join("feature.txt").exists());
        t.stage = Stage::Merge;
        merge(&r.project, &mut t).unwrap();
        assert_eq!(t.stage, Stage::Done);
        assert!(!t.worktree.exists());
        assert!(
            text(&r.project.path, &["branch", "--list", &t.branch])
                .unwrap()
                .is_empty()
        );
        assert!(r.project.path.join("feature.txt").exists());
        let merged = head(&r.project.path).unwrap();
        assert_eq!(text(&r.remote, &["rev-parse", "main"]).unwrap(), merged);
        assert_eq!(
            text(
                &r.project.path,
                &["rev-list", "--parents", "-n", "1", "HEAD"]
            )
            .unwrap()
            .split_whitespace()
            .count(),
            3
        );
        merge(&r.project, &mut t).unwrap();
        assert_eq!(head(&r.project.path).unwrap(), merged);
        assert_eq!(load().unwrap()[0].stage, Stage::Done);
    }
    #[test]
    fn dirty_master_blocks_without_touching_work() {
        let r = Repo::new();
        let mut t = r.ticket();
        prepare(&r.project, &mut t).unwrap();
        std::fs::write(r.project.path.join("local.txt"), "keep").unwrap();
        let original = head(&r.project.path).unwrap();
        assert!(
            merge(&r.project, &mut t)
                .unwrap_err()
                .to_string()
                .contains("uncommitted")
        );
        assert_eq!(head(&r.project.path).unwrap(), original);
        assert_eq!(
            std::fs::read_to_string(r.project.path.join("local.txt")).unwrap(),
            "keep"
        );
        assert!(t.worktree.exists());
    }
    #[test]
    fn conflicts_preserve_worktree_and_accept_agent_resolution() {
        let r = Repo::new();
        let mut t = r.ticket();
        prepare(&r.project, &mut t).unwrap();
        std::fs::write(t.worktree.join("file.txt"), "ticket\n").unwrap();
        std::fs::write(r.project.path.join("file.txt"), "main\n").unwrap();
        git(&r.project.path, &["commit", "-am", "main change"]).unwrap();
        git(&r.project.path, &["push"]).unwrap();
        t.stage = Stage::Merge;
        assert!(merge(&r.project, &mut t).is_err());
        assert_eq!(t.step, MergeStep::Integrate);
        assert!(
            !git(&t.worktree, &["diff", "--name-only", "--diff-filter=U"])
                .unwrap()
                .is_empty()
        );
        std::fs::write(t.worktree.join("file.txt"), "resolved\n").unwrap();
        git(&t.worktree, &["add", "file.txt"]).unwrap();
        git(&t.worktree, &["commit", "-m", "resolve conflict"]).unwrap();
        merge(&r.project, &mut t).unwrap();
        assert_eq!(
            std::fs::read_to_string(r.project.path.join("file.txt")).unwrap(),
            "resolved\n"
        );
    }
    #[test]
    fn push_failure_is_resumable_and_ignored_files_are_removed() {
        let r = Repo::new();
        let mut t = r.ticket();
        prepare(&r.project, &mut t).unwrap();
        std::fs::write(t.worktree.join("new.txt"), "feature").unwrap();
        git(
            &r.project.path,
            &[
                "remote",
                "set-url",
                "--push",
                "origin",
                "/missing/wisp-test-remote",
            ],
        )
        .unwrap();
        assert!(merge(&r.project, &mut t).is_err());
        assert_eq!(t.step, MergeStep::Integrate);
        let integration = head(&t.worktree).unwrap();
        git(
            &r.project.path,
            &[
                "remote",
                "set-url",
                "--push",
                "origin",
                r.remote.to_str().unwrap(),
            ],
        )
        .unwrap();
        std::fs::write(t.worktree.join(".gitignore"), "cache/\n").unwrap();
        git(&t.worktree, &["add", ".gitignore"]).unwrap();
        git(&t.worktree, &["commit", "-m", "ignore cache"]).unwrap();
        std::fs::create_dir(t.worktree.join("cache")).unwrap();
        std::fs::write(t.worktree.join("cache/output"), "keep").unwrap();
        merge(&r.project, &mut t).unwrap();
        assert_eq!(t.stage, Stage::Done);
        assert_eq!(t.step, MergeStep::Complete);
        assert!(!t.worktree.exists());
        assert_eq!(
            std::fs::read_to_string(r.project.path.join("new.txt")).unwrap(),
            "feature"
        );
        assert_eq!(
            head(&r.project.path).unwrap(),
            text(&r.remote, &["rev-parse", "main"]).unwrap()
        );
        assert!(
            git(
                &r.project.path,
                &["merge-base", "--is-ancestor", &integration, "HEAD"]
            )
            .is_ok()
        );
    }
    #[test]
    fn cleanup_discards_remaining_files_and_retries_removal_failure() {
        let r = Repo::new();
        let mut t = r.ticket();
        prepare(&r.project, &mut t).unwrap();
        t.stage = Stage::Merge;
        let path = t.worktree.to_str().unwrap().to_owned();
        git(&r.project.path, &["worktree", "lock", &path]).unwrap();
        assert!(merge(&r.project, &mut t).is_err());
        assert_eq!(t.step, MergeStep::Cleanup);
        assert_eq!(t.stage, Stage::Merge);
        assert!(t.worktree.exists());
        let merged = head(&r.project.path).unwrap();
        std::fs::write(t.worktree.join("file.txt"), "discard tracked edits").unwrap();
        std::fs::write(t.worktree.join("untracked.txt"), "discard untracked").unwrap();
        // Use the repository exclude file so Master stays clean during cleanup.
        let exclude = text(&t.worktree, &["rev-parse", "--git-path", "info/exclude"]).unwrap();
        std::fs::write(exclude, "cache/\n").unwrap();
        std::fs::create_dir_all(t.worktree.join("cache/nested")).unwrap();
        std::fs::write(t.worktree.join("cache/nested/output"), "discard ignored").unwrap();
        git(&r.project.path, &["worktree", "unlock", &path]).unwrap();
        merge(&r.project, &mut t).unwrap();
        assert_eq!(t.stage, Stage::Done);
        assert_eq!(t.step, MergeStep::Complete);
        assert!(!t.worktree.exists());
        assert!(
            !text(&r.project.path, &["worktree", "list", "--porcelain"])
                .unwrap()
                .contains(&path)
        );
        assert_eq!(
            std::fs::read_to_string(r.project.path.join("file.txt")).unwrap(),
            "original\n"
        );
        assert!(!r.project.path.join("untracked.txt").exists());
        assert!(!r.project.path.join("cache").exists());
        assert_eq!(head(&r.project.path).unwrap(), merged);
        merge(&r.project, &mut t).unwrap();
        assert_eq!(head(&r.project.path).unwrap(), merged);
    }
    #[test]
    fn cleanup_finishes_when_worktree_was_already_removed() {
        let r = Repo::new();
        let mut t = r.ticket();
        prepare(&r.project, &mut t).unwrap();
        t.stage = Stage::Merge;
        let path = t.worktree.to_str().unwrap().to_owned();
        git(&r.project.path, &["worktree", "lock", &path]).unwrap();
        assert!(merge(&r.project, &mut t).is_err());
        assert_eq!(t.step, MergeStep::Cleanup);
        let merged = head(&r.project.path).unwrap();
        git(&r.project.path, &["worktree", "unlock", &path]).unwrap();
        git(&r.project.path, &["worktree", "remove", &path]).unwrap();
        merge(&r.project, &mut t).unwrap();
        assert_eq!(t.stage, Stage::Done);
        assert_eq!(t.step, MergeStep::Complete);
        assert_eq!(head(&r.project.path).unwrap(), merged);
    }
    #[test]
    fn two_tickets_integrate_sequentially_from_the_same_base() {
        let r = Repo::new();
        let mut a = r.ticket();
        let mut b = r.ticket();
        prepare(&r.project, &mut a).unwrap();
        prepare(&r.project, &mut b).unwrap();
        std::fs::write(a.worktree.join("a"), "a").unwrap();
        std::fs::write(b.worktree.join("b"), "b").unwrap();
        merge(&r.project, &mut a).unwrap();
        merge(&r.project, &mut b).unwrap();
        assert!(r.project.path.join("a").exists());
        assert!(r.project.path.join("b").exists());
    }
    #[test]
    fn migration_preserves_history_and_uncommitted_files() {
        let r = Repo::new();
        let mut old = SessionRecord::new(&r.project, SessionDefaults::default());
        old.title = "Old task".into();
        old.items.push(ChatItem::User {
            presentation: None,
            text: "task".into(),
        });
        old.harness_session_id = Some("old-resume".into());
        let recent = SessionRecord::new(&r.project, SessionDefaults::default());
        let master_id = recent.id.clone();
        let old_id = old.id.clone();
        let mut records = vec![old, recent];
        let mut projects = vec![r.project.clone()];
        let mut tickets = vec![];
        std::fs::write(r.project.path.join("dirty"), "preserve").unwrap();
        migrate(
            &mut projects,
            &mut records,
            &mut tickets,
            SessionDefaults::default(),
        )
        .unwrap();
        assert_eq!(projects[0].master_session_id.as_ref(), Some(&master_id));
        assert_eq!(tickets.len(), 1);
        assert_eq!(tickets[0].session_id, old_id);
        assert_eq!(records[0].items.len(), 1);
        assert_eq!(records[0].harness_session_id, None);
        prepare(&projects[0], &mut tickets[0]).unwrap();
        assert!(!tickets[0].worktree.join("dirty").exists());
        assert!(r.project.path.join("dirty").exists());
        migrate(
            &mut projects,
            &mut records,
            &mut tickets,
            SessionDefaults::default(),
        )
        .unwrap();
        assert_eq!(tickets.len(), 1);
        assert!(store::data_dir().join("backups/pre-kanban.json").exists());
    }
    #[test]
    fn explicit_plan_only() {
        assert_eq!(extract_plan("ordinary response"), None);
        assert_eq!(extract_plan("<wisp_plan>unfinished"), None);
        assert_eq!(extract_plan("<wisp_plan> </wisp_plan>"), None);
        assert_eq!(
            extract_plan("<wisp_plan>Do the work</wisp_plan>"),
            Some("Do the work".into())
        );
    }
}
