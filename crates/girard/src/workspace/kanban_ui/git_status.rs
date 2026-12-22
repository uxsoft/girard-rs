//! Each started ticket's git status next to its merge target, read in the
//! background for its card.

use super::*;
use crate::kanban::GitStatus;

/// How often the shown board's statuses are read again.
const EVERY: std::time::Duration = std::time::Duration::from_secs(10);

impl Workspace {
    /// Reads the shown board's statuses every [`EVERY`], and redraws its
    /// cards' ages every minute.
    pub(in crate::workspace) fn start_git_status(cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            for round in 1u64.. {
                cx.background_executor().timer(EVERY).await;
                let shown = this.update(cx, |this, cx| {
                    if let Some(project) = this.settings.ui.active_board.clone() {
                        this.refresh_git_status(&project, cx);
                        if round.is_multiple_of(60 / EVERY.as_secs()) {
                            cx.notify();
                        }
                    }
                });
                if shown.is_err() {
                    break;
                }
            }
        })
        .detach();
    }

    /// Reads `project_id`'s ticket statuses now, or again once the reading
    /// under way ends. Tickets with an operation or setup running keep theirs.
    pub(in crate::workspace) fn refresh_git_status(
        &mut self,
        project_id: &str,
        cx: &mut Context<Self>,
    ) {
        if let Some(again) = self.workflow.git_status_runs.get_mut(project_id) {
            *again = true;
            return;
        }
        let Some(project) = self.project(project_id).cloned() else {
            return;
        };
        let tickets: Vec<(Ticket, Option<GitStatus>)> = self
            .workflow
            .tickets
            .iter()
            .filter(|t| t.project_id == project_id && git_status_due(t))
            .filter(|t| {
                !self.workflow.ticket_operations.contains(&t.id)
                    && !self.workflow.setup_runs.contains_key(&t.id)
                    && t.worktree.exists()
            })
            .map(|t| (t.clone(), self.workflow.git_status.get(&t.id).cloned()))
            .collect();
        self.workflow
            .git_status_runs
            .insert(project_id.to_owned(), false);
        let project_id = project_id.to_owned();
        cx.spawn(async move |this, cx| {
            let read = cx
                .background_executor()
                .spawn(async move {
                    let local = kanban::local(&project);
                    tickets
                        .into_iter()
                        .map(|(ticket, previous)| {
                            let status =
                                kanban::git_status(&project, local, &ticket, previous.as_ref());
                            if let Err(error) = &status {
                                tracing::debug!("Reading {}'s git status: {error:#}", ticket.id);
                            }
                            (ticket.id, status.ok())
                        })
                        .collect::<Vec<_>>()
                })
                .await;
            this.update(cx, |this, cx| this.git_status_read(&project_id, read, cx))
                .ok();
        })
        .detach();
    }

    fn git_status_read(
        &mut self,
        project_id: &str,
        read: Vec<(String, Option<GitStatus>)>,
        cx: &mut Context<Self>,
    ) {
        let statuses = &mut self.workflow.git_status;
        let mut changed = false;
        for (id, status) in read {
            changed |= match status {
                Some(status) => {
                    statuses.get(&id) != Some(&status) && {
                        statuses.insert(id, status);
                        true
                    }
                }
                None => statuses.remove(&id).is_some(),
            };
        }
        // Tickets done, deleted or gone to another computer since.
        let tickets = &self.workflow.tickets;
        let before = statuses.len();
        statuses.retain(|id, _| tickets.iter().any(|t| &t.id == id && git_status_due(t)));
        changed |= statuses.len() != before;
        // Only a change rebuilds the board.
        if changed {
            cx.notify();
        }
        if self.workflow.git_status_runs.remove(project_id) == Some(true) {
            self.refresh_git_status(project_id, cx);
        }
    }
}

/// Whether `ticket`'s card shows its git status: it is started here and not
/// done or being deleted.
pub(super) fn git_status_due(ticket: &Ticket) -> bool {
    matches!(
        ticket.stage,
        Stage::Planning | Stage::InProgress | Stage::CodeReview | Stage::Merge
    ) && !ticket.remote
        && !ticket.deletion_pending
}
