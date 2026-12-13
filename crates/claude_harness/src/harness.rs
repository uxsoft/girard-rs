//! [`Harness`] implementation for Claude Code.

use std::collections::BTreeMap;

use agent_core::{
    AgentProcess, Attachment, Binding, ElicitationAction, EventStream, Harness, HarnessKind,
    ModeInfo, PermissionDecision, SpawnRequest, WireApi,
    gateway_headers::{EXPLICIT_EFFORT, SMALL_MODEL},
};
use anyhow::{Result, bail};

use crate::{ClaudeProcess, ModelEndpoint, PermissionMode, SpawnOptions};

#[derive(Default)]
pub struct ClaudeHarness;

impl Harness for ClaudeHarness {
    fn kind(&self) -> HarnessKind {
        HarnessKind::ClaudeCode
    }

    fn modes(&self) -> Vec<ModeInfo> {
        PermissionMode::ALL
            .into_iter()
            .map(|m| ModeInfo::new(m.cli_value(), m.label(), m.description()))
            .collect()
    }

    /// New chats and tickets let Claude Code's classifier review risky actions.
    fn default_mode(&self) -> String {
        PermissionMode::Auto.cli_value().into()
    }

    fn normalize_mode(&self, mode: &str) -> String {
        PermissionMode::from_cli(mode)
            .unwrap_or_default()
            .cli_value()
            .to_string()
    }

    fn plan_mode(&self) -> Option<String> {
        Some(PermissionMode::Plan.cli_value().into())
    }

    fn denial_carries_text(&self) -> bool {
        true
    }

    fn spawn(&self, req: SpawnRequest) -> Result<(Box<dyn AgentProcess>, EventStream)> {
        let claude_path = match &req.container {
            Some(_) => HarnessKind::ClaudeCode.spec().binary.into(),
            None => HarnessKind::ClaudeCode.locate()?,
        };
        let mut settings_env: BTreeMap<String, String> = req.env.iter().cloned().collect();
        enable_todo_tools(&mut settings_env);
        // The small model, when it isn't the session's: Claude Code's
        // helper requests (WebFetch's summaries) go to it.
        let mut small = None;
        let endpoint = match &req.binding {
            Binding::Native => {
                // A Claude subscription: don't let a global Bedrock/Vertex
                // setup take over.
                for flag in agent_core::CLAUDE_PROVIDER_FLAGS {
                    settings_env.insert(flag.to_string(), "0".to_string());
                }
                None
            }
            Binding::InProcess { .. } => bail!("Claude Code can't run in process"),
            Binding::Endpoint {
                base_url,
                api_key,
                wire,
                small_model,
                ..
            } => {
                if *wire != WireApi::Messages {
                    bail!("Claude Code only speaks the Anthropic Messages API");
                }
                settings_env.extend(model_env(req.model.as_deref(), small_model.as_deref()));
                small = small_model
                    .clone()
                    .filter(|s| Some(s) != req.model.as_ref());
                Some(ModelEndpoint {
                    base_url: base_url.clone(),
                    secret: api_key.clone(),
                })
            }
        };
        let mut extra_args = effort_settings(
            req.effort.as_deref(),
            endpoint.is_some(),
            small.as_deref(),
            &mut settings_env,
        );
        if endpoint.is_some() {
            extra_args.extend(gateway_args());
        }
        extra_args.extend(add_dir_args(&req.read_dirs));
        let (process, events) = ClaudeProcess::spawn(SpawnOptions {
            claude_path,
            cwd: req.cwd,
            model: req.model,
            mode: PermissionMode::from_cli(&req.mode).unwrap_or_default(),
            resume: req.resume,
            endpoint,
            settings_env,
            runtime_dir: req.runtime_dir,
            mcp_servers: req.mcp_servers,
            extra_args,
            tags: req.tags,
            container: req.container,
            auto_by_girard: req.auto_by_girard,
        })?;
        Ok((Box::new(process), events))
    }
}

/// Arguments for sessions on Girard's gateway. Claude Code's WebSearch asks
/// the API to run Anthropic's server-side search, which no gateway upstream
/// offers; agents search with Girard's `web_search` tool instead. One
/// argument, so the variadic option can't take any that follow.
fn gateway_args() -> [String; 1] {
    ["--disallowedTools=WebSearch".into()]
}

/// `--add-dir` for each of `dirs`, so Claude Code reads there without
/// asking. One argument each, as in [`gateway_args`].
fn add_dir_args(dirs: &[std::path::PathBuf]) -> Vec<String> {
    dirs.iter()
        .map(|d| format!("--add-dir={}", d.display()))
        .collect()
}

/// Claude Code only offers its to-do tools (`TodoWrite`, `TaskCreate`, …) to
/// models it knows from before Claude 5 unless asked to. Girard's to-do list
/// and the ticket instructions rely on them, so every session asks.
fn enable_todo_tools(env: &mut BTreeMap<String, String>) {
    env.insert("CLAUDE_CODE_ENABLE_TODO_TOOLS".into(), "1".into());
}

/// Session-only launch settings. Auto clears a previous Girard effort on resume.
/// Through the gateway, the chosen effort is marked explicit so it isn't
/// dropped silently, except on requests for `small_model`, which the user
/// didn't pick an effort for.
fn effort_settings(
    effort: Option<&str>,
    gateway: bool,
    small_model: Option<&str>,
    env: &mut BTreeMap<String, String>,
) -> Vec<String> {
    if effort.is_some() && gateway {
        let headers = env.entry("ANTHROPIC_CUSTOM_HEADERS".into()).or_default();
        if !headers.is_empty() {
            headers.push('\n');
        }
        headers.push_str(&format!("{EXPLICIT_EFFORT}: true"));
        if let Some(small) = small_model {
            headers.push_str(&format!("\n{SMALL_MODEL}: {small}"));
        }
    }
    env.insert(
        "CLAUDE_CODE_EFFORT_LEVEL".into(),
        effort.unwrap_or("auto").into(),
    );
    effort
        .map(|e| vec!["--effort".into(), e.into()])
        .unwrap_or_default()
}

/// Points Claude Code's model aliases (used by subagents and background tasks)
/// at models the endpoint actually serves.
fn model_env(model: Option<&str>, small: Option<&str>) -> BTreeMap<String, String> {
    let mut env = BTreeMap::new();
    let Some(model) = model else { return env };
    let small = small.unwrap_or(model);
    env.insert("ANTHROPIC_DEFAULT_OPUS_MODEL".into(), model.into());
    env.insert("ANTHROPIC_DEFAULT_SONNET_MODEL".into(), model.into());
    env.insert("ANTHROPIC_DEFAULT_HAIKU_MODEL".into(), small.into());
    env.insert("ANTHROPIC_SMALL_FAST_MODEL".into(), small.into());
    env.insert("CLAUDE_CODE_SUBAGENT_MODEL".into(), model.into());
    env
}

impl AgentProcess for ClaudeProcess {
    fn send_user_message(&self, text: &str, attachments: &[Attachment]) {
        ClaudeProcess::send_user_message(self, text, attachments);
    }

    fn respond_permission(&self, request_id: &str, decision: PermissionDecision) {
        ClaudeProcess::respond_permission(self, request_id, decision);
    }

    fn respond_elicitation(
        &self,
        request_id: &str,
        action: ElicitationAction,
        content: Option<serde_json::Value>,
    ) {
        ClaudeProcess::respond_elicitation(self, request_id, action, content);
    }

    fn interrupt(&self) {
        ClaudeProcess::interrupt(self);
    }

    fn stop_background_tasks(&self, ids: &[String]) {
        for id in ids {
            self.stop_task(id);
        }
    }

    fn steer(&self, text: &str, attachments: &[Attachment]) -> bool {
        ClaudeProcess::steer(self, text, attachments)
    }

    fn set_mode(&self, mode: &str) {
        if let Some(mode) = PermissionMode::from_cli(mode) {
            self.set_permission_mode(mode);
        }
    }

    fn set_model(&self, model: &str) -> bool {
        ClaudeProcess::set_model(self, model);
        true
    }

    fn request_context_usage(&self) -> bool {
        ClaudeProcess::request_context_usage(self);
        true
    }

    fn kill(&self) {
        ClaudeProcess::kill(self);
    }

    fn terminate(&self) {
        ClaudeProcess::terminate(self);
    }

    fn ended(&self) -> bool {
        ClaudeProcess::ended(self)
    }

    fn pid(&self) -> Option<u32> {
        ClaudeProcess::pid(self)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn read_dirs_are_added_one_argument_each() {
        assert_eq!(
            add_dir_args(&["/data/skills".into()]),
            ["--add-dir=/data/skills"]
        );
    }

    #[test]
    fn todo_tools_are_always_enabled() {
        let mut env = BTreeMap::from([("CLAUDE_CODE_ENABLE_TODO_TOOLS".into(), "0".into())]);
        enable_todo_tools(&mut env);
        assert_eq!(env["CLAUDE_CODE_ENABLE_TODO_TOOLS"], "1");
    }

    #[test]
    fn defaults_to_auto_mode() {
        assert_eq!(ClaudeHarness.default_mode(), "auto");
        assert_eq!(ClaudeHarness.normalize_mode("bogus"), "manual");
    }
}

#[cfg(test)]
mod effort_tests {
    use super::*;
    #[test]
    fn launch_effort_preserves_headers_and_default_clears_session_override() {
        let mut env = BTreeMap::from([(
            "ANTHROPIC_CUSTOM_HEADERS".into(),
            "x-existing: value".into(),
        )]);
        assert_eq!(
            effort_settings(Some("max"), true, None, &mut env),
            ["--effort", "max"]
        );
        assert_eq!(env["CLAUDE_CODE_EFFORT_LEVEL"], "max");
        assert_eq!(
            env["ANTHROPIC_CUSTOM_HEADERS"],
            "x-existing: value\nx-girard-explicit-effort: true"
        );
        let mut small = BTreeMap::new();
        effort_settings(Some("high"), true, Some("claude-haiku-4.5"), &mut small);
        assert_eq!(
            small["ANTHROPIC_CUSTOM_HEADERS"],
            "x-girard-explicit-effort: true\nx-girard-small-model: claude-haiku-4.5"
        );
        // Each resumed process builds fresh per-process settings, never user settings.
        let mut resumed = BTreeMap::new();
        assert!(effort_settings(None, true, Some("claude-haiku-4.5"), &mut resumed).is_empty());
        assert_eq!(resumed["CLAUDE_CODE_EFFORT_LEVEL"], "auto");
        assert!(!resumed.contains_key("ANTHROPIC_CUSTOM_HEADERS"));
        let mut native = BTreeMap::new();
        effort_settings(Some("low"), false, None, &mut native);
        assert!(!native.contains_key("ANTHROPIC_CUSTOM_HEADERS"));
    }
}
