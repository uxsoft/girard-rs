use super::*;

/// Who moved a ticket: the board (or autopilot) on this computer, or a
/// paired device, which never switches what the desktop shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::workspace) enum MoveOrigin {
    Board,
    Remote,
}

/// Why a ticket didn't move. `shown` refusals are toasts on the board;
/// the rest are quiet there (the card can't be dropped there anyway), but
/// a remote device still hears why.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::workspace) struct MoveRefusal {
    pub reason: String,
    pub shown: bool,
}

impl MoveRefusal {
    fn quiet(reason: impl Into<String>) -> Self {
        Self {
            reason: reason.into(),
            shown: false,
        }
    }

    fn shown(reason: impl Into<String>) -> Self {
        Self {
            reason: reason.into(),
            shown: true,
        }
    }
}

/// What a move still has to do once it is saved: the steps that need the
/// window (watching new sessions, toasts, timers that come back to it).
pub(in crate::workspace) struct MoveFollowUp {
    id: String,
    project: String,
    origin: MoveOrigin,
    steps: Vec<MoveStep>,
    /// Told whether the move finished, for a device waiting on it.
    done: Option<futures::channel::oneshot::Sender<Result<(), String>>>,
}

enum MoveStep {
    RunOperation { merging: bool },
    Activate(Entity<Session>),
    PublishPullRequest { draft: bool, starting: bool },
    StartReview,
    DismissPendingReview,
    StartMergeChat,
    Notify(String),
}

impl Workspace {
    /// Moves a ticket as dragging it on the board would, toasting why when
    /// it can't.
    pub(in crate::workspace) fn transition_ticket(
        &mut self,
        id: &str,
        destination: Stage,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match self.apply_ticket_move(id, destination, MoveOrigin::Board, cx) {
            Ok(follow_up) => self.finish_ticket_move(follow_up, window, cx),
            Err(refusal) => {
                if refusal.shown {
                    window.push_notification(refusal.reason, cx);
                }
            }
        }
    }

    /// [`Self::transition_ticket`], returning why it can't instead of saying
    /// so.
    pub(in crate::workspace) fn try_transition(
        &mut self,
        id: &str,
        destination: Stage,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        let follow_up = self
            .apply_ticket_move(id, destination, MoveOrigin::Board, cx)
            .map_err(|refusal| refusal.reason)?;
        self.finish_ticket_move(follow_up, window, cx);
        Ok(())
    }

    /// Moves a ticket without a window, for a paired device: the ticket is
    /// checked, and moved and saved now, or the reason comes back. What needs
    /// the window runs right after, in it; the receiver hears whether that
    /// finished the move too (a move to Merge changes the stage only then).
    /// It is dropped unanswered if the window went away first.
    pub(in crate::workspace) fn move_ticket(
        &mut self,
        id: &str,
        destination: Stage,
        origin: MoveOrigin,
        cx: &mut Context<Self>,
    ) -> Result<futures::channel::oneshot::Receiver<Result<(), String>>, String> {
        let mut follow_up = self
            .apply_ticket_move(id, destination, origin, cx)
            .map_err(|refusal| refusal.reason)?;
        let (done, finished) = futures::channel::oneshot::channel();
        follow_up.done = Some(done);
        let (handle, this) = (self.window_handle, cx.entity().downgrade());
        cx.defer(move |cx| {
            let _ = handle.update(cx, |_, window, cx| {
                this.update(cx, |this, cx| {
                    this.finish_ticket_move(follow_up, window, cx)
                })
            });
        });
        Ok(finished)
    }

    /// Every check of a move, then its change to the ticket and its session.
    fn apply_ticket_move(
        &mut self,
        id: &str,
        destination: Stage,
        origin: MoveOrigin,
        cx: &mut Context<Self>,
    ) -> Result<MoveFollowUp, MoveRefusal> {
        let Some(ticket) = self.workflow.ticket(id).cloned() else {
            return Err(MoveRefusal::quiet("There's no such ticket."));
        };
        // A column it can't move to isn't offered on the board at all.
        if !ticket.stage.can_move_to(destination) {
            return Err(MoveRefusal::quiet(format!(
                "A ticket can't move from {} to {}",
                ticket.stage.label(),
                destination.label()
            )));
        }
        // Workflow errors, remote tickets, deletions and running operations
        // too: the board's own checks.
        if let Some(reason) = self.ticket_move_block(&ticket, destination, cx) {
            return Err(MoveRefusal::shown(reason));
        }
        let Some(project) = self.project(&ticket.project_id).cloned() else {
            return Err(MoveRefusal::quiet("The ticket's project is gone."));
        };
        let mut steps = Vec::new();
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
                    return Err(MoveRefusal::shown(
                        "Choose an installed harness and a connected provider/model before planning.",
                    ));
                }
                if let Err(error) = self.hub.read(cx).spawn_context(
                    ticket.setup.harness,
                    &ticket.setup.provider,
                    ticket.setup.model.as_deref(),
                    containerized,
                ) {
                    return Err(MoveRefusal::shown(error));
                }
                steps.push(MoveStep::RunOperation { merging: false });
            }
            Stage::InProgress => {
                let Some(session) = self.ticket_session(&ticket, cx) else {
                    return Err(MoveRefusal::quiet(
                        "Prepare the ticket session before implementing",
                    ));
                };
                if !session.read(cx).plan_ready() {
                    return Err(MoveRefusal::shown(
                        "Wait for a final plan and answer all questions before starting implementation.",
                    ));
                }
                let via_pr = kanban::via_pull_request(&project, &ticket);
                let ctx = self
                    .spawn_context_as(
                        &session,
                        Some(crate::session::TicketPhase::Implementing),
                        cx,
                    )
                    .map_err(MoveRefusal::shown)?;
                // GitHub opens no pull request for a branch without commits.
                if via_pr && let Err(error) = kanban::start_commit(&ticket) {
                    steps.push(MoveStep::Notify(format!(
                        "Couldn't open the pull request: {error:#}"
                    )));
                }
                let mut changed = ticket;
                changed.set_stage(Stage::InProgress);
                if let Err(error) = changed.save() {
                    return Err(MoveRefusal::shown(format!(
                        "Cannot save transition: {error:#}"
                    )));
                }
                self.replace_ticket(changed.clone());
                let prefix = kanban::implement_prefix(&project, &changed);
                session.update(cx, |s, cx| {
                    s.record.ticket = Some(changed.stage.phase());
                    s.implement_ticket(changed.setup.mode, &prefix, &ctx, cx)
                });
                steps.push(MoveStep::Activate(session));
                if via_pr {
                    steps.push(MoveStep::PublishPullRequest {
                        draft: true,
                        starting: true,
                    });
                }
            }
            Stage::CodeReview => {
                let mut changed = ticket;
                changed.set_stage(Stage::CodeReview);
                if let Err(error) = changed.save() {
                    return Err(MoveRefusal::shown(format!(
                        "Cannot save transition: {error:#}"
                    )));
                }
                self.replace_ticket(changed);
                steps.push(MoveStep::PublishPullRequest {
                    draft: true,
                    starting: false,
                });
                steps.push(MoveStep::StartReview);
            }
            Stage::Merge => {
                let Some(session) = self.ticket_session(&ticket, cx) else {
                    return Err(MoveRefusal::quiet(
                        "Prepare the ticket session before merging",
                    ));
                };
                if session.read(cx).is_busy()
                    || session.read(cx).status() == Status::NeedsInput
                    || !session.read(cx).queue.is_empty()
                {
                    return Err(MoveRefusal::shown(
                        "Finish the ticket turn and pending questions before merging.",
                    ));
                }
                if self.project_merge_busy(&project.id, Some(id), cx) {
                    return Err(MoveRefusal::shown(
                        "Wait for the Orchestrator and other merges to finish.",
                    ));
                }
                // The review it dismisses settles before the stage changes.
                steps.push(MoveStep::DismissPendingReview);
                steps.push(MoveStep::StartMergeChat);
            }
            // Queueing or unqueueing: nothing has started yet.
            Stage::Backlog | Stage::Todo => {
                let mut changed = ticket;
                changed.set_stage(destination);
                if let Err(error) = changed.save() {
                    return Err(MoveRefusal::shown(format!(
                        "Cannot save transition: {error:#}"
                    )));
                }
                self.replace_ticket(changed);
            }
            _ => return Err(MoveRefusal::quiet("This stage advances automatically")),
        }
        cx.notify();
        Ok(MoveFollowUp {
            id: id.to_string(),
            project: project.id,
            origin,
            steps,
            done: None,
        })
    }

    /// The rest of a move, in the window.
    pub(in crate::workspace) fn finish_ticket_move(
        &mut self,
        follow_up: MoveFollowUp,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let MoveFollowUp {
            id,
            project,
            origin,
            steps,
            done,
        } = follow_up;
        for step in steps {
            match step {
                MoveStep::RunOperation { merging } => {
                    self.run_ticket_operation(&id, merging, window, cx)
                }
                MoveStep::Activate(session) => {
                    if origin == MoveOrigin::Board {
                        self.activate_workflow_session(session, window, cx);
                    }
                }
                MoveStep::PublishPullRequest { draft, starting } => {
                    self.publish_pull_request(&id, draft, starting, window, cx)
                }
                MoveStep::StartReview => self.start_review(&id, window, cx),
                MoveStep::DismissPendingReview => {
                    self.dismiss_pending_review(&id, window, cx);
                    if let Err(error) = self.enter_merge(&id, window, cx) {
                        if let Some(done) = done {
                            done.send(Err(error)).ok();
                        }
                        return;
                    }
                }
                MoveStep::StartMergeChat => {
                    self.start_merge_chat_as(&id, origin == MoveOrigin::Board, false, window, cx);
                }
                MoveStep::Notify(message) => window.push_notification(message, cx),
            }
        }
        if !self.workflow.ticket_operations.contains(&id) {
            self.finish_board_move(&id, window, cx);
        }
        self.request_issue_sync(&project, cx);
        // A ticket queued, or moved by hand, may be autopilot's next step.
        self.schedule_autopilot(&project, window, cx);
        cx.notify();
        if let Some(done) = done {
            done.send(Ok(())).ok();
        }
    }

    /// Puts the ticket in Merge once its pending review is dismissed; why
    /// it couldn't, which is also shown.
    fn enter_merge(
        &mut self,
        id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        let Some(mut changed) = self.workflow.ticket(id).cloned() else {
            return Err("The ticket is gone.".into());
        };
        changed.set_stage(Stage::Merge);
        if let Err(error) = changed.save() {
            let error = format!("Cannot save transition: {error:#}");
            window.push_notification(error.clone(), cx);
            return Err(error);
        }
        let has_pr = changed.pull_request.is_some();
        self.replace_ticket(changed);
        if has_pr {
            self.publish_pull_request(id, false, false, window, cx);
        }
        Ok(())
    }

    pub(in crate::workspace) fn resume_ticket(
        &mut self,
        id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(ticket) = self.workflow.ticket(id).cloned() else {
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
                kanban::ticket_message(&ticket, ticket.agent_prompt().into())
            };
            if self
                .change_ticket(id, "save ticket", window, cx, |t| t.initial_sent = true)
                .is_none()
            {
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
        self.start_merge_chat_as(id, true, false, window, cx);
    }

    /// Starts the merge; `activate` shows its conversation, and `resolved`
    /// says the remote was already asked for its default branch.
    fn start_merge_chat_as(
        &mut self,
        id: &str,
        activate: bool,
        resolved: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.workflow.workflow_error.is_some() || self.workflow.ticket_operations.contains(id) {
            return;
        }
        let Some(mut ticket) = self.workflow.ticket(id).cloned() else {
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
        if self.workflow.remote_changes.contains(&project.id) {
            window.push_notification(REMOTE_CHANGING, cx);
            return;
        }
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
        let target = match kanban::merge_target(&project, &ticket) {
            Ok(target) => target,
            // Asking the remote takes a while.
            Err(_) if !resolved => {
                self.resolve_merge_target(id, project, activate, window, cx);
                return;
            }
            Err(error) => {
                self.merge_target_failed(id, &error, window, cx);
                return;
            }
        };
        if ticket.target.as_ref() != Some(&target) {
            // An error from looking for a target, or about another one, is
            // nothing for the agent to fix.
            if ticket.error.take().is_some()
                && self
                    .change_ticket(id, "start merge", window, cx, |t| t.error = None)
                    .is_none()
            {
                return;
            }
            ticket.target = Some(target.clone());
        }
        let prompt = match kanban::merge_prompt(&project, &ticket) {
            Ok(prompt) => prompt,
            Err(error) => {
                crate::notices::report_failure(window, "start merge", &error, cx);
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
                // The agent merges this target in: it stays, across restarts too.
                if self
                    .change_ticket(id, "start merge", window, cx, |t| t.target = Some(target))
                    .is_none()
                {
                    return;
                }
                self.workflow.merge_assisting.insert(ticket.id);
                session.update(cx, |s, cx| s.send_merge_instructions(prompt, &ctx, cx));
                if activate {
                    self.activate_workflow_session(session, window, cx);
                }
            }
            Err(error) => window.push_notification(error, cx),
        }
    }

    /// Asks `project`'s remote for its default branch in the background, then
    /// starts ticket `id`'s merge.
    fn resolve_merge_target(
        &mut self,
        id: &str,
        project: ProjectRecord,
        activate: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.workflow.ticket_operations.insert(id.to_owned());
        let (id, project_id) = (id.to_owned(), project.id.clone());
        let task = cx
            .background_executor()
            .spawn(async move { kanban::resolve_target(&project) });
        cx.spawn_in(window, async move |this, cx| {
            let found = task.await;
            this.update_in(cx, |this, window, cx| {
                this.workflow.ticket_operations.remove(&id);
                match found {
                    Ok(_) => {
                        this.refresh_repository(&project_id, cx);
                        this.refresh_git_status(&project_id, cx);
                        this.start_merge_chat_as(&id, activate, true, window, cx);
                    }
                    Err(error) => this.merge_target_failed(&id, &error, window, cx),
                }
                if !this.workflow.ticket_operations.contains(&id) {
                    this.finish_board_move(&id, window, cx);
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    /// Tells why ticket `id`'s merge found no target, and keeps it on its
    /// card.
    fn merge_target_failed(
        &mut self,
        id: &str,
        error: &anyhow::Error,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        crate::notices::report_failure(window, "start merge", error, cx);
        let error = format!("{error:#}");
        self.change_ticket(id, "save ticket", window, cx, |t| t.error = Some(error));
        cx.notify();
    }

    /// Whether `project`'s merges wait: for its Orchestrator, a ticket other
    /// than `own`, or its remote being pointed elsewhere.
    pub(in crate::workspace) fn project_merge_busy(
        &self,
        project: &str,
        own: Option<&str>,
        cx: &App,
    ) -> bool {
        self.project_orchestrator_busy(project, cx)
            || self.other_merge_running(project, own)
            || self.workflow.remote_changes.contains(project)
    }

    /// Whether the project's Orchestrator is working, waiting for input or has queued messages.
    pub(in crate::workspace) fn project_orchestrator_busy(&self, project: &str, cx: &App) -> bool {
        self.sessions.iter().any(|s| {
            let s = s.read(cx);
            s.record.is_orchestrator()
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
            .ticket_of_session(session.read(cx).id())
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
                    .ticket(&id)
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
