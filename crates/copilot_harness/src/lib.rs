//! [`Harness`] for the GitHub Copilot CLI, driven through the Agent Client
//! Protocol (`copilot --acp --stdio`). ACP tool kinds are mapped onto Claude
//! Code's tool names so the chat view renders them the same way.

mod models;
pub use models::model_efforts;

use std::{collections::HashMap, path::PathBuf, sync::Arc, time::Instant};

use agent_core::{
    AgentProcess, Binding, ContentBlock, Event, EventStream, Harness, HarnessKind, ImageData,
    McpServer, McpTransport, ModeInfo, PermissionDecision, PermissionRequest, ResultInfo,
    SlashCommand, SpawnRequest, ToolResult, Usage, WireApi,
    rpc::{Incoming, RpcClient},
    unique_keys,
};
use anyhow::{Result, bail};
use futures::channel::mpsc as fmpsc;
use serde_json::{Value, json};
use tokio::sync::mpsc;

pub fn find_copilot_binary() -> Option<PathBuf> {
    agent_core::find_tool("copilot", "ZEDPILOT_COPILOT_PATH")
}

const MODE_URI: &str = "https://agentclientprotocol.com/protocol/session-modes#";

const MODES: [(&str, &str, &str); 3] = [
    (
        "agent",
        "Agent",
        "Ask before running commands or editing files",
    ),
    ("plan", "Plan", "Plan multi-step work before making changes"),
    (
        "autopilot",
        "Autopilot",
        "Allow everything and run until the task is done (experimental)",
    ),
];

#[derive(Default)]
pub struct CopilotHarness;

impl Harness for CopilotHarness {
    fn kind(&self) -> HarnessKind {
        HarnessKind::CopilotCli
    }

    fn binary(&self) -> Option<PathBuf> {
        find_copilot_binary()
    }

    fn modes(&self) -> Vec<ModeInfo> {
        MODES
            .iter()
            .map(|(id, label, description)| ModeInfo::new(id, label, description))
            .collect()
    }

    fn normalize_mode(&self, mode: &str) -> String {
        let mode = mode.strip_prefix(MODE_URI).unwrap_or(mode);
        match mode {
            m if MODES.iter().any(|(id, ..)| *id == m) => m,
            "bypassPermissions" | "full-access" => "autopilot",
            _ => "agent",
        }
        .to_string()
    }

    fn plan_mode(&self) -> Option<String> {
        Some("plan".into())
    }

    fn spawn(&self, req: SpawnRequest) -> Result<(Box<dyn AgentProcess>, EventStream)> {
        let binary = self.binary().ok_or_else(|| {
            anyhow::anyhow!("Copilot CLI not found. Install it or set ZEDPILOT_COPILOT_PATH.")
        })?;
        let cmd = launch_command(binary, &req)?;
        let (rpc, incoming) = RpcClient::spawn(cmd)?;
        let (events_tx, events_rx) = fmpsc::unbounded();
        let (cmd_tx, cmd_rx) = mpsc::unbounded_channel();
        let driver = Driver {
            rpc: rpc.clone(),
            events: events_tx,
            commands: cmd_tx.clone(),
            session_id: String::new(),
            mode: self.normalize_mode(&req.mode),
            loading: false,
            pending: HashMap::new(),
            next_request: 0,
            tools: HashMap::new(),
            turn_started: None,
            last_text: String::new(),
            in_message: false,
        };
        tokio::spawn(driver.run(req, incoming, cmd_rx));
        Ok((
            Box::new(CopilotProcess {
                rpc,
                commands: cmd_tx,
            }),
            events_rx,
        ))
    }
}

fn launch_command(binary: PathBuf, req: &SpawnRequest) -> Result<tokio::process::Command> {
    let mut cmd = tokio::process::Command::new(binary);
    cmd.args(["--acp", "--stdio"])
        .current_dir(&req.cwd)
        .envs(req.env.iter().cloned());
    // Effort is validated at startup, before ACP session/set_model can run.
    if let Some(model) = &req.model {
        cmd.args(["--model", model]);
    }
    if let Some(effort) = req.effort.as_ref().or(req.default_effort.as_ref()) {
        cmd.args(["--reasoning-effort", effort]);
    }
    match &req.binding {
        Binding::Native => {}
        Binding::Endpoint {
            base_url,
            api_key,
            wire,
            ..
        } => {
            let wire = match wire {
                WireApi::ChatCompletions => "completions",
                WireApi::Responses => "responses",
                WireApi::Messages => bail!("Copilot CLI can't use an Anthropic endpoint"),
            };
            cmd.env("COPILOT_PROVIDER_BASE_URL", base_url)
                .env("COPILOT_PROVIDER_TYPE", "openai")
                .env("COPILOT_PROVIDER_API_KEY", api_key)
                .env("COPILOT_PROVIDER_WIRE_API", wire);
            if let Some(model) = &req.model {
                cmd.env("COPILOT_MODEL", model);
            }
        }
    }
    Ok(cmd)
}

enum Command {
    Send(String),
    Permission(String, PermissionDecision),
    Interrupt,
    Mode(String),
    Model(String),
    PromptDone(Result<Value>),
}

pub struct CopilotProcess {
    rpc: Arc<RpcClient>,
    commands: mpsc::UnboundedSender<Command>,
}

impl AgentProcess for CopilotProcess {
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

impl Drop for CopilotProcess {
    fn drop(&mut self) {
        self.rpc.kill();
    }
}

struct Driver {
    rpc: Arc<RpcClient>,
    events: fmpsc::UnboundedSender<Event>,
    commands: mpsc::UnboundedSender<Command>,
    session_id: String,
    mode: String,
    /// `session/load` replays the conversation; the UI already has it.
    loading: bool,
    /// Our request id → (JSON-RPC id, options).
    pending: HashMap<String, (Value, Vec<Value>)>,
    next_request: u64,
    /// Tool call id → mapped tool name, for updates.
    tools: HashMap<String, String>,
    turn_started: Option<Instant>,
    last_text: String,
    in_message: bool,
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
        // Notifications that arrive while we wait on start-up requests are
        // handled in order by `start` itself.
        let started = self.start(&req, &mut incoming).await;
        if let Err(e) = started {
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
                Some(cmd) = commands.recv() => self.command(cmd),
            }
        }
    }

    /// Runs `fut` while still dispatching incoming messages.
    async fn call(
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
                    Some(msg) => self.handle(msg),
                },
            }
        }
    }

    async fn start(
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
        let http = init["agentCapabilities"]["mcpCapabilities"]["http"].as_bool() == Some(true);
        let mcp_servers = acp_mcp_servers(&req.mcp_servers, http);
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
        });
        Ok(())
    }

    fn command(&mut self, cmd: Command) {
        match cmd {
            Command::Send(text) => {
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
                    "prompt": [{"type": "text", "text": text}],
                });
                tokio::spawn(async move {
                    let r = rpc.request("session/prompt", params).await;
                    let _ = tx.send(Command::PromptDone(r));
                });
            }
            Command::PromptDone(r) => self.finish_turn(r),
            Command::Permission(id, decision) => self.respond(&id, decision),
            Command::Interrupt => {
                self.rpc
                    .notify("session/cancel", json!({"sessionId": self.session_id}));
            }
            Command::Mode(mode) => {
                self.mode = CopilotHarness.normalize_mode(&mode);
                self.rpc.request_detached(
                    "session/set_mode",
                    json!({"sessionId": self.session_id, "modeId": format!("{MODE_URI}{}", self.mode)}),
                );
            }
            Command::Model(model) => {
                self.rpc.request_detached(
                    "session/set_model",
                    json!({"sessionId": self.session_id, "modelId": model}),
                );
            }
        }
    }

    fn finish_turn(&mut self, r: Result<Value>) {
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

    fn respond(&mut self, request_id: &str, decision: PermissionDecision) {
        let Some((id, options)) = self.pending.remove(request_id) else {
            return;
        };
        let pick = |kinds: &[&str]| {
            kinds.iter().find_map(|k| {
                options
                    .iter()
                    .find(|o| o["kind"] == *k)
                    .and_then(|o| o["optionId"].as_str())
                    .map(str::to_string)
            })
        };
        let (option, cancel) = match &decision {
            PermissionDecision::Allow { .. } => (pick(&["allow_once", "allow_always"]), false),
            PermissionDecision::AllowAlways { .. } => {
                (pick(&["allow_always", "allow_once"]), false)
            }
            PermissionDecision::Deny { interrupt, .. } => {
                (pick(&["reject_once", "reject_always"]), *interrupt)
            }
        };
        let outcome = match option {
            Some(id) => json!({"outcome": "selected", "optionId": id}),
            None => json!({"outcome": "cancelled"}),
        };
        self.rpc.respond(id, json!({"outcome": outcome}));
        if cancel {
            self.rpc
                .notify("session/cancel", json!({"sessionId": self.session_id}));
        }
    }

    fn handle(&mut self, msg: Incoming) {
        match msg {
            Incoming::Notification { method, params } if method == "session/update" => {
                if !self.loading {
                    self.update(&params["update"]);
                }
            }
            Incoming::Request { id, method, params } if method == "session/request_permission" => {
                self.next_request += 1;
                let request_id = format!("acp-{}", self.next_request);
                let call = &params["toolCall"];
                let (name, input) = map_tool(call);
                let options = params["options"].as_array().cloned().unwrap_or_default();
                let can_always = options.iter().any(|o| o["kind"] == "allow_always");
                self.pending.insert(request_id.clone(), (id, options));
                self.emit(Event::PermissionRequest(PermissionRequest {
                    request_id,
                    tool_name: name,
                    tool_use_id: call["toolCallId"].as_str().map(str::to_string),
                    input,
                    decision_reason: call["title"].as_str().map(str::to_string),
                    blocked_path: None,
                    permission_suggestions: if can_always {
                        json!([{"type": "always"}])
                    } else {
                        Value::Null
                    },
                }));
            }
            Incoming::Request { id, method, .. } => {
                tracing::debug!("copilot acp: unsupported request {method}");
                self.rpc.respond_error(id, -32601, "not supported by Wisp");
            }
            _ => {}
        }
    }

    fn update(&mut self, u: &Value) {
        match u["sessionUpdate"].as_str().unwrap_or_default() {
            "agent_message_chunk" => {
                if let Some(text) = u["content"]["text"].as_str() {
                    if !self.in_message {
                        self.in_message = true;
                        self.last_text.clear();
                    }
                    self.last_text.push_str(text);
                    self.emit(Event::TextDelta {
                        parent_tool_use_id: None,
                        text: text.to_string(),
                    });
                }
            }
            "agent_thought_chunk" => {
                if let Some(text) = u["content"]["text"].as_str() {
                    self.emit(Event::ThinkingDelta {
                        parent_tool_use_id: None,
                        text: text.to_string(),
                    });
                }
            }
            "tool_call" => {
                let id = u["toolCallId"].as_str().unwrap_or_default().to_string();
                let (name, input) = map_tool(u);
                self.in_message = false;
                self.emit(Event::MessageStart {
                    parent_tool_use_id: None,
                });
                self.tools.insert(id.clone(), name.clone());
                self.emit(Event::Assistant {
                    message_id: None,
                    parent_tool_use_id: None,
                    content: vec![ContentBlock::ToolUse { id, name, input }],
                });
                if matches!(u["status"].as_str(), Some("completed" | "failed")) {
                    self.tool_done(u);
                }
            }
            "tool_call_update" => {
                if matches!(u["status"].as_str(), Some("completed" | "failed")) {
                    self.tool_done(u);
                }
            }
            "available_commands_update" => {
                let commands = u["availableCommands"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|c| {
                        Some(SlashCommand {
                            name: c["name"].as_str()?.to_string(),
                            description: c["description"].as_str().unwrap_or_default().into(),
                            argument_hint: c["input"]["hint"].as_str().unwrap_or_default().into(),
                        })
                    })
                    .collect();
                self.emit(Event::Commands(commands));
            }
            "current_mode_update" => {
                if let Some(mode) = u["currentModeId"].as_str() {
                    let mode = CopilotHarness.normalize_mode(mode);
                    if mode != self.mode {
                        self.mode = mode.clone();
                        self.emit(Event::ModeChanged { mode });
                    }
                }
            }
            "config_option_update" => {
                if let Some(mode) = current_mode(u)
                    && mode != self.mode
                {
                    self.mode = mode.clone();
                    self.emit(Event::ModeChanged { mode });
                }
            }
            _ => {}
        }
    }

    fn tool_done(&mut self, u: &Value) {
        let id = u["toolCallId"].as_str().unwrap_or_default().to_string();
        let failed = u["status"] == "failed";
        let mut content = tool_content(&u["content"]);
        if content.is_empty() {
            content = u["rawOutput"]["content"]
                .as_str()
                .map(str::to_string)
                .unwrap_or_default();
        }
        self.emit(Event::ToolResults {
            parent_tool_use_id: None,
            results: vec![ToolResult {
                tool_use_id: id,
                content,
                images: tool_images(&u["content"]),
                is_error: failed,
            }],
        });
    }
}

/// The mode id from a `configOptions` list.
fn current_mode(v: &Value) -> Option<String> {
    v["configOptions"]
        .as_array()?
        .iter()
        .find(|o| o["id"] == "mode")?["currentValue"]
        .as_str()
        .map(|m| CopilotHarness.normalize_mode(m))
}

/// `servers` as ACP `McpServer`s. Values travel over the stdin pipe, so they
/// never reach the command line or disk. HTTP servers are dropped unless the
/// agent says it supports them.
fn acp_mcp_servers(servers: &[McpServer], http: bool) -> Vec<Value> {
    let pairs = |values: &[(String, String)]| -> Vec<Value> {
        values
            .iter()
            .map(|(name, value)| json!({"name": name, "value": value}))
            .collect()
    };
    servers
        .iter()
        .zip(unique_keys(servers))
        .filter_map(|(server, name)| match &server.transport {
            McpTransport::Stdio { command, args, env } => Some(json!({
                "name": name,
                "command": command,
                "args": args,
                "env": pairs(env),
            })),
            McpTransport::Http { url, headers } if http => Some(json!({
                "type": "http",
                "name": name,
                "url": url,
                "headers": pairs(headers),
            })),
            McpTransport::Http { .. } => {
                tracing::warn!("Copilot CLI doesn't support HTTP MCP servers; skipping {name}");
                None
            }
        })
        .collect()
}

/// The images among a tool call's ACP content blocks.
fn tool_images(content: &Value) -> Vec<ImageData> {
    content
        .as_array()
        .into_iter()
        .flatten()
        .filter(|c| c["type"] == "content" && c["content"]["type"] == "image")
        .filter_map(|c| {
            Some(ImageData {
                media_type: c["content"]["mimeType"].as_str()?.to_string(),
                data: c["content"]["data"].as_str()?.to_string(),
            })
        })
        .collect()
}

fn tool_content(content: &Value) -> String {
    content
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|c| match c["type"].as_str()? {
            "content" => c["content"]["text"].as_str().map(str::to_string),
            "diff" => Some(format!(
                "{}\n{}",
                c["path"].as_str().unwrap_or_default(),
                c["newText"].as_str().unwrap_or_default()
            )),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// Maps an ACP tool call onto a Claude Code tool name and input.
fn map_tool(call: &Value) -> (String, Value) {
    let raw = &call["rawInput"];
    let mut input = if raw.is_object() {
        raw.clone()
    } else {
        json!({})
    };
    let path = raw["path"]
        .as_str()
        .or_else(|| raw["file_path"].as_str())
        .or_else(|| call["locations"][0]["path"].as_str())
        .map(str::to_string);
    let title = call["title"].as_str().unwrap_or("Tool").to_string();
    let name = match call["kind"].as_str().unwrap_or_default() {
        "execute" => "Bash",
        "edit" | "delete" | "move" => "Edit",
        "read" => "Read",
        "search" => "Grep",
        "fetch" => "WebFetch",
        _ => return (title, input),
    };
    if let Some(path) = path
        && input["file_path"].is_null()
    {
        input["file_path"] = json!(path);
    }
    if name == "Grep" && input["pattern"].is_null() {
        input["pattern"] = raw["query"].clone();
    }
    (name.to_string(), input)
}

#[cfg(test)]
mod tests {
    #[test]
    fn launch_effort_is_explicit_and_default_overrides_resumed_effort() {
        let mut req = SpawnRequest {
            cwd: "/workspace".into(),
            model: Some("model".into()),
            mode: "auto".into(),
            resume: Some("saved-session".into()),
            binding: Binding::Native,
            runtime_dir: "/tmp".into(),
            env: vec![],
            mcp_servers: vec![],
            effort: Some("high".into()),
            default_effort: Some("low".into()),
        };
        let args = |req: &SpawnRequest| {
            launch_command("copilot".into(), req)
                .unwrap()
                .as_std()
                .get_args()
                .map(|s| s.to_string_lossy().to_string())
                .collect::<Vec<_>>()
        };
        assert!(
            args(&req)
                .windows(2)
                .any(|w| w == ["--reasoning-effort", "high"])
        );
        assert!(args(&req).windows(2).any(|w| w == ["--model", "model"]));
        req.effort = None;
        assert!(
            args(&req)
                .windows(2)
                .any(|w| w == ["--reasoning-effort", "low"])
        );
        req.default_effort = None;
        assert!(!args(&req).iter().any(|a| a == "--reasoning-effort"));
    }

    use super::*;

    #[test]
    fn maps_tools() {
        let (name, input) = map_tool(&json!({
            "kind": "execute", "title": "Run", "rawInput": {"command": "ls"}
        }));
        assert_eq!(name, "Bash");
        assert_eq!(input["command"], "ls");
        let (name, input) = map_tool(&json!({
            "kind": "edit", "title": "Edit", "rawInput": {"path": "/a.rs"}
        }));
        assert_eq!(name, "Edit");
        assert_eq!(input["file_path"], "/a.rs");
        let (name, _) = map_tool(&json!({"kind": "think", "title": "Thinking"}));
        assert_eq!(name, "Thinking");
    }

    #[test]
    fn normalizes_modes() {
        let h = CopilotHarness;
        assert_eq!(h.normalize_mode(&format!("{MODE_URI}plan")), "plan");
        assert_eq!(h.normalize_mode("acceptEdits"), "agent");
        assert_eq!(h.normalize_mode("full-access"), "autopilot");
        assert_eq!(
            current_mode(
                &json!({"configOptions": [{"id": "mode", "currentValue": format!("{MODE_URI}autopilot")}]})
            ),
            Some("autopilot".into())
        );
    }

    #[test]
    fn joins_tool_content() {
        let c = json!([
            {"type": "content", "content": {"type": "text", "text": "out"}},
            {"type": "diff", "path": "a", "newText": "b"}
        ]);
        assert_eq!(tool_content(&c), "out\na\nb");
    }

    #[test]
    fn passes_mcp_servers_over_acp() {
        let servers = [
            McpServer {
                name: "GitHub".into(),
                transport: McpTransport::Stdio {
                    command: "npx".into(),
                    args: vec!["-y".into()],
                    env: vec![("GITHUB_TOKEN".into(), "ghp_x".into())],
                },
            },
            McpServer {
                name: "docs".into(),
                transport: McpTransport::Http {
                    url: "https://mcp.example.com".into(),
                    headers: vec![("Authorization".into(), "Bearer t".into())],
                },
            },
        ];
        assert_eq!(
            acp_mcp_servers(&servers, true),
            vec![
                json!({"name": "github", "command": "npx", "args": ["-y"],
                       "env": [{"name": "GITHUB_TOKEN", "value": "ghp_x"}]}),
                json!({"type": "http", "name": "docs", "url": "https://mcp.example.com",
                       "headers": [{"name": "Authorization", "value": "Bearer t"}]}),
            ]
        );
        assert_eq!(acp_mcp_servers(&servers, false).len(), 1);
    }

    #[test]
    fn collects_tool_images() {
        let c = json!([
            {"type": "content", "content": {"type": "text", "text": "out"}},
            {
                "type": "content",
                "content": {"type": "image", "mimeType": "image/png", "data": "iVBO"}
            }
        ]);
        assert_eq!(
            tool_images(&c),
            vec![ImageData {
                media_type: "image/png".into(),
                data: "iVBO".into(),
            }]
        );
    }
}
