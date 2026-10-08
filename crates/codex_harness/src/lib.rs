//! [`Harness`] for OpenAI Codex, driven through `codex app-server` (JSON-RPC
//! over stdio). Codex threads, items and approvals are mapped onto the common
//! [`Event`] vocabulary using Claude Code's tool names (`Bash`, `Edit`, ...).

pub mod account;

use std::{collections::HashMap, path::PathBuf, sync::Arc};

use agent_core::{
    AgentProcess, Binding, ContentBlock, Event, EventStream, Harness, HarnessKind, McpServer,
    McpTransport, ModeInfo, PermissionDecision, PermissionRequest, ResultInfo, SlashCommand,
    SpawnRequest, ToolResult, Usage, WireApi,
    rpc::{Incoming, RpcClient},
    secret_var, unique_keys,
};
use anyhow::{Result, bail};
use futures::channel::mpsc as fmpsc;
use serde_json::{Value, json};
use tokio::sync::mpsc;

pub use account::{Account, AppServer};

pub fn find_codex_binary() -> Option<PathBuf> {
    agent_core::find_tool("codex", "ZEDPILOT_CODEX_PATH")
}

/// Env var holding the gateway secret for the custom model provider.
const GATEWAY_KEY_ENV: &str = "ZEDPILOT_GATEWAY_KEY";
const PROVIDER_ID: &str = "zedpilot";

struct Mode {
    id: &'static str,
    label: &'static str,
    description: &'static str,
    approval: &'static str,
    sandbox: &'static str,
    /// Who answers approval requests: `user`, or Codex's own `auto_review`
    /// subagent.
    reviewer: &'static str,
    /// Codex collaboration mode: `default` or `plan`.
    collaboration: &'static str,
}

const MODES: [Mode; 4] = [
    Mode {
        id: "auto",
        label: "Auto",
        description: "Edit and run commands in the workspace; Codex reviews anything outside it",
        approval: "on-request",
        sandbox: "workspace-write",
        reviewer: "auto_review",
        collaboration: "default",
    },
    Mode {
        id: "plan",
        label: "Plan",
        description: "Explore and propose a plan for approval before making changes",
        approval: "on-request",
        sandbox: "read-only",
        reviewer: "user",
        collaboration: "plan",
    },
    Mode {
        id: "read-only",
        label: "Read only",
        description: "Read files and answer questions; ask before any change",
        approval: "on-request",
        sandbox: "read-only",
        reviewer: "user",
        collaboration: "default",
    },
    Mode {
        id: "full-access",
        label: "Full access",
        description: "No sandbox and no approvals. Use with care",
        approval: "never",
        sandbox: "danger-full-access",
        reviewer: "user",
        collaboration: "default",
    },
];

/// Sent after the user approves a plan, as Codex's own TUI does.
const IMPLEMENT_PLAN: &str = "Implement the plan.";

fn mode(id: &str) -> &'static Mode {
    MODES.iter().find(|m| m.id == id).unwrap_or(&MODES[0])
}

fn sandbox_policy(sandbox: &str) -> Value {
    match sandbox {
        "read-only" => json!({"type": "readOnly"}),
        "danger-full-access" => json!({"type": "dangerFullAccess"}),
        _ => json!({"type": "workspaceWrite"}),
    }
}

#[derive(Default)]
pub struct CodexHarness;

impl Harness for CodexHarness {
    fn kind(&self) -> HarnessKind {
        HarnessKind::Codex
    }

    fn binary(&self) -> Option<PathBuf> {
        find_codex_binary()
    }

    fn modes(&self) -> Vec<ModeInfo> {
        MODES
            .iter()
            .map(|m| ModeInfo::new(m.id, m.label, m.description))
            .collect()
    }

    fn normalize_mode(&self, mode: &str) -> String {
        match mode {
            m if MODES.iter().any(|x| x.id == m) => m,
            "bypassPermissions" | "bypass_permissions" => "full-access",
            _ => "auto",
        }
        .to_string()
    }

    fn plan_mode(&self) -> Option<String> {
        Some("plan".into())
    }

    fn spawn(&self, req: SpawnRequest) -> Result<(Box<dyn AgentProcess>, EventStream)> {
        let binary = self.binary().ok_or_else(|| {
            anyhow::anyhow!("Codex not found. Install it or set ZEDPILOT_CODEX_PATH.")
        })?;
        let mut config = Vec::new();
        let mut cmd_env = Vec::new();
        let model_provider = match &req.binding {
            Binding::Native => "openai".to_string(),
            Binding::Endpoint {
                base_url,
                api_key,
                wire,
                provider_name,
                ..
            } => {
                if *wire != WireApi::Responses {
                    bail!("Codex only speaks the OpenAI Responses API");
                }
                let p = format!("model_providers.{PROVIDER_ID}");
                config.push(format!("{p}.name={}", toml_str(provider_name)));
                config.push(format!("{p}.base_url={}", toml_str(base_url)));
                config.push(format!("{p}.env_key={}", toml_str(GATEWAY_KEY_ENV)));
                config.push(format!("{p}.wire_api=\"responses\""));
                if req.effort.is_some() {
                    config.push(format!(
                        "{p}.http_headers={{\"x-wisp-explicit-effort\"=\"true\"}}"
                    ));
                }
                cmd_env.push((GATEWAY_KEY_ENV.to_string(), api_key.clone()));
                PROVIDER_ID.to_string()
            }
        };
        let (mcp_config, mcp_env) = mcp_overrides(&req.mcp_servers);
        config.extend(mcp_config);
        cmd_env.extend(mcp_env);
        let mut cmd = account::command(&binary, &config);
        cmd.current_dir(&req.cwd);
        cmd.envs(req.env.iter().cloned()).envs(cmd_env);
        let (rpc, incoming) = RpcClient::spawn(cmd)?;
        let (events_tx, events_rx) = fmpsc::unbounded();
        let (cmd_tx, cmd_rx) = mpsc::unbounded_channel();
        let driver = Driver {
            rpc: rpc.clone(),
            events: events_tx,
            thread_id: String::new(),
            cwd: req.cwd.clone(),
            model_provider: Some(model_provider),
            turn_id: None,
            mode: self.normalize_mode(&req.mode),
            model: req.model.clone(),
            effort: req.effort.clone(),
            default_effort: req.default_effort.clone(),
            pending: HashMap::new(),
            next_request: 0,
            files: HashMap::new(),
            usage: Usage::default(),
            last_text: None,
            last_error: None,
            proposed_plan: None,
            implement_plan: false,
        };
        tokio::spawn(driver.run(req, incoming, cmd_rx));
        Ok((
            Box::new(CodexProcess {
                rpc,
                commands: cmd_tx,
            }),
            events_rx,
        ))
    }
}

fn toml_str(s: &str) -> String {
    serde_json::to_string(s).unwrap_or_default()
}

/// `-c` overrides adding `servers` to Codex's `mcp_servers`, and the
/// environment carrying their secret values. The overrides end up on the
/// command line, so they only name variables, never values: a stdio server's
/// env is forwarded by name with `env_vars`, an HTTP server's headers are read
/// from `env_http_headers` variables.
fn mcp_overrides(servers: &[McpServer]) -> (Vec<String>, Vec<(String, String)>) {
    let mut config = Vec::new();
    let mut env: Vec<(String, String)> = Vec::new();
    for (ix, (server, key)) in servers.iter().zip(unique_keys(servers)).enumerate() {
        let p = format!("mcp_servers.{key}");
        match &server.transport {
            McpTransport::Stdio {
                command,
                args,
                env: vars,
            } => {
                config.push(format!("{p}.command={}", toml_str(command)));
                config.push(format!("{p}.args={}", json!(args)));
                if !vars.is_empty() {
                    let names: Vec<&String> = vars.iter().map(|(name, _)| name).collect();
                    config.push(format!("{p}.env_vars={}", json!(names)));
                }
                for (name, value) in vars {
                    // Codex forwards variables under their own name, so two
                    // servers can't give the same one different values.
                    if env.iter().any(|(n, _)| n == name) {
                        tracing::warn!("MCP env var {name} is set by more than one server");
                    } else {
                        env.push((name.clone(), value.clone()));
                    }
                }
            }
            McpTransport::Http { url, headers } => {
                config.push(format!("{p}.url={}", toml_str(url)));
                if !headers.is_empty() {
                    let table: Vec<String> = headers
                        .iter()
                        .map(|(name, _)| {
                            format!("{} = {}", toml_str(name), toml_str(&secret_var(ix, name)))
                        })
                        .collect();
                    config.push(format!("{p}.env_http_headers={{ {} }}", table.join(", ")));
                }
                env.extend(server.secret_env(ix));
            }
        }
    }
    (config, env)
}

enum Command {
    Send(String),
    Steer(String),
    Permission(String, PermissionDecision),
    Interrupt,
    Mode(String),
    Model(String),
    Effort(Option<String>, Option<String>),
}

pub struct CodexProcess {
    rpc: Arc<RpcClient>,
    commands: mpsc::UnboundedSender<Command>,
}

impl AgentProcess for CodexProcess {
    fn send_user_message(&self, text: &str) {
        let _ = self.commands.send(Command::Send(text.to_string()));
    }

    fn steer(&self, text: &str) -> bool {
        let _ = self.commands.send(Command::Steer(text.to_string()));
        true
    }

    fn respond_permission(&self, request_id: &str, decision: PermissionDecision) {
        let _ = self
            .commands
            .send(Command::Permission(request_id.to_string(), decision));
    }

    fn interrupt(&self) {
        let _ = self.commands.send(Command::Interrupt);
    }

    fn set_mode(&self, mode: &str) {
        let _ = self.commands.send(Command::Mode(mode.to_string()));
    }

    fn set_model(&self, model: &str) -> bool {
        let _ = self.commands.send(Command::Model(model.to_string()));
        true
    }

    fn set_effort(&self, effort: Option<&str>, default: Option<&str>) -> bool {
        let _ = self.commands.send(Command::Effort(
            effort.map(str::to_string),
            default.map(str::to_string),
        ));
        true
    }

    fn kill(&self) {
        self.rpc.kill();
    }
}

impl Drop for CodexProcess {
    fn drop(&mut self) {
        self.rpc.kill();
    }
}

enum Pending {
    /// Command or file-change approval: answered with `{decision}`.
    Approval(Value),
    /// `item/tool/requestUserInput`: question text → question id.
    Questions(Value, Vec<(String, String)>),
    /// A proposed plan shown for approval. Codex has no request for it: the
    /// turn is already over, so approving starts the next one.
    Plan,
}

struct Driver {
    rpc: Arc<RpcClient>,
    events: fmpsc::UnboundedSender<Event>,
    thread_id: String,
    cwd: PathBuf,
    model_provider: Option<String>,
    turn_id: Option<String>,
    mode: String,
    model: Option<String>,
    effort: Option<String>,
    default_effort: Option<String>,
    pending: HashMap<String, Pending>,
    next_request: u64,
    /// fileChange item id → (paths, diff), for approvals.
    files: HashMap<String, Value>,
    usage: Usage,
    last_text: Option<String>,
    last_error: Option<String>,
    /// The plan proposed in this turn, offered for approval when it ends.
    proposed_plan: Option<String>,
    /// A plan was approved: implement it once the new mode is set.
    implement_plan: bool,
}

impl Driver {
    fn emit(&self, event: Event) {
        let _ = self.events.unbounded_send(event);
    }

    async fn run(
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

    async fn start(&mut self, req: &SpawnRequest) -> Result<()> {
        account::initialize(&self.rpc).await?;
        self.start_thread(req.resume.as_deref(), false).await?;
        self.emit(Event::Commands(vec![SlashCommand {
            name: "clear".into(),
            description: "Clear the conversation and start a fresh Codex thread".into(),
            argument_hint: String::new(),
        }]));
        Ok(())
    }

    async fn start_thread(&mut self, resume: Option<&str>, reset: bool) -> Result<()> {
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
        });
        Ok(())
    }

    async fn command(&mut self, cmd: Command) {
        match cmd {
            Command::Send(text) => self.send(text).await,
            Command::Steer(text) => self.steer(text).await,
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
                    self.send(IMPLEMENT_PLAN.into()).await;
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
    async fn steer(&mut self, text: String) {
        // Slash commands are client actions, never input to a running model.
        if text.trim() == "/clear" && self.turn_id.is_some() {
            self.emit(Event::ControlError {
                error: "Wait for the current turn to finish before clearing the conversation"
                    .into(),
            });
            return;
        }
        let Some(turn) = self.turn_id.clone() else {
            return self.send(text).await;
        };
        let params = json!({
            "threadId": self.thread_id,
            "expectedTurnId": turn,
            "input": [{"type": "text", "text": text, "text_elements": []}],
        });
        if let Err(e) = self.rpc.request("turn/steer", params).await {
            tracing::debug!("codex: steer failed, sending instead: {e:#}");
            self.send(text).await;
        }
    }

    async fn send(&mut self, text: String) {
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
        let m = mode(&self.mode);
        let effort = self.effort.as_ref().or(self.default_effort.as_ref());
        let mut params = json!({
            "threadId": self.thread_id,
            "input": [{"type": "text", "text": text, "text_elements": []}],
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

    fn respond(&mut self, request_id: &str, decision: PermissionDecision) {
        let Some(pending) = self.pending.remove(request_id) else {
            return;
        };
        match pending {
            Pending::Approval(id) => {
                let decision = match decision {
                    PermissionDecision::Allow { .. } => "accept",
                    PermissionDecision::AllowAlways { .. } => "acceptForSession",
                    PermissionDecision::Deny {
                        interrupt: true, ..
                    } => "cancel",
                    PermissionDecision::Deny { .. } => "decline",
                };
                self.rpc.respond(id, json!({"decision": decision}));
            }
            Pending::Questions(id, questions) => {
                let mut answers = serde_json::Map::new();
                if let PermissionDecision::Allow { updated_input } = &decision {
                    for (text, qid) in &questions {
                        if let Some(a) = updated_input["answers"][text].as_str() {
                            answers.insert(qid.clone(), json!({"answers": [a]}));
                        }
                    }
                }
                self.rpc.respond(id, json!({"answers": answers}));
            }
            // Approval is followed by the mode switch, which starts the
            // implementation in the new mode.
            Pending::Plan => {
                self.implement_plan = matches!(decision, PermissionDecision::Allow { .. });
            }
        }
    }

    fn request_id(&mut self) -> String {
        self.next_request += 1;
        format!("codex-{}", self.next_request)
    }

    fn handle(&mut self, msg: Incoming) {
        match msg {
            Incoming::Notification { method, params } => self.notification(&method, &params),
            Incoming::Request { id, method, params } => self.request(id, &method, params),
            Incoming::Closed { .. } => {}
        }
    }

    fn request(&mut self, id: Value, method: &str, params: Value) {
        match method {
            "item/commandExecution/requestApproval" => {
                let request_id = self.request_id();
                self.pending
                    .insert(request_id.clone(), Pending::Approval(id));
                self.emit(Event::PermissionRequest(PermissionRequest {
                    request_id,
                    tool_name: "Bash".into(),
                    tool_use_id: params["itemId"].as_str().map(str::to_string),
                    input: json!({"command": params["command"], "cwd": params["cwd"]}),
                    decision_reason: params["reason"].as_str().map(str::to_string),
                    blocked_path: None,
                    permission_suggestions: json!([{"type": "session"}]),
                }));
            }
            "item/fileChange/requestApproval" => {
                let request_id = self.request_id();
                self.pending
                    .insert(request_id.clone(), Pending::Approval(id));
                let item = params["itemId"].as_str().unwrap_or_default();
                let input = self
                    .files
                    .get(item)
                    .cloned()
                    .unwrap_or_else(|| json!({"file_path": params["grantRoot"]}));
                self.emit(Event::PermissionRequest(PermissionRequest {
                    request_id,
                    tool_name: "Edit".into(),
                    tool_use_id: Some(item.to_string()),
                    input,
                    decision_reason: params["reason"].as_str().map(str::to_string),
                    blocked_path: params["grantRoot"].as_str().map(str::to_string),
                    permission_suggestions: json!([{"type": "session"}]),
                }));
            }
            "item/tool/requestUserInput" => {
                let request_id = self.request_id();
                let mut map = Vec::new();
                let questions: Vec<Value> = params["questions"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .map(|q| {
                        let text = q["question"].as_str().unwrap_or_default().to_string();
                        map.push((
                            text.clone(),
                            q["id"].as_str().unwrap_or_default().to_string(),
                        ));
                        json!({
                            "question": text,
                            "header": q["header"],
                            "multiSelect": false,
                            "options": q["options"].as_array().cloned().unwrap_or_default(),
                        })
                    })
                    .collect();
                self.pending
                    .insert(request_id.clone(), Pending::Questions(id, map));
                self.emit(Event::PermissionRequest(PermissionRequest {
                    request_id,
                    tool_name: "AskUserQuestion".into(),
                    tool_use_id: params["itemId"].as_str().map(str::to_string),
                    input: json!({"questions": questions}),
                    decision_reason: None,
                    blocked_path: None,
                    permission_suggestions: Value::Null,
                }));
            }
            "mcpServer/elicitation/request" => {
                self.rpc.respond(id, json!({"action": "decline"}));
            }
            "item/permissions/requestApproval" => {
                self.rpc
                    .respond(id, json!({"permissions": {}, "scope": "turn"}));
            }
            _ => {
                tracing::debug!("codex: unsupported request {method}");
                self.rpc.respond_error(id, -32601, "not supported by Wisp");
            }
        }
    }

    fn notification(&mut self, method: &str, params: &Value) {
        // Notifications from the previous thread may still be queued when
        // /clear creates its replacement.
        if params["threadId"]
            .as_str()
            .is_some_and(|id| id != self.thread_id)
        {
            return;
        }
        match method {
            "turn/started" => {
                self.turn_id = params["turn"]["id"].as_str().map(str::to_string);
            }
            "turn/completed" => {
                self.turn_id = None;
                let turn = &params["turn"];
                let status = turn["status"].as_str().unwrap_or("completed");
                let error = turn["error"]["message"]
                    .as_str()
                    .map(str::to_string)
                    .or(self.last_error.take());
                let is_error = status == "failed";
                let result = if is_error {
                    error
                } else {
                    self.last_text.take()
                };
                let usage = std::mem::take(&mut self.usage);
                let plan = self.proposed_plan.take().filter(|_| !is_error);
                self.emit(Event::Result(ResultInfo {
                    subtype: match status {
                        "completed" => "success",
                        "interrupted" => "interrupted",
                        _ => "error_during_execution",
                    }
                    .into(),
                    is_error,
                    result,
                    duration_ms: turn["durationMs"].as_u64().unwrap_or(0),
                    num_turns: 1,
                    usage,
                }));
                // After the result, which cancels whatever is still pending.
                if let Some(plan) = plan {
                    let request_id = self.request_id();
                    self.pending.insert(request_id.clone(), Pending::Plan);
                    self.emit(Event::PermissionRequest(PermissionRequest {
                        request_id,
                        tool_name: "ExitPlanMode".into(),
                        tool_use_id: None,
                        input: json!({"plan": plan}),
                        decision_reason: None,
                        blocked_path: None,
                        permission_suggestions: Value::Null,
                    }));
                }
            }
            "thread/tokenUsage/updated" => {
                let t = &params["tokenUsage"]["last"];
                let cached = t["cachedInputTokens"].as_u64().unwrap_or(0);
                self.usage = Usage {
                    input_tokens: t["inputTokens"]
                        .as_u64()
                        .unwrap_or(0)
                        .saturating_sub(cached),
                    output_tokens: t["outputTokens"].as_u64().unwrap_or(0),
                    cache_read_input_tokens: cached,
                    cache_creation_input_tokens: 0,
                };
            }
            "error" => {
                let message = params["error"]["message"].as_str().unwrap_or("error");
                if params["willRetry"].as_bool() == Some(true) {
                    self.emit(Event::System {
                        subtype: "retry".into(),
                        raw: params.clone(),
                    });
                } else {
                    self.last_error = Some(message.to_string());
                }
            }
            "item/agentMessage/delta" => {
                if let Some(text) = params["delta"].as_str() {
                    self.emit(Event::TextDelta {
                        parent_tool_use_id: None,
                        text: text.to_string(),
                    });
                }
            }
            "item/reasoning/summaryTextDelta" => {
                if let Some(text) = params["delta"].as_str() {
                    self.emit(Event::ThinkingDelta {
                        parent_tool_use_id: None,
                        text: text.to_string(),
                    });
                }
            }
            "item/started" => self.item_started(&params["item"]),
            "item/completed" => self.item_completed(&params["item"]),
            _ => {}
        }
    }

    fn tool_use(&self, id: &str, name: &str, input: Value) {
        self.emit(Event::Assistant {
            message_id: None,
            parent_tool_use_id: None,
            content: vec![ContentBlock::ToolUse {
                id: id.to_string(),
                name: name.to_string(),
                input,
            }],
        });
    }

    fn tool_result(&self, id: &str, content: String, is_error: bool) {
        self.emit(Event::ToolResults {
            parent_tool_use_id: None,
            results: vec![ToolResult {
                tool_use_id: id.to_string(),
                content,
                images: Vec::new(),
                is_error,
            }],
        });
    }

    fn item_started(&mut self, item: &Value) {
        let id = item["id"].as_str().unwrap_or_default();
        match item["type"].as_str().unwrap_or_default() {
            "agentMessage" => self.emit(Event::MessageStart {
                parent_tool_use_id: None,
            }),
            "commandExecution" => self.tool_use(
                id,
                "Bash",
                json!({"command": item["command"], "cwd": item["cwd"]}),
            ),
            "fileChange" => {
                let input = file_change_input(item);
                self.files.insert(id.to_string(), input.clone());
                self.tool_use(id, "Edit", input);
            }
            "mcpToolCall" => self.tool_use(
                id,
                &format!(
                    "mcp__{}__{}",
                    item["server"].as_str().unwrap_or("mcp"),
                    item["tool"].as_str().unwrap_or("tool")
                ),
                item["arguments"].clone(),
            ),
            "dynamicToolCall" => self.tool_use(
                id,
                item["tool"].as_str().unwrap_or("tool"),
                item["arguments"].clone(),
            ),
            "webSearch" => self.tool_use(id, "WebSearch", json!({"query": item["query"]})),
            _ => {}
        }
    }

    fn item_completed(&mut self, item: &Value) {
        let id = item["id"].as_str().unwrap_or_default();
        let status = item["status"].as_str().unwrap_or_default();
        let failed = matches!(status, "failed" | "declined");
        match item["type"].as_str().unwrap_or_default() {
            "agentMessage" => {
                let text = item["text"].as_str().unwrap_or_default().to_string();
                self.last_text = Some(text.clone());
                self.emit(Event::Assistant {
                    message_id: Some(id.to_string()),
                    parent_tool_use_id: None,
                    content: vec![ContentBlock::Text(text)],
                });
            }
            "reasoning" => {
                let text = join_text(&item["summary"]);
                if !text.trim().is_empty() {
                    self.emit(Event::Assistant {
                        message_id: Some(id.to_string()),
                        parent_tool_use_id: None,
                        content: vec![ContentBlock::Thinking(text)],
                    });
                }
            }
            "plan" => {
                if let Some(text) = item["text"].as_str().filter(|t| !t.trim().is_empty()) {
                    self.proposed_plan = Some(text.to_string());
                }
            }
            "commandExecution" => {
                let output = item["aggregatedOutput"].as_str().unwrap_or_default();
                let code = item["exitCode"].as_i64();
                let content = match (status, code) {
                    ("declined", _) => "Declined".to_string(),
                    (_, Some(c)) if c != 0 => format!("{output}\n[exit code {c}]"),
                    _ => output.to_string(),
                };
                self.tool_result(id, content, failed || code.is_some_and(|c| c != 0));
            }
            "fileChange" => {
                self.files.remove(id);
                let content = match status {
                    "declined" => "Declined".to_string(),
                    _ => file_change_input(item)["diff"]
                        .as_str()
                        .unwrap_or_default()
                        .to_string(),
                };
                self.tool_result(id, content, failed);
            }
            "mcpToolCall" | "dynamicToolCall" => {
                let content = item["error"]["message"]
                    .as_str()
                    .map(str::to_string)
                    .unwrap_or_else(|| {
                        let r = &item["result"];
                        let text = join_text(&r["content"]);
                        if text.is_empty() && !r.is_null() {
                            r.to_string()
                        } else {
                            text
                        }
                    });
                self.tool_result(id, content, failed || !item["error"].is_null());
            }
            "webSearch" => self.tool_result(id, String::new(), false),
            "contextCompaction" => self.emit(Event::System {
                subtype: "compact_boundary".into(),
                raw: item.clone(),
            }),
            _ => {}
        }
    }
}

fn join_text(v: &Value) -> String {
    v.as_array()
        .into_iter()
        .flatten()
        .filter_map(|p| p.as_str().or_else(|| p["text"].as_str()))
        .collect::<Vec<_>>()
        .join("\n")
}

fn file_change_input(item: &Value) -> Value {
    let changes = item["changes"].as_array().cloned().unwrap_or_default();
    let paths: Vec<&str> = changes.iter().filter_map(|c| c["path"].as_str()).collect();
    let diff = changes
        .iter()
        .filter_map(|c| c["diff"].as_str())
        .collect::<Vec<_>>()
        .join("\n");
    json!({"file_path": paths.join(", "), "diff": diff})
}

#[cfg(test)]
mod tests {

    #[tokio::test]
    async fn effort_is_sent_in_plan_and_execution_and_default_clears_override() {
        let script = r#"
            for id in 1 2 3; do
                read -r line
                printf '{"method":"captured","params":%s}\n' "$line"
                printf '{"id":%s,"result":{}}\n' "$id"
            done
        "#;
        let (mut driver, _events, mut incoming) = test_driver(script);
        driver
            .command(Command::Effort(Some("high".into()), Some("medium".into())))
            .await;
        for mode in ["plan", "auto"] {
            driver.mode = mode.into();
            driver.send("Continue".into()).await;
            let req = captured_request(&mut incoming).await;
            assert_eq!(req["params"]["effort"], "high");
            assert_eq!(
                req["params"]["collaborationMode"]["settings"]["reasoning_effort"],
                "high"
            );
        }
        driver
            .command(Command::Effort(None, Some("medium".into())))
            .await;
        driver.send("Use default".into()).await;
        let req = captured_request(&mut incoming).await;
        assert_eq!(req["params"]["effort"], "medium");
        assert_eq!(
            req["params"]["collaborationMode"]["settings"]["reasoning_effort"],
            "medium"
        );
        driver.rpc.kill();
    }

    use futures::{FutureExt, StreamExt};

    fn test_driver(script: &str) -> (Driver, EventStream, mpsc::UnboundedReceiver<Incoming>) {
        let mut command = tokio::process::Command::new("sh");
        command.arg("-c").arg(script);
        let (rpc, incoming) = RpcClient::spawn(command).unwrap();
        let (events, stream) = fmpsc::unbounded();
        let driver = Driver {
            rpc,
            events,
            thread_id: "old-thread".into(),
            cwd: PathBuf::from("/workspace/project"),
            model_provider: Some("custom-provider".into()),
            turn_id: None,
            mode: "plan".into(),
            model: Some("selected-model".into()),
            effort: None,
            default_effort: Some("medium".into()),
            pending: HashMap::new(),
            next_request: 0,
            files: HashMap::new(),
            usage: Usage::default(),
            last_text: None,
            last_error: None,
            proposed_plan: None,
            implement_plan: false,
        };
        (driver, stream, incoming)
    }

    async fn captured_request(incoming: &mut mpsc::UnboundedReceiver<Incoming>) -> Value {
        match incoming.recv().await.unwrap() {
            Incoming::Notification { method, params } => {
                assert_eq!(method, "captured");
                params
            }
            other => panic!("expected captured request, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn plan_approval_exposes_the_exact_generated_prompt_once() {
        let script = r#"
            read -r line
            printf '{"method":"captured","params":%s}\n' "$line"
            echo '{"id":1,"result":{}}'
        "#;
        let (mut driver, mut events, mut incoming) = test_driver(script);
        driver.pending.insert("plan".into(), Pending::Plan);
        driver.respond(
            "plan",
            PermissionDecision::Allow {
                updated_input: json!({}),
            },
        );
        driver.command(Command::Mode("auto".into())).await;
        let request = captured_request(&mut incoming).await;
        let Event::ImplementationRequest { text } = events.next().await.unwrap() else {
            panic!("missing implementation prompt event");
        };
        assert_eq!(text, IMPLEMENT_PLAN);
        assert_eq!(request["method"], "turn/start");
        assert_eq!(request["params"]["input"][0]["text"], text);
        assert_eq!(request["params"]["collaborationMode"]["mode"], "default");
        driver.command(Command::Mode("auto".into())).await;
        assert!(!driver.implement_plan);
        assert!(events.next().now_or_never().is_none());
        driver.rpc.kill();
    }

    #[tokio::test]
    async fn clear_starts_a_fresh_thread_and_followups_use_it() {
        // Capture the actual wire requests, without a model or Codex install.
        let script = r#"
            read -r line
            printf '{"method":"captured","params":%s}\n' "$line"
            echo '{"id":1,"result":{"thread":{"id":"fresh-thread"},"model":"selected-model"}}'
            read -r line
            printf '{"method":"captured","params":%s}\n' "$line"
            echo '{"id":2,"result":{}}'
        "#;
        let (mut driver, mut events, mut incoming) = test_driver(script);
        driver.pending.insert("plan-approval".into(), Pending::Plan);
        driver.proposed_plan = Some("old plan".into());
        driver.implement_plan = true;
        driver
            .files
            .insert("old-file".into(), json!({"diff": "old"}));
        driver.last_text = Some("old response".into());
        driver.usage.input_tokens = 123;

        driver.send(" /clear\n".into()).await;
        let request = captured_request(&mut incoming).await;
        assert_eq!(request["method"], "thread/start");
        assert_eq!(request["params"]["cwd"], "/workspace/project");
        assert_eq!(request["params"]["modelProvider"], "custom-provider");
        assert_eq!(request["params"]["model"], "selected-model");
        assert_eq!(request["params"]["sandbox"], "read-only");
        assert!(request["params"].get("threadId").is_none());
        assert!(matches!(
            events.next().await,
            Some(Event::ConversationReset)
        ));
        match events.next().await.unwrap() {
            Event::Init {
                session_id,
                permission_mode,
                ..
            } => {
                assert_eq!(session_id, "fresh-thread");
                assert_eq!(permission_mode, "plan");
            }
            other => panic!("expected init, got {other:?}"),
        }
        match events.next().await.unwrap() {
            Event::Result(info) => {
                assert!(!info.is_error);
                assert_eq!(info.num_turns, 0);
            }
            other => panic!("expected result, got {other:?}"),
        }
        assert!(driver.pending.is_empty());
        assert!(driver.files.is_empty());
        assert!(driver.proposed_plan.is_none());
        assert!(!driver.implement_plan);
        assert!(driver.last_text.is_none());
        assert_eq!(driver.usage.input_tokens, 0);

        driver.notification(
            "turn/started",
            &json!({"threadId": "old-thread", "turn": {"id": "old-turn"}}),
        );
        assert!(driver.turn_id.is_none());
        driver.send("new question".into()).await;
        let followup = captured_request(&mut incoming).await;
        assert_eq!(followup["method"], "turn/start");
        assert_eq!(followup["params"]["threadId"], "fresh-thread");
        assert_eq!(followup["params"]["input"][0]["text"], "new question");
        driver.rpc.kill();
    }

    #[tokio::test]
    async fn failed_clear_preserves_the_existing_thread() {
        let script =
            r#"read -r line; echo '{"id":1,"error":{"code":-1,"message":"cannot start thread"}}'"#;
        let (mut driver, mut events, _) = test_driver(script);
        driver.last_text = Some("keep this response".into());
        driver.send("/clear".into()).await;
        assert_eq!(driver.thread_id, "old-thread");
        assert_eq!(driver.last_text.as_deref(), Some("keep this response"));
        match events.next().await.unwrap() {
            Event::Result(info) => {
                assert!(info.is_error);
                assert!(info.result.unwrap().contains("cannot start thread"));
            }
            other => panic!("expected error without resetting the transcript, got {other:?}"),
        }
        driver.rpc.kill();
    }

    #[test]
    fn mcp_overrides_keep_secrets_off_the_command_line() {
        use agent_core::{McpServer, McpTransport};
        let servers = [
            McpServer {
                name: "GitHub".into(),
                transport: McpTransport::Stdio {
                    command: "npx".into(),
                    args: vec!["-y".into(), "@x/github".into()],
                    env: vec![("GITHUB_TOKEN".into(), "ghp_secret".into())],
                },
            },
            McpServer {
                name: "docs".into(),
                transport: McpTransport::Http {
                    url: "https://mcp.example.com".into(),
                    headers: vec![("Authorization".into(), "Bearer tok_secret".into())],
                },
            },
        ];
        let (config, env) = super::mcp_overrides(&servers);
        assert_eq!(
            config,
            [
                r#"mcp_servers.github.command="npx""#,
                r#"mcp_servers.github.args=["-y","@x/github"]"#,
                r#"mcp_servers.github.env_vars=["GITHUB_TOKEN"]"#,
                r#"mcp_servers.docs.url="https://mcp.example.com""#,
                r#"mcp_servers.docs.env_http_headers={ "Authorization" = "ZP_MCP_1_AUTHORIZATION" }"#,
            ]
        );
        assert!(config.iter().all(|c| !c.contains("secret")));
        assert_eq!(
            env,
            [
                ("GITHUB_TOKEN".to_string(), "ghp_secret".to_string()),
                (
                    "ZP_MCP_1_AUTHORIZATION".to_string(),
                    "Bearer tok_secret".to_string()
                ),
            ]
        );
    }

    use super::*;

    #[test]
    fn normalizes_modes() {
        let h = CodexHarness;
        assert_eq!(h.normalize_mode("full-access"), "full-access");
        assert_eq!(h.normalize_mode("plan"), "plan");
        assert_eq!(h.normalize_mode("manual"), "auto");
        assert_eq!(h.default_mode(), "auto");
    }

    #[test]
    fn summarizes_file_changes() {
        let item = json!({"changes": [
            {"path": "a.rs", "kind": {"type": "update"}, "diff": "-a\n+b"},
            {"path": "b.rs", "kind": {"type": "add"}, "diff": "+c"}
        ]});
        let input = file_change_input(&item);
        assert_eq!(input["file_path"], "a.rs, b.rs");
        assert_eq!(input["diff"], "-a\n+b\n+c");
    }
}
