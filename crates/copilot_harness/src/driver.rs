use super::*;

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
        let watching = self.log_dir.clone().map(|dir| {
            let servers = unique_keys(&req.mcp_servers);
            tokio::spawn(mcp_log::watch(dir, servers, self.commands.clone()))
        });
        // Notifications that arrive while we wait on start-up requests are
        // handled in order by `start` itself.
        let started = self.start(&req, &mut incoming).await;
        if let Some(path) = self.mcp_file.take() {
            std::fs::remove_file(path).ok();
        }
        if let Err(e) = started {
            self.emit(Event::Stderr(format!("{e:#}")));
            self.rpc.kill();
        }
        let log_dir = self.log_dir.take();
        agent_core::rpc::drive(self, incoming, commands).await;
        if let Some(watching) = watching {
            watching.abort();
        }
        if let Some(dir) = log_dir {
            std::fs::remove_dir_all(dir).ok();
        }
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
        let cwd = req.cwd.display().to_string();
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
        let mut model = resp["models"]["currentModelId"]
            .as_str()
            .unwrap_or_default()
            .to_string();
        if let Some(wanted) = &req.model
            && *wanted != model
            && matches!(req.binding, Binding::Native)
        {
            self.call(
                incoming,
                "session/set_model",
                json!({"sessionId": self.session_id, "modelId": wanted}),
            )
            .await?;
            model = wanted.clone();
        }
        let current_mode = current_mode(&resp);
        if current_mode.as_deref() != Some(self.mode.as_str()) {
            self.call(
                incoming,
                "session/set_mode",
                json!({"sessionId": self.session_id, "modeId": format!("{MODE_URI}{}", self.mode)}),
            )
            .await?;
        }
        self.emit(Event::Init {
            session_id: self.session_id.clone(),
            model,
            cwd,
            permission_mode: self.mode.clone(),
            tools: Vec::new(),
            mcp_problems: Vec::new(),
        });
        Ok(())
    }

    pub(super) fn on_command(&mut self, cmd: Command) {
        let cmd = match cmd {
            Command::PromptDone(r) => return self.finish_turn(r),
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
                self.turn_started = Some(Instant::now());
                self.last_text.clear();
                self.in_message = false;
                let rpc = self.rpc.clone();
                let tx = self.commands.clone();
                let params = json!({
                    "sessionId": self.session_id,
                    "prompt": prompt_blocks(&text, &attachments, self.prompt_images),
                });
                tokio::spawn(async move {
                    let r = rpc.request("session/prompt", params).await;
                    let _ = tx.send(Command::PromptDone(r));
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
        let info = match r {
            Ok(v) => {
                let stop = v["stopReason"].as_str().unwrap_or("end_turn");
                let u = &v["usage"];
                let cached = u["cachedReadTokens"].as_u64().unwrap_or(0);
                let written = u["cachedWriteTokens"].as_u64().unwrap_or(0);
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
                    usage: Usage {
                        input_tokens: u["inputTokens"]
                            .as_u64()
                            .unwrap_or(0)
                            .saturating_sub(cached + written),
                        output_tokens: u["outputTokens"].as_u64().unwrap_or(0),
                        cache_read_input_tokens: cached,
                        cache_creation_input_tokens: written,
                    },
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
}
