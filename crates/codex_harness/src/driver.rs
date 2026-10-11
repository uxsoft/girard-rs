use super::*;

impl Driver {
    pub(super) fn emit(&self, event: Event) {
        let _ = self.events.unbounded_send(event);
    }

    pub(super) async fn run(
        mut self,
        req: SpawnRequest,
        mut incoming: mpsc::UnboundedReceiver<Incoming>,
        mut commands: mpsc::UnboundedReceiver<Command>,
    ) {
        if let Err(e) = self.start(&req).await {
            self.emit(Event::Stderr(format!("{e:#}")));
            self.rpc.kill();
        }
        loop {
            tokio::select! {
                msg = incoming.recv() => match msg {
                    Some(Incoming::Closed { code, stderr }) => {
                        for line in stderr.lines().filter(|l| !l.trim().is_empty()) {
                            self.emit(Event::Stderr(line.to_string()));
                        }
                        self.emit(Event::Exited { code });
                        return;
                    }
                    None => {
                        self.emit(Event::Exited { code: None });
                        return;
                    }
                    Some(msg) => self.handle(msg),
                },
                Some(cmd) = commands.recv() => self.command(cmd).await,
            }
        }
    }

    pub(super) async fn start(&mut self, req: &SpawnRequest) -> Result<()> {
        account::initialize(&self.rpc).await?;
        self.start_thread(req.resume.as_deref(), false).await?;
        self.emit(Event::Commands(vec![SlashCommand {
            name: "clear".into(),
            description: "Clear the conversation and start a fresh Codex thread".into(),
            argument_hint: String::new(),
        }]));
        Ok(())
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
                self.rpc.request("thread/resume", params).await?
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
            self.pending.clear();
            self.files.clear();
            self.usage = Usage::default();
            self.output_total = None;
            self.last_text = None;
            self.last_error = None;
            self.proposed_plan = None;
            self.implement_plan = false;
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

    pub(super) async fn command(&mut self, cmd: Command) {
        match cmd {
            Command::Send(text, attachments) => self.send(text, attachments).await,
            Command::Steer(text, attachments) => self.steer(text, attachments).await,
            Command::Permission(id, decision) => self.respond(&id, decision),
            Command::Interrupt => {
                if let Some(turn) = &self.turn_id {
                    self.rpc.request_detached(
                        "turn/interrupt",
                        json!({"threadId": self.thread_id, "turnId": turn}),
                    );
                }
            }
            Command::Mode(m) => {
                self.mode = mode(&m).id.to_string();
                if std::mem::take(&mut self.implement_plan) && !self.thread_id.is_empty() {
                    self.emit(Event::ImplementationRequest {
                        text: IMPLEMENT_PLAN.into(),
                    });
                    self.send(IMPLEMENT_PLAN.into(), Vec::new()).await;
                }
            }
            Command::Model(m) => self.model = Some(m),
            Command::Effort(e, d) => {
                self.effort = e;
                self.default_effort = d;
            }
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
        self.last_text = None;
        self.last_error = None;
        self.proposed_plan = None;
        self.usage = Usage::default();
        self.output_total = None;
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
        if let Err(e) = self.rpc.request("turn/start", params).await {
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
