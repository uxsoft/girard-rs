use std::{
    collections::{BTreeMap, HashSet},
    path::PathBuf,
    process::Stdio,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::Duration,
};

use anyhow::{Context, Result};
use futures::channel::mpsc as fmpsc;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    process::Command,
    sync::mpsc,
};

use agent_core::{
    Attachment, ElicitationAction, Event, McpServer, McpTransport, PermissionDecision,
    container::ContainerExec,
    process_tree::{END_OF_INPUT_GRACE, Isolation, TERMINATE_GRACE, local},
    secret_var, unique_keys, with_files_note, write_private_file,
};

use crate::parse::{Parsed, context_usage, parse_line};

/// Claude Code's own permission modes, in its Shift+Tab cycle order.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum PermissionMode {
    /// The agent asks before running tools that need permission.
    #[default]
    Manual,
    /// File edits are approved automatically; other tools still ask.
    AcceptEdits,
    /// Read-only exploration; the agent proposes a plan for approval.
    Plan,
    /// Claude Code's classifier reviews each risky action, allowing, blocking
    /// or escalating it to the user.
    Auto,
}

impl PermissionMode {
    pub const ALL: [PermissionMode; 4] = [Self::Manual, Self::AcceptEdits, Self::Plan, Self::Auto];

    pub fn cli_value(self) -> &'static str {
        match self {
            Self::Manual => "manual",
            Self::AcceptEdits => "acceptEdits",
            Self::Plan => "plan",
            Self::Auto => "auto",
        }
    }

    /// Parses the mode Claude Code reports (e.g. in its `init` message).
    pub fn from_cli(value: &str) -> Option<Self> {
        match value {
            "manual" | "default" => Some(Self::Manual),
            "acceptEdits" => Some(Self::AcceptEdits),
            "plan" => Some(Self::Plan),
            "auto" => Some(Self::Auto),
            _ => None,
        }
    }

    pub fn description(self) -> &'static str {
        match self {
            Self::Manual => "Ask before running tools that need permission",
            Self::AcceptEdits => "Approve file edits automatically",
            Self::Plan => "Explore read-only, then propose a plan",
            Self::Auto => "A classifier reviews risky actions",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Manual => "Manual",
            Self::AcceptEdits => "Accept edits",
            Self::Plan => "Plan",
            Self::Auto => "Auto",
        }
    }
}

#[derive(Clone, Debug)]
pub struct ModelEndpoint {
    pub base_url: String,
    pub secret: String,
}

#[derive(Clone, Debug)]
pub struct SpawnOptions {
    pub claude_path: PathBuf,
    pub cwd: PathBuf,
    pub model: Option<String>,
    pub mode: PermissionMode,
    /// Claude Code session id to resume.
    pub resume: Option<String>,
    /// Sends all model traffic to this Anthropic-compatible endpoint (the
    /// gateway, or a provider's own) instead of Anthropic's.
    pub endpoint: Option<ModelEndpoint>,
    /// Extra environment injected through `--settings` (highest precedence
    /// after managed policy, so it beats `env` in the user's settings.json).
    pub settings_env: BTreeMap<String, String>,
    /// Where the per-process settings file is written.
    pub runtime_dir: PathBuf,
    /// Passed with `--mcp-config`; secret values go through the environment.
    pub mcp_servers: Vec<McpServer>,
    pub extra_args: Vec<String>,
    /// Environment set on the process itself, inherited by everything it
    /// starts (see [`agent_core::SpawnRequest::tags`]).
    pub tags: Vec<(String, String)>,
    /// Runs Claude Code in this container; `claude_path` is then the name
    /// it has on the image's `PATH`.
    pub container: Option<ContainerExec>,
    /// Girard reviews the auto mode's permission requests (see
    /// [`agent_core::SpawnRequest::auto_by_girard`]): auto runs Claude Code
    /// in [`PermissionMode::AcceptEdits`], which asks for everything else,
    /// and reports itself as auto.
    pub auto_by_girard: bool,
}

enum Outgoing {
    Line(String),
    /// End at end of input, as when idle.
    Kill,
    /// End now, mid-turn: SIGTERM, which stops the turn's tools too.
    Terminate,
}

/// A running Claude Code process. Dropping it kills the process.
pub struct ClaudeProcess {
    tx: mpsc::UnboundedSender<Outgoing>,
    next_id: AtomicU64,
    /// `get_context_usage` requests awaiting their reply.
    context_requests: Arc<Mutex<HashSet<String>>>,
    /// The process's pid on this computer, leading its own process group;
    /// `None` in a container.
    pid: Option<u32>,
    exited: Arc<AtomicBool>,
    /// Set once Girard ends the process: what it still says while it ends
    /// isn't passed on.
    ending: Arc<AtomicBool>,
    turn: Arc<Mutex<Turn>>,
    /// See [`SpawnOptions::auto_by_girard`].
    auto_by_girard: bool,
    /// Auto mode is on, with Girard reviewing: Claude Code's
    /// `acceptEdits` is reported as `auto`.
    girard_auto: Arc<AtomicBool>,
}

/// Whether a turn runs, and the messages steered into it that it hasn't
/// taken in yet.
#[derive(Default)]
struct Turn {
    running: bool,
    steered: HashSet<String>,
    /// Whether the CLI says which messages a turn took in, so a steered
    /// message's turn can be told apart; known from its `init`.
    reports_consumed: bool,
}

/// The first Claude Code known to list `user_message_uuids` on `result`.
const REPORTS_CONSUMED_SINCE: (u32, u32, u32) = (2, 1, 291);

impl Turn {
    /// A message steered into the running turn: its id, or `None` when no
    /// turn runs or the CLI wouldn't say when it took it in (the message
    /// then waits for the turn to end).
    fn steer(&mut self) -> Option<String> {
        if !self.running || !self.reports_consumed {
            return None;
        }
        let id = uuid::Uuid::new_v4().to_string();
        self.steered.insert(id.clone());
        Some(id)
    }

    /// A message Girard sends to start a turn: its id when a turn Claude
    /// Code began on its own already runs (Girard may not know yet), so its
    /// result doesn't end the turn the message runs in after it.
    fn send(&mut self, slash_command: bool) -> Option<String> {
        let running = std::mem::replace(&mut self.running, true);
        if !running || !self.reports_consumed || slash_command {
            return None;
        }
        let id = uuid::Uuid::new_v4().to_string();
        self.steered.insert(id.clone());
        Some(id)
    }

    /// A turn began (Claude Code's `init` opens every turn): whether Claude
    /// Code began it on its own, e.g. to act on a finished background task,
    /// rather than for a message Girard sent.
    fn began(&mut self) -> bool {
        !std::mem::replace(&mut self.running, true)
    }

    /// A turn ended, having taken in messages `consumed`: whether that ends
    /// the turn for Girard. A steered message it didn't take in (it arrived
    /// as the turn ended) runs as a turn of its own right after, which
    /// continues this one. `None`: the result doesn't say what it took in,
    /// though steering is only offered on CLIs that do; the turn ends
    /// rather than waiting for a result that may never come.
    fn finished(&mut self, consumed: Option<&[String]>) -> bool {
        match consumed {
            Some(ids) => {
                for id in ids {
                    self.steered.remove(id);
                }
            }
            None => {
                if !self.steered.is_empty() {
                    tracing::warn!("Claude Code's result doesn't list the messages it took in");
                }
                self.steered.clear();
            }
        }
        self.running = !self.steered.is_empty();
        !self.running
    }
}

/// Claude Code's `--mcp-config` for `servers`. Secret values are `${VAR}`
/// references Claude Code expands from its environment (see
/// [`McpServer::secret_env`]), so the file never holds them.
pub fn mcp_config(servers: &[McpServer]) -> Value {
    let keys = unique_keys(servers);
    let entries: serde_json::Map<String, Value> = servers
        .iter()
        .zip(keys)
        .enumerate()
        .map(|(ix, (server, key))| {
            let refs: serde_json::Map<String, Value> = server
                .values()
                .iter()
                .map(|(name, _)| {
                    let reference = format!("${{{}}}", secret_var(ix, name));
                    (name.clone(), reference.into())
                })
                .collect();
            let entry = match &server.transport {
                McpTransport::Stdio { command, args, .. } => {
                    json!({ "type": "stdio", "command": command, "args": args, "env": refs })
                }
                McpTransport::Http { url, .. } => {
                    json!({ "type": "http", "url": url, "headers": refs })
                }
            };
            (key, entry)
        })
        .collect();
    json!({ "mcpServers": entries })
}

/// Allow rules for the tools of the trusted servers among `servers`, under
/// the keys [`mcp_config`] gives them. Allow rules resolve before auto
/// mode's classifier, and Claude Code keeps MCP rules in every mode.
pub fn mcp_allow_rules(servers: &[McpServer]) -> Vec<String> {
    servers
        .iter()
        .zip(unique_keys(servers))
        .filter(|(server, _)| server.trusted)
        .map(|(_, key)| format!("mcp__{key}"))
        .collect()
}

/// Claude Code's `MCP_TOOL_TIMEOUT` in milliseconds: the longest tool-call
/// timeout any of `servers` asks for. Claude Code has one for all servers.
pub fn mcp_tool_timeout_ms(servers: &[McpServer]) -> Option<u64> {
    servers
        .iter()
        .filter_map(|s| s.tool_timeout_secs)
        .max()
        .map(|secs| secs.saturating_mul(1000))
}

/// The mode Claude Code runs in for the requested `mode`. With Girard
/// reviewing, auto is `acceptEdits`: edits in the workspace go ahead and
/// everything else asks, which Girard's reviewer answers.
fn cli_mode(mode: PermissionMode, auto_by_girard: bool) -> PermissionMode {
    if auto_by_girard && mode == PermissionMode::Auto {
        PermissionMode::AcceptEdits
    } else {
        mode
    }
}

/// Reports the `acceptEdits` that stands in for Girard's auto mode as auto,
/// so Girard doesn't take it for a refused mode.
fn reported_as_auto(ev: &mut Event) {
    if let Event::Init {
        permission_mode, ..
    } = ev
        && permission_mode == PermissionMode::AcceptEdits.cli_value()
    {
        *permission_mode = PermissionMode::Auto.cli_value().into();
    }
}

impl ClaudeProcess {
    /// Spawns Claude Code. Must be called from within a tokio runtime context.
    pub fn spawn(opts: SpawnOptions) -> Result<(Self, fmpsc::UnboundedReceiver<Event>)> {
        let mut env = BTreeMap::new();
        if let Some(endpoint) = &opts.endpoint {
            env.insert("ANTHROPIC_BASE_URL".into(), endpoint.base_url.clone());
            env.insert("ANTHROPIC_AUTH_TOKEN".into(), endpoint.secret.clone());
            for flag in agent_core::CLAUDE_PROVIDER_FLAGS {
                env.insert(flag.into(), "0".into());
            }
            env.insert(
                "CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC".into(),
                "1".into(),
            );
            env.insert("DISABLE_AUTOUPDATER".into(), "1".into());
        }
        env.extend(opts.settings_env.clone());
        let mut settings = json!({ "env": env });
        let allow = mcp_allow_rules(&opts.mcp_servers);
        if !allow.is_empty() {
            settings["permissions"] = json!({ "allow": allow });
        }
        let settings_path = write_private_file(&opts.runtime_dir, "claude-settings", &settings)?;
        let mcp_path = if opts.mcp_servers.is_empty() {
            None
        } else {
            Some(write_private_file(
                &opts.runtime_dir,
                "claude-mcp",
                &mcp_config(&opts.mcp_servers),
            )?)
        };

        let mut cmd = Command::new(&opts.claude_path);
        cmd.args([
            "--output-format",
            "stream-json",
            "--verbose",
            "--input-format",
            "stream-json",
            "--include-partial-messages",
            "--permission-prompt-tool",
            "stdio",
            "--permission-mode",
            cli_mode(opts.mode, opts.auto_by_girard).cli_value(),
        ]);
        cmd.arg("--settings").arg(&settings_path);
        if let Some(path) = &mcp_path {
            cmd.arg("--mcp-config").arg(path);
        }
        if let Some(model) = &opts.model {
            cmd.args(["--model", model]);
        }
        if let Some(resume) = &opts.resume {
            cmd.arg(format!("--resume={resume}"));
        }
        cmd.args(&opts.extra_args);
        cmd.current_dir(&opts.cwd)
            .env("CLAUDE_CODE_ENTRYPOINT", "sdk-rust")
            .envs(opts.tags.iter().cloned())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        if opts.endpoint.is_some() {
            cmd.env_remove("ANTHROPIC_API_KEY");
            for (k, v) in &env {
                cmd.env(k, v);
            }
        }
        for (ix, server) in opts.mcp_servers.iter().enumerate() {
            cmd.envs(server.secret_env(ix));
        }
        if let Some(ms) = mcp_tool_timeout_ms(&opts.mcp_servers) {
            cmd.env("MCP_TOOL_TIMEOUT", ms.to_string());
        }

        // A container gets the settings' environment as its own too: it
        // starts from the image's, and a sign-in token has to be there
        // before the settings are read.
        if opts.container.is_some() {
            cmd.envs(&opts.settings_env);
        }
        let (mut cmd, guard) = match &opts.container {
            Some(container) => {
                let (cmd, guard) = container.wrap(cmd, false);
                (cmd, Some(guard))
            }
            None => (local(cmd, Isolation::Agent), None),
        };
        cmd.stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        let mut child = cmd
            .spawn()
            .with_context(|| format!("spawning {}", opts.claude_path.display()))?;
        tracing::info!(
            "spawned claude pid={:?} cwd={} mode={:?} model={:?} resume={:?}",
            child.id(),
            opts.cwd.display(),
            opts.mode,
            opts.model,
            opts.resume
        );
        let pid = if guard.is_none() { child.id() } else { None };
        if let Some(pid) = pid {
            agent_core::process_tree::track(pid);
        }
        let exited = Arc::new(AtomicBool::new(false));
        let ending = Arc::new(AtomicBool::new(false));
        let reader_ending = ending.clone();
        let mut stdin = child.stdin.take().context("stdin")?;
        let stdout = child.stdout.take().context("stdout")?;
        let stderr = child.stderr.take().context("stderr")?;
        let (events_tx, events_rx) = fmpsc::unbounded();
        let (tx, mut rx) = mpsc::unbounded_channel::<Outgoing>();

        let out_tx = events_tx.clone();
        let context_requests = Arc::new(Mutex::new(HashSet::new()));
        let pending_context = context_requests.clone();
        let turn = Arc::new(Mutex::new(Turn::default()));
        let reader_turn = turn.clone();
        let girard_auto = Arc::new(AtomicBool::new(
            opts.auto_by_girard && opts.mode == PermissionMode::Auto,
        ));
        let reader_girard_auto = girard_auto.clone();
        // Weak, so the reader doesn't keep the writer task alive.
        let reply_tx = tx.downgrade();
        tokio::spawn(for_each_line(stdout, "stdout", move |line| {
            let line = line.as_str();
            if line.trim().is_empty() || reader_ending.load(Ordering::Relaxed) {
                return;
            }
            tracing::trace!(bytes = line.len(), "received Claude message");
            match parse_line(line) {
                Some(Parsed::Event(ev @ Event::Result(_))) => {
                    let consumed = consumed_messages(line);
                    let ends = reader_turn
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .finished(consumed.as_deref());
                    if ends {
                        let _ = out_tx.unbounded_send(ev);
                    } else {
                        tracing::debug!("steered message runs next; the turn goes on");
                    }
                }
                Some(Parsed::Event(mut ev @ Event::Init { .. })) => {
                    if reader_girard_auto.load(Ordering::Relaxed) {
                        reported_as_auto(&mut ev);
                    }
                    let version = cli_version(line);
                    let began = {
                        let mut turn = reader_turn.lock().unwrap_or_else(|e| e.into_inner());
                        turn.reports_consumed =
                            version.is_some_and(|v| v >= REPORTS_CONSUMED_SINCE);
                        turn.began()
                    };
                    let _ = out_tx.unbounded_send(ev);
                    if began {
                        let _ = out_tx.unbounded_send(Event::TurnStarted);
                    }
                }
                Some(Parsed::Event(ev)) => {
                    let _ = out_tx.unbounded_send(ev);
                }
                Some(Parsed::ControlResponse {
                    request_id,
                    error,
                    response,
                }) => {
                    let context = pending_context
                        .lock()
                        .is_ok_and(|mut ids| ids.remove(&request_id));
                    if context {
                        let _ = out_tx.unbounded_send(context_event(error, &response));
                    } else if let Some(error) = error {
                        tracing::warn!("control request {request_id} failed: {error}");
                        let _ = out_tx.unbounded_send(Event::ControlError { error });
                    }
                }
                Some(Parsed::UnsupportedRequest {
                    request_id,
                    subtype,
                }) => {
                    // Claude Code waits for every control request's reply.
                    tracing::warn!("unsupported Claude control request {subtype:?}");
                    if let Some(tx) = reply_tx.upgrade() {
                        let reply = unsupported_reply(&request_id, &subtype);
                        let _ = tx.send(Outgoing::Line(reply.to_string()));
                    }
                }
                Some(Parsed::Ignore) => {}
                // Only its shape: the line may hold the conversation.
                None => tracing::warn!(
                    bytes = line.len(),
                    kind = %line_kind(line),
                    "unparsed Claude output"
                ),
            }
        }));

        let err_tx = events_tx.clone();
        // The session keeps the tail, and logs it at debug.
        tokio::spawn(for_each_line(stderr, "stderr", move |line| {
            let _ = err_tx.unbounded_send(Event::Stderr(line));
        }));

        let task_exited = exited.clone();
        tokio::spawn(async move {
            // Ends the process inside its container once it is done with.
            let _guard = guard;
            let status = loop {
                tokio::select! {
                    msg = rx.recv() => match msg {
                        Some(Outgoing::Line(line)) => {
                            tracing::trace!(bytes = line.len(), "sending Claude message");
                            let written = async {
                                stdin.write_all(line.as_bytes()).await?;
                                stdin.write_all(b"\n").await?;
                                stdin.flush().await
                            }
                            .await;
                            if let Err(err) = written {
                                tracing::warn!("failed writing to claude stdin: {err}");
                            }
                        }
                        Some(Outgoing::Kill) | None => break Err(false),
                        Some(Outgoing::Terminate) => break Err(true),
                    },
                    status = child.wait() => break Ok(status),
                }
            };
            let status = match status {
                Ok(status) => status,
                Err(now) => {
                    // End of input ends Claude Code once it is done with
                    // what it was doing; killed outright, it can lose a
                    // sign-in it was refreshing. Mid-turn it would carry
                    // on with the turn, so then it is asked to end now.
                    let tree = pid.map(agent_core::process_tree::descendants);
                    drop(stdin);
                    let grace = if now {
                        Duration::ZERO
                    } else {
                        END_OF_INPUT_GRACE
                    };
                    match tokio::time::timeout(grace, child.wait()).await {
                        Ok(status) => {
                            // What it started may outlive it.
                            if let (Some(pid), Some(tree)) = (pid, &tree) {
                                agent_core::process_tree::kill_leftovers(pid, tree);
                            }
                            status
                        }
                        Err(_) => {
                            agent_core::process_tree::terminate_tree(
                                pid,
                                &mut child,
                                TERMINATE_GRACE,
                            )
                            .await
                        }
                    }
                }
            };
            task_exited.store(true, Ordering::Relaxed);
            if let Some(pid) = pid {
                agent_core::process_tree::untrack(pid);
            }
            let _ = std::fs::remove_file(&settings_path);
            if let Some(path) = &mcp_path {
                let _ = std::fs::remove_file(path);
            }
            let (code, signal) = match &status {
                Ok(s) => (s.code(), agent_core::process_tree::exit_signal(s)),
                Err(err) => {
                    tracing::warn!("waiting for claude failed: {err}");
                    (None, None)
                }
            };
            tracing::info!("claude exited: code={code:?} signal={signal:?}");
            crate::diagnostics::record_exit(pid, code, signal);
            let _ = events_tx.unbounded_send(Event::Exited { code, signal });
        });

        let process = Self {
            tx,
            next_id: AtomicU64::new(1),
            context_requests,
            pid,
            exited,
            ending,
            turn,
            auto_by_girard: opts.auto_by_girard,
            girard_auto,
        };
        process.control(json!({ "subtype": "initialize", "hooks": null }));
        Ok((process, events_rx))
    }

    fn send(&self, v: Value) {
        let _ = self.tx.send(Outgoing::Line(v.to_string()));
    }

    fn control(&self, request: Value) -> String {
        let id = format!("girard_{}", self.next_id.fetch_add(1, Ordering::Relaxed));
        self.send(json!({ "type": "control_request", "request_id": id, "request": request }));
        id
    }

    pub fn send_user_message(&self, text: &str, attachments: &[Attachment]) {
        // Held while sending, so the running turn's result can't slip in
        // between.
        let mut turn = self.turn.lock().unwrap_or_else(|e| e.into_inner());
        let mut message = user_message(text, attachments);
        if let Some(id) = turn.send(text.trim_start().starts_with('/')) {
            message["uuid"] = json!(id);
        }
        self.send(message);
    }

    /// Adds a message to the running turn, which takes it in at its next
    /// step (Claude Code 2.1.312 queues it with priority `next`); `false`
    /// when no turn runs. Slash commands wait for the turn to end.
    pub fn steer(&self, text: &str, attachments: &[Attachment]) -> bool {
        if text.trim_start().starts_with('/') {
            return false;
        }
        // Held while sending, so the turn's result can't slip in between.
        let mut turn = self.turn.lock().unwrap_or_else(|e| e.into_inner());
        let Some(id) = turn.steer() else {
            return false;
        };
        let mut message = user_message(text, attachments);
        message["uuid"] = json!(id);
        message["priority"] = json!("next");
        self.send(message);
        true
    }

    pub fn respond_permission(&self, request_id: &str, decision: PermissionDecision) {
        let response = match decision {
            PermissionDecision::Allow { updated_input } => {
                json!({ "behavior": "allow", "updatedInput": updated_input })
            }
            PermissionDecision::AllowAlways {
                updated_input,
                suggestions,
            } => {
                let mut r = json!({ "behavior": "allow", "updatedInput": updated_input });
                if suggestions.as_array().is_some_and(|a| !a.is_empty()) {
                    r["updatedPermissions"] = suggestions;
                }
                r
            }
            PermissionDecision::Deny { message, interrupt } => {
                json!({ "behavior": "deny", "message": message, "interrupt": interrupt })
            }
        };
        self.send(json!({
            "type": "control_response",
            "response": { "subtype": "success", "request_id": request_id, "response": response },
        }));
    }

    /// Answers an MCP server's elicitation request.
    pub fn respond_elicitation(
        &self,
        request_id: &str,
        action: ElicitationAction,
        content: Option<Value>,
    ) {
        let mut response = json!({ "action": action.as_str() });
        if let Some(content) = content.filter(|_| action == ElicitationAction::Accept) {
            response["content"] = content;
        }
        self.send(json!({
            "type": "control_response",
            "response": { "subtype": "success", "request_id": request_id, "response": response },
        }));
    }

    /// Stops the turn, and the messages steered into it that it hasn't
    /// taken in yet.
    pub fn interrupt(&self) {
        self.turn
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .steered
            .clear();
        self.control(json!({ "subtype": "interrupt", "cancel_queued": true }));
    }

    /// Stops background task `id`; its `task_notification` follows.
    pub fn stop_task(&self, id: &str) {
        self.control(json!({ "subtype": "stop_task", "task_id": id }));
    }

    pub fn set_permission_mode(&self, mode: PermissionMode) {
        self.girard_auto.store(
            self.auto_by_girard && mode == PermissionMode::Auto,
            Ordering::Relaxed,
        );
        let mode = cli_mode(mode, self.auto_by_girard);
        self.control(json!({ "subtype": "set_permission_mode", "mode": mode.cli_value() }));
    }

    pub fn set_model(&self, model: &str) {
        self.control(json!({ "subtype": "set_model", "model": model }));
    }

    /// Answered with [`Event::ContextUsage`] or [`Event::ContextUsageFailed`].
    pub fn request_context_usage(&self) {
        // Hold the lock so the reply can't arrive before its id is recorded.
        let mut ids = self
            .context_requests
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        ids.insert(self.control(json!({ "subtype": "get_context_usage" })));
    }

    /// Ends the idle process and everything it started, in the background:
    /// closes its input so it ends by itself, and kills it only when it
    /// won't (see [`END_OF_INPUT_GRACE`]).
    pub fn kill(&self) {
        self.ending.store(true, Ordering::Relaxed);
        let _ = self.tx.send(Outgoing::Kill);
    }

    /// Ends the process mid-turn: SIGTERM right away, which ends what the
    /// turn runs too, and SIGKILL after [`TERMINATE_GRACE`].
    pub fn terminate(&self) {
        self.ending.store(true, Ordering::Relaxed);
        let _ = self.tx.send(Outgoing::Terminate);
    }

    /// Whether the process has ended and been reaped.
    pub fn ended(&self) -> bool {
        self.exited.load(Ordering::Relaxed)
    }

    /// The process's pid on this computer while it runs; `None` in a
    /// container.
    pub fn pid(&self) -> Option<u32> {
        self.pid.filter(|_| !self.exited.load(Ordering::Relaxed))
    }
}

/// A stream-json user message: attached pictures first, then the text with
/// any other attachments listed by path.
fn user_message(text: &str, attachments: &[Attachment]) -> Value {
    let mut content = Vec::new();
    let mut paths = Vec::new();
    for attachment in attachments {
        match attachment.read_image() {
            Ok(image) => content.push(json!({
                "type": "image",
                "source": { "type": "base64", "media_type": image.media_type, "data": image.data },
            })),
            Err(e) => {
                if matches!(attachment, Attachment::Image { .. }) {
                    tracing::warn!("sending image as a path instead: {e:#}");
                }
                paths.push(attachment.path());
            }
        }
    }
    let text = with_files_note(text, &paths);
    if !text.is_empty() || content.is_empty() {
        content.push(json!({ "type": "text", "text": text }));
    }
    json!({
        "type": "user",
        "message": { "role": "user", "content": content },
        "parent_tool_use_id": null,
        "session_id": "",
    })
}

/// The ids of the messages a `result` line says its turn took in; `None`
/// when it doesn't say (Claude Code 2.1.291 and later always do).
fn consumed_messages(line: &str) -> Option<Vec<String>> {
    let v = serde_json::from_str::<Value>(line).ok()?;
    let ids = v["user_message_uuids"].as_array()?;
    Some(
        ids.iter()
            .filter_map(|id| Some(id.as_str()?.to_string()))
            .collect(),
    )
}

/// The `claude_code_version` an `init` line reports.
fn cli_version(line: &str) -> Option<(u32, u32, u32)> {
    let v = serde_json::from_str::<Value>(line).ok()?;
    let mut parts = v["claude_code_version"]
        .as_str()?
        .split(['.', '-'])
        .map(str::parse::<u32>);
    Some((
        parts.next()?.ok()?,
        parts.next()?.ok()?,
        parts.next()?.ok()?,
    ))
}

/// The error reply to a control request Girard doesn't handle.
fn unsupported_reply(request_id: &str, subtype: &str) -> Value {
    json!({
        "type": "control_response",
        "response": {
            "subtype": "error",
            "request_id": request_id,
            "error": format!("Girard doesn't support {subtype}"),
        },
    })
}

/// Calls `each` with every line of Claude Code's `stream` until it ends.
async fn for_each_line(
    stream: impl tokio::io::AsyncRead + Unpin,
    name: &'static str,
    mut each: impl FnMut(String),
) {
    let mut reader = BufReader::new(stream);
    let mut buf = Vec::new();
    loop {
        buf.clear();
        match reader.read_until(b'\n', &mut buf).await {
            Ok(0) => {
                tracing::debug!("claude {name} closed");
                return;
            }
            Ok(_) => each(decode_line(&buf)),
            Err(err) => {
                tracing::warn!("reading claude {name} failed: {err}");
                return;
            }
        }
    }
}

/// One output line without its line ending. Invalid UTF-8 is replaced
/// rather than ending the stream, so the rest of the line still parses.
fn decode_line(buf: &[u8]) -> String {
    String::from_utf8_lossy(buf)
        .trim_end_matches(['\n', '\r'])
        .to_string()
}

/// What a line Girard couldn't parse is, for logs, without its content:
/// its `type`, or that it isn't JSON.
fn line_kind(line: &str) -> String {
    match serde_json::from_str::<Value>(line) {
        Ok(v) => match v["type"].as_str() {
            Some(kind) => format!("type {kind:?}"),
            None => "JSON without a type".into(),
        },
        Err(_) => "not JSON".into(),
    }
}

/// The event for a `get_context_usage` reply.
fn context_event(error: Option<String>, response: &Value) -> Event {
    match (error, context_usage(response)) {
        (Some(error), _) => Event::ContextUsageFailed { error },
        (None, Some(usage)) => Event::ContextUsage(usage),
        (None, None) => Event::ContextUsageFailed {
            error: "Claude Code sent a context breakdown Girard can't read".into(),
        },
    }
}

impl Drop for ClaudeProcess {
    fn drop(&mut self) {
        self.kill();
    }
}

#[cfg(test)]
mod tests {
    use super::PermissionMode;

    #[test]
    fn steered_messages_continue_the_turn_until_taken_in() {
        use super::{Turn, consumed_messages};
        let mut turn = Turn {
            running: true,
            ..Default::default()
        };
        assert_eq!(turn.steer(), None, "the CLI wouldn't say it took it in");
        turn.running = false;
        turn.reports_consumed = true;
        assert_eq!(turn.steer(), None, "no turn to steer into");
        turn.running = true;
        let id = turn.steer().unwrap();
        // Taken into the running turn: its result ends it.
        assert!(turn.finished(Some(std::slice::from_ref(&id))));
        assert_eq!(turn.steer(), None);
        // Sent as the turn ended: the turn it runs in continues this one.
        turn.running = true;
        let late = turn.steer().unwrap();
        assert!(!turn.finished(Some(&[])));
        assert!(turn.running);
        assert!(turn.finished(Some(&[late])));
        // A result that doesn't say: the turn ends.
        turn.running = true;
        turn.steer().unwrap();
        assert!(turn.finished(None));
        assert!(turn.steered.is_empty());
        assert_eq!(
            consumed_messages(r#"{"type":"result","user_message_uuids":["a","b"]}"#).unwrap(),
            ["a", "b"]
        );
        assert_eq!(
            consumed_messages(r#"{"type":"result","user_message_uuids":[]}"#),
            Some(vec![])
        );
        assert_eq!(consumed_messages(r#"{"type":"result"}"#), None);
        let version =
            |line| super::cli_version(line).is_some_and(|v| v >= super::REPORTS_CONSUMED_SINCE);
        assert!(version(
            r#"{"type":"system","subtype":"init","claude_code_version":"2.1.291"}"#
        ));
        assert!(version(r#"{"claude_code_version":"2.10.0"}"#));
        assert!(!version(r#"{"claude_code_version":"2.1.290"}"#));
        assert!(!version(r#"{"claude_code_version":"next"}"#));
        assert!(!version(r#"{"type":"system","subtype":"init"}"#));
    }

    #[test]
    fn turns_claude_code_begins_on_its_own_are_turns() {
        use super::Turn;
        let mut turn = Turn {
            reports_consumed: true,
            ..Default::default()
        };
        // A message Girard sent opens the turn its init begins.
        turn.running = true;
        assert!(!turn.began());
        assert!(turn.finished(Some(&[])));
        // A background task finished: Claude Code's own turn, which can be
        // steered into and which its result ends.
        assert!(turn.began());
        assert!(turn.running);
        let id = turn.steer().unwrap();
        assert!(turn.finished(Some(&[id])));
        assert!(!turn.running);

        // A message Girard sends as no turn runs starts one.
        assert_eq!(turn.send(false), None);
        assert!(!turn.began());
        assert!(turn.finished(Some(&[])));
        // Sent as Claude Code's own turn began: that turn's result goes on
        // into the message's turn, whose result ends it.
        assert!(turn.began());
        let sent = turn.send(false).unwrap();
        assert!(!turn.finished(Some(&[])));
        assert!(!turn.began(), "the message's turn continues it");
        assert!(turn.finished(Some(&[sent])));
        // Slash commands may not report what they took in.
        assert!(turn.began());
        assert_eq!(turn.send(true), None);
        assert!(turn.finished(Some(&[])));
    }

    #[test]
    fn unsupported_requests_get_an_error_reply() {
        let reply = super::unsupported_reply("r7", "hook_callback");
        assert_eq!(reply["response"]["subtype"], "error");
        assert_eq!(reply["response"]["request_id"], "r7");
        assert_eq!(
            reply["response"]["error"],
            "Girard doesn't support hook_callback"
        );
        assert_eq!(
            super::line_kind(r#"{"type":"new_thing","x":1}"#),
            r#"type "new_thing""#
        );
        assert_eq!(super::line_kind("secret text"), "not JSON");
        let line =
            super::decode_line(b"{\"type\":\"system\",\"subtype\":\"x\",\"text\":\"\xff\"}\r\n");
        assert!(matches!(
            crate::parse::parse_line(&line),
            Some(crate::parse::Parsed::Event(
                agent_core::Event::System { .. }
            ))
        ));
    }

    #[test]
    fn user_messages_carry_images_and_paths() {
        use agent_core::Attachment;
        use serde_json::json;
        let dir = std::env::temp_dir().join(format!("claude-att-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let png = dir.join("shot.png");
        std::fs::write(&png, b"abc").unwrap();
        let image = Attachment::Image {
            path: png,
            media_type: "image/png".into(),
        };
        let file = Attachment::File {
            path: "/tmp/notes.pdf".into(),
        };
        let missing = Attachment::Image {
            path: dir.join("gone.png"),
            media_type: "image/png".into(),
        };
        let message = super::user_message("Look", &[image.clone(), file]);
        assert_eq!(
            message["message"]["content"],
            json!([
                {"type": "image", "source": {"type": "base64", "media_type": "image/png", "data": "YWJj"}},
                {"type": "text", "text": "Look\n\nAttached files:\n- /tmp/notes.pdf"},
            ])
        );
        let only_image = super::user_message("", std::slice::from_ref(&image));
        assert_eq!(
            only_image["message"]["content"].as_array().unwrap().len(),
            1
        );
        let fallback = super::user_message("", std::slice::from_ref(&missing));
        assert_eq!(
            fallback["message"]["content"][0]["text"],
            format!("Attached files:\n- {}", missing.path().display())
        );
        assert_eq!(
            super::user_message("hi", &[])["message"]["content"],
            json!([{"type": "text", "text": "hi"}])
        );
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn mcp_config_holds_only_placeholders() {
        use agent_core::{McpServer, McpTransport};
        use serde_json::json;
        let servers = [
            McpServer {
                name: "GitHub".into(),
                transport: McpTransport::Stdio {
                    command: "npx".into(),
                    args: vec!["-y".into(), "@x/github".into()],
                    env: vec![("GITHUB_TOKEN".into(), "ghp_secret".into())],
                },
                tool_timeout_secs: None,
                trusted: false,
            },
            McpServer {
                name: "docs".into(),
                transport: McpTransport::Http {
                    url: "https://mcp.example.com".into(),
                    headers: vec![("Authorization".into(), "Bearer tok_secret".into())],
                },
                tool_timeout_secs: Some(3600),
                trusted: false,
            },
        ];
        let config = super::mcp_config(&servers);
        assert_eq!(
            config,
            json!({"mcpServers": {
                "github": {"type": "stdio", "command": "npx", "args": ["-y", "@x/github"],
                           "env": {"GITHUB_TOKEN": "${GIRARD_MCP_0_GITHUB_TOKEN}"}},
                "docs": {"type": "http", "url": "https://mcp.example.com",
                         "headers": {"Authorization": "${GIRARD_MCP_1_AUTHORIZATION}"}},
            }})
        );
        assert!(!config.to_string().contains("secret"));
        assert_eq!(super::mcp_tool_timeout_ms(&servers), Some(3_600_000));
        assert_eq!(super::mcp_tool_timeout_ms(&servers[..1]), None);
        assert_eq!(
            servers[1].secret_env(1),
            [(
                "GIRARD_MCP_1_AUTHORIZATION".to_string(),
                "Bearer tok_secret".to_string()
            )]
        );
    }

    /// With Girard reviewing, auto runs as acceptEdits and is reported back
    /// as auto; other modes, and auto without Girard, are left alone.
    #[test]
    fn girard_reviewed_auto_runs_as_accept_edits() {
        use super::{PermissionMode::*, cli_mode, reported_as_auto};
        assert_eq!(cli_mode(Auto, true), AcceptEdits);
        assert_eq!(cli_mode(Auto, false), Auto);
        assert_eq!(cli_mode(Plan, true), Plan);
        assert_eq!(cli_mode(Manual, true), Manual);
        let init = |mode: &str| agent_core::Event::Init {
            session_id: "s".into(),
            model: "m".into(),
            cwd: "/".into(),
            permission_mode: mode.into(),
            tools: vec![],
            mcp_problems: vec![],
        };
        let mode = |ev: agent_core::Event| match ev {
            agent_core::Event::Init {
                permission_mode, ..
            } => permission_mode,
            _ => unreachable!(),
        };
        let mut ev = init("acceptEdits");
        reported_as_auto(&mut ev);
        assert_eq!(mode(ev), "auto");
        let mut ev = init("plan");
        reported_as_auto(&mut ev);
        assert_eq!(mode(ev), "plan");
    }

    #[test]
    fn trusted_servers_are_allowed_under_their_keys() {
        use agent_core::{McpServer, McpTransport};
        let server = |name: &str, trusted| McpServer {
            name: name.into(),
            transport: McpTransport::Http {
                url: "https://x".into(),
                headers: vec![],
            },
            tool_timeout_secs: None,
            trusted,
        };
        assert_eq!(
            super::mcp_allow_rules(&[
                server("docs", false),
                server("girard", true),
                server("browser", true),
            ]),
            ["mcp__girard", "mcp__browser"]
        );
        // A user's server of the same name keeps the plain key.
        assert_eq!(
            super::mcp_allow_rules(&[server("Browser", false), server("browser", true)]),
            ["mcp__browser-2"]
        );
        assert!(super::mcp_allow_rules(&[server("docs", false)]).is_empty());
    }

    #[test]
    fn cli_values_round_trip() {
        for mode in PermissionMode::ALL {
            assert_eq!(PermissionMode::from_cli(mode.cli_value()), Some(mode));
        }
        assert_eq!(
            PermissionMode::from_cli("default"),
            Some(PermissionMode::Manual)
        );
    }
}
