use super::*;

impl Workspace {
    pub(in crate::workspace) fn run_ticket_operation(
        &mut self,
        id: &str,
        merging: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(error) = &self.workflow.workflow_error {
            window.push_notification(error.clone(), cx);
            return;
        }
        let Some(mut ticket) = self.workflow.tickets.iter().find(|t| t.id == id).cloned() else {
            return;
        };
        if ticket.deletion_pending
            || ticket.remote
            || self.deletion_running(&ticket.project_id)
            || self.workflow.ticket_operations.contains(id)
        {
            return;
        }
        let Some(project) = self.project(&ticket.project_id).cloned() else {
            return;
        };
        if merging && self.project_merge_busy(&project.id, Some(id), cx) {
            window.push_notification("Wait for the Orchestrator and other merges to finish.", cx);
            return;
        }
        let session = self.ticket_session(&ticket, cx);
        let busy = session.as_ref().is_some_and(|s| {
            let s = s.read(cx);
            s.is_busy() || s.status() == Status::NeedsInput || !s.queue.is_empty()
        });
        if let Err(error) = begin_operation(&mut ticket, busy) {
            window.push_notification(error, cx);
            return;
        }
        if let Some(s) = session {
            s.update(cx, |s, cx| {
                s.stop(cx);
                s.record.workflow_blocked = !merging;
                s.workflow_running = merging;
                s.save();
                cx.notify();
            });
        }
        if merging {
            for orchestrator in self
                .project_sessions(&project.id, cx)
                .into_iter()
                .filter(|s| s.read(cx).record.project_orchestrator)
                .collect::<Vec<_>>()
            {
                orchestrator.update(cx, |s, cx| {
                    s.stop(cx);
                    s.record.workflow_blocked = true;
                    cx.notify();
                });
            }
        }
        self.workflow.ticket_operations.insert(id.to_string());
        self.replace_ticket(ticket.clone());
        let claim = !merging && issue_sync::claims_issue(&project, &ticket);
        // Works on a copy; only what it may change goes back to the board's
        // ticket, saved there once.
        let task = cx.background_executor().spawn(async move {
            if claim && claim_issue(&project, &mut ticket) {
                return (WorkflowFields::of(&ticket), false);
            }
            let result = if merging {
                kanban::merge(&project, &mut ticket)
            } else {
                kanban::prepare(&project, &mut ticket)
            };
            let needs_agent = result.is_err()
                && merging
                && ticket.step == MergeStep::Integrate
                && crate::git::git(&ticket.worktree, &["rev-parse", "--verify", "MERGE_HEAD"])
                    .is_ok();
            if let Err(error) = result {
                ticket.error = Some(format!("{error:#}"));
            }
            if !merging && ticket.error.is_none() && ticket.stage.is_unstarted() {
                ticket.set_stage(Stage::Planning);
            }
            (WorkflowFields::of(&ticket), needs_agent)
        });
        let id = id.to_string();
        cx.spawn_in(window, async move |this, cx| {
            let (fields, needs_agent) = task.await;
            this.update_in(cx, |this, window, cx| {
                this.ticket_operation_finished(&id, fields, merging, needs_agent, window, cx);
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    pub(in crate::workspace) fn ticket_operation_finished(
        &mut self,
        id: &str,
        fields: WorkflowFields,
        merging: bool,
        needs_agent: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.workflow.ticket_operations.remove(id);
        let session = self
            .workflow
            .tickets
            .iter()
            .find(|t| t.id == id)
            .and_then(|t| self.ticket_session(t, cx));
        let effort = session.map(|s| s.read(cx).record.setup.effort.clone());
        let Some(live) = self.ticket_mut(id) else {
            return;
        };
        fields.apply(live);
        if let Some(effort) = effort {
            live.setup.effort = effort;
        }
        if let Err(error) = live.save() {
            window.push_notification(format!("Could not save ticket: {error:#}"), cx);
        }
        let ticket = live.clone();
        self.request_issue_sync(&ticket.project_id, cx);
        self.schedule_autopilot(&ticket.project_id, window, cx);
        // A merge moves the target the project's other tickets compare with.
        self.refresh_git_status(&ticket.project_id, cx);
        self.finish_board_move(&ticket.id, window, cx);
        if merging {
            self.wait_for_checks(&ticket, window, cx);
        }
        if ticket.remote {
            window.push_notification(
                format!("“{}” was started on another computer.", ticket.title),
                cx,
            );
            cx.notify();
            return;
        }
        if merging {
            let orchestrators = self
                .project_sessions(&ticket.project_id, cx)
                .into_iter()
                .filter(|s| s.read(cx).record.project_orchestrator)
                .collect::<Vec<_>>();
            for orchestrator in orchestrators {
                orchestrator.update(cx, |s, cx| {
                    s.record.workflow_blocked = false;
                    cx.notify();
                });
            }
        }
        if ticket.stage == Stage::Done {
            self.finish_done_session(&ticket, window, cx);
            cx.notify();
            return;
        }
        let session = if let Some(session) = self.ticket_session(&ticket, cx) {
            Some(session)
        } else if (ticket.prepared || kanban::setup_due(&ticket)) && !ticket.stage.is_unstarted() {
            let Some(project) = self.project(&ticket.project_id) else {
                return;
            };
            let mut setup = ticket.setup.clone();
            // The agent's latest harness, model and effort.
            if let Some(id) = setup.agent.clone()
                && let Some(hub) = crate::agents::try_hub(cx)
                && let Some(config) = hub.read(cx).config(&id)
            {
                crate::agents::apply(&id, config, &mut setup);
            }
            let mut record = SessionRecord::new(project, setup);
            record.id = ticket.session_id.clone();
            record.title = ticket.title.clone();
            record.cwd = ticket.worktree.clone();
            record.ticket = Some(ticket.stage.phase());
            if ticket.stage == Stage::Planning {
                record.setup.mode = harnesses::get(record.setup.harness)
                    .plan_mode()
                    .unwrap_or_else(|| "plan".into());
            }
            if let Err(error) = store::save_session(&record) {
                window.push_notification(format!("Cannot create ticket session: {error:#}"), cx);
                return;
            }
            let session = cx.new(|cx| Session::new(record, cx));
            self._subscriptions
                .extend(Self::watch_session(&session, window, cx));
            self.sessions.push(session.clone());
            Some(session)
        } else {
            None
        };
        if let Some(session) = &session {
            session.update(cx, |s, cx| {
                s.workflow_running = false;
                s.record.ticket = Some(ticket.stage.phase());
                s.record.workflow_blocked = !ticket.prepared || ticket.stage == Stage::Done;
                s.save();
                cx.notify();
            });
        }
        if let Some(error) = &ticket.error {
            self.notify_ticket_error(&ticket, error.clone(), window, cx);
            if needs_agent
                && !ticket.conflict_prompt_sent
                && let Some(session) = session
            {
                match self.spawn_context(&session, cx) {
                    Ok(ctx) => {
                        let Some(t) = self.ticket_mut(&ticket.id) else {
                            return;
                        };
                        // At most one automatic resolution request. Further failures need user feedback.
                        t.conflict_prompt_sent = true;
                        if let Err(error) = t.save() {
                            window.push_notification(
                                format!("Cannot save conflict prompt: {error:#}"),
                                cx,
                            );
                            return;
                        }
                        self.workflow.merge_assisting.insert(ticket.id.clone());
                        let instructions = self
                            .project(&ticket.project_id)
                            .map_or(kanban::MERGE_INSTRUCTIONS, |p| {
                                kanban::merge_instructions(p, &ticket)
                            });
                        session.update(cx, |s, cx| {
                            s.send_merge_instructions(
                                format!("Resolve this pending merge in this chat. {instructions}"),
                                &ctx,
                                cx,
                            )
                        });
                        self.activate_workflow_session(session, window, cx);
                    }
                    Err(error) => window.push_notification(error, cx),
                }
            }
        } else if kanban::setup_due(&ticket) {
            if session.is_some() {
                self.start_worktree_setup(&ticket.id, window, cx);
            }
        } else if ticket.stage == Stage::Planning
            && !ticket.initial_sent
            && let Some(session) = session
        {
            let prompt = ticket.agent_prompt().to_owned();
            self.send_initial_prompt(&ticket.id, prompt, session, window, cx);
        }
        cx.notify();
    }

    /// Closes a finished ticket's conversation, keeping it read-only so what
    /// the ticket cost and how long it took stay in view; its reviewer's is
    /// deleted, its turns kept on the ticket.
    pub(in crate::workspace) fn finish_done_session(
        &mut self,
        ticket: &Ticket,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.final_ticket_usage(&ticket.session_id, cx);
        self.archive_done_ticket(&ticket.id, cx);
        if let Some(session) = self.ticket_session(ticket, cx) {
            let usage = self
                .workflow
                .tickets
                .iter()
                .find(|t| t.id == ticket.id)
                .map_or_else(|| ticket.usage.clone(), |t| t.usage.clone());
            session.update(cx, |s, cx| s.finish_ticket(usage, cx));
            self.forget_wakeups(&ticket.session_id, cx);
            self.forget_draft(&ticket.session_id);
        }
        self.retire_reviewer(&ticket.id, window, cx);
        self.workflow.merge_assisting.remove(&ticket.id);
        self.workflow.background_tickets.remove(&ticket.id);
    }
}

/// Clears `ticket`'s error for a retry and saves it, unless its session is
/// `busy`: a refused retry keeps the error, on disk too.
pub(super) fn begin_operation(ticket: &mut Ticket, busy: bool) -> Result<(), String> {
    if busy {
        return Err("Wait for the session to finish before retrying.".into());
    }
    ticket.error = None;
    ticket
        .save()
        .map_err(|error| format!("Cannot start operation: {error:#}"))
}

/// Claims a To Do ticket's issue before planning starts here. True when
/// another computer got there first: `ticket` then follows the issue
/// instead, or carries the error when the issue was closed.
fn claim_issue(project: &ProjectRecord, ticket: &mut Ticket) -> bool {
    let Some(number) = ticket.issue.as_ref().map(|link| link.number) else {
        return false;
    };
    match kanban::issues::claim(project, number) {
        kanban::issues::Claim::Claimed(issue) => {
            ticket.issue = Some(issue.link());
            false
        }
        kanban::issues::Claim::Taken(issue) => {
            // A closed issue takes its To Do ticket with it at the next sync.
            if issue.closed || !issue.labelled() {
                ticket.error = Some(format!("Issue #{number} was closed on GitHub"));
            } else {
                ticket.remote = true;
                ticket.set_stage(issue.stage());
                ticket.title = issue.title.clone();
                ticket.prompt = issue.body.clone();
                ticket.issue = Some(issue.link());
            }
            true
        }
        kanban::issues::Claim::Unavailable(error) => {
            tracing::warn!("Planning without claiming issue #{number}: {error:#}");
            false
        }
    }
}
