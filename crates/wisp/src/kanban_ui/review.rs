//! The Code Review stage: a reviewer session on another harness or model
//! reviews the ticket's changes once, and its findings become a checklist in
//! the ticket's chat for the user to send to the ticket's agent.
use super::*;
use crate::{
    code_review,
    kanban::{Review, ReviewStatus, review},
    session::QueuedMessage,
    store::{ChatPresentation, Decision, ReviewItem},
};

impl Workspace {
    pub(in crate::workspace) fn reviewer_session(
        &self,
        ticket: &Ticket,
        cx: &App,
    ) -> Option<Entity<Session>> {
        self.session_by_id(&ticket.review.as_ref()?.session_id, cx)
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

    /// Why a code review can't start for `ticket` now, if anything.
    pub(in crate::workspace) fn review_block_reason(
        &self,
        ticket: &Ticket,
        cx: &App,
    ) -> Option<&'static str> {
        let Some(reviewer) = code_review::reviewer(cx) else {
            return Some("Choose a code review model in Settings → Harnesses");
        };
        if reviewer.same_as(&ticket.setup) {
            Some("The reviewer must use a different harness or model than the ticket")
        } else if harnesses::binary(reviewer.harness).is_none()
            || !self.hub.read(cx).harness_usable(reviewer.harness)
        {
            Some("The code review harness can't run; check Settings → Harnesses")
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
        let Some(ticket) = self.workflow.tickets.iter().find(|t| t.id == id).cloned() else {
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
        if let Some(reason) = self.review_block_reason(&ticket, cx) {
            window.push_notification(reason, cx);
            return;
        }
        let (Some(reviewer), Some(project)) = (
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
                s.record.review_done = false;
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
            record.review_of = Some(ticket.id.clone());
            if let Err(error) = store::save_session(&record) {
                window.push_notification(format!("Cannot create reviewer session: {error:#}"), cx);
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
            window.push_notification(format!("Cannot save the code review: {error:#}"), cx);
            return;
        }
        let plan = self
            .ticket_session(&ticket, cx)
            .and_then(|s| s.read(cx).record.final_plan.clone());
        self.workflow.ticket_operations.insert(id.to_string());
        let task = cx.background_executor().spawn(async move {
            let base = kanban::merge_base(&project, &ticket)?;
            let (diff, untracked) = review::changes(&ticket, &base)?;
            anyhow::Ok(review::prompt(
                &ticket,
                &base,
                &diff,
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
        let s = session.read(cx);
        if s.is_busy() || s.status() == Status::NeedsInput || !s.queue.is_empty() {
            return;
        }
        let Some(findings) = s.last_reply().and_then(review::parse) else {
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
            s.record.review_done = true;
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
            window.push_notification(format!("Cannot save the code review: {error:#}"), cx);
        }
        self.deliver_review(&ticket.id, cx);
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
        let Some(ticket) = self.workflow.tickets.iter().find(|t| t.id == id).cloned() else {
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
        let Some((id, push)) = self
            .workflow
            .tickets
            .iter()
            .find(|t| t.session_id == session.read(cx).id())
            .map(|t| {
                let push = self
                    .project(&t.project_id)
                    .is_some_and(|p| kanban::via_pull_request(p, t));
                (t.id.clone(), push)
            })
        else {
            return;
        };
        let Some((reviewer, items)) = session.read(cx).checked_findings(item) else {
            return;
        };
        let send = send && !items.is_empty();
        if send {
            let ctx = match self.spawn_context(session, cx) {
                Ok(ctx) => ctx,
                Err(error) => {
                    window.push_notification(error, cx);
                    return;
                }
            };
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
        self.settle_review(&id, send, window, cx);
    }

    /// Records the end of the ticket's review: sent to its agent, or dismissed.
    fn settle_review(&mut self, id: &str, sent: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(t) = self.ticket_mut(id) else {
            return;
        };
        if let Some(review) = &mut t.review {
            review.status = if sent {
                ReviewStatus::Sent
            } else {
                ReviewStatus::Dismissed
            };
            review.held = None;
        }
        if let Err(error) = t.save() {
            window.push_notification(format!("Cannot save the code review: {error:#}"), cx);
        }
        cx.notify();
    }

    /// Moving on to Merging dismisses findings still waiting for the user.
    pub(in crate::workspace) fn dismiss_pending_review(
        &mut self,
        id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(ticket) = self.workflow.tickets.iter().find(|t| t.id == id).cloned() else {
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
            && let Some(ix) = session.read(cx).pending_review()
        {
            session.update(cx, |s, cx| s.settle_review(ix, Decision::Denied, cx));
        }
        self.settle_review(id, false, window, cx);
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
            .tickets
            .iter()
            .find(|t| t.id == id)
            .and_then(|t| self.reviewer_session(t, cx));
        if let Some(reviewer) = reviewer {
            self.activate(reviewer, window, cx);
        }
    }

    /// Drops the reviewer's session along with a finished or deleted ticket's.
    pub(in crate::workspace) fn discard_review_session(
        &mut self,
        ticket: &Ticket,
        cx: &mut Context<Self>,
    ) {
        let Some(review) = &ticket.review else {
            return;
        };
        self.final_ticket_usage(&review.session_id, cx);
        if let Some(session) = self.session_by_id(&review.session_id, cx) {
            session.update(cx, |s, cx| s.detach_for_deletion(cx));
            let active = self.active.as_ref() == Some(&session);
            self.sessions.retain(|s| s != &session);
            self.forget_wakeups(&review.session_id, cx);
            self.forget_draft(&review.session_id);
            if active {
                self.open_board(&ticket.project_id, cx);
            }
        }
        if self.settings.active_session.as_deref() == Some(&review.session_id) {
            self.settings.active_session = None;
            self.save_settings();
        }
        if let Err(error) = store::delete_session(&review.session_id) {
            tracing::warn!("Cannot delete reviewer session: {error:#}");
        }
    }
}

/// Whether a reviewer is between turns with nothing pending.
pub(super) fn reviewer_idle(reviewer: Option<&Session>) -> bool {
    reviewer.is_none_or(|s| !s.is_busy() && s.status() != Status::NeedsInput && s.queue.is_empty())
}
