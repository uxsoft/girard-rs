//! Claude Pro/Max subscription, signed in through Claude Code itself.

use std::{process::Stdio, time::Duration};

use agent_core::{ModelInfo, ProviderKind, WireApi};
use anyhow::{Context as _, Result, bail};
use futures::future::BoxFuture;
use serde_json::Value;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

use crate::{CLAUDE_ID, Connection, LoginPrompt, PromptFn, Provider, USAGE_TIMEOUT, Usage, usage};

const USAGE_URL: &str = "https://api.anthropic.com/api/oauth/usage";

/// This month's Claude Code use at API prices.
async fn claude_code_value() -> Option<crate::ApiValue> {
    let since = crate::api_cost::month_start();
    let tally = tokio::task::spawn_blocking(move || crate::api_cost::claude_code_tally(since))
        .await
        .ok()?;
    crate::api_cost::estimate(tally, "Claude Code on this computer".into()).await
}

/// What the usage says when Claude Code's sign-in no longer works.
const SIGN_IN_EXPIRED: &str = "Claude Code's sign-in has expired. Sign in again.";

/// Claude Code's stored sign-in (`claudeAiOauth`). Read only: Claude Code
/// refreshes and rewrites it.
fn claude_credentials() -> Result<Value> {
    #[cfg(target_os = "macos")]
    {
        let out = std::process::Command::new("security")
            .args([
                "find-generic-password",
                "-s",
                "Claude Code-credentials",
                "-w",
            ])
            .output();
        if let Ok(out) = out
            && out.status.success()
            && let Ok(v) = serde_json::from_slice::<Value>(&out.stdout)
        {
            return Ok(v["claudeAiOauth"].clone());
        }
    }
    let dir = agent_core::HarnessKind::ClaudeCode
        .spec()
        .config_dir()
        .context("No home directory")?;
    let bytes = std::fs::read(dir.join(".credentials.json"))
        .context("Claude Code's sign-in wasn't found; open Claude Code to sign in again")?;
    let v: Value = serde_json::from_slice(&bytes).context("Unreadable Claude Code credentials")?;
    Ok(v["claudeAiOauth"].clone())
}

/// When Claude Code's access token expires (ms since the epoch), from its
/// sign-in wherever it keeps it (the Keychain on macOS). Blocks: the
/// Keychain may ask the user.
pub fn sign_in_expiry() -> Option<i64> {
    claude_credentials().ok()?["expiresAt"].as_i64()
}

/// The Claude subscription's access token, for a Claude Code that can't
/// read the sign-in itself: one in a container on macOS, where the sign-in
/// is in the Keychain.
pub fn subscription_access_token() -> Option<String> {
    claude_credentials().ok()?["accessToken"]
        .as_str()
        .map(str::to_string)
}

/// `--settings` that keep a global Bedrock/Vertex/Foundry setup (env or
/// settings.json) from masking the subscription sign-in.
fn first_party() -> String {
    let off = |flag: &str| (flag.to_string(), Value::from("0"));
    let env: serde_json::Map<String, Value> = agent_core::CLAUDE_PROVIDER_FLAGS
        .into_iter()
        .map(off)
        .collect();
    serde_json::json!({ "env": env }).to_string()
}

#[derive(Default)]
pub struct ClaudeProvider;

fn claude(args: &[&str]) -> Result<tokio::process::Command> {
    let binary = agent_core::HarnessKind::ClaudeCode.locate()?;
    let mut cmd = tokio::process::Command::new(binary);
    cmd.arg("--settings").arg(first_party()).args(args);
    for flag in agent_core::CLAUDE_PROVIDER_FLAGS {
        cmd.env_remove(flag);
    }
    cmd.env_remove("ANTHROPIC_API_KEY")
        .env_remove("ANTHROPIC_AUTH_TOKEN")
        .env_remove("ANTHROPIC_BASE_URL")
        .stdin(Stdio::null())
        .kill_on_drop(true);
    Ok(cmd)
}

/// The signed-in subscription account from `claude auth status`.
fn parse_status(v: &Value) -> Option<(String, Option<String>)> {
    if v["loggedIn"].as_bool() != Some(true) {
        return None;
    }
    let method = v["authMethod"].as_str().unwrap_or_default();
    // API keys, third-party clouds and helper tokens aren't the subscription.
    if matches!(
        method,
        "none" | "third_party" | "api_key" | "apiKey" | "apiKeyHelper"
    ) || v["apiProvider"].as_str().is_some_and(|p| p != "firstParty")
    {
        return None;
    }
    let account = ["email", "emailAddress", "account"]
        .iter()
        .find_map(|k| v[*k].as_str())
        .unwrap_or("Claude account")
        .to_string();
    let plan = ["subscriptionType", "plan", "organizationName"]
        .iter()
        .find_map(|k| v[*k].as_str())
        .map(str::to_string);
    Some((account, plan))
}

fn models() -> Vec<ModelInfo> {
    [
        ("sonnet", "Claude Sonnet", "Latest Sonnet"),
        ("opus", "Claude Opus", "Latest Opus"),
        ("haiku", "Claude Haiku", "Latest Haiku"),
        (
            "opusplan",
            "Opus Plan",
            "Opus in plan mode, Sonnet otherwise",
        ),
    ]
    .into_iter()
    .enumerate()
    .map(|(i, (id, name, description))| {
        let mut m = ModelInfo::new(id, name);
        m.description = description.into();
        m.wires = vec![WireApi::Messages];
        m.is_default = i == 0;
        m
    })
    .collect()
}

/// Query the same initialize response used by Claude's Agent SDK. No user turn.
async fn discover_models() -> Result<Vec<ModelInfo>> {
    let mut cmd = claude(&[
        "--print",
        "--verbose",
        "--input-format",
        "stream-json",
        "--output-format",
        "stream-json",
        "--no-session-persistence",
    ])?;
    cmd.current_dir(std::env::temp_dir())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    let mut child = cmd.spawn()?;
    let mut input = child.stdin.take().context("no Claude stdin")?;
    let output = child.stdout.take().context("no Claude stdout")?;
    let result = tokio::time::timeout(Duration::from_secs(10), async {
        input.write_all(b"{\"type\":\"control_request\",\"request_id\":\"girard-models\",\"request\":{\"subtype\":\"initialize\",\"hooks\":null}}\n").await?;
        input.flush().await?;
        let mut lines = BufReader::new(output).lines();
        while let Some(line) = lines.next_line().await? {
            let Ok(v) = serde_json::from_str::<Value>(&line) else { continue; };
            if v["response"]["request_id"] == "girard-models" {
                return Ok::<_, anyhow::Error>(merge_model_capabilities(&v["response"]["response"]["models"]));
            }
        }
        bail!("Claude closed before reporting model capabilities")
    }).await;
    // End of input ends it. Killed outright it could lose a sign-in it was
    // refreshing, and this is often the first Claude to start after the
    // sign-in expired. It ends in the background: a hung one doesn't hold
    // up the answer.
    drop(input);
    tokio::spawn(async move {
        if tokio::time::timeout(Duration::from_secs(5), child.wait())
            .await
            .is_err()
        {
            let _ = child.kill().await;
        }
    });
    result.context("Claude model discovery timed out")?
}

fn merge_model_capabilities(v: &Value) -> Vec<ModelInfo> {
    let mut result = models();
    // Claude Code lists `supportsAutoMode` only for the models that have
    // it; a CLI that reports it for none predates the field.
    let reports_auto = v
        .as_array()
        .into_iter()
        .flatten()
        .any(|m| m.get("supportsAutoMode").is_some());
    for raw in v.as_array().into_iter().flatten() {
        let Some(id) = raw["value"].as_str() else {
            continue;
        };
        // Keep the existing picker aliases and add explicit IDs reported by the CLI.
        let index = result.iter().position(|m| m.id == id).unwrap_or_else(|| {
            result.push(ModelInfo::new(
                id,
                raw["displayName"].as_str().unwrap_or(id),
            ));
            result.len() - 1
        });
        let model = &mut result[index];
        model.wires = vec![WireApi::Messages];
        if let Some(levels) = raw["supportedEffortLevels"].as_array() {
            let ids: Vec<&str> = levels.iter().filter_map(Value::as_str).collect();
            model.effort = Some(agent_core::EffortCapabilities::new(&ids, None));
        } else if raw["supportsEffort"].as_bool() == Some(false) {
            model.effort = Some(agent_core::EffortCapabilities::default());
        }
        if reports_auto && raw["supportsAutoMode"].as_bool() != Some(true) {
            model.unsupported_modes = vec!["auto".into()];
        }
    }
    // opusplan changes models with the mode; offer only their shared levels.
    let shared = result
        .iter()
        .find(|m| m.id == "opus")
        .and_then(|m| m.effort.clone())
        .zip(
            result
                .iter()
                .find(|m| m.id == "sonnet")
                .and_then(|m| m.effort.as_ref()),
        )
        .map(|(mut caps, sonnet)| {
            caps.levels.retain(|l| sonnet.supports(&l.id));
            caps
        });
    if let Some(model) = result.iter_mut().find(|m| m.id == "opusplan") {
        model.effort = shared;
    }
    result
}

impl Provider for ClaudeProvider {
    fn id(&self) -> &str {
        CLAUDE_ID
    }

    fn kind(&self) -> ProviderKind {
        ProviderKind::ClaudeSubscription
    }

    fn name(&self) -> String {
        "Claude subscription".into()
    }

    fn connect(&self) -> BoxFuture<'_, Result<Option<Connection>>> {
        Box::pin(async move {
            let out = claude(&["auth", "status"])?.output().await?;
            let v: Value = serde_json::from_slice(&out.stdout).with_context(|| {
                format!(
                    "unexpected `claude auth status` output: {}",
                    String::from_utf8_lossy(&out.stderr).trim()
                )
            })?;
            let account = parse_status(&v);
            let models = if account.is_some() {
                discover_models().await.unwrap_or_else(|e| {
                    tracing::debug!("Claude effort discovery unavailable: {e:#}");
                    models()
                })
            } else {
                models()
            };
            Ok(account.map(|(account, detail)| Connection {
                account,
                detail,
                models,
                upstream: None,
                direct: None,
                env: Vec::new(),
            }))
        })
    }

    fn usage(&self) -> BoxFuture<'_, Result<Option<Usage>>> {
        Box::pin(async move {
            let creds = crate::blocking(claude_credentials).await?;
            let (plan, price) = usage::claude_plan(
                creds["subscriptionType"].as_str(),
                creds["rateLimitTier"].as_str(),
            );
            let mut result = Usage::new(plan, price);
            result.api_value = claude_code_value().await;
            let Some(token) = creds["accessToken"].as_str() else {
                return Ok(Some(result));
            };
            let expired = creds["expiresAt"]
                .as_i64()
                .is_some_and(|ms| ms <= chrono::Utc::now().timestamp_millis());
            if expired {
                result.note = Some("Use Claude Code once to refresh its sign-in.".into());
                return Ok(Some(result));
            }
            let response = agent_core::http::builder()
                .build()?
                .get(USAGE_URL)
                .bearer_auth(token)
                .header("anthropic-beta", "oauth-2025-04-20")
                .timeout(USAGE_TIMEOUT)
                .send()
                .await?;
            // `claude auth status` still says signed in with a token that
            // was revoked: this is where that shows.
            if response.status() == reqwest::StatusCode::UNAUTHORIZED {
                result.note = Some(SIGN_IN_EXPIRED.into());
                return Ok(Some(result));
            }
            let v: Value = response
                .error_for_status()
                .context("Could not read Claude usage")?
                .json()
                .await?;
            usage::parse_claude_usage(&v, &mut result);
            Ok(Some(result))
        })
    }

    fn login(&self, prompt: PromptFn) -> BoxFuture<'_, Result<()>> {
        Box::pin(async move {
            let child = claude(&["auth", "login", "--claudeai"])?
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
                .context("Could not run `claude auth login`")?;
            // Claude Code opens the browser itself.
            agent_core::cli_login::run(child, "Claude", "Claude sign-in failed", |url| {
                prompt(LoginPrompt::Browser { url, opened: true })
            })
            .await
        })
    }

    fn logout(&self) -> BoxFuture<'_, Result<()>> {
        Box::pin(async move {
            let out = claude(&["auth", "logout"])?.output().await?;
            if !out.status.success() {
                bail!(
                    "Claude sign-out failed: {}",
                    String::from_utf8_lossy(&out.stderr).trim()
                );
            }
            Ok(())
        })
    }
}

#[cfg(test)]
mod tests {

    #[test]
    fn discovers_alias_capabilities_and_intersects_opusplan() {
        let models = merge_model_capabilities(&serde_json::json!([
            {"value":"opus", "supportedEffortLevels":["low","medium","high","max"]},
            {"value":"sonnet", "supportedEffortLevels":["low","medium","high"]},
            {"value":"haiku", "supportsEffort":false}
        ]));
        let caps = |id: &str| {
            models
                .iter()
                .find(|m| m.id == id)
                .unwrap()
                .effort
                .as_ref()
                .unwrap()
        };
        assert!(caps("opus").supports("max"));
        assert!(!caps("sonnet").supports("max"));
        assert!(!caps("opusplan").supports("max"));
        assert!(caps("opusplan").supports("high"));
        assert!(caps("haiku").levels.is_empty());
        assert!(super::models().iter().all(|m| m.effort.is_none()));
    }

    #[test]
    fn models_without_auto_mode_refuse_it() {
        let models = merge_model_capabilities(&serde_json::json!([
            {"value":"opus", "supportsAutoMode":true},
            {"value":"claude-haiku-4-5-20251001"}
        ]));
        let unsupported = |id: &str| {
            models
                .iter()
                .find(|m| m.id == id)
                .unwrap()
                .unsupported_modes
                .clone()
        };
        assert!(unsupported("opus").is_empty());
        assert_eq!(unsupported("claude-haiku-4-5-20251001"), ["auto"]);
        // Not reported: unknown.
        assert!(unsupported("sonnet").is_empty());
        // A CLI that predates the field refuses nothing.
        let old = merge_model_capabilities(&serde_json::json!([{"value":"haiku"}]));
        assert!(old.iter().all(|m| m.unsupported_modes.is_empty()));
    }

    use super::*;
    use serde_json::json;

    #[test]
    fn parses_auth_status() {
        assert_eq!(
            parse_status(
                &json!({"loggedIn": true, "authMethod": "third_party", "apiProvider": "bedrock"})
            ),
            None
        );
        assert_eq!(
            parse_status(&json!({"loggedIn": false, "authMethod": "none"})),
            None
        );
        assert_eq!(
            parse_status(
                &json!({"loggedIn": true, "authMethod": "claude.ai", "apiProvider": "firstParty",
                "email": "a@b.c", "subscriptionType": "max"})
            ),
            Some(("a@b.c".into(), Some("max".into())))
        );
    }
}
