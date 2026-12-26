//! Pull requests of the tickets of projects that merge through them: opening
//! them as tickets advance, and waiting for their checks while merging.
use super::*;
use std::time::{Duration, Instant};

/// How often a merging ticket asks GitHub about its pull request's required
/// checks.
const CHECKS_POLL: Duration = Duration::from_secs(20);
/// How long a merge waits for checks before it asks for Retry merge.
const CHECKS_TIMEOUT: Duration = Duration::from_secs(2 * 60 * 60);

/// The merging tickets waiting for their pull request's required checks.
#[derive(Default)]
pub(in crate::workspace) struct ChecksWait {
    /// When each started waiting.
    since: HashMap<String, Instant>,
    /// The tickets whose next check is scheduled.
    scheduled: std::collections::HashSet<String>,
}

impl ChecksWait {
    pub(in crate::workspace) fn waiting(&self, id: &str) -> bool {
        self.scheduled.contains(id)
    }

    /// Whether any ticket's next check is scheduled.
    pub(in crate::workspace) fn any_waiting(&self) -> bool {
        !self.scheduled.is_empty()
    }

    /// Makes ticket `id` wait for its next check.
    #[cfg(test)]
    pub(in crate::workspace) fn preview_waiting(&mut self, id: &str) {
        self.scheduled.insert(id.to_string());
    }
}

impl Workspace {
    /// Opens `id`'s pull request in the background, or updates the one it
    /// has: pushes its branch first when `push`, and marks a draft ready
    /// unless `draft`. Failures only notify; merging opens it again.
    pub(in crate::workspace) fn publish_pull_request(
        &mut self,
        id: &str,
        push: bool,
        draft: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(ticket) = self.workflow.ticket(id).cloned() else {
            return;
        };
        let Some(project) = self.project(&ticket.project_id).cloned() else {
            return;
        };
        if ticket.remote || !kanban::via_pull_request(&project, &ticket) {
            return;
        }
        let plan = self
            .ticket_session(&ticket, cx)
            .and_then(|s| s.read(cx).record.final_plan.clone());
        let (id, project_id) = (id.to_owned(), project.id.clone());
        let task = cx.background_executor().spawn(async move {
            kanban::open_pull_request(&project, &ticket, plan.as_deref(), push, draft)
        });
        cx.spawn_in(window, async move |this, cx| {
            let result = task.await;
            // It may have recorded the remote's default branch.
            this.update(cx, |this, cx| this.refresh_repository(&project_id, cx))
                .ok();
            this.update_in(cx, |this, window, cx| match result {
                Ok(link) => {
                    let Some(ticket) = this.ticket_mut(&id) else {
                        return;
                    };
                    if ticket.pull_request.as_ref() == Some(&link) {
                        return;
                    }
                    ticket.pull_request = Some(link);
                    if let Err(error) = ticket.save() {
                        window.push_notification(
                            format!("Cannot save the ticket's pull request: {error:#}"),
                            cx,
                        );
                    }
                    cx.notify();
                }
                Err(error) => window.push_notification(
                    format!(
                        "Couldn't open the pull request: {error:#}; it will be retried when the ticket moves on."
                    ),
                    cx,
                ),
            })
            .ok();
        })
        .detach();
    }

    /// After a merge step: checks `ticket`'s pull request again soon while
    /// its checks run, or gives up on them after [`CHECKS_TIMEOUT`].
    pub(in crate::workspace) fn wait_for_checks(
        &mut self,
        ticket: &Ticket,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let id = ticket.id.clone();
        if !kanban::waiting_for_checks(ticket) {
            self.workflow.checks.since.remove(&id);
            return;
        }
        let since = *self
            .workflow
            .checks
            .since
            .entry(id.clone())
            .or_insert_with(Instant::now);
        if since.elapsed() > CHECKS_TIMEOUT {
            self.workflow.checks.since.remove(&id);
            let number = ticket.pull_request.as_ref().map(|p| p.number);
            if let Some(t) = self.ticket_mut(&id) {
                t.error = Some(match number {
                    Some(n) => {
                        format!(
                            "Required checks still running on PR #{n}; Retry merge to keep waiting"
                        )
                    }
                    None => "Required checks still running; Retry merge to keep waiting".into(),
                });
                if let Err(error) = t.save() {
                    tracing::warn!("Cannot save ticket {id}: {error:#}");
                }
            }
            cx.notify();
            return;
        }
        if !self.workflow.checks.scheduled.insert(id.clone()) {
            return;
        }
        cx.notify();
        cx.spawn_in(window, async move |this, cx| {
            cx.background_executor().timer(CHECKS_POLL).await;
            this.update_in(cx, |this, window, cx| {
                this.workflow.checks.scheduled.remove(&id);
                let Some(ticket) = this.workflow.ticket(&id).cloned() else {
                    return;
                };
                if !kanban::waiting_for_checks(&ticket)
                    || ticket.deletion_pending
                    || this.workflow.ticket_operations.contains(&id)
                {
                    return;
                }
                let busy = this.ticket_session(&ticket, cx).is_some_and(|s| {
                    let s = s.read(cx);
                    s.is_busy() || s.status() == Status::NeedsInput || !s.queue.is_empty()
                });
                if busy || this.project_merge_busy(&ticket.project_id, Some(&id), cx) {
                    // Check again once the chat or the Orchestrator is free.
                    this.wait_for_checks(&ticket, window, cx);
                } else {
                    this.run_ticket_operation(&id, true, window, cx);
                }
            })
            .ok();
        })
        .detach();
    }
}
