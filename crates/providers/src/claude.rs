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
    let dir = std::env::var_os("CLAUDE_CONFIG_DIR")
        .map(std::path::PathBuf::from)
        .or_else(|| dirs::home_dir().map(|h| h.join(".claude")))
        .context("No home directory")?;
    let bytes = std::fs::read(dir.join(".credentials.json"))
        .context("Claude Code's sign-in wasn't found; open Claude Code to sign in again")?;
    let v: Value = serde_json::from_slice(&bytes).context("Unreadable Claude Code credentials")?;
    Ok(v["claudeAiOauth"].clone())
}

/// The Claude subscription's access token, for a Claude Code that can't
/// read the sign-in itself: one in a container on macOS, where the sign-in
/// is in the Keychain.
pub fn subscription_access_token() -> Option<String> {
    claude_credentials().ok()?["accessToken"]
        .as_str()
        .map(str::to_string)
}

/// Keeps a global Bedrock/Vertex/Foundry setup (env or settings.json) from
/// masking the subscription sign-in.
const FIRST_PARTY: &str = r#"{"env":{"CLAUDE_CODE_USE_BEDROCK":"0","CLAUDE_CODE_USE_VERTEX":"0","CLAUDE_CODE_USE_FOUNDRY":"0"}}"#;

#[derive(Default)]
pub struct ClaudeProvider;

fn claude(args: &[&str]) -> Result<tokio::process::Command> {
    let binary = agent_core::HarnessKind::ClaudeCode.locate()?;
    let mut cmd = tokio::process::Command::new(binary);
    cmd.arg("--settings")
        .arg(FIRST_PARTY)
        .args(args)
        .env_remove("CLAUDE_CODE_USE_BEDROCK")
        .env_remove("CLAUDE_CODE_USE_VERTEX")
        .env_remove("CLAUDE_CODE_USE_FOUNDRY")
        .env_remove("ANTHROPIC_API_KEY")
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
    let _ = child.kill().await;
    result.context("Claude model discovery timed out")?
}

fn merge_model_capabilities(v: &Value) -> Vec<ModelInfo> {
    let mut result = models();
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
            let v: Value = reqwest::Client::new()
                .get(USAGE_URL)
                .bearer_auth(token)
                .header("anthropic-beta", "oauth-2025-04-20")
                .timeout(USAGE_TIMEOUT)
                .send()
                .await?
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
            let mut child = claude(&["auth", "login", "--claudeai"])?
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()?;
            let mut lines = futures::stream::select(
                tokio_stream_lines(child.stdout.take()),
                tokio_stream_lines(child.stderr.take()),
            );
            let mut output = String::new();
            let mut prompted = false;
            let read = async {
                use futures::StreamExt;
                while let Some(line) = lines.next().await {
                    if !prompted && let Some(url) = find_url(&line) {
                        prompted = true;
                        // Claude Code opens the browser itself.
                        prompt(LoginPrompt::Browser { url, opened: true });
                    }
                    output.push_str(&line);
                    output.push('\n');
                }
            };
            tokio::time::timeout(Duration::from_secs(600), read)
                .await
                .context("Claude sign-in timed out")?;
            let status = child.wait().await?;
            if !status.success() {
                bail!("Claude sign-in failed: {}", output.trim());
            }
            Ok(())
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

fn tokio_stream_lines(
    r: Option<impl tokio::io::AsyncRead + Unpin + Send + 'static>,
) -> futures::stream::BoxStream<'static, String> {
    use futures::StreamExt;
    match r {
        Some(r) => futures::stream::unfold(BufReader::new(r).lines(), |mut lines| async move {
            lines.next_line().await.ok().flatten().map(|l| (l, lines))
        })
        .boxed(),
        None => futures::stream::empty().boxed(),
    }
}

fn find_url(line: &str) -> Option<String> {
    let start = line.find("https://")?;
    let url: String = line[start..]
        .chars()
        .take_while(|c| !c.is_whitespace())
        .collect();
    Some(url)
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

    #[test]
    fn finds_login_url() {
        assert_eq!(
            find_url("Visit https://claude.ai/oauth?x=1 to continue").as_deref(),
            Some("https://claude.ai/oauth?x=1")
        );
    }
}
