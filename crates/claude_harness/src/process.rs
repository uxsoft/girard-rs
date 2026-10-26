use std::{
    collections::{BTreeMap, HashSet},
    path::{Path, PathBuf},
    process::Stdio,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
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
    Attachment, Event, McpServer, McpTransport, PermissionDecision, container::ContainerExec,
    secret_var, unique_keys, with_files_note,
};

use crate::parse::{Parsed, context_usage, parse_line};

/// Claude Code's own permission modes, in its Shift+Tab cycle order.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum PermissionMode {
    /// The agent asks before running tools that need permission.
    #[default]
    #[serde(alias = "Interactive")]
    Manual,
    /// File edits are approved automatically; other tools still ask.
    AcceptEdits,
    /// Read-only exploration; the agent proposes a plan for approval.
    Plan,
    /// Claude Code's classifier reviews each risky action, allowing, blocking
    /// or escalating it to the user.
    #[serde(alias = "Autopilot")]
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

    /// Parses a mode id, Claude Code's own values, or a stored legacy name.
    pub fn parse(value: &str) -> Option<Self> {
        Self::from_cli(value)
            .or_else(|| serde_json::from_value(serde_json::Value::String(value.to_string())).ok())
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
    /// Runs Claude Code in this container; `claude_path` is then the name
    /// it has on the image's `PATH`.
    pub container: Option<ContainerExec>,
}

enum Outgoing {
    Line(String),
    Kill,
}

/// A running Claude Code process. Dropping it kills the process.
pub struct ClaudeProcess {
    tx: mpsc::UnboundedSender<Outgoing>,
    next_id: AtomicU64,
    /// `get_context_usage` requests awaiting their reply.
    context_requests: Arc<Mutex<HashSet<String>>>,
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

/// Writes `body` to a new file in `dir` only the user can read.
fn write_private_file(dir: &Path, prefix: &str, body: &Value) -> Result<PathBuf> {
    std::fs::create_dir_all(dir)?;
    let path = dir.join(format!("{prefix}-{}.json", uuid::Uuid::new_v4().simple()));
    let body = serde_json::to_vec_pretty(body)?;
    #[cfg(unix)]
    {
        use std::io::Write;
        use std::os::unix::fs::OpenOptionsExt;
        let mut f = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&path)?;
        f.write_all(&body)?;
    }
    #[cfg(not(unix))]
    std::fs::write(&path, body)?;
    Ok(path)
}

impl ClaudeProcess {
    /// Spawns Claude Code. Must be called from within a tokio runtime context.
    pub fn spawn(opts: SpawnOptions) -> Result<(Self, fmpsc::UnboundedReceiver<Event>)> {
        let mut env = BTreeMap::new();
        if let Some(endpoint) = &opts.endpoint {
            env.insert("ANTHROPIC_BASE_URL".into(), endpoint.base_url.clone());
            env.insert("ANTHROPIC_AUTH_TOKEN".into(), endpoint.secret.clone());
            for flag in [
                "CLAUDE_CODE_USE_BEDROCK",
                "CLAUDE_CODE_USE_VERTEX",
                "CLAUDE_CODE_USE_FOUNDRY",
            ] {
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
            opts.mode.cli_value(),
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
            None => (cmd, None),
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
        let mut stdin = child.stdin.take().context("stdin")?;
        let stdout = child.stdout.take().context("stdout")?;
        let stderr = child.stderr.take().context("stderr")?;
        let (events_tx, events_rx) = fmpsc::unbounded();
        let (tx, mut rx) = mpsc::unbounded_channel::<Outgoing>();

        let out_tx = events_tx.clone();
        let context_requests = Arc::new(Mutex::new(HashSet::new()));
        let pending_context = context_requests.clone();
        tokio::spawn(async move {
            let mut lines = BufReader::new(stdout).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                if line.trim().is_empty() {
                    continue;
                }
                tracing::trace!(bytes = line.len(), "received Claude message");
                match parse_line(&line) {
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
                    Some(Parsed::Ignore) => {}
                    None => tracing::debug!(bytes = line.len(), "unparsed Claude output"),
                }
            }
        });

        let err_tx = events_tx.clone();
        tokio::spawn(async move {
            let mut lines = BufReader::new(stderr).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                tracing::debug!("claude stderr: {line}");
                let _ = err_tx.unbounded_send(Event::Stderr(line));
            }
        });

        tokio::spawn(async move {
            // Ends the process inside its container once it is done with.
            let _guard = guard;
            let status = loop {
                tokio::select! {
                    msg = rx.recv() => match msg {
                        Some(Outgoing::Line(line)) => {
                            tracing::trace!(bytes = line.len(), "sending Claude message");
                            let ok = stdin.write_all(line.as_bytes()).await.is_ok()
                                && stdin.write_all(b"\n").await.is_ok()
                                && stdin.flush().await.is_ok();
                            if !ok {
                                tracing::warn!("failed writing to claude stdin");
                            }
                        }
                        Some(Outgoing::Kill) | None => {
                            let _ = child.start_kill();
                            break child.wait().await;
                        }
                    },
                    status = child.wait() => break status,
                }
            };
            let _ = std::fs::remove_file(&settings_path);
            if let Some(path) = &mcp_path {
                let _ = std::fs::remove_file(path);
            }
            let code = status.ok().and_then(|s| s.code());
            tracing::info!("claude exited with {code:?}");
            let _ = events_tx.unbounded_send(Event::Exited { code });
        });

        let process = Self {
            tx,
            next_id: AtomicU64::new(1),
            context_requests,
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
        self.send(user_message(text, attachments));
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

    pub fn interrupt(&self) {
        self.control(json!({ "subtype": "interrupt" }));
    }

    pub fn set_permission_mode(&self, mode: PermissionMode) {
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

    pub fn kill(&self) {
        let _ = self.tx.send(Outgoing::Kill);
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
    fn legacy_modes_deserialize() {
        let parse = |s: &str| serde_json::from_str::<PermissionMode>(s).unwrap();
        assert_eq!(parse(r#""Interactive""#), PermissionMode::Manual);
        assert_eq!(parse(r#""Autopilot""#), PermissionMode::Auto);
        assert_eq!(parse(r#""Plan""#), PermissionMode::Plan);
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
        assert_eq!(
            PermissionMode::parse("Autopilot"),
            Some(PermissionMode::Auto)
        );
        assert_eq!(
            PermissionMode::parse("acceptEdits"),
            Some(PermissionMode::AcceptEdits)
        );
    }
}
