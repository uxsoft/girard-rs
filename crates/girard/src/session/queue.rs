use super::*;

impl Session {
    pub fn send(
        &mut self,
        message: impl Into<QueuedMessage>,
        spawn: &SpawnContext,
        cx: &mut Context<Self>,
    ) {
        self.ensure_transcript(cx);
        self.send_message(message.into(), spawn, cx);
    }

    pub fn send_merge_instructions(
        &mut self,
        text: String,
        spawn: &SpawnContext,
        cx: &mut Context<Self>,
    ) {
        self.ensure_transcript(cx);
        self.send_message(
            QueuedMessage {
                text,
                presentation: Some(ChatPresentation::MergeInstructions),
                attachments: Vec::new(),
            },
            spawn,
            cx,
        );
    }

    pub(super) fn send_message(
        &mut self,
        text: QueuedMessage,
        spawn: &SpawnContext,
        cx: &mut Context<Self>,
    ) {
        self.ensure_transcript(cx);
        if self.read_only() {
            return;
        }
        if self.busy || self.workflow_running || self.preparing_container() {
            if self.record.ticket == Some(TicketPhase::Planning) {
                self.record.final_plan = None;
                if let Some(ix) = self.pending_plan() {
                    self.steering = true;
                    self.respond_plan(ix, None, cx);
                }
            }
            self.queue.push(text);
            self.changed(cx);
            return;
        }
        self.dispatch(text, spawn, cx);
    }

    #[cfg(test)]
    pub fn can_continue_queue(&self) -> bool {
        self.queue_ready && self.can_send_queued()
    }

    /// A queued message can go out: nothing is running and the queue isn't
    /// empty.
    fn can_send_queued(&self) -> bool {
        !self.busy
            && !self.workflow_running
            && !self.preparing_container()
            && (self.resend.is_some() || !self.queue.is_empty())
    }

    /// Sends the next queued message: first a message whose turn never
    /// reached the harness.
    pub fn send_queued(&mut self, spawn: &SpawnContext, cx: &mut Context<Self>) {
        self.ensure_transcript(cx);
        if !self.can_send_queued() {
            return;
        }
        if let Some(turn) = self.resend.take() {
            return self.dispatch_message(turn.message, turn.implementation, spawn, cx);
        }
        let text = self.queue.remove(0);
        self.dispatch(text, spawn, cx);
    }

    /// Sends queued message `ix` now: into the running turn when the harness
    /// can take it, otherwise by interrupting the turn and sending it next.
    pub fn steer(&mut self, ix: usize, spawn: &SpawnContext, cx: &mut Context<Self>) {
        self.ensure_transcript(cx);
        if self.read_only() {
            return;
        }
        if self.workflow_running || ix >= self.queue.len() {
            return;
        }
        if self.record.ticket == Some(TicketPhase::Planning) {
            self.record.final_plan = None;
        }
        if !self.busy {
            let text = self.queue.remove(ix);
            return self.dispatch(text, spawn, cx);
        }
        self.steer_running(ix, cx);
    }

    /// Delivers a message from another session (or Girard) right away: steered
    /// into the running turn, or starting a turn when idle. `spawn` is only
    /// needed to start a turn.
    pub fn deliver(
        &mut self,
        message: QueuedMessage,
        spawn: Option<&SpawnContext>,
        cx: &mut Context<Self>,
    ) -> Result<Delivery, String> {
        self.ensure_transcript(cx);
        if self.read_only() {
            return Err("The session is locked.".into());
        }
        if self.workflow_running || self.preparing_container() {
            self.queue.push(message);
            self.changed(cx);
            return Ok(Delivery::Queued);
        }
        if !self.busy {
            let spawn = spawn.ok_or("The session cannot start a turn.")?;
            self.dispatch(message, spawn, cx);
            return if self.busy {
                Ok(Delivery::StartedTurn)
            } else {
                Err(self
                    .last_notice_error()
                    .unwrap_or("The session could not start.".into()))
            };
        }
        if self.record.ticket == Some(TicketPhase::Planning) {
            self.record.final_plan = None;
            // A proposal awaiting approval blocks the turn: decline it, like
            // a user message would, and send this next.
            if let Some(ix) = self.pending_plan() {
                self.queue.insert(0, message);
                self.steering = true;
                self.respond_plan(ix, None, cx);
                self.changed(cx);
                return Ok(Delivery::Queued);
            }
        }
        let items = self.record.items.len();
        self.queue.push(message);
        self.steer_running(self.queue.len() - 1, cx);
        Ok(if self.record.items.len() > items {
            Delivery::DeliveredNow
        } else {
            Delivery::Queued
        })
    }

    pub(super) fn steer_running(&mut self, ix: usize, cx: &mut Context<Self>) {
        let text = self.queue.remove(ix);
        let attachments: Vec<_> = text.attachments.iter().map(|a| a.to_agent()).collect();
        match &self.process {
            Some(p) if p.steer(&text.text, &attachments) => {
                self.push(ChatItem::User {
                    text: text.text,
                    presentation: text.presentation,
                    attachments: text.attachments,
                    at: Some(Utc::now()),
                });
                self.changed(cx);
                self.save();
            }
            _ => {
                self.queue.insert(0, text);
                self.steering = true;
                self.interrupt();
                cx.notify();
            }
        }
    }

    fn last_notice_error(&self) -> Option<String> {
        match self.record.items.last() {
            Some(ChatItem::Notice {
                kind: NoticeKind::Error,
                text,
                ..
            }) => Some(text.clone()),
            _ => None,
        }
    }

    /// Takes queued message `ix` out of the queue.
    pub fn unqueue(&mut self, ix: usize, cx: &mut Context<Self>) -> Option<QueuedMessage> {
        let message = (ix < self.queue.len()).then(|| self.queue.remove(ix));
        self.changed(cx);
        message
    }

    pub(super) fn dispatch(
        &mut self,
        text: QueuedMessage,
        spawn: &SpawnContext,
        cx: &mut Context<Self>,
    ) {
        self.ensure_transcript(cx);
        self.dispatch_message(text, false, spawn, cx);
    }

    pub(super) fn dispatch_message(
        &mut self,
        message: QueuedMessage,
        implementation: bool,
        spawn: &SpawnContext,
        cx: &mut Context<Self>,
    ) {
        let QueuedMessage {
            text,
            presentation,
            attachments,
        } = message;
        if self.read_only() {
            return;
        }
        if self.record.ticket == Some(TicketPhase::Planning) {
            self.record.final_plan = None;
            let pending: Vec<_> = self
                .record
                .items
                .iter()
                .enumerate()
                .filter_map(|(i, item)| {
                    (matches!(item, ChatItem::Plan { .. }) && item.is_pending()).then_some(i)
                })
                .collect();
            for i in pending {
                self.respond_plan(i, None, cx);
            }
        } else {
            // Writing back instead of approving keeps planning.
            let pending: Vec<_> = self
                .record
                .items
                .iter()
                .enumerate()
                .filter_map(|(i, item)| match item {
                    ChatItem::Plan {
                        request_id,
                        decision: Decision::Pending,
                        ..
                    } if crate::plan_text::is_text_plan(request_id) => Some(i),
                    _ => None,
                })
                .collect();
            for i in pending {
                self.respond_plan(i, None, cx);
            }
        }
        self.restart_if_reviewer_changed(spawn);
        if self.process.is_none()
            && let Some(spec) = &spawn.container
            && Self::running_container(spec, cx).is_none()
        {
            let message = QueuedMessage {
                text,
                presentation,
                attachments,
            };
            return self.wait_for_container(message, implementation, spec, None, cx);
        }
        if self.process.is_none() && self.previous_ending() {
            let message = QueuedMessage {
                text,
                presentation,
                attachments,
            };
            return self.hold_until_ended(message, implementation, cx);
        }
        if let Err(err) = self.ensure_started(spawn, cx) {
            self.notice(
                NoticeKind::Error,
                format!("Failed to start {}: {err:#}", self.harness_label()),
            );
            self.changed(cx);
            return;
        }
        if !self.record.is_orchestrator()
            && self.record.ticket.is_none()
            && self
                .record
                .items
                .iter()
                .all(|i| !matches!(i, ChatItem::User { .. }))
        {
            let first_attachment = attachments.first().map(|a| a.name()).unwrap_or_default();
            let first_line = text
                .lines()
                .find(|l| !l.trim().is_empty())
                .unwrap_or(&first_attachment);
            let title = crate::text::excerpt(first_line, 60);
            if !title.is_empty() {
                self.record.title = title;
            }
        }
        if let Some(p) = &self.process {
            let propose = self
                .text_plans()
                .then_some(crate::plan_text::PROPOSE_INSTRUCTIONS);
            let context = match (&spawn.agent_context, propose) {
                (Some(context), Some(propose)) => Some(format!("{context}\n{propose}")),
                (context, propose) => context.clone().or(propose.map(str::to_string)),
            };
            let message = match context {
                Some(context) if !text.starts_with('/') => {
                    format!("{context}\nUser request:\n{text}")
                }
                _ => text.clone(),
            };
            let attachments: Vec<_> = attachments.iter().map(|a| a.to_agent()).collect();
            p.send_user_message(&message, &attachments);
        }
        let start = self.record.items.len();
        self.push(if implementation {
            ChatItem::ImplementationRequest { text }
        } else {
            ChatItem::User {
                text,
                presentation,
                attachments,
                at: Some(Utc::now()),
            }
        });
        self.begin_turn(start, cx);
        self.changed(cx);
        self.save();
    }

    /// A turn begins, its items from `start`: for a dispatched message, or
    /// one the harness began on its own.
    pub(super) fn begin_turn(&mut self, start: usize, cx: &mut Context<Self>) {
        self.turn_start = Some(start);
        // Every turn restarts the clock.
        self.progress = None;
        self.start_busy(cx);
        // A process started for this turn takes a while to come up.
        if self.process_fresh
            && let Some(p) = &mut self.progress
        {
            p.responses.set_cold();
        }
        self.turn_serial += 1;
        self._stop_timer = None;
        self.queue_ready = false;
        self.last_error = None;
        self.turn_end = None;
        self.compacted = false;
    }

    /// Restarts the idle process when whether Girard reviews auto mode
    /// changed since it started: that depends on the model (an in-place
    /// model switch), on what the upstream answers (a provider that just
    /// refused Claude Code's `safeguards`) and on the decider chosen in
    /// Settings → Auto mode. The process was launched for the old answer
    /// (Claude Code in its own auto mode or in `acceptEdits`, Codex with its
    /// own reviewer or not), so a new one starts for the new answer and
    /// resumes the conversation. Another reviewer for a process that already
    /// has Girard's just takes its place.
    fn restart_if_reviewer_changed(&mut self, spawn: &SpawnContext) {
        if self.process.is_some()
            && self.process_harness == self.record.setup.harness
            && spawn.auto_review.is_some() != self.auto_review.is_some()
        {
            tracing::info!(
                "session {}: auto mode's reviewer changed, restarting {}",
                self.record.id,
                self.harness_label()
            );
            self.restart();
        } else if self.process.is_some() && spawn.auto_review.is_some() {
            self.auto_review = spawn.auto_review.clone();
        }
    }
}
