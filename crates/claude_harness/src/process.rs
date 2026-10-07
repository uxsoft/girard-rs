use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    process::Stdio,
    sync::atomic::{AtomicU64, Ordering},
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

use crate::events::{Event, Parsed, parse_line};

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
pub struct ProxyEndpoint {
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
    /// Routes all model traffic through the Copilot proxy.
    pub proxy: Option<ProxyEndpoint>,
    /// Extra environment injected through `--settings` (highest precedence
    /// after managed policy, so it beats `env` in the user's settings.json).
    pub settings_env: BTreeMap<String, String>,
    /// Where the per-process settings file is written.
    pub runtime_dir: PathBuf,
    pub extra_args: Vec<String>,
}

#[derive(Clone, Debug)]
pub enum PermissionDecision {
    Allow {
        updated_input: Value,
    },
    /// Allow and persist the CLI's suggested rules for the rest of the session.
    AllowAlways {
        updated_input: Value,
        suggestions: Value,
    },
    Deny {
        message: String,
        interrupt: bool,
    },
}

enum Outgoing {
    Line(String),
    Kill,
}

/// A running Claude Code process. Dropping it kills the process.
pub struct ClaudeProcess {
    tx: mpsc::UnboundedSender<Outgoing>,
    next_id: AtomicU64,
}

/// Locates the `claude` binary. GUI apps don't inherit the shell PATH, so
/// common install locations (mise, npm, native installer) are probed too.
pub fn find_claude_binary() -> Option<PathBuf> {
    if let Ok(p) = std::env::var("ZEDPILOT_CLAUDE_PATH") {
        return Some(PathBuf::from(p));
    }
    let home = std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_default();
    let path_dirs = std::env::var_os("PATH")
        .map(|p| std::env::split_paths(&p).collect::<Vec<_>>())
        .unwrap_or_default();
    let extra = [
        home.join(".local/share/mise/installs/claude/latest"),
        home.join(".local/share/mise/shims"),
        home.join(".local/bin"),
        home.join(".claude/local"),
        home.join(".npm-global/bin"),
        PathBuf::from("/opt/homebrew/bin"),
        PathBuf::from("/usr/local/bin"),
    ];
    path_dirs
        .into_iter()
        .chain(extra)
        .map(|d| d.join("claude"))
        .find(|p| p.is_file())
}

fn write_settings_file(dir: &Path, env: &BTreeMap<String, String>) -> Result<PathBuf> {
    std::fs::create_dir_all(dir)?;
    let path = dir.join(format!(
        "claude-settings-{}.json",
        uuid::Uuid::new_v4().simple()
    ));
    let body = serde_json::to_vec_pretty(&json!({ "env": env }))?;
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
        if let Some(proxy) = &opts.proxy {
            env.insert("ANTHROPIC_BASE_URL".into(), proxy.base_url.clone());
            env.insert("ANTHROPIC_AUTH_TOKEN".into(), proxy.secret.clone());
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
        let settings_path = write_settings_file(&opts.runtime_dir, &env)?;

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
        if opts.proxy.is_some() {
            cmd.env_remove("ANTHROPIC_API_KEY");
            for (k, v) in &env {
                cmd.env(k, v);
            }
        }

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
        tokio::spawn(async move {
            let mut lines = BufReader::new(stdout).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                if line.trim().is_empty() {
                    continue;
                }
                tracing::trace!("claude> {line}");
                match parse_line(&line) {
                    Some(Parsed::Event(ev)) => {
                        let _ = out_tx.unbounded_send(ev);
                    }
                    Some(Parsed::ControlResponse { request_id, error }) => {
                        if let Some(error) = error {
                            tracing::warn!("control request {request_id} failed: {error}");
                            let _ = out_tx.unbounded_send(Event::ControlError { error });
                        }
                    }
                    Some(Parsed::Ignore) => {}
                    None => tracing::debug!("unparsed claude output: {line}"),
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
            let status = loop {
                tokio::select! {
                    msg = rx.recv() => match msg {
                        Some(Outgoing::Line(line)) => {
                            tracing::trace!("claude< {line}");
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
            let code = status.ok().and_then(|s| s.code());
            tracing::info!("claude exited with {code:?}");
            let _ = events_tx.unbounded_send(Event::Exited { code });
        });

        let process = Self {
            tx,
            next_id: AtomicU64::new(1),
        };
        process.control(json!({ "subtype": "initialize", "hooks": null }));
        Ok((process, events_rx))
    }

    fn send(&self, v: Value) {
        let _ = self.tx.send(Outgoing::Line(v.to_string()));
    }

    fn control(&self, request: Value) -> String {
        let id = format!("zp_{}", self.next_id.fetch_add(1, Ordering::Relaxed));
        self.send(json!({ "type": "control_request", "request_id": id, "request": request }));
        id
    }

    pub fn send_user_message(&self, text: &str) {
        self.send(json!({
            "type": "user",
            "message": { "role": "user", "content": [{ "type": "text", "text": text }] },
            "parent_tool_use_id": null,
            "session_id": "",
        }));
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

    pub fn kill(&self) {
        let _ = self.tx.send(Outgoing::Kill);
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
        assert_eq!(PermissionMode::from_cli("default"), Some(PermissionMode::Manual));
    }
}
