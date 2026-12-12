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
        self.on_command(cmd).await;
    }
}

impl Driver {
    pub(super) async fn run(
        mut self,
        req: SpawnRequest,
        incoming: mpsc::UnboundedReceiver<Incoming>,
        commands: mpsc::UnboundedReceiver<Command>,
    ) {
        if let Err(e) = self.start(&req).await {
            self.emit(Event::Stderr(format!("{e:#}")));
            self.rpc.kill();
        }
        agent_core::rpc::drive(self, incoming, commands).await;
    }

    pub(super) async fn start(&mut self, req: &SpawnRequest) -> Result<()> {
        account::initialize(&self.rpc).await?;
        self.warn_of_overridden_provider();
        self.start_thread(req.resume.as_deref(), false).await?;
        self.emit(Event::Commands(vec![
            SlashCommand {
                name: "clear".into(),
                description: "Clear the conversation and start a fresh Codex thread".into(),
                argument_hint: String::new(),
            },
            SlashCommand {
                name: "review".into(),
                description: "Review the current changes with Codex's code reviewer".into(),
                argument_hint: "[instructions]".into(),
            },
        ]));
        Ok(())
    }

    /// Logs a `model_provider` from the user's own configuration, which the
    /// one Girard passes (`launch::command`) replaces in its sessions.
    fn warn_of_overridden_provider(&self) {
        let Some(ours) = self.model_provider.clone() else {
            return;
        };
        let read = self
            .rpc
            .start_request("config/read", json!({"includeLayers": true}));
        tokio::spawn(async move {
            match read.await {
                Ok(config) => {
                    if let Some((theirs, layer)) = overridden_provider(&config, &ours) {
                        tracing::warn!(
                            "Codex: model_provider = {theirs:?} in {layer} is ignored; Girard's sessions use {ours:?}"
                        );
                    }
                }
                Err(e) => tracing::debug!("{e:#}"),
            }
        });
    }

    pub(super) async fn start_thread(&mut self, resume: Option<&str>, reset: bool) -> Result<()> {
        let m = mode(&self.mode);
        let mut params = json!({
            "cwd": self.cwd,
            "model": self.model,
            "modelProvider": self.model_provider,
            "approvalPolicy": m.approval,
            "approvalsReviewer": m.reviewer,
            "sandbox": m.sandbox,
        });
        let resp = match resume {
            Some(id) => {
                params["threadId"] = json!(id);
                params["excludeTurns"] = json!(true);
                match self.rpc.request("thread/resume", params.clone()).await {
                    // Since CLI 0.167 a thread stays on the provider it
                    // started on: switching between ChatGPT and an endpoint
                    // continues the conversation in a fork on the new one.
                    Err(e) if started_on_another_provider(&e) => {
                        tracing::info!("Codex thread {id} forked to change provider: {e:#}");
                        self.rpc.request("thread/fork", params).await?
                    }
                    resp => resp?,
                }
            }
            None => self.rpc.request("thread/start", params).await?,
        };
        let thread_id = resp["thread"]["id"]
            .as_str()
            .unwrap_or_default()
            .to_string();
        if thread_id.is_empty() {
            bail!("Codex did not return a thread id");
        }
        self.thread_id = thread_id;
        if reset {
            self.turn_id = None;
            self.interrupt_pending = false;
            self.stopping = false;
            self.commands.clear();
            self.pending.clear();
            self.files.clear();
            self.usage = Usage::default();
            self.usage_total = None;
            self.last_text = None;
            self.last_error = None;
            self.proposed_plan = None;
            self.implement_plan = false;
            self.subagents.clear();
            self.emit(Event::ConversationReset);
        }
        let model = resp["model"].as_str().unwrap_or_default().to_string();
        // A collaboration mode needs the model spelled out.
        if self.model.is_none() && !model.is_empty() {
            self.model = Some(model.clone());
        }
        self.emit(Event::Init {
            session_id: self.thread_id.clone(),
            model,
            cwd: self.cwd.display().to_string(),
            permission_mode: self.mode.clone(),
            tools: Vec::new(),
            mcp_problems: Vec::new(),
        });
        Ok(())
    }

    pub(super) async fn on_command(&mut self, cmd: Command) {
        match cmd {
            Command::Send(text, attachments) => self.send(text, attachments).await,
            Command::Steer(text, attachments) => self.steer(text, attachments).await,
            Command::Permission(id, decision) => {
                self.respond(&id, decision);
                self.implement_approved_plan().await;
            }
            // Only Stop asks for this: messages go into the running turn
            // (`steering`), and no card of Codex's that is denied with an
            // interrupt holds up a turn (`Pending::Plan`).
            // `turn/interrupt` needs the turn's id, which may not be known yet.
            Command::Interrupt => {
                self.stopping = true;
                match self.turn_id {
                    Some(_) => self.interrupt(),
                    None => self.interrupt_pending = true,
                }
            }
            Command::Mode(m) => {
                self.mode = mode(&m).id.to_string();
                self.implement_approved_plan().await;
            }
            Command::Model(m) => self.model = Some(m),
            Command::Effort(e, d) => {
                self.effort = e;
                self.default_effort = d;
            }
        }
    }

    /// Interrupts the running turn.
    pub(super) fn interrupt(&self) {
        if let Some(turn) = &self.turn_id {
            self.rpc.request_detached(
                "turn/interrupt",
                json!({"threadId": self.thread_id, "turnId": turn}),
            );
        }
    }

    /// Starts an approved plan's implementation once plan mode is left. The
    /// app switches the mode before answering the plan, but either order works.
    async fn implement_approved_plan(&mut self) {
        if mode(&self.mode).collaboration == "plan" {
            return;
        }
        if std::mem::take(&mut self.implement_plan) && !self.thread_id.is_empty() {
            self.emit(Event::ImplementationRequest {
                text: IMPLEMENT_PLAN.into(),
            });
            self.send(IMPLEMENT_PLAN.into(), Vec::new()).await;
        }
    }

    /// Adds `text` to the running turn, or starts one if it just ended.
    pub(super) async fn steer(&mut self, text: String, attachments: Vec<Attachment>) {
        // Slash commands are client actions, never input to a running model.
        if text.trim() == "/clear" && self.turn_id.is_some() {
            self.emit(Event::ControlError {
                error: "Wait for the current turn to finish before clearing the conversation"
                    .into(),
            });
            return;
        }
        if review_target(&text).is_some() && self.turn_id.is_some() {
            self.emit(Event::ControlError {
                error: "Wait for the current turn to finish before starting a review".into(),
            });
            return;
        }
        let Some(turn) = self.turn_id.clone() else {
            return self.send(text, attachments).await;
        };
        let params = json!({
            "threadId": self.thread_id,
            "expectedTurnId": turn,
            "input": user_input(&text, &attachments),
        });
        if let Err(e) = self.rpc.request("turn/steer", params).await {
            tracing::debug!("codex: steer failed, sending instead: {e:#}");
            self.send(text, attachments).await;
        }
    }

    pub(super) async fn send(&mut self, text: String, attachments: Vec<Attachment>) {
        if self.thread_id.is_empty() {
            return;
        }
        if text.trim() == "/clear" {
            let result = self.start_thread(None, true).await;
            self.emit(Event::Result(ResultInfo {
                subtype: if result.is_ok() { "success" } else { "error" }.into(),
                is_error: result.is_err(),
                result: result.err().map(|e| format!("{e:#}")),
                duration_ms: 0,
                num_turns: 0,
                usage: Usage::default(),
            }));
            return;
        }
        // A Stop handled before this turn was asked for belongs to an earlier one.
        self.interrupt_pending = false;
        self.stopping = false;
        self.last_text = None;
        self.last_error = None;
        self.proposed_plan = None;
        self.review = None;
        self.usage = Usage::default();
        self.usage_total = None;
        if let Some(target) = review_target(&text) {
            let params = json!({"threadId": self.thread_id, "target": target});
            return self.start_turn("review/start", params).await;
        }
        let m = mode(&self.mode);
        let effort = self.effort.as_ref().or(self.default_effort.as_ref());
        let mut params = json!({
            "threadId": self.thread_id,
            "input": user_input(&text, &attachments),
            "effort": effort,
            "model": self.model,
            "approvalPolicy": m.approval,
            "approvalsReviewer": m.reviewer,
            "sandboxPolicy": sandbox_policy(m.sandbox),
        });
        // The collaboration mode sticks to the thread, so every turn sets it.
        // Null instructions select Codex's built-in ones for the mode.
        if let Some(model) = &self.model {
            params["collaborationMode"] = json!({
                "mode": m.collaboration,
                "settings": {"model": model, "reasoning_effort": effort, "developer_instructions": null},
            });
        }
        self.start_turn("turn/start", params).await;
    }

    /// Asks for a turn with `method`, reporting a refusal as the turn's result.
    async fn start_turn(&mut self, method: &str, params: Value) {
        // The response names the turn too, but Codex (0.165) ignores an
        // interrupt sent before `turn/started`; Stop waits for it instead.
        if let Err(e) = self.rpc.request(method, params).await {
            self.emit(Event::Result(ResultInfo {
                subtype: "error".into(),
                is_error: true,
                result: Some(format!("{e:#}")),
                duration_ms: 0,
                num_turns: 0,
                usage: Usage::default(),
            }));
        }
    }
}

/// Whether `thread/resume` failed because the thread belongs to another
/// model provider: one that isn't this process's `model_provider`
/// (`modelProviderMismatch`), or isn't defined in it at all
/// (`modelProviderNotConfigured`, an endpoint's `girard` on ChatGPT).
fn started_on_another_provider(e: &anyhow::Error) -> bool {
    agent_core::rpc::RpcError::find(e).is_some_and(|e| {
        matches!(
            e.data["type"].as_str(),
            Some("modelProviderMismatch" | "modelProviderNotConfigured")
        )
    })
}

/// The `model_provider` the user's configuration would pick, and where it's
/// set, when that's not `ours`. `config` is `config/read`'s result with
/// `includeLayers`, highest layer first: the first one setting it below
/// Girard's own `-c` flags (`sessionFlags`).
pub(super) fn overridden_provider(config: &Value, ours: &str) -> Option<(String, String)> {
    let layer = config["layers"].as_array()?.iter().find(|layer| {
        layer["name"]["type"] != "sessionFlags" && layer["config"]["model_provider"].is_string()
    })?;
    let theirs = layer["config"]["model_provider"].as_str()?;
    if theirs == ours {
        return None;
    }
    let name = &layer["name"];
    let place = name["file"]
        .as_str()
        .map(str::to_string)
        .unwrap_or_else(|| {
            name["type"]
                .as_str()
                .unwrap_or("Codex's config")
                .to_string()
        });
    Some((theirs.to_string(), place))
}

/// The target of `/review [instructions]`, Codex's own code review: the
/// working tree's changes, or what the instructions describe.
pub(super) fn review_target(text: &str) -> Option<Value> {
    let rest = text.trim_start().strip_prefix("/review")?;
    if rest.chars().next().is_some_and(|c| !c.is_whitespace()) {
        return None;
    }
    let instructions = rest.trim();
    Some(if instructions.is_empty() {
        json!({"type": "uncommittedChanges"})
    } else {
        json!({"type": "custom", "instructions": instructions})
    })
}
