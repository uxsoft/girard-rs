//! [`Harness`] for OpenAI Codex, driven through `codex app-server` (JSON-RPC
//! over stdio). Codex threads, items and approvals are mapped onto the common
//! [`Event`] vocabulary using Claude Code's tool names (`Bash`, `Edit`, ...).

pub mod account;

use std::{
    collections::HashMap,
    path::PathBuf,
    sync::Arc,
};

use agent_core::{
    AgentProcess, Binding, ContentBlock, Event, EventStream, Harness, HarnessKind, McpServer,
    McpTransport, ModeInfo, PermissionDecision, PermissionRequest, ResultInfo, SpawnRequest,
    ToolResult, Usage, WireApi,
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
}

const MODES: [Mode; 3] = [
    Mode {
        id: "auto",
        label: "Auto",
        description: "Edit and run commands in the workspace; ask before anything outside it",
        approval: "on-request",
        sandbox: "workspace-write",
    },
    Mode {
        id: "read-only",
        label: "Read only",
        description: "Read files and answer questions; ask before any change",
        approval: "on-request",
        sandbox: "read-only",
    },
    Mode {
        id: "full-access",
        label: "Full access",
        description: "No sandbox and no approvals. Use with care",
        approval: "never",
        sandbox: "danger-full-access",
    },
];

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
            "plan" => "read-only",
            "bypassPermissions" | "bypass_permissions" => "full-access",
            _ => "auto",
        }
        .to_string()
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
            turn_id: None,
            mode: self.normalize_mode(&req.mode),
            model: req.model.clone(),
            pending: HashMap::new(),
            next_request: 0,
            files: HashMap::new(),
            usage: Usage::default(),
            last_text: None,
            last_error: None,
        };
        tokio::spawn(driver.run(req, Some(model_provider), incoming, cmd_rx));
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
            McpTransport::Stdio { command, args, env: vars } => {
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
    Permission(String, PermissionDecision),
    Interrupt,
    Mode(String),
    Model(String),
}

pub struct CodexProcess {
    rpc: Arc<RpcClient>,
    commands: mpsc::UnboundedSender<Command>,
}

impl AgentProcess for CodexProcess {
    fn send_user_message(&self, text: &str) {
        let _ = self.commands.send(Command::Send(text.to_string()));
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
}

struct Driver {
    rpc: Arc<RpcClient>,
    events: fmpsc::UnboundedSender<Event>,
    thread_id: String,
    turn_id: Option<String>,
    mode: String,
    model: Option<String>,
    pending: HashMap<String, Pending>,
    next_request: u64,
    /// fileChange item id → (paths, diff), for approvals.
    files: HashMap<String, Value>,
    usage: Usage,
    last_text: Option<String>,
    last_error: Option<String>,
}

impl Driver {
    fn emit(&self, event: Event) {
        let _ = self.events.unbounded_send(event);
    }

    async fn run(
        mut self,
        req: SpawnRequest,
        model_provider: Option<String>,
        mut incoming: mpsc::UnboundedReceiver<Incoming>,
        mut commands: mpsc::UnboundedReceiver<Command>,
    ) {
        if let Err(e) = self.start(&req, model_provider).await {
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

    async fn start(&mut self, req: &SpawnRequest, model_provider: Option<String>) -> Result<()> {
        account::initialize(&self.rpc).await?;
        let m = mode(&self.mode);
        let mut params = json!({
            "cwd": req.cwd,
            "model": self.model,
            "modelProvider": model_provider,
            "approvalPolicy": m.approval,
            "sandbox": m.sandbox,
        });
        let resp = match &req.resume {
            Some(id) => {
                params["threadId"] = json!(id);
                params["excludeTurns"] = json!(true);
                self.rpc.request("thread/resume", params).await?
            }
            None => self.rpc.request("thread/start", params).await?,
        };
        self.thread_id = resp["thread"]["id"].as_str().unwrap_or_default().to_string();
        if self.thread_id.is_empty() {
            bail!("Codex did not return a thread id");
        }
        let model = resp["model"].as_str().unwrap_or_default().to_string();
        self.emit(Event::Init {
            session_id: self.thread_id.clone(),
            model,
            cwd: req.cwd.display().to_string(),
            permission_mode: self.mode.clone(),
            tools: Vec::new(),
        });
        Ok(())
    }

    async fn command(&mut self, cmd: Command) {
        match cmd {
            Command::Send(text) => {
                if self.thread_id.is_empty() {
                    return;
                }
                self.last_text = None;
                self.last_error = None;
                self.usage = Usage::default();
                let m = mode(&self.mode);
                let params = json!({
                    "threadId": self.thread_id,
                    "input": [{"type": "text", "text": text, "text_elements": []}],
                    "model": self.model,
                    "approvalPolicy": m.approval,
                    "sandboxPolicy": sandbox_policy(m.sandbox),
                });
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
            Command::Permission(id, decision) => self.respond(&id, decision),
            Command::Interrupt => {
                if let Some(turn) = &self.turn_id {
                    self.rpc.request_detached(
                        "turn/interrupt",
                        json!({"threadId": self.thread_id, "turnId": turn}),
                    );
                }
            }
            Command::Mode(m) => self.mode = mode(&m).id.to_string(),
            Command::Model(m) => self.model = Some(m),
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
                    PermissionDecision::Deny { interrupt: true, .. } => "cancel",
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
                        map.push((text.clone(), q["id"].as_str().unwrap_or_default().to_string()));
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
                self.rpc
                    .respond_error(id, -32601, "not supported by Zedpilot");
            }
        }
    }

    fn notification(&mut self, method: &str, params: &Value) {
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
                let result = if is_error { error } else { self.last_text.take() };
                let usage = std::mem::take(&mut self.usage);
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
            }
            "thread/tokenUsage/updated" => {
                let t = &params["tokenUsage"]["last"];
                let cached = t["cachedInputTokens"].as_u64().unwrap_or(0);
                self.usage = Usage {
                    input_tokens: t["inputTokens"].as_u64().unwrap_or(0).saturating_sub(cached),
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
                if let Some(text) = item["text"].as_str() {
                    self.emit(Event::Assistant {
                        message_id: Some(id.to_string()),
                        parent_tool_use_id: None,
                        content: vec![ContentBlock::Text(text.to_string())],
                    });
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
        assert_eq!(h.normalize_mode("plan"), "read-only");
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
