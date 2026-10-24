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
                if let Some(ix) = self.record.items.iter().rposition(|i| {
                    matches!(
                        i,
                        ChatItem::Plan {
                            decision: Decision::Pending,
                            ..
                        }
                    )
                }) {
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

    pub fn can_continue_queue(&self) -> bool {
        self.queue_ready
            && !self.busy
            && !self.workflow_running
            && !self.preparing_container()
            && !self.queue.is_empty()
    }

    /// Sends the next queued message.
    pub fn send_queued(&mut self, spawn: &SpawnContext, cx: &mut Context<Self>) {
        self.ensure_transcript(cx);
        if !self.busy
            && !self.workflow_running
            && !self.preparing_container()
            && !self.queue.is_empty()
        {
            let text = self.queue.remove(0);
            self.dispatch(text, spawn, cx);
        }
    }

    /// Sends queued message `ix` now: into the running turn when the harness
    /// can take it, otherwise by interrupting the turn and sending it next.
    pub fn steer(&mut self, ix: usize, spawn: &SpawnContext, cx: &mut Context<Self>) {
        self.ensure_transcript(cx);
        if self.read_only() {
            return;
        }
        if self.record.ticket == Some(TicketPhase::Planning) {
            self.record.final_plan = None;
        }
        if self.workflow_running || ix >= self.queue.len() {
            return;
        }
        if !self.busy {
            let text = self.queue.remove(ix);
            return self.dispatch(text, spawn, cx);
        }
        self.steer_running(ix, cx);
    }

    /// Queues `message` to be sent once the session can start a turn; the
    /// workspace sends it then (see `Workspace::refresh_assistants`).
    pub fn enqueue(&mut self, message: QueuedMessage, cx: &mut Context<Self>) {
        self.queue.push(message);
        self.queue_ready = true;
        self.changed(cx);
    }

    /// Delivers a message from another session (or Wisp) right away: steered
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
            if let Some(ix) = self.record.items.iter().rposition(|i| {
                matches!(
                    i,
                    ChatItem::Plan {
                        decision: Decision::Pending,
                        ..
                    }
                )
            }) {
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

    fn steer_running(&mut self, ix: usize, cx: &mut Context<Self>) {
        let text = self.queue.remove(ix);
        let attachments: Vec<_> = text.attachments.iter().map(|a| a.to_agent()).collect();
        match &self.process {
            Some(p) if p.steer(&text.text, &attachments) => {
                self.push(ChatItem::User {
                    text: text.text,
                    presentation: text.presentation,
                    attachments: text.attachments,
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
                    matches!(
                        item,
                        ChatItem::Plan {
                            decision: Decision::Pending,
                            ..
                        }
                    )
                    .then_some(i)
                })
                .collect();
            for i in pending {
                self.respond_plan(i, None, cx);
            }
        }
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
        if let Err(err) = self.ensure_started(spawn, cx) {
            self.notice(
                NoticeKind::Error,
                format!("Failed to start {}: {err:#}", self.harness_label()),
            );
            self.changed(cx);
            return;
        }
        if self.record.assistant_id.is_none()
            && !self.record.project_orchestrator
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
            let mut title: String = first_line.trim().chars().take(60).collect();
            if first_line.trim().chars().count() > 60 {
                title.push('…');
            }
            if !title.is_empty() {
                self.record.title = title;
            }
        }
        if let Some(p) = &self.process {
            let message = match &spawn.agent_context {
                Some(context) if !text.starts_with('/') => {
                    format!("{context}\nUser request:\n{text}")
                }
                _ => text.clone(),
            };
            let attachments: Vec<_> = attachments.iter().map(|a| a.to_agent()).collect();
            p.send_user_message(&message, &attachments);
        }
        self.turn_start = Some(self.record.items.len());
        self.push(if implementation {
            ChatItem::ImplementationRequest { text }
        } else {
            ChatItem::User {
                text,
                presentation,
                attachments,
            }
        });
        // Every dispatched turn restarts the clock.
        self.progress = None;
        self.start_busy(cx);
        self.turn_serial += 1;
        self._stop_timer = None;
        self.queue_ready = false;
        self.last_error = None;
        self.compacted = false;
        self.changed(cx);
        self.save();
    }
}
