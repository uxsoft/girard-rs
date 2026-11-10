use super::*;

impl Workspace {
    pub(in crate::workspace) fn transition_ticket(
        &mut self,
        id: &str,
        destination: Stage,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(error) = &self.workflow.workflow_error {
            window.push_notification(error.clone(), cx);
            return;
        }
        let Some(ticket) = self.workflow.tickets.iter().find(|t| t.id == id).cloned() else {
            return;
        };
        if ticket.deletion_pending || ticket.remote || self.deletion_running(&ticket.project_id) {
            return;
        }
        if self.workflow.ticket_operations.contains(id) || !ticket.stage.can_move_to(destination) {
            return;
        }
        if let Some(reason) = self.ticket_move_block(&ticket, destination, cx) {
            window.push_notification(reason, cx);
            return;
        }
        let Some(project) = self.project(&ticket.project_id).cloned() else {
            return;
        };
        match destination {
            Stage::Planning => {
                // An agent's sandbox has its own CLI.
                let containerized = ticket
                    .setup
                    .agent
                    .as_deref()
                    .and_then(|id| {
                        crate::agents::try_hub(cx)?
                            .read(cx)
                            .config(id)
                            .map(|c| c.sandbox.is_some())
                    })
                    .unwrap_or(false);
                if !self.hub.read(cx).harness_usable(ticket.setup.harness)
                    || ticket.setup.model.is_none()
                    || (!containerized && harnesses::binary(ticket.setup.harness).is_none())
                {
                    window.push_notification("Choose an installed harness and a connected provider/model before planning.",cx);
                    return;
                }
                if let Err(error) = self.hub.read(cx).spawn_context(
                    ticket.setup.harness,
                    &ticket.setup.provider,
                    ticket.setup.model.as_deref(),
                    containerized,
                ) {
                    window.push_notification(error, cx);
                    return;
                }
                self.run_ticket_operation(id, false, window, cx);
            }
            Stage::InProgress => {
                let Some(session) = self.ticket_session(&ticket, cx) else {
                    return;
                };
                if !session.read(cx).plan_ready() {
                    window.push_notification("Wait for a final plan and answer all questions before starting implementation.",cx);
                    return;
                }
                let via_pr = kanban::via_pull_request(&project, &ticket);
                let ctx = match self.spawn_context_as(
                    &session,
                    Some(crate::session::TicketPhase::Implementing),
                    cx,
                ) {
                    Ok(ctx) => ctx,
                    Err(error) => {
                        window.push_notification(error, cx);
                        return;
                    }
                };
                // GitHub opens no pull request for a branch without commits.
                if via_pr && let Err(error) = kanban::start_commit(&ticket) {
                    window.push_notification(
                        format!("Couldn't open the pull request: {error:#}"),
                        cx,
                    );
                }
                let mut changed = ticket;
                changed.set_stage(Stage::InProgress);
                if let Err(error) = changed.save() {
                    window.push_notification(format!("Cannot save transition: {error:#}"), cx);
                    return;
                }
                self.replace_ticket(changed.clone());
                let prefix = kanban::implement_prefix(&project, &changed);
                session.update(cx, |s, cx| {
                    s.record.ticket = Some(changed.stage.phase());
                    s.implement_ticket(changed.setup.mode, &prefix, &ctx, cx)
                });
                self.activate_workflow_session(session, window, cx);
                if via_pr {
                    self.publish_pull_request(id, true, true, window, cx);
                }
            }
            Stage::CodeReview => {
                let mut changed = ticket;
                changed.set_stage(Stage::CodeReview);
                if let Err(error) = changed.save() {
                    window.push_notification(format!("Cannot save transition: {error:#}"), cx);
                    return;
                }
                self.replace_ticket(changed);
                self.publish_pull_request(id, true, false, window, cx);
                self.start_review(id, window, cx);
            }
            Stage::Merge => {
                let Some(session) = self.ticket_session(&ticket, cx) else {
                    return;
                };
                if session.read(cx).is_busy()
                    || session.read(cx).status() == Status::NeedsInput
                    || !session.read(cx).queue.is_empty()
                {
                    window.push_notification(
                        "Finish the ticket turn and pending questions before merging.",
                        cx,
                    );
                    return;
                }
                if self.project_merge_busy(&project.id, Some(id), cx) {
                    window.push_notification(
                        "Wait for the Orchestrator and other merges to finish.",
                        cx,
                    );
                    return;
                }
                self.dismiss_pending_review(id, window, cx);
                let Some(mut changed) = self.workflow.tickets.iter().find(|t| t.id == id).cloned()
                else {
                    return;
                };
                changed.set_stage(Stage::Merge);
                if let Err(error) = changed.save() {
                    window.push_notification(format!("Cannot save transition: {error:#}"), cx);
                    return;
                }
                let has_pr = changed.pull_request.is_some();
                self.replace_ticket(changed);
                if has_pr {
                    self.publish_pull_request(id, false, false, window, cx);
                }
                self.start_merge_chat(id, window, cx);
            }
            // Queueing or unqueueing: nothing has started yet.
            Stage::Backlog | Stage::Todo => {
                let mut changed = ticket;
                changed.set_stage(destination);
                if let Err(error) = changed.save() {
                    window.push_notification(format!("Cannot save transition: {error:#}"), cx);
                    return;
                }
                self.replace_ticket(changed);
            }
            _ => {}
        }
        if !self.workflow.ticket_operations.contains(id) {
            self.finish_board_move(id, window, cx);
        }
        self.request_issue_sync(&project.id, cx);
        // A ticket queued, or moved by hand, may be autopilot's next step.
        self.schedule_autopilot(&project.id, window, cx);
        cx.notify();
    }
    pub(in crate::workspace) fn resume_ticket(
        &mut self,
        id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(ticket) = self.workflow.tickets.iter().find(|t| t.id == id).cloned() else {
            return;
        };
        if ticket.deletion_pending || self.deletion_running(&ticket.project_id) {
            return;
        }
        let Some(session) = self.ticket_session(&ticket, cx) else {
            return;
        };
        if session.read(cx).is_busy() || session.read(cx).read_only() {
            return;
        }
        let ctx = match self.spawn_context_as(&session, Some(ticket.stage.phase()), cx) {
            Ok(ctx) => ctx,
            Err(error) => {
                window.push_notification(error, cx);
                return;
            }
        };
        if ticket.stage == Stage::Planning {
            // The ticket's files go with its first message.
            let text = if session.read(cx).record.items.flags().has_user {
                "Continue planning. Resolve remaining questions and produce the complete final plan.".into()
            } else {
                kanban::ticket_message(&ticket, ticket.prompt.clone())
            };
            let Some(t) = self.ticket_mut(id) else {
                return;
            };
            t.initial_sent = true;
            if let Err(error) = t.save() {
                window.push_notification(format!("Cannot save ticket: {error:#}"), cx);
                return;
            }
            session.update(cx, |s, cx| s.send(text, &ctx, cx));
        } else if ticket.stage == Stage::InProgress
            && session.read(cx).record.final_plan.is_some()
            && let Some(project) = self.project(&ticket.project_id)
        {
            let prefix = kanban::implement_prefix(project, &ticket);
            session.update(cx, |s, cx| {
                s.record.ticket = Some(ticket.stage.phase());
                s.implement_ticket(ticket.setup.mode, &prefix, &ctx, cx)
            });
        }
        self.activate(session, window, cx);
    }
    pub(in crate::workspace) fn start_merge_chat(
        &mut self,
        id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.workflow.workflow_error.is_some() || self.workflow.ticket_operations.contains(id) {
            return;
        }
        let Some(ticket) = self.workflow.tickets.iter().find(|t| t.id == id).cloned() else {
            return;
        };
        if ticket.deletion_pending || self.deletion_running(&ticket.project_id) {
            return;
        }
        let Some(project) = self.project(&ticket.project_id).cloned() else {
            return;
        };
        let Some(session) = self.ticket_session(&ticket, cx) else {
            return;
        };
        if session.read(cx).is_busy()
            || session.read(cx).status() == Status::NeedsInput
            || !session.read(cx).queue.is_empty()
            || self.project_merge_busy(&project.id, Some(id), cx)
        {
            window.push_notification(
                "Finish the active turns and pending questions before merging.",
                cx,
            );
            return;
        }
        // Once integration has been pushed, retry only the remaining app-owned
        // synchronization/cleanup steps, without asking the agent to edit it.
        if !matches!(ticket.step, MergeStep::Commit | MergeStep::Integrate) {
            self.run_ticket_operation(id, true, window, cx);
            return;
        }
        let prompt = match kanban::merge_prompt(&project, &ticket) {
            Ok(prompt) => prompt,
            Err(error) => {
                window.push_notification(format!("Cannot start merge: {error:#}"), cx);
                return;
            }
        };
        session.update(cx, |s, cx| {
            s.record.ticket = Some(crate::session::TicketPhase::Merging);
            s.record.workflow_blocked = false;
            s.save();
            cx.notify();
        });
        match self.spawn_context(&session, cx) {
            Ok(ctx) => {
                self.workflow.merge_assisting.insert(ticket.id);
                session.update(cx, |s, cx| s.send_merge_instructions(prompt, &ctx, cx));
                self.activate_workflow_session(session, window, cx);
            }
            Err(error) => window.push_notification(error, cx),
        }
    }

    pub(in crate::workspace) fn project_merge_busy(
        &self,
        project: &str,
        own: Option<&str>,
        cx: &App,
    ) -> bool {
        self.project_orchestrator_busy(project, cx) || self.other_merge_running(project, own)
    }

    /// Whether the project's Orchestrator is working, waiting for input or has queued messages.
    pub(in crate::workspace) fn project_orchestrator_busy(&self, project: &str, cx: &App) -> bool {
        self.sessions.iter().any(|s| {
            let s = s.read(cx);
            s.record.project_orchestrator
                && s.record.project_id.as_deref() == Some(project)
                && (s.is_busy() || s.status() == Status::NeedsInput || !s.queue.is_empty())
        })
    }

    /// Whether a ticket of the project other than `own` is in Merge.
    pub(in crate::workspace) fn other_merge_running(
        &self,
        project: &str,
        own: Option<&str>,
    ) -> bool {
        self.workflow.tickets.iter().any(|t| {
            t.project_id == project
                && Some(t.id.as_str()) != own
                && t.stage == Stage::Merge
                && !t.remote
        })
    }
    pub(in crate::workspace) fn ticket_turn_finished(
        &mut self,
        session: &Entity<Session>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(ticket) = self
            .workflow
            .tickets
            .iter()
            .find(|t| t.session_id == session.read(cx).id())
            .cloned()
        else {
            // An Orchestrator that went idle may let a ticket merge.
            if let Some(project) = session.read(cx).record.project_id.clone() {
                self.schedule_autopilot(&project, window, cx);
            }
            return;
        };
        if ticket.deletion_pending {
            return;
        }
        self.note_ticket_turn(&ticket);
        // The agent's turn may have committed or changed files.
        self.refresh_git_status(&ticket.project_id, cx);
        if ticket.stage == Stage::CodeReview {
            // Findings that arrived mid-turn join the chat once it ends.
            let (id, project) = (ticket.id, ticket.project_id);
            cx.spawn_in(window, async move |this, cx| {
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(50))
                    .await;
                this.update_in(cx, |this, window, cx| {
                    this.deliver_review(&id, cx);
                    this.run_autopilot(&project, window, cx);
                })
                .ok();
            })
            .detach();
            return;
        }
        if ticket.stage != Stage::Merge {
            self.schedule_autopilot(&ticket.project_id, window, cx);
            return;
        }
        // TurnFinished is emitted before Session clears busy; defer to the next UI update.
        let id = ticket.id;
        cx.spawn_in(window, async move |this, cx| {
            cx.background_executor()
                .timer(std::time::Duration::from_millis(50))
                .await;
            this.update_in(cx, |this, window, cx| {
                let session = this
                    .workflow
                    .tickets
                    .iter()
                    .find(|t| t.id == id)
                    .and_then(|t| this.ticket_session(t, cx));
                if session.is_some_and(|s| s.read(cx).merge_ready()) {
                    this.workflow.merge_assisting.remove(&id);
                    this.run_ticket_operation(&id, true, window, cx);
                }
            })
            .ok();
        })
        .detach();
    }
    /// Why `ticket` can't move to `destination` now, if anything, looking up
    /// its session and what else runs in its project.
    pub(in crate::workspace) fn ticket_move_block(
        &self,
        ticket: &Ticket,
        destination: Stage,
        cx: &App,
    ) -> Option<String> {
        let session = self.ticket_session(ticket, cx);
        self.move_block_reason(
            ticket,
            destination,
            session.as_ref().map(|s| s.read(cx)),
            self.project_merge_busy(&ticket.project_id, Some(&ticket.id), cx),
            self.deletion_running(&ticket.project_id),
            cx,
        )
    }

    /// Why `ticket` can't move to `destination` now, if anything.
    pub(in crate::workspace) fn move_block_reason(
        &self,
        ticket: &Ticket,
        destination: Stage,
        session: Option<&Session>,
        merge_busy: bool,
        deleting: bool,
        cx: &App,
    ) -> Option<String> {
        let busy = session.is_some_and(|s| {
            s.is_busy() || s.status() == Status::NeedsInput || !s.queue.is_empty()
        });
        let review_running = ticket
            .review
            .as_ref()
            .is_some_and(|r| r.status == kanban::ReviewStatus::Running)
            && !self.review_stalled(ticket, cx);
        let reason = if self.workflow.workflow_error.is_some() {
            "Repair the workflow metadata before moving tickets"
        } else if ticket.remote {
            REMOTE_TICKET
        } else if ticket.deletion_pending || deleting {
            "Finish ticket deletion before moving tickets"
        } else if self.workflow.ticket_operations.contains(&ticket.id) {
            "Wait for the ticket operation to finish"
        } else {
            match (ticket.stage, destination) {
                (stage, Stage::Planning)
                    if stage.is_unstarted()
                        && (ticket.setup.model.is_none()
                            || !self.hub.read(cx).harness_usable(ticket.setup.harness)) =>
                {
                    "Choose an installed harness and a connected provider/model before planning"
                }
                // Queued tickets are autopilot's to start: they must be able to.
                (Stage::Backlog, Stage::Todo)
                    if ticket.setup.model.is_none()
                        || !self.hub.read(cx).harness_usable(ticket.setup.harness) =>
                {
                    "Choose an installed harness and a connected provider/model before queueing"
                }
                (Stage::Planning, _) if !session.is_some_and(|s| s.plan_ready()) => {
                    "A final plan and answers to all questions are required"
                }
                (Stage::InProgress, Stage::CodeReview) if session.is_none() => {
                    "Prepare the ticket session before code review"
                }
                (Stage::InProgress, Stage::CodeReview) if busy => {
                    "Finish the ticket turn and pending questions before code review"
                }
                (Stage::InProgress, Stage::CodeReview) if ticket.review.is_some() => {
                    "This ticket has already been reviewed"
                }
                (Stage::InProgress, Stage::CodeReview) => {
                    return self.review_block_reason(cx).map(Into::into);
                }
                (Stage::InProgress | Stage::CodeReview, _) if session.is_none() => {
                    "Prepare the ticket session before merging"
                }
                (Stage::CodeReview, _) if review_running => "Wait for the code review to finish",
                (Stage::InProgress | Stage::CodeReview, _) if busy => {
                    "Finish the ticket turn and pending questions before merging"
                }
                (Stage::InProgress | Stage::CodeReview, _) if merge_busy => {
                    "Wait for the Orchestrator and other merges to finish"
                }
                (Stage::Merge | Stage::Done, _) => "This stage advances automatically",
                _ => return None,
            }
        };
        Some(reason.into())
    }
}
