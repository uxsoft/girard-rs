use super::*;

/// Whether `error`, from starting a process launched with an `effort` or
/// not, is Copilot refusing that effort. It checks `--reasoning-effort` when
/// the session opens ("Model 'x' does not support reasoning effort
/// configuration", CLI 1.0.105), so any failure to open the session that
/// speaks of effort counts, whatever its wording.
pub(super) fn refused_effort(error: &str, effort: bool) -> bool {
    let error = error.to_lowercase();
    effort
        && ["session/new failed", "session/load failed"]
            .iter()
            .any(|step| error.contains(step))
        && error.contains("effort")
}

impl agent_core::rpc::Driver for Driver {
    type Command = Command;

    fn emit(&self, event: Event) {
        let _ = self.events.unbounded_send(event);
    }

    fn handle(&mut self, msg: Incoming) {
        self.on_message(msg);
    }

    async fn command(&mut self, cmd: Command) {
        self.on_command(cmd);
    }
}

impl Driver {
    pub(super) async fn run(
        mut self,
        req: SpawnRequest,
        mut incoming: mpsc::UnboundedReceiver<Incoming>,
        commands: mpsc::UnboundedReceiver<Command>,
    ) {
        // Deleted however the driver ends, even when the runtime shuts down.
        let _log_dir = self.log_dir.take().map(|dir| {
            let servers = unique_keys(&req.mcp_servers);
            let watching =
                tokio::spawn(mcp_log::watch(dir.clone(), servers, self.commands.clone()));
            mcp_log::Watched { dir, watching }
        });
        // Notifications that arrive while we wait on start-up requests are
        // handled in order by `start` itself.
        let started = self.start(&req, &mut incoming).await;
        if let Some(path) = self.mcp_file.take() {
            std::fs::remove_file(path).ok();
        }
        if let Err(e) = started {
            let e = format!("{e:#}");
            let effort = req.effort.is_some() || req.default_effort.is_some();
            if refused_effort(&e, effort) {
                self.emit(Event::EffortRefused(e.clone()));
            }
            self.emit(Event::Stderr(e));
            self.rpc.kill();
        }
        agent_core::rpc::drive(self, incoming, commands).await;
    }

    /// Runs `fut` while still dispatching incoming messages.
    pub(super) async fn call(
        &mut self,
        incoming: &mut mpsc::UnboundedReceiver<Incoming>,
        method: &str,
        params: Value,
    ) -> Result<Value> {
        let rpc = self.rpc.clone();
        let method_owned = method.to_string();
        let fut = async move { rpc.request(&method_owned, params).await };
        tokio::pin!(fut);
        loop {
            tokio::select! {
                r = &mut fut => return r,
                msg = incoming.recv() => match msg {
                    Some(Incoming::Closed { stderr, .. }) => {
                        let tail = stderr.trim();
                        if tail.is_empty() {
                            bail!("Copilot CLI exited during start-up");
                        }
                        bail!("Copilot CLI exited during start-up: {tail}");
                    }
                    None => bail!("Copilot CLI exited during start-up"),
                    Some(msg) => self.on_message(msg),
                },
            }
        }
    }

    pub(super) async fn start(
        &mut self,
        req: &SpawnRequest,
        incoming: &mut mpsc::UnboundedReceiver<Incoming>,
    ) -> Result<()> {
        let init = self
            .call(
                incoming,
                "initialize",
                json!({"protocolVersion": 1, "clientCapabilities": {}}),
            )
            .await?;
        self.prompt_images =
            init["agentCapabilities"]["promptCapabilities"]["image"].as_bool() == Some(true);
        // MCP servers are passed on the command line; see `launch_command`.
        let mcp_servers: [Value; 0] = [];
        let cwd = self.cwd.clone();
        let resp = match &req.resume {
            Some(id) => {
                self.loading = true;
                let r = self
                    .call(
                        incoming,
                        "session/load",
                        json!({"sessionId": id, "cwd": cwd, "mcpServers": mcp_servers}),
                    )
                    .await;
                self.loading = false;
                self.session_id = id.clone();
                r?
            }
            None => {
                let r = self
                    .call(
                        incoming,
                        "session/new",
                        json!({"cwd": cwd, "mcpServers": mcp_servers}),
                    )
                    .await?;
                self.session_id = r["sessionId"].as_str().unwrap_or_default().to_string();
                r
            }
        };
        if self.session_id.is_empty() {
            bail!("Copilot CLI did not return a session id");
        }
        let (model, follow_up) = self.session_setup(&resp);
        for (method, params) in follow_up {
            self.call(incoming, method, params).await?;
        }
        self.emit_init(model);
        Ok(())
    }

    /// The model a new session `resp` uses, and the requests that give it
    /// the session's model and mode.
    fn session_setup(&self, resp: &Value) -> (String, Vec<(&'static str, Value)>) {
        let mut model = resp["models"]["currentModelId"]
            .as_str()
            .unwrap_or_default()
            .to_string();
        let mut follow_up = Vec::new();
        if let Some(wanted) = &self.model
            && *wanted != model
        {
            follow_up.push((
                "session/set_model",
                json!({"sessionId": self.session_id, "modelId": wanted}),
            ));
            model = wanted.clone();
        }
        if current_mode(resp).as_deref() != Some(self.mode.as_str()) {
            follow_up.push((
                "session/set_mode",
                json!({"sessionId": self.session_id, "modeId": format!("{MODE_URI}{}", self.mode)}),
            ));
        }
        (model, follow_up)
    }

    fn emit_init(&self, model: String) {
        self.emit(Event::Init {
            session_id: self.session_id.clone(),
            model,
            cwd: self.cwd.clone(),
            permission_mode: self.mode.clone(),
            tools: Vec::new(),
            mcp_problems: Vec::new(),
        });
    }

    /// `/clear`: Copilot's ACP has no command for it (CLI 1.0.105), so the
    /// conversation continues in a new session.
    fn clear(&mut self) {
        if self.turn_started.is_some() {
            self.emit(Event::ControlError {
                error: "Wait for the current turn to finish before clearing the conversation"
                    .into(),
            });
            return;
        }
        let tx = self.commands.clone();
        // MCP servers are passed on the command line; see `launch_command`.
        let params = json!({"cwd": self.cwd, "mcpServers": []});
        let reply = self.rpc.start_request("session/new", params);
        tokio::spawn(async move {
            let _ = tx.send(Command::Cleared(reply.await));
        });
    }

    pub(super) fn cleared(&mut self, r: Result<Value>) {
        let r = r.and_then(|resp| match resp["sessionId"].as_str() {
            Some(id) if !id.is_empty() => Ok((id.to_string(), resp)),
            _ => bail!("Copilot CLI did not return a session id"),
        });
        let error = match r {
            Ok((id, resp)) => {
                let old = std::mem::replace(&mut self.session_id, id);
                self.left_sessions.insert(old);
                for (request_id, _) in std::mem::take(&mut self.pending) {
                    self.emit(Event::PermissionCancelled { request_id });
                }
                self.mcp_calls.clear();
                self.edits.clear();
                self.last_text.clear();
                self.in_message = false;
                self.usage_total = Usage::default();
                let (model, follow_up) = self.session_setup(&resp);
                for (method, params) in follow_up {
                    self.rpc.request_detached(method, params);
                }
                self.emit(Event::ConversationReset);
                self.emit_init(model);
                None
            }
            Err(e) => Some(format!("{e:#}")),
        };
        self.emit(Event::Result(ResultInfo {
            subtype: if error.is_none() { "success" } else { "error" }.into(),
            is_error: error.is_some(),
            result: error,
            duration_ms: 0,
            num_turns: 0,
            usage: Usage::default(),
        }));
    }

    pub(super) fn on_command(&mut self, cmd: Command) {
        let cmd = match cmd {
            Command::PromptDone(r) => return self.finish_turn(r),
            Command::Cleared(r) => return self.cleared(r),
            Command::McpProblem(name, why) => {
                return self.emit(Event::McpProblems(vec![(name, why)]));
            }
            Command::Process(cmd) => cmd,
        };
        match cmd {
            ProcessCommand::Send(text, attachments) => {
                if self.session_id.is_empty() {
                    return;
                }
                if text.trim() == "/clear" {
                    return self.clear();
                }
                self.turn_started = Some(Instant::now());
                self.last_text.clear();
                self.in_message = false;
                let tx = self.commands.clone();
                let params = json!({
                    "sessionId": self.session_id,
                    "prompt": prompt_blocks(&text, &attachments, self.prompt_images),
                });
                // Sent now: a Stop right behind it must reach Copilot after
                // the prompt, which ignores a `session/cancel` that comes
                // first (CLI 1.0.105).
                let reply = self.rpc.start_request("session/prompt", params);
                tokio::spawn(async move {
                    let _ = tx.send(Command::PromptDone(reply.await));
                });
            }
            ProcessCommand::Permission(id, decision) => self.respond(&id, decision),
            ProcessCommand::Interrupt => {
                self.rpc
                    .notify("session/cancel", json!({"sessionId": self.session_id}));
            }
            ProcessCommand::Mode(mode) => {
                self.mode = CopilotHarness.normalize_mode(&mode);
                self.rpc.request_detached(
                    "session/set_mode",
                    json!({"sessionId": self.session_id, "modeId": format!("{MODE_URI}{}", self.mode)}),
                );
            }
            ProcessCommand::Model(model) => {
                self.rpc.request_detached(
                    "session/set_model",
                    json!({"sessionId": self.session_id, "modelId": model}),
                );
                self.model = Some(model);
            }
            // The process isn't built with steering or in-place effort.
            ProcessCommand::Steer(..) | ProcessCommand::Effort(..) => {}
        }
    }

    pub(super) fn finish_turn(&mut self, r: Result<Value>) {
        let duration_ms = self
            .turn_started
            .take()
            .map_or(0, |t| t.elapsed().as_millis() as u64);
        // Prompts denied mid-turn leave permission requests dangling.
        for (request_id, _) in std::mem::take(&mut self.pending) {
            self.emit(Event::PermissionCancelled { request_id });
        }
        // Nor does a call stopped while it asked get a final update.
        self.mcp_calls.clear();
        self.edits.clear();
        let info = match r {
            Ok(v) => {
                let stop = v["stopReason"].as_str().unwrap_or("end_turn");
                let usage = self.turn_usage(&v["usage"]);
                ResultInfo {
                    subtype: match stop {
                        "end_turn" => "success",
                        "cancelled" => "interrupted",
                        other => other,
                    }
                    .to_string(),
                    is_error: stop == "refusal",
                    result: Some(std::mem::take(&mut self.last_text)),
                    duration_ms,
                    num_turns: 1,
                    usage,
                }
            }
            Err(e) => ResultInfo {
                subtype: "error".into(),
                is_error: true,
                result: Some(format!("{e:#}")),
                duration_ms,
                num_turns: 1,
                usage: Usage::default(),
            },
        };
        self.emit(Event::Result(info));
    }

    /// This turn's share of `u`, the session's running total that
    /// `session/prompt` reports (CLI 1.0.105).
    pub(super) fn turn_usage(&mut self, u: &Value) -> Usage {
        let cached = u["cachedReadTokens"].as_u64().unwrap_or(0);
        let written = u["cachedWriteTokens"].as_u64().unwrap_or(0);
        let total = Usage {
            input_tokens: u["inputTokens"]
                .as_u64()
                .unwrap_or(0)
                .saturating_sub(cached + written),
            output_tokens: u["outputTokens"].as_u64().unwrap_or(0),
            cache_read_input_tokens: cached,
            cache_creation_input_tokens: written,
        };
        let last = std::mem::replace(&mut self.usage_total, total.clone());
        Usage {
            input_tokens: total.input_tokens.saturating_sub(last.input_tokens),
            output_tokens: total.output_tokens.saturating_sub(last.output_tokens),
            cache_read_input_tokens: total
                .cache_read_input_tokens
                .saturating_sub(last.cache_read_input_tokens),
            cache_creation_input_tokens: total
                .cache_creation_input_tokens
                .saturating_sub(last.cache_creation_input_tokens),
        }
    }
}
