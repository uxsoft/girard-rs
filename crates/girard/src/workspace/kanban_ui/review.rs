//! The Code Review stage: a reviewer session, run as the code review agent,
//! reviews the ticket's changes once, and its findings become a checklist in
//! the ticket's chat for the user to send to the ticket's agent.
use super::*;
use crate::{
    code_review,
    kanban::{Review, ReviewStatus, review},
    session::QueuedMessage,
    store::{ChatPresentation, Decision, ReviewItem},
};

/// How answering a review checklist went.
pub(in crate::workspace) struct ReviewDecided {
    /// Whether findings went to the agent, rather than being dismissed.
    pub sent: bool,
    /// Why the ticket couldn't be saved. The answer stands all the same.
    pub unsaved: Option<String>,
}

impl Workspace {
    pub(in crate::workspace) fn reviewer_session(
        &self,
        ticket: &Ticket,
        cx: &App,
    ) -> Option<Entity<Session>> {
        self.session_by_id(&ticket.review.as_ref()?.session_id, cx)
    }

    /// The ticket whose code review `record` is, while it still is.
    pub(in crate::workspace) fn review_ticket(&self, record: &SessionRecord) -> Option<&Ticket> {
        let id = record.review_of()?;
        self.workflow
            .tickets
            .iter()
            .find(|t| t.id == id && t.review.as_ref().is_some_and(|r| r.session_id == record.id))
    }

    /// A running review whose reviewer stopped without returning findings,
    /// such as after its process failed: it may be retried or skipped.
    pub(in crate::workspace) fn review_stalled(&self, ticket: &Ticket, cx: &App) -> bool {
        ticket
            .review
            .as_ref()
            .is_some_and(|r| r.status == ReviewStatus::Running)
            && !self.workflow.ticket_operations.contains(&ticket.id)
            && reviewer_idle(
                self.reviewer_session(ticket, cx)
                    .as_ref()
                    .map(|s| s.read(cx)),
            )
    }

    /// Why a code review can't start now, if anything.
    pub(in crate::workspace) fn review_block_reason(&self, cx: &App) -> Option<&'static str> {
        let reviewer = match code_review::reviewer(cx) {
            Ok(reviewer) => reviewer,
            Err(reason) => return Some(reason),
        };
        if harnesses::binary(reviewer.harness()).is_none()
            || !self.hub.read(cx).harness_usable(reviewer.harness())
        {
            Some("The code review agent's harness can't run; check Settings → Harnesses")
        } else {
            None
        }
    }

    /// Starts (or, after a failure, restarts) the ticket's code review.
    pub(in crate::workspace) fn start_review(
        &mut self,
        id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(ticket) = self.workflow.ticket(id).cloned() else {
            return;
        };
        if ticket.stage != Stage::CodeReview
            || ticket.remote
            || ticket.deletion_pending
            || self.workflow.ticket_operations.contains(id)
            || ticket
                .review
                .as_ref()
                .is_some_and(|r| r.status != ReviewStatus::Failed)
                && !self.review_stalled(&ticket, cx)
        {
            return;
        }
        if let Some(reason) = self.review_block_reason(cx) {
            window.push_notification(reason, cx);
            return;
        }
        let (Ok(reviewer), Some(project)) = (
            code_review::reviewer(cx),
            self.project(&ticket.project_id).cloned(),
        ) else {
            return;
        };
        let session_id = ticket
            .review
            .as_ref()
            .map(|r| r.session_id.clone())
            .unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
        let session = if let Some(session) = self.session_by_id(&session_id, cx) {
            // A retry starts a fresh conversation, with the reviewer as set now.
            session.update(cx, |s, cx| {
                s.stop(cx);
                s.record.set_review_done(false);
                s.record.harness_session_id = None;
                s.record.setup = reviewer.setup();
                s.save();
                cx.notify();
            });
            session
        } else {
            let mut record = SessionRecord::new(&project, reviewer.setup());
            record.id = session_id.clone();
            record.title = format!("Review: {}", ticket.title);
            record.cwd = ticket.worktree.clone();
            record.role = crate::store::SessionRole::Reviewer {
                ticket: ticket.id.clone(),
                done: false,
            };
            if let Err(error) = store::save_session(&record) {
                crate::notices::report_failure(window, "create reviewer session", &error, cx);
                return;
            }
            let session = cx.new(|cx| Session::new(record, cx));
            self._subscriptions
                .extend(Self::watch_session(&session, window, cx));
            self.sessions.push(session.clone());
            session
        };
        let Some(t) = self.ticket_mut(id) else {
            return;
        };
        t.review = Some(Review::running(session_id));
        if let Err(error) = t.save() {
            crate::notices::report_failure(window, "save the code review", &error, cx);
            return;
        }
        let plan = self
            .ticket_session(&ticket, cx)
            .and_then(|s| s.read(cx).record.final_plan.clone());
        self.workflow.ticket_operations.insert(id.to_string());
        let harness = reviewer.harness();
        let task = cx.background_executor().spawn(async move {
            let base = kanban::merge_base(&project, &ticket)?;
            let untracked = review::untracked(&ticket)?;
            anyhow::Ok(review::command(
                harness,
                &ticket,
                &base,
                &untracked,
                plan.as_deref(),
            ))
        });
        let id = id.to_string();
        cx.spawn_in(window, async move |this, cx| {
            let prompt = task.await;
            this.update_in(cx, |this, window, cx| {
                this.workflow.ticket_operations.remove(&id);
                this.finish_board_move(&id, window, cx);
                let sent = prompt
                    .map_err(|error| format!("Cannot collect the ticket's changes: {error:#}"))
                    .and_then(|prompt| {
                        let ctx = this.spawn_context(&session, cx)?;
                        session.update(cx, |s, cx| s.send(prompt, &ctx, cx));
                        Ok(())
                    });
                if let Err(error) = sent {
                    this.fail_review(&id, error, window, cx);
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    fn fail_review(
        &mut self,
        id: &str,
        error: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(t) = self.ticket_mut(id) else {
            return;
        };
        if let Some(review) = &mut t.review {
            review.status = ReviewStatus::Failed;
            review.error = Some(error.clone());
        }
        if let Err(save) = t.save() {
            tracing::warn!("Cannot save the failed code review: {save:#}");
        }
        window.push_notification(error, cx);
        cx.notify();
    }

    /// A reviewer's turn ended: once it's idle, its findings go to the
    /// ticket's chat.
    pub(in crate::workspace) fn review_turn_finished(
        &mut self,
        session: &Entity<Session>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let session_id = session.read(cx).id().to_string();
        // TurnFinished is emitted before Session clears busy; defer to the next UI update.
        cx.spawn_in(window, async move |this, cx| {
            cx.background_executor()
                .timer(std::time::Duration::from_millis(50))
                .await;
            this.update_in(cx, |this, window, cx| {
                this.collect_review(&session_id, window, cx)
            })
            .ok();
        })
        .detach();
    }

    pub(in crate::workspace) fn collect_review(
        &mut self,
        session_id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(session) = self.session_by_id(session_id, cx) else {
            return;
        };
        let Some(ticket) = self
            .workflow
            .tickets
            .iter()
            .find(|t| {
                t.review.as_ref().is_some_and(|r| {
                    r.session_id == session_id && r.status == ReviewStatus::Running
                })
            })
            .cloned()
        else {
            return;
        };
        session.update(cx, |s, cx| s.ensure_transcript(cx));
        let s = session.read(cx);
        if s.is_working() || s.status() == Status::NeedsInput || !s.queue.is_empty() {
            return;
        }
        let Some(findings) = s.review_findings() else {
            self.fail_review(
                &ticket.id,
                "The reviewer did not return its findings. Open the review to see its reply, or retry it.".into(),
                window,
                cx,
            );
            return;
        };
        let reviewer = format!(
            "{} · {}",
            s.record.setup.harness.label(),
            s.record.setup.model.clone().unwrap_or_default()
        );
        let items: Vec<ReviewItem> = findings
            .iter()
            .map(|f| ReviewItem {
                checked: true,
                text: f.text(),
                severity: f.severity(),
            })
            .collect();
        session.update(cx, |s, cx| {
            s.stop(cx);
            s.record.set_review_done(true);
            s.save();
            cx.notify();
        });
        let Some(t) = self.ticket_mut(&ticket.id) else {
            return;
        };
        let count = items.len();
        if let Some(review) = &mut t.review {
            review.status = if items.is_empty() {
                ReviewStatus::Dismissed
            } else {
                ReviewStatus::Findings
            };
            review.error = None;
            review.held = Some((reviewer, items));
        }
        if let Err(error) = t.save() {
            crate::notices::report_failure(window, "save the code review", &error, cx);
        }
        self.deliver_review(&ticket.id, cx);
        self.schedule_autopilot(&ticket.project_id, window, cx);
        window.push_notification(
            match count {
                0 => format!("Code review of “{}” found no problems.", ticket.title),
                1 => format!("Code review of “{}” has 1 finding.", ticket.title),
                n => format!("Code review of “{}” has {n} findings.", ticket.title),
            },
            cx,
        );
        cx.notify();
    }

    /// Puts held findings into the ticket's chat once its agent is between turns.
    pub(in crate::workspace) fn deliver_review(&mut self, id: &str, cx: &mut Context<Self>) {
        let Some(ticket) = self.workflow.ticket(id).cloned() else {
            return;
        };
        if ticket.review.as_ref().is_none_or(|r| r.held.is_none()) {
            return;
        }
        let Some(session) = self.ticket_session(&ticket, cx) else {
            return;
        };
        if session.read(cx).is_busy() || session.read(cx).read_only() {
            return;
        }
        let Some((reviewer, items)) = self
            .ticket_mut(id)
            .and_then(|t| t.review.as_mut())
            .and_then(|r| r.held.take())
        else {
            return;
        };
        session.update(cx, |s, cx| s.add_review_findings(reviewer, items, cx));
        if let Some(t) = self.ticket_mut(id)
            && let Err(error) = t.save()
        {
            tracing::warn!("Cannot save the delivered code review: {error:#}");
        }
        cx.notify();
    }

    /// The user sent or dismissed checklist `item` in a ticket's chat.
    pub(in crate::workspace) fn review_decided(
        &mut self,
        session: &Entity<Session>,
        item: usize,
        send: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let error = match self.decide_review(session, item, None, send, cx) {
            Ok(decided) => decided.unsaved,
            Err(error) => Some(error),
        };
        if let Some(error) = error {
            window.push_notification(error, cx);
        }
    }

    /// Sends the checked findings of checklist `item` to the ticket's agent,
    /// or dismisses them. `edited` replaces the checklist's findings first.
    /// On an error nothing was decided or changed.
    pub(in crate::workspace) fn decide_review(
        &mut self,
        session: &Entity<Session>,
        item: usize,
        edited: Option<Vec<ReviewItem>>,
        send: bool,
        cx: &mut Context<Self>,
    ) -> Result<ReviewDecided, String> {
        let Some((id, push)) = self
            .workflow
            .ticket_of_session(session.read(cx).id())
            .map(|t| {
                let push = self
                    .project(&t.project_id)
                    .is_some_and(|p| kanban::via_pull_request(p, t));
                (t.id.clone(), push)
            })
        else {
            return Err("This chat no longer has a ticket.".into());
        };
        let checked = session.update(cx, |s, cx| {
            s.ensure_transcript(cx);
            s.checked_findings(item)
        });
        let Some((reviewer, items)) = checked else {
            return Err("There's no such review.".into());
        };
        let items = match &edited {
            Some(edited) => review::checked(edited),
            None => items,
        };
        let send = send && !items.is_empty();
        // What can fail comes before anything changes.
        let ctx = send.then(|| self.spawn_context(session, cx)).transpose()?;
        if let Some(edited) = edited
            && !session.update(cx, |s, cx| s.edit_review(item, |f| *f = edited, cx))
        {
            return Err("This review was already answered.".into());
        }
        if let Some(ctx) = ctx {
            session.update(cx, |s, cx| {
                s.settle_review(item, Decision::Allowed, cx);
                s.send(
                    QueuedMessage {
                        text: review::message(&reviewer, &items, push),
                        presentation: Some(ChatPresentation::ReviewFindings),
                        attachments: Vec::new(),
                    },
                    &ctx,
                    cx,
                );
            });
        } else {
            session.update(cx, |s, cx| s.settle_review(item, Decision::Denied, cx));
        }
        Ok(ReviewDecided {
            sent: send,
            unsaved: self.settle_review(&id, send, cx).err(),
        })
    }

    /// Records the end of the ticket's review: sent to its agent, or dismissed.
    fn settle_review(
        &mut self,
        id: &str,
        sent: bool,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        let Some(t) = self.ticket_mut(id) else {
            return Ok(());
        };
        if let Some(review) = &mut t.review {
            review.status = if sent {
                ReviewStatus::Sent
            } else {
                ReviewStatus::Dismissed
            };
            review.held = None;
        }
        let saved = t
            .save()
            .map_err(|error| format!("Cannot save the code review: {error:#}"));
        cx.notify();
        saved
    }

    /// Moving on to Merging dismisses findings still waiting for the user.
    pub(in crate::workspace) fn dismiss_pending_review(
        &mut self,
        id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(ticket) = self.workflow.ticket(id).cloned() else {
            return;
        };
        if ticket
            .review
            .as_ref()
            .is_none_or(|r| r.status != ReviewStatus::Findings)
        {
            return;
        }
        if let Some(session) = self.ticket_session(&ticket, cx)
            && let Some(ix) = session.update(cx, |s, cx| {
                s.ensure_transcript(cx);
                s.pending_review()
            })
        {
            session.update(cx, |s, cx| s.settle_review(ix, Decision::Denied, cx));
        }
        if let Err(error) = self.settle_review(id, false, cx) {
            window.push_notification(error, cx);
        }
    }

    /// Opens the reviewer's conversation of the ticket `session` works on.
    pub(in crate::workspace) fn open_review(
        &mut self,
        session: &Entity<Session>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let id = session.read(cx).id().to_string();
        let reviewer = self
            .workflow
            .tickets
            .iter()
            .find(|t| t.session_id == id || t.id == id)
            .and_then(|t| self.reviewer_session(t, cx));
        match reviewer {
            Some(reviewer) => self.activate(reviewer, window, cx),
            None => window.push_notification("The reviewer's conversation is gone.", cx),
        }
    }

    /// Opens the reviewer's conversation of ticket `id`.
    pub(in crate::workspace) fn open_ticket_review(
        &mut self,
        id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let reviewer = self
            .workflow
            .ticket(id)
            .and_then(|t| self.reviewer_session(t, cx));
        if let Some(reviewer) = reviewer {
            self.activate(reviewer, window, cx);
        }
    }

    /// Deletes Done ticket `ticket_id`'s reviewer once its final count is on
    /// the ticket, keeping its turns by day there for the usage archive.
    pub(in crate::workspace) fn retire_reviewer(
        &mut self,
        ticket_id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(reviewer) = self
            .workflow
            .ticket(ticket_id)
            .and_then(|t| self.reviewer_session(t, cx))
        else {
            return;
        };
        let reviewer_id = reviewer.read(cx).id().to_string();
        // Stopped and read-only, as a finished review was kept before, until
        // it is deleted: what stops that leaves it so, still working.
        let counting = self.final_usage(&reviewer, cx);
        reviewer.update(cx, |s, cx| {
            s.stop(cx);
            s.record.set_review_done(true);
            s.save();
            cx.notify();
        });
        self.forget_wakeups(&reviewer_id, cx);
        self.forget_draft(&reviewer_id);
        let ticket_id = ticket_id.to_string();
        cx.spawn_in(window, async move |this, cx| {
            let usage = match counting {
                Some(counting) => Some(counting.await),
                None => None,
            };
            this.update_in(cx, |this, window, cx| {
                this.delete_retired_reviewer(&ticket_id, &reviewer_id, usage, window, cx)
            })
            .ok();
        })
        .detach();
    }

    fn delete_retired_reviewer(
        &mut self,
        ticket_id: &str,
        reviewer_id: &str,
        usage: Option<crate::token_usage::UsageTotal>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(session) = self.session_by_id(reviewer_id, cx) else {
            return;
        };
        // A ticket being deleted takes its reviewer along, and saving it here
        // would bring its file back.
        let done = self
            .workflow
            .tickets
            .iter()
            .any(|t| t.id == ticket_id && t.stage == Stage::Done && !t.deletion_pending);
        if !done {
            return;
        }
        // Its final count and its turns go on the ticket in one save, then
        // into the archive once.
        let counted = usage.is_some_and(|usage| {
            super::usage::apply_usage(
                &mut self.workflow.tickets,
                reviewer_id,
                Some(ticket_id),
                &usage,
            )
            .is_some()
        });
        let days = crate::archive::session_days(&session.read(cx).record);
        let Some(ticket) = self.ticket_mut(ticket_id) else {
            return;
        };
        if let Some(review) = ticket
            .review
            .as_mut()
            .filter(|r| r.session_id == reviewer_id)
        {
            review.days = days;
        }
        if let Err(e) = ticket.save() {
            // The reviewer stays read-only, and goes on the next start.
            tracing::warn!("Cannot keep the code review's turns: {e:#}");
            return;
        }
        let ticket = ticket.clone();
        if counted && let Some(ticket_session) = self.ticket_session(&ticket, cx) {
            ticket_session.update(cx, |s, cx| s.update_ticket_summary(&ticket.usage, cx));
        }
        session.update(cx, |s, cx| s.detach_for_deletion(cx));
        let project = session.read(cx).record.project_id.clone();
        let active = self.forget_session(&session, reviewer_id, cx);
        self.archive_done_ticket(ticket_id, cx);
        if let Err(e) = store::delete_session(reviewer_id) {
            // Its turns are on the ticket: the next start deletes it.
            tracing::warn!("Cannot delete reviewer {reviewer_id}: {e:#}");
        }
        if active {
            let ticket_session = self
                .workflow
                .ticket(ticket_id)
                .and_then(|t| self.ticket_session(t, cx));
            match ticket_session {
                Some(session) => self.activate(session, window, cx),
                None => self.open_after_deleting(project, window, cx),
            }
        }
        self.save_settings();
        cx.notify();
    }
}

/// Whether a reviewer is between turns with nothing pending, and not waiting
/// for its session's container.
pub(super) fn reviewer_idle(reviewer: Option<&Session>) -> bool {
    reviewer.is_none_or(|s| {
        !s.is_working()
            && s.status() != Status::NeedsInput
            && s.queue.is_empty()
            && !s.preparing_container()
    })
}
