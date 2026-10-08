//! [`Harness`] implementation for Claude Code.

use std::{collections::BTreeMap, path::PathBuf};

use agent_core::{
    AgentProcess, Binding, EventStream, Harness, HarnessKind, ModeInfo, PermissionDecision,
    SpawnRequest, WireApi,
};
use anyhow::{Result, bail};

use crate::{ClaudeProcess, PermissionMode, ProxyEndpoint, SpawnOptions, find_claude_binary};

#[derive(Default)]
pub struct ClaudeHarness;

impl Harness for ClaudeHarness {
    fn kind(&self) -> HarnessKind {
        HarnessKind::ClaudeCode
    }

    fn binary(&self) -> Option<PathBuf> {
        find_claude_binary()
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
        PermissionMode::parse(mode)
            .unwrap_or_default()
            .cli_value()
            .to_string()
    }

    fn plan_mode(&self) -> Option<String> {
        Some(PermissionMode::Plan.cli_value().into())
    }

    fn spawn(&self, req: SpawnRequest) -> Result<(Box<dyn AgentProcess>, EventStream)> {
        let claude_path = self.binary().ok_or_else(|| {
            anyhow::anyhow!("Claude Code not found. Install it or set ZEDPILOT_CLAUDE_PATH.")
        })?;
        let mut settings_env: BTreeMap<String, String> = req.env.iter().cloned().collect();
        let proxy = match &req.binding {
            Binding::Native => {
                // A Claude subscription: don't let a global Bedrock/Vertex
                // setup take over.
                for flag in [
                    "CLAUDE_CODE_USE_BEDROCK",
                    "CLAUDE_CODE_USE_VERTEX",
                    "CLAUDE_CODE_USE_FOUNDRY",
                ] {
                    settings_env.insert(flag.to_string(), "0".to_string());
                }
                None
            }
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
                Some(ProxyEndpoint {
                    base_url: base_url.clone(),
                    secret: api_key.clone(),
                })
            }
        };
        let (process, events) = ClaudeProcess::spawn(SpawnOptions {
            claude_path,
            cwd: req.cwd,
            model: req.model,
            mode: PermissionMode::parse(&req.mode).unwrap_or_default(),
            resume: req.resume,
            proxy,
            settings_env,
            runtime_dir: req.runtime_dir,
            mcp_servers: req.mcp_servers,
            extra_args: Vec::new(),
        })?;
        Ok((Box::new(process), events))
    }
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
    fn send_user_message(&self, text: &str) {
        ClaudeProcess::send_user_message(self, text);
    }

    fn respond_permission(&self, request_id: &str, decision: PermissionDecision) {
        ClaudeProcess::respond_permission(self, request_id, decision);
    }

    fn interrupt(&self) {
        ClaudeProcess::interrupt(self);
    }

    fn set_mode(&self, mode: &str) {
        if let Some(mode) = PermissionMode::parse(mode) {
            self.set_permission_mode(mode);
        }
    }

    fn set_model(&self, model: &str) -> bool {
        ClaudeProcess::set_model(self, model);
        true
    }

    fn kill(&self) {
        ClaudeProcess::kill(self);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_to_auto_mode() {
        assert_eq!(ClaudeHarness.default_mode(), "auto");
        assert_eq!(ClaudeHarness.normalize_mode("bogus"), "manual");
    }
}
