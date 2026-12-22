use super::*;

/// How long Stop waits for the harness to end the turn before killing it.
pub(super) const STOP_GRACE: std::time::Duration = std::time::Duration::from_secs(3);

impl Session {
    /// Starts the harness if it isn't running. Starting is local (no model
    /// request) and reports the session's slash commands.
    pub fn ensure_started(&mut self, spawn: &SpawnContext, cx: &mut Context<Self>) -> Result<()> {
        self.ensure_transcript(cx);
        anyhow::ensure!(
            !self.read_only(),
            "This session is locked by its ticket workflow"
        );
        anyhow::ensure!(
            !self.workflow_running,
            "Repository synchronization is still running"
        );
        anyhow::ensure!(
            self.record.setup.effort.is_none() || spawn.effort.is_some(),
            "Effort capabilities are temporarily unavailable. Reconnect the provider or choose another model before sending."
        );
        self.revalidate_effort(spawn.effort.as_ref(), cx);
        let effort = self.launch_effort(spawn);
        if effort != self.process_effort
            && let Some(process) = &self.process
        {
            if process.set_effort(effort.effort.as_deref(), effort.default.as_deref()) {
                self.process_effort = effort;
            } else {
                self.configuration_changed(cx);
            }
        }
        if self.process.is_none() {
            anyhow::ensure!(
                !self.previous_ending(),
                "{} is still ending",
                self.harness_label()
            );
            self.start(spawn, cx)?;
        }
        Ok(())
    }

    /// Whether the process ended last is still running.
    pub(super) fn previous_ending(&mut self) -> bool {
        if self.ending.as_ref().is_some_and(|p| !p.ended()) {
            return true;
        }
        self.ending = None;
        false
    }

    /// Holds `message` back until the process ended last has, then sends
    /// it: first, before the queue.
    pub(super) fn hold_until_ended(
        &mut self,
        message: QueuedMessage,
        implementation: bool,
        cx: &mut Context<Self>,
    ) {
        match &self.resend {
            None => {
                self.resend = Some(TurnMessage {
                    message,
                    implementation,
                })
            }
            Some(_) => self.queue.insert(0, message),
        }
        self.queue_ready = true;
        if self.end_wait.is_none() {
            self.end_wait = Some(cx.spawn(async move |this, cx| {
                let start = std::time::Instant::now();
                loop {
                    cx.background_executor()
                        .timer(std::time::Duration::from_millis(50))
                        .await;
                    let ended = this
                        .update(cx, |s, _| s.ending.as_ref().is_none_or(|p| p.ended()))
                        .unwrap_or(true);
                    // It is killed by then; don't wait on it for ever.
                    if ended || start.elapsed() > agent_core::process_tree::QUIT_GRACE {
                        break;
                    }
                }
                this.update(cx, |s, cx| {
                    s.end_wait = None;
                    s.ending = None;
                    cx.emit(SessionEvent::SendQueued);
                    s.changed(cx);
                })
                .ok();
            }));
        }
        self.changed(cx);
    }

    /// The session's effort and the model's default, as the harness is
    /// given them.
    fn launch_effort(&self, spawn: &SpawnContext) -> ProcessEffort {
        if self.record.no_effort.as_ref() == Some(&self.effort_key()) {
            return ProcessEffort::default();
        }
        ProcessEffort {
            effort: self.record.setup.effort.clone(),
            default: spawn.effort.as_ref().and_then(|c| c.default.clone()),
        }
    }

    /// What [`store::SessionRecord::no_effort`] is kept for.
    pub(super) fn effort_key(&self) -> (agent_core::HarnessKind, String, Option<String>) {
        let setup = &self.record.setup;
        (setup.harness, setup.provider.clone(), setup.model.clone())
    }

    /// Effort is a conversation preference; a running turn keeps its old setting.
    pub fn set_effort(&mut self, effort: Option<String>, cx: &mut Context<Self>) {
        if self.read_only() || self.record.setup.effort == effort {
            return;
        }
        // Picked by the user: tried again even where it was refused.
        if effort.is_some() {
            self.record.no_effort = None;
        }
        self.record.setup.effort = effort;
        // Restarting also clears launch-time flags and gateway headers when returning to Default.
        self.configuration_changed(cx);
        self.save();
        cx.notify();
    }

    /// Selects the agent preset limiting the session's tools, MCP servers
    /// and skills. A running harness restarts after its turn to pick up the
    /// new limits, resuming the conversation.
    pub fn set_agent(&mut self, agent: Option<String>, cx: &mut Context<Self>) {
        if self.read_only() || self.record.setup.agent == agent {
            return;
        }
        self.record.setup.agent = agent;
        if self.process.is_some() {
            self.configuration_changed(cx);
        }
        self.save();
        cx.notify();
    }

    pub fn revalidate_effort(
        &mut self,
        caps: Option<&agent_core::EffortCapabilities>,
        cx: &mut Context<Self>,
    ) {
        if self.read_only() {
            return;
        }
        if self
            .record
            .setup
            .effort
            .as_deref()
            .is_some_and(|e| !caps.is_some_and(|c| c.supports(e)))
        {
            self.set_effort(None, cx);
            self.info("Effort reset to Default because the selected model and provider do not support the previous level.".into(), cx);
        }
    }

    /// Leaves a mode the session's model refuses (`unsupported`) for the
    /// harness's default.
    pub fn revalidate_mode(&mut self, unsupported: &[String], cx: &mut Context<Self>) {
        if self.read_only() {
            return;
        }
        self.unsupported_modes = unsupported.to_vec();
        let setup = &self.record.setup;
        let mode = harnesses::fit_mode(setup.harness, &setup.mode, unsupported);
        self.set_mode(mode, cx);
    }

    pub fn has_process(&self) -> bool {
        self.process.is_some()
    }

    /// Adds an informational line to the transcript.
    pub fn info(&mut self, text: String, cx: &mut Context<Self>) {
        self.ensure_transcript(cx);
        self.notice(NoticeKind::Info, text);
        self.changed(cx);
        self.save();
    }

    pub(super) fn start(&mut self, spawn: &SpawnContext, cx: &mut Context<Self>) -> Result<()> {
        self.ensure_transcript(cx);
        if !self.record.cwd.is_dir() {
            anyhow::bail!("folder {} does not exist", self.record.cwd.display());
        }
        anyhow::ensure!(
            spawn.harness.kind() == self.record.setup.harness,
            "spawn context is for {}, not {}",
            spawn.harness.kind().label(),
            self.harness_label()
        );
        let container = match &spawn.container {
            Some(spec) => Some(
                Self::running_container(spec, cx)
                    .ok_or_else(|| anyhow::anyhow!("the session's container isn't running"))?,
            ),
            None => None,
        };
        // A chat saved in a mode its model refuses (Claude's Auto on Haiku
        // 4.5) starts in the default instead, without a fallback notice.
        self.unsupported_modes = spawn.unsupported_modes.clone();
        self.auto_review = spawn.auto_review.clone();
        let fitted = harnesses::fit_mode(
            self.record.setup.harness,
            &self.record.setup.mode,
            &spawn.unsupported_modes,
        );
        if fitted != self.record.setup.mode {
            self.record.setup.mode = fitted;
            cx.emit(SessionEvent::ModeChanged);
        }
        let mut env = spawn.env.clone();
        if self.record.review_of().is_some()
            && self.record.setup.harness == agent_core::HarnessKind::ClaudeCode
        {
            let (name, value) = crate::kanban::review::CLAUDE_REVIEW_ENV;
            env.push((name.into(), value.into()));
        }
        // A server whose command is missing, for a harness that never says
        // so; a container's commands are its own.
        let check_commands = (spawn.container.is_none()
            && !self
                .record
                .setup
                .harness
                .spec()
                .reports_missing_mcp_commands
            && !spawn.mcp_servers.is_empty())
        .then(|| {
            (
                spawn.mcp_servers.clone(),
                env.clone(),
                self.record.cwd.clone(),
            )
        });
        let ProcessEffort {
            effort,
            default: default_effort,
        } = self.launch_effort(spawn);
        let req = SpawnRequest {
            effort,
            default_effort,
            cwd: self.record.cwd.clone(),
            model: self.record.setup.model.clone(),
            mode: spawn.harness.normalize_mode(&self.record.setup.mode),
            resume: self.record.harness_session_id.clone(),
            binding: spawn.binding.clone(),
            runtime_dir: store::runtime_dir(),
            env,
            tags: vec![(
                crate::processes::SESSION_VAR.to_string(),
                self.record.id.clone(),
            )],
            mcp_servers: spawn.mcp_servers.clone(),
            read_dirs: spawn.read_dirs.clone(),
            container,
            auto_by_girard: spawn.auto_review.is_some(),
            state_dir: store::data_dir().join("harness"),
            models: spawn.models.clone(),
        };
        for skip in &spawn.mcp_skipped {
            match &skip.sign_in {
                Some(server) => self.sign_in_notice(skip.note.clone(), server.clone()),
                None => self.notice(NoticeKind::Error, skip.note.clone()),
            }
        }
        // Harnesses know servers by these keys.
        let mcp_oauth = agent_core::unique_keys(&spawn.mcp_servers)
            .into_iter()
            .zip(&spawn.mcp_servers)
            .filter(|(_, server)| crate::mcp_oauth::is_proxied(server))
            .map(|(key, server)| (key, server.name.clone()))
            .collect();
        let mcp_servers = agent_core::unique_keys(&spawn.mcp_servers)
            .into_iter()
            .zip(&spawn.mcp_servers)
            .map(|(key, server)| {
                let id = server.name.clone();
                (
                    key,
                    McpServerRef {
                        id,
                        trusted: server.trusted,
                    },
                )
            })
            .collect();
        let process_effort = ProcessEffort {
            effort: req.effort.clone(),
            default: req.default_effort.clone(),
        };
        let (process, events) = {
            let _guard = runtime::rt().enter();
            spawn.harness.spawn(req)?
        };
        self.process = Some(process);
        self.process_fresh = true;
        self.process_in_container = spawn.container.is_some();
        self.process_effort = process_effort;
        self.process_provider = self.record.setup.provider.clone();
        self.process_harness = self.record.setup.harness;
        self.restart_after_turn = false;
        self.killing = false;
        self.got_init = false;
        self.effort_refused = None;
        self.mcp_reported.clear();
        self.mcp_oauth = mcp_oauth;
        self.mcp_servers = mcp_servers;
        self.stderr_tail.clear();
        self.events_generation += 1;
        self._events = Some(Self::spawn_event_loop(events, cx));
        if let Some((servers, env, cwd)) = check_commands {
            self.check_mcp_commands(servers, env, cwd, cx);
        }
        Ok(())
    }

    /// Reports the stdio servers whose command can't be found, looked up off
    /// the UI thread, while the process started with them still runs.
    fn check_mcp_commands(
        &mut self,
        servers: Vec<agent_core::McpServer>,
        env: Vec<(String, String)>,
        cwd: std::path::PathBuf,
        cx: &mut Context<Self>,
    ) {
        let generation = self.events_generation;
        let missing =
            cx.background_spawn(async move { agent_core::missing_commands(&servers, &env, &cwd) });
        cx.spawn(async move |this, cx| {
            let missing = missing.await;
            if missing.is_empty() {
                return;
            }
            this.update(cx, |s, cx| {
                if s.events_generation == generation && s.process.is_some() {
                    s.report_mcp_problems(missing);
                    s.changed(cx);
                    s.save();
                }
            })
            .ok();
        })
        .detach();
    }

    /// Hands the harness's events to [`Self::handle_events`]: each that
    /// arrives, with the others already waiting behind it.
    pub(super) fn spawn_event_loop(
        mut events: agent_core::EventStream,
        cx: &mut Context<Self>,
    ) -> Task<()> {
        /// Bounds the time one batch holds the UI thread.
        const MAX_BATCH: usize = 256;
        cx.spawn(async move |this, cx| {
            while let Some(event) = events.next().await {
                let mut batch = vec![event];
                while batch.len() < MAX_BATCH
                    && let Ok(event) = events.try_recv()
                {
                    batch.push(event);
                }
                for _ in &batch {
                    crate::perf::count(crate::perf::Counter::HarnessEvents);
                }
                crate::perf::count(crate::perf::Counter::EventBatches);
                let handled = this.update(cx, |s, cx| {
                    let _span = crate::perf::span("handle_events");
                    s.handle_events(batch, cx)
                });
                if handled.is_err() {
                    break;
                }
            }
        })
    }

    /// Feeds `events` to the session as a harness process would.
    #[cfg(test)]
    pub(crate) fn bench_attach_events(
        &mut self,
        events: agent_core::EventStream,
        cx: &mut Context<Self>,
    ) {
        self.events_generation += 1;
        self._events = Some(Self::spawn_event_loop(events, cx));
    }

    /// Starts a turn without a harness, for benches.
    #[cfg(test)]
    pub(crate) fn bench_begin_turn(&mut self, cx: &mut Context<Self>) {
        self.ensure_transcript(cx);
        self.start_busy(cx);
        self.turn_start = Some(self.record.items.len());
        self.changed(cx);
    }

    pub fn interrupt(&mut self) {
        if let Some(p) = &self.process {
            p.interrupt();
        }
    }

    /// The Stop button: interrupts the turn, and ends the process if the
    /// harness hasn't finished the turn after `STOP_GRACE`. An interrupt is
    /// only a request; a wedged harness (or Codex before it knows the turn id)
    /// would otherwise leave the session busy forever. Between turns, it
    /// stops the background tasks instead, or, once the last has ended, the
    /// turn the harness is about to begin on it.
    pub fn request_stop(&mut self, cx: &mut Context<Self>) {
        if !self.busy {
            if self.background.settling && self.background.tasks.is_empty() {
                self.background.stop_next_turn = true;
            } else if let Some(p) = &self.process {
                let ids: Vec<_> = self.background.tasks.iter().map(|t| t.id.clone()).collect();
                p.stop_background_tasks(&ids);
            }
            return;
        }
        if self.process.is_none() {
            return self.force_stop(cx);
        }
        // Answered at once: the harness may wait for the call before it
        // ends the turn.
        for id in self.dismiss_tool_questions("The user stopped the turn instead of answering.") {
            self.permission_cancelled(id, cx);
        }
        self.interrupt();
        let turn = self.turn_serial;
        self._stop_timer = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(STOP_GRACE).await;
            this.update(cx, |s, cx| {
                if s.busy && s.turn_serial == turn {
                    s.force_stop(cx);
                }
            })
            .ok();
        }));
    }

    /// Ends an unresponsive turn by killing the process. The queue is kept for
    /// the user, as after an interrupted turn; the next message resumes.
    fn force_stop(&mut self, cx: &mut Context<Self>) {
        self.restart();
        self.end_busy();
        self.end_background();
        self.turn_start = None;
        self.steering = false;
        self.queue_ready = false;
        self.note_stop();
        self.streaming_text = None;
        self.streaming_thinking = None;
        self.cancel_pending(cx);
        let label = self.harness_label();
        self.notice(
            NoticeKind::Info,
            format!(
                "{label} didn't respond to Stop, so Girard ended it. The next message resumes the conversation."
            ),
        );
        cx.emit(SessionEvent::TurnFinished);
        self.save();
        self.changed(cx);
    }

    /// Stops the harness process (e.g. on sign-out or deletion).
    pub fn stop(&mut self, cx: &mut Context<Self>) {
        if let Some(p) = self.process.take() {
            self.killing = true;
            self.end_process(p);
        }
        self.end_busy();
        self.end_background();
        self.turn_start = None;
        self.queue_ready = false;
        self.cancel_pending(cx);
        self.changed(cx);
    }

    pub fn deletion_idle(&self) -> bool {
        !self.busy
            && !self.has_pending()
            && self.queue.is_empty()
            && !self.workflow_running
            && !self.container_preparing_now()
    }

    /// Detach callbacks before deleting persistence so late events cannot recreate it.
    pub fn detach_for_deletion(&mut self, cx: &mut Context<Self>) {
        self.deletion_detached = true;
        self._events = None;
        self.stop(cx);
        self.record.workflow_blocked = true;
        cx.notify();
    }

    pub fn restore_after_delete_failure(&mut self, cx: &mut Context<Self>) {
        self.deletion_detached = false;
        self.record.workflow_blocked = false;
        cx.notify();
    }

    /// Uses `provider`'s `model` from now on. When the running process can't
    /// switch in place it is restarted (resuming the conversation) after the
    /// current turn.
    pub fn set_model(&mut self, provider: String, model: String, cx: &mut Context<Self>) {
        if self.record.setup.provider == provider
            && self.record.setup.model.as_deref() == Some(model.as_str())
        {
            return;
        }
        let in_place = match &self.process {
            Some(p) => {
                provider == self.process_provider
                    && self.process_harness == self.record.setup.harness
                    && p.set_model(&model)
            }
            None => true,
        };
        self.record.setup.provider = provider;
        self.record.setup.model = Some(model);
        if in_place {
            // The process's word on its model is out of date now. A restart
            // instead brings a new one, and until then the old model runs.
            self.init_model = None;
        } else if self.busy {
            self.restart_after_turn = true;
        } else {
            self.restart();
        }
        self.save();
        cx.notify();
    }

    /// Switches to another harness. Once the conversation has started, the
    /// new harness starts a new conversation (after the current turn), whose
    /// first turn gets the chat so far.
    pub fn set_harness(
        &mut self,
        harness: agent_core::HarnessKind,
        mode: String,
        cx: &mut Context<Self>,
    ) {
        if self.record.setup.harness == harness || self.read_only() {
            return;
        }
        if self.busy {
            self.restart_after_turn = true;
        } else {
            self.restart();
        }
        // Planning holds every harness in its plan mode.
        let mode = match harnesses::get(harness).plan_mode() {
            Some(plan) if self.record.ticket == Some(TicketPhase::Planning) => plan,
            _ => mode,
        };
        if self.record.started() {
            self.ensure_transcript(cx);
            // Different CLIs can't share a harness conversation.
            self.record.harness_session_id = None;
            self.record.handoff_pending = true;
            let when = if self.busy { " after this turn" } else { "" };
            self.notice(
                NoticeKind::Info,
                format!(
                    "Switched to {}. It starts a new conversation{when} with this chat as context.",
                    harness.label()
                ),
            );
            self.changed(cx);
        }
        self.record.setup.harness = harness;
        self.record.setup.mode = mode;
        self.commands.clear();
        self.save();
        cx.emit(SessionEvent::ModeChanged);
        cx.emit(SessionEvent::CommandsChanged);
        cx.notify();
    }

    /// Stops the process quietly; the next message starts (and resumes) it.
    pub fn configuration_changed(&mut self, cx: &mut Context<Self>) {
        if self.busy {
            self.restart_after_turn = true;
        } else {
            self.restart();
        }
        cx.notify();
    }

    /// The `/restart` command: ends the harness process (after the current
    /// turn, if one is running) so the next message starts a fresh one,
    /// resuming the conversation and connecting its MCP servers again.
    pub fn restart_harness(&mut self, cx: &mut Context<Self>) {
        if self.read_only() {
            return;
        }
        let label = self.harness_label();
        let text = if self.busy {
            self.restart_after_turn = true;
            format!("{label} will restart after this turn.")
        } else {
            self.restart();
            format!(
                "Restarted {label}. The next message resumes the conversation and reconnects MCP servers."
            )
        };
        self.info(text, cx);
    }

    /// Ends the harness process as Girard quits, which then waits for it.
    pub fn end_for_quit(&mut self) {
        self.restart();
    }

    pub(super) fn restart(&mut self) {
        if let Some(p) = self.process.take() {
            self.killing = true;
            self.end_process(p);
        }
        self.restart_after_turn = false;
    }

    /// Ends `p`: at end of input when idle, so it finishes what it writes;
    /// with SIGTERM mid-turn, so the turn doesn't go on unseen.
    fn end_process(&mut self, p: Box<dyn AgentProcess>) {
        if self.is_working() {
            p.terminate();
        } else {
            p.kill();
        }
        self.ending = Some(p);
    }

    pub fn set_mode(&mut self, mode: String, cx: &mut Context<Self>) {
        if self.record.ticket == Some(TicketPhase::Planning)
            && !harnesses::get(self.record.setup.harness).is_plan_mode(&mode)
        {
            return;
        }
        if self.record.setup.mode == mode {
            return;
        }
        if let Some(p) = &self.process
            && self.process_harness == self.record.setup.harness
        {
            p.set_mode(&mode);
        }
        self.record.setup.mode = mode;
        self.save();
        cx.emit(SessionEvent::ModeChanged);
        cx.notify();
    }
}
