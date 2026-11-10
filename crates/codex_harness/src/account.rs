//! Short-lived `codex app-server` sessions for account management and model
//! discovery (the ChatGPT provider).

use std::{collections::HashMap, path::Path, sync::Arc};

use agent_core::{
    ModelInfo, WireApi,
    rpc::{Incoming, RpcClient},
};
use anyhow::{Context as _, Result, bail};
use serde_json::{Value, json};
use tokio::sync::mpsc::UnboundedReceiver;

#[derive(Clone, Debug, PartialEq)]
pub enum Account {
    ChatGpt {
        email: Option<String>,
        plan: Option<String>,
    },
    ApiKey,
}

/// A `codex app-server` connection that has completed the handshake.
pub struct AppServer {
    rpc: Arc<RpcClient>,
    incoming: UnboundedReceiver<Incoming>,
}

pub(crate) fn command(binary: &Path, config: &[String]) -> tokio::process::Command {
    let mut cmd = tokio::process::Command::new(binary);
    cmd.arg("app-server");
    for c in config {
        cmd.arg("-c").arg(c);
    }
    cmd
}

pub(crate) async fn initialize(rpc: &RpcClient) -> Result<()> {
    rpc.request(
        "initialize",
        json!({
            "clientInfo": {"name": "girard", "title": "Girard", "version": env!("CARGO_PKG_VERSION")},
            // For `collaborationMode` (plan mode) on `turn/start`.
            "capabilities": {"experimentalApi": true},
        }),
    )
    .await?;
    rpc.notify("initialized", Value::Null);
    Ok(())
}

impl AppServer {
    /// Must be called within a tokio runtime.
    pub async fn start() -> Result<Self> {
        let binary = agent_core::HarnessKind::Codex.locate()?;
        let (rpc, incoming) = RpcClient::spawn(command(&binary, &[]))?;
        initialize(&rpc).await?;
        Ok(Self { rpc, incoming })
    }

    pub async fn account(&self) -> Result<Option<Account>> {
        let v = self
            .rpc
            .request("account/read", json!({"refreshToken": false}))
            .await?;
        Ok(parse_account(&v["account"]))
    }

    /// `account/rateLimits/read`: the plan's usage windows and credits.
    pub async fn rate_limits(&self) -> Result<Value> {
        self.rpc
            .request("account/rateLimits/read", Value::Null)
            .await
    }

    pub async fn models(&self) -> Result<Vec<ModelInfo>> {
        let v = self
            .rpc
            .request("model/list", json!({"includeHidden": false}))
            .await?;
        Ok(parse_models(&v))
    }

    /// Starts the ChatGPT browser login, hands the URL to `on_url`, and waits
    /// for Codex's localhost callback to complete it.
    pub async fn login_chatgpt(mut self, on_url: impl FnOnce(String)) -> Result<Option<Account>> {
        let v = self
            .rpc
            .request("account/login/start", json!({"type": "chatgpt"}))
            .await?;
        let url = v["authUrl"]
            .as_str()
            .context("Codex returned no login URL")?;
        let login_id = v["loginId"].as_str().unwrap_or_default().to_string();
        on_url(url.to_string());
        while let Some(msg) = self.incoming.recv().await {
            match msg {
                Incoming::Notification { method, params }
                    if method == "account/login/completed" =>
                {
                    if !login_id.is_empty()
                        && params["loginId"].as_str().is_some_and(|id| id != login_id)
                    {
                        continue;
                    }
                    if params["success"].as_bool() != Some(true) {
                        bail!(
                            "{}",
                            params["error"].as_str().unwrap_or("ChatGPT sign-in failed")
                        );
                    }
                    return self.account().await;
                }
                Incoming::Request { id, .. } => self.rpc.respond_error(id, -32601, "unsupported"),
                Incoming::Closed { stderr, .. } => bail!("Codex exited during sign-in: {stderr}"),
                _ => {}
            }
        }
        bail!("Codex exited during sign-in")
    }

    pub async fn logout(&self) -> Result<()> {
        self.rpc.request("account/logout", Value::Null).await?;
        Ok(())
    }

    /// Every plugin's hooks as Codex sees them in `cwd`, by plugin id
    /// (`plugin@marketplace`), from one `hooks/list`.
    pub async fn plugin_hooks(&self, cwd: &Path) -> Result<HashMap<String, Vec<PluginHook>>> {
        let v = self
            .rpc
            .request("hooks/list", json!({"cwds": [cwd]}))
            .await?;
        Ok(parse_plugin_hooks(&v))
    }

    /// Trusts `hooks` as they are now, the way the TUI's "Hooks need review"
    /// does: a hook that changes after this needs trusting again.
    pub async fn trust_hooks(&self, hooks: &[PluginHook]) -> Result<()> {
        if hooks.is_empty() {
            return Ok(());
        }
        let edits: Vec<Value> = hooks
            .iter()
            .map(|hook| {
                json!({
                    "keyPath": format!("hooks.state.{}.trusted_hash", Value::from(hook.key.as_str())),
                    "mergeStrategy": "upsert",
                    "value": hook.hash,
                })
            })
            .collect();
        self.rpc
            .request("config/batchWrite", json!({"edits": edits}))
            .await?;
        Ok(())
    }
}

/// A hook a plugin gives Codex.
#[derive(Clone, Debug, PartialEq)]
pub struct PluginHook {
    /// Codex's key for it, under `hooks.state` in `config.toml`.
    pub key: String,
    /// When it runs, such as `sessionStart`.
    pub event: String,
    /// What it runs; empty for hooks that aren't commands.
    pub command: String,
    /// The hash trusting it records.
    pub hash: String,
    /// Codex runs it: trusted, or managed by an administrator.
    pub trusted: bool,
}

fn parse_plugin_hooks(v: &Value) -> HashMap<String, Vec<PluginHook>> {
    let mut by_plugin: HashMap<String, Vec<PluginHook>> = HashMap::new();
    let hooks = v["data"]
        .as_array()
        .into_iter()
        .flatten()
        .flat_map(|entry| entry["hooks"].as_array().into_iter().flatten());
    for hook in hooks {
        let Some(plugin) = hook["pluginId"].as_str() else {
            continue;
        };
        let (Some(key), Some(hash)) = (hook["key"].as_str(), hook["currentHash"].as_str()) else {
            continue;
        };
        by_plugin
            .entry(plugin.to_string())
            .or_default()
            .push(PluginHook {
                key: key.to_string(),
                event: hook["eventName"].as_str().unwrap_or_default().to_string(),
                command: hook["command"].as_str().unwrap_or_default().to_string(),
                hash: hash.to_string(),
                trusted: matches!(hook["trustStatus"].as_str(), Some("trusted" | "managed")),
            });
    }
    // The same hook in several cwds is listed once.
    for hooks in by_plugin.values_mut() {
        hooks.sort_by(|a, b| a.key.cmp(&b.key));
        hooks.dedup_by(|a, b| a.key == b.key);
    }
    by_plugin
}

fn parse_account(v: &Value) -> Option<Account> {
    match v["type"].as_str()? {
        "chatgpt" => Some(Account::ChatGpt {
            email: v["email"].as_str().map(str::to_string),
            plan: v["planType"].as_str().map(str::to_string),
        }),
        "apiKey" => Some(Account::ApiKey),
        _ => None,
    }
}

fn parse_models(v: &Value) -> Vec<ModelInfo> {
    v["data"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|m| m["hidden"].as_bool() != Some(true))
        .filter_map(|m| {
            let id = m["id"].as_str().or(m["model"].as_str())?;
            let mut info = ModelInfo::new(id, m["displayName"].as_str().unwrap_or(id));
            info.description = m["description"].as_str().unwrap_or_default().to_string();
            if let Some(levels) = m["supportedReasoningEfforts"].as_array() {
                let ids: Vec<&str> = levels
                    .iter()
                    .filter_map(|l| l["reasoningEffort"].as_str())
                    .collect();
                let mut caps =
                    agent_core::EffortCapabilities::new(&ids, m["defaultReasoningEffort"].as_str());
                for (level, raw) in caps
                    .levels
                    .iter_mut()
                    .zip(levels.iter().filter(|l| l["reasoningEffort"].is_string()))
                {
                    level.description = raw["description"].as_str().unwrap_or_default().into();
                }
                info.effort = Some(caps);
            }
            info.wires = vec![WireApi::Responses];
            info.is_default = m["isDefault"].as_bool().unwrap_or(false);
            Some(info)
        })
        .collect()
}

#[cfg(test)]
mod tests {

    #[test]
    fn preserves_effort_metadata_and_unknown_vs_unsupported() {
        let models = parse_models(&json!({"data":[
            {"id":"one", "supportedReasoningEfforts":[{"reasoningEffort":"high", "description":"Think more"}], "defaultReasoningEffort":"high"},
            {"id":"two", "supportedReasoningEfforts":[]}, {"id":"unknown"}
        ]}));
        let caps = models[0].effort.as_ref().unwrap();
        assert_eq!(caps.default.as_deref(), Some("high"));
        assert_eq!(caps.levels[0].description, "Think more");
        assert!(models[1].effort.as_ref().unwrap().levels.is_empty());
        assert!(models[2].effort.is_none());
    }

    use super::*;

    #[test]
    fn lists_a_plugins_hooks_once_each() {
        let hook = |key: &str, plugin: &str, trust: &str| {
            json!({"key": key, "eventName": "sessionStart", "pluginId": plugin,
                   "handlerType": "command", "command": "run", "currentHash": "sha256:1",
                   "trustStatus": trust})
        };
        let listed = json!({"data": [
            {"cwd": "/a", "hooks": [hook("p@m:start", "p@m", "untrusted"), hook("q@m:start", "q@m", "untrusted")]},
            {"cwd": "/b", "hooks": [hook("p@m:start", "p@m", "untrusted"), hook("p@m:end", "p@m", "managed")]},
        ]});
        let by_plugin = parse_plugin_hooks(&listed);
        assert_eq!(by_plugin.len(), 2, "grouped by plugin");
        assert_eq!(by_plugin["q@m"].len(), 1);
        let hooks = &by_plugin["p@m"];
        let keys: Vec<_> = hooks.iter().map(|h| (h.key.as_str(), h.trusted)).collect();
        assert_eq!(keys, [("p@m:end", true), ("p@m:start", false)]);
        assert_eq!(hooks[1].command, "run");
        assert_eq!(hooks[1].hash, "sha256:1");
    }

    #[test]
    fn parses_accounts_and_models() {
        assert_eq!(parse_account(&Value::Null), None);
        assert_eq!(
            parse_account(&json!({"type": "chatgpt", "email": "a@b", "planType": "plus"})),
            Some(Account::ChatGpt {
                email: Some("a@b".into()),
                plan: Some("plus".into())
            })
        );
        assert_eq!(
            parse_account(&json!({"type": "apiKey"})),
            Some(Account::ApiKey)
        );
        let models = parse_models(&json!({"data": [
            {"id": "gpt-5.5", "displayName": "GPT-5.5", "isDefault": true},
            {"id": "secret", "hidden": true}
        ]}));
        assert_eq!(models.len(), 1);
        assert!(models[0].is_default);
        assert_eq!(models[0].name, "GPT-5.5");
    }
}
