//! Short-lived `codex app-server` sessions for account management and model
//! discovery (the ChatGPT provider).

use std::{path::Path, sync::Arc};

use agent_core::{
    ModelInfo, WireApi,
    rpc::{Incoming, RpcClient},
};
use anyhow::{Context as _, Result, bail};
use serde_json::{Value, json};
use tokio::sync::mpsc::UnboundedReceiver;

use crate::find_codex_binary;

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
            "clientInfo": {"name": "zedpilot", "title": "Wisp", "version": env!("CARGO_PKG_VERSION")},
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
        let binary = find_codex_binary().context(
            "Codex not found. Install it (npm i -g @openai/codex) or set ZEDPILOT_CODEX_PATH.",
        )?;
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
