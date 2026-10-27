//! Keeps the boards of synced projects and their GitHub issues together:
//! follows what changed on GitHub and writes what changed here. Failures
//! show on the board and never hold up local work.

use std::time::{Duration, Instant};

use super::kanban_ui::SyncPresentation;
use super::*;
use crate::kanban::{
    Stage, Ticket,
    issues::{self, Issue, Repo},
    sync::{self, Remote, Write},
};

/// How often due syncs are looked for.
const TICK: Duration = Duration::from_secs(30);
/// How often a project syncs while its board is shown, and otherwise.
const SHOWN_EVERY: Duration = Duration::from_secs(60);
const HIDDEN_EVERY: Duration = Duration::from_secs(300);

#[derive(Default)]
pub(super) struct IssueSync {
    /// Projects syncing now.
    running: HashSet<String>,
    /// Projects to sync again once their running sync ends.
    again: HashSet<String>,
    last: HashMap<String, Instant>,
    /// Projects whose repository has Girard's labels, as far as this run knows.
    labelled: HashSet<String>,
    /// The last sync's failure, by project.
    errors: HashMap<String, String>,
    /// `owner/repo` by project, once known.
    repos: HashMap<String, String>,
}

impl IssueSync {
    /// What the board header's sync button shows about `project`'s sync;
    /// the workspace tells whether it has a remote.
    pub(super) fn status(&self, project: &ProjectRecord) -> SyncPresentation {
        if !project.sync_issues {
            return SyncPresentation {
                status: "Sync is off".into(),
                ..Default::default()
            };
        }
        let error = self.errors.get(&project.id);
        let status = match (error, self.repos.get(&project.id)) {
            (Some(error), _) => format!("GitHub sync failed: {error}"),
            (None, Some(repo)) => format!("Synced with {repo} issues"),
            // Only the first sync says it's running: later ones would flicker.
            (None, None) => "Syncing with GitHub issues…".into(),
        };
        SyncPresentation {
            on: true,
            status,
            failed: error.is_some(),
            running: self.running.contains(&project.id),
            local: false,
        }
    }
}

impl Workspace {
    /// Syncs projects as they fall due for as long as the workspace lives;
    /// right away at startup.
    pub(super) fn start_issue_sync(cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            loop {
                if this
                    .update(cx, |this, cx| this.sync_due_issues(cx))
                    .is_err()
                {
                    break;
                }
                cx.background_executor().timer(TICK).await;
            }
        })
        .detach();
    }

    fn sync_due_issues(&mut self, cx: &mut Context<Self>) {
        let now = Instant::now();
        let due: Vec<String> = self
            .projects
            .iter()
            .filter(|p| p.sync_issues && !self.workflow.issue_sync.running.contains(&p.id))
            .filter(|p| {
                let every = if self.settings.active_board.as_deref() == Some(&p.id) {
                    SHOWN_EVERY
                } else {
                    HIDDEN_EVERY
                };
                self.workflow
                    .issue_sync
                    .last
                    .get(&p.id)
                    .is_none_or(|last| now.duration_since(*last) >= every)
            })
            .map(|p| p.id.clone())
            .collect();
        for id in due {
            self.request_issue_sync(&id, cx);
        }
    }

    /// Syncs `project_id` now, or once its running sync ends; nothing unless
    /// the project syncs.
    pub(in crate::workspace) fn request_issue_sync(
        &mut self,
        project_id: &str,
        cx: &mut Context<Self>,
    ) {
        if self.workflow.workflow_error.is_some()
            || !self.project(project_id).is_some_and(|p| p.sync_issues)
        {
            return;
        }
        let project = self.project(project_id).cloned().unwrap();
        let watched = sync::watched(project_id, &self.workflow.tickets);
        let state = &mut self.workflow.issue_sync;
        if !state.running.insert(project_id.to_owned()) {
            state.again.insert(project_id.to_owned());
            return;
        }
        let label = !state.labelled.contains(project_id);
        cx.notify();
        cx.spawn(async move |this, cx| {
            let fetching = project.clone();
            let fetched = cx
                .background_executor()
                .spawn(async move {
                    let repo = Repo::open(&fetching)?;
                    let remote = sync::fetch(&repo, &watched)?;
                    anyhow::Ok((repo, remote))
                })
                .await;
            let (repo, remote) = match fetched {
                Ok(fetched) => fetched,
                Err(error) => {
                    this.update(cx, |this, cx| {
                        this.issue_sync_finished(&project.id, Some(error), cx)
                    })
                    .ok();
                    return;
                }
            };
            let Ok(Some(writes)) = this.update(cx, |this, cx| {
                this.workflow
                    .issue_sync
                    .repos
                    .insert(project.id.clone(), repo.path().to_owned());
                this.apply_issue_changes(&project.id, &remote, cx)
            }) else {
                this.update(cx, |this, cx| {
                    this.issue_sync_finished(&project.id, None, cx)
                })
                .ok();
                return;
            };
            let written = cx
                .background_executor()
                .spawn(async move {
                    if label && !writes.is_empty() {
                        repo.ensure_labels()?;
                    }
                    anyhow::Ok(sync::write(&repo, writes))
                })
                .await;
            this.update(cx, |this, cx| match written {
                Ok(results) => {
                    if label {
                        this.workflow.issue_sync.labelled.insert(project.id.clone());
                    }
                    let error = this.record_issue_writes(&project, results, cx);
                    this.issue_sync_finished(&project.id, error, cx);
                }
                Err(error) => this.issue_sync_finished(&project.id, Some(error), cx),
            })
            .ok();
        })
        .detach();
    }

    /// Brings GitHub's changes onto the board; the writes it calls for.
    /// `None` when the project stopped syncing meanwhile.
    fn apply_issue_changes(
        &mut self,
        project_id: &str,
        remote: &Remote,
        cx: &mut Context<Self>,
    ) -> Option<Vec<Write>> {
        let project = self
            .project(project_id)
            .filter(|p| p.sync_issues && self.workflow.workflow_error.is_none())?
            .clone();
        let plan = sync::plan(
            &project,
            &self.workflow.tickets,
            &self.workflow.ticket_operations,
            remote,
            &self.new_ticket_defaults(cx),
        );
        for ticket in plan.changed {
            if let Err(error) = ticket.save() {
                tracing::warn!("Cannot save synced ticket: {error:#}");
                continue;
            }
            self.replace_ticket(ticket);
        }
        for ticket in plan.imported {
            if let Err(error) = ticket.save() {
                tracing::warn!("Cannot save imported ticket: {error:#}");
                continue;
            }
            self.workflow.tickets.push(ticket);
        }
        for id in &plan.removed {
            self.forget_ticket(id);
        }
        if let Err(error) = self.store_board_order(project_id, None, cx) {
            tracing::warn!("Cannot save board order after syncing issues: {error:#}");
        }
        cx.notify();
        Some(plan.writes)
    }

    /// Records the issues GitHub returned for `results`; the first failure.
    fn record_issue_writes(
        &mut self,
        project: &ProjectRecord,
        results: Vec<(Write, anyhow::Result<Issue>)>,
        cx: &mut Context<Self>,
    ) -> Option<anyhow::Error> {
        let mut failure = None;
        for (write, result) in results {
            let issue = match result {
                Ok(issue) => issue,
                Err(error) => {
                    tracing::warn!("GitHub issue sync: {error:#}");
                    failure.get_or_insert(error);
                    continue;
                }
            };
            let live = self
                .workflow
                .tickets
                .iter_mut()
                .find(|t| t.id == write.ticket() && !t.deletion_pending);
            match live {
                Some(ticket) => {
                    ticket.issue = Some(issue.link());
                    if let Err(error) = ticket.save() {
                        tracing::warn!("Cannot save ticket's issue: {error:#}");
                    }
                }
                // Deleted while its issue was being created.
                None if matches!(write, Write::Create { .. }) => {
                    let project = project.clone();
                    cx.background_executor()
                        .spawn(async move {
                            if let Err(error) = issues::close_deleted(&project, issue.number) {
                                tracing::warn!("Cannot close orphaned issue: {error:#}");
                            }
                        })
                        .detach();
                }
                None => {}
            }
        }
        cx.notify();
        failure
    }

    fn issue_sync_finished(
        &mut self,
        project_id: &str,
        error: Option<anyhow::Error>,
        cx: &mut Context<Self>,
    ) {
        let state = &mut self.workflow.issue_sync;
        state.running.remove(project_id);
        state.last.insert(project_id.to_owned(), Instant::now());
        match error {
            Some(error) => {
                tracing::warn!("GitHub issue sync failed: {error:#}");
                // gh's messages run over several lines; the first says it.
                let message = format!("{error:#}");
                let first = message.lines().next().unwrap_or_default().to_owned();
                state.errors.insert(project_id.to_owned(), first);
            }
            None => {
                state.errors.remove(project_id);
            }
        }
        if state.again.remove(project_id) {
            self.request_issue_sync(project_id, cx);
        }
        cx.notify();
    }

    /// Drops ticket `id` from the board and disk, for one that has no
    /// session or worktree: To Do or a mirror.
    fn forget_ticket(&mut self, id: &str) {
        if let Err(error) = crate::kanban::remove(id) {
            tracing::warn!("Cannot remove ticket: {error:#}");
            return;
        }
        self.workflow.tickets.retain(|t| t.id != id);
        self.workflow.pending_board_moves.remove(id);
        self.workflow.background_tickets.remove(id);
    }

    /// Turns `project_id`'s sync on or off. Off drops the copies of tickets
    /// other computers run; the own tickets keep their issues for next time.
    pub(in crate::workspace) fn set_issue_sync(
        &mut self,
        project_id: &str,
        on: bool,
        cx: &mut Context<Self>,
    ) {
        let Some(project) = self.projects.iter_mut().find(|p| p.id == project_id) else {
            return;
        };
        if project.sync_issues == on {
            return;
        }
        project.sync_issues = on;
        self.save_projects();
        let state = &mut self.workflow.issue_sync;
        state.errors.remove(project_id);
        state.last.remove(project_id);
        if on {
            self.request_issue_sync(project_id, cx);
        } else {
            let mirrors: Vec<String> = self
                .workflow
                .tickets
                .iter()
                .filter(|t| t.project_id == project_id && t.remote)
                .map(|t| t.id.clone())
                .collect();
            for id in mirrors {
                self.forget_ticket(&id);
            }
            if let Err(error) = self.store_board_order(project_id, None, cx) {
                tracing::warn!("Cannot save board order: {error:#}");
            }
        }
        cx.notify();
    }

    /// Opens a ticket another computer runs: its issue, since its session
    /// isn't here.
    pub(in crate::workspace) fn open_remote_ticket(&self, ticket: &Ticket) {
        if let Some(link) = &ticket.issue {
            crate::launch::open_url(&link.url);
        }
    }
}

/// What a card of a synced ticket says before its harness and model.
pub(super) fn issue_prefix(ticket: &Ticket) -> Option<String> {
    ticket
        .issue
        .as_ref()
        .map(|link| format!("#{}", link.number))
}

/// Whether a To Do ticket's start here must first claim its issue.
pub(super) fn claims_issue(project: &ProjectRecord, ticket: &Ticket) -> bool {
    project.sync_issues
        && !ticket.remote
        && ticket.stage == Stage::Todo
        && ticket.issue.as_ref().is_some_and(|link| !link.closed)
}
