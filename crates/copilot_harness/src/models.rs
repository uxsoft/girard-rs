//! Copilot SDK model catalog. SDK stdio uses Content-Length framing, unlike ACP.
use agent_core::{EffortCapabilities, Harness};
use anyhow::{Context as _, Result, bail};
use serde_json::{Value, json};
use std::{collections::HashMap, process::Stdio, time::Duration};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};

/// Read account-specific levels without creating a conversation or sending a prompt.
pub async fn model_efforts(
    env: &[(String, String)],
) -> Result<HashMap<String, EffortCapabilities>> {
    let binary = crate::CopilotHarness
        .binary()
        .context("Copilot CLI not installed")?;
    let mut child = tokio::process::Command::new(binary)
        .args(["--server", "--stdio"])
        .envs(env.iter().cloned())
        .current_dir(std::env::temp_dir())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()?;
    let mut input = child.stdin.take().context("no stdin")?;
    let mut output = BufReader::new(child.stdout.take().context("no stdout")?);
    let result = tokio::time::timeout(Duration::from_secs(10), async {
        let body =
            json!({"jsonrpc":"2.0", "id":1, "method":"models.list", "params":{}}).to_string();
        input
            .write_all(format!("Content-Length: {}\r\n\r\n{}", body.len(), body).as_bytes())
            .await?;
        input.flush().await?;
        loop {
            let mut length = None;
            loop {
                let mut line = String::new();
                if output.read_line(&mut line).await? == 0 {
                    bail!("Copilot closed before reporting models");
                }
                if line.trim().is_empty() {
                    break;
                }
                if let Some(n) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                    length = Some(n.trim().parse::<usize>()?);
                }
            }
            let length = length.context("missing Content-Length")?;
            anyhow::ensure!(
                length <= 4 * 1024 * 1024,
                "Copilot catalog response too large"
            );
            let mut body = vec![0; length];
            output.read_exact(&mut body).await?;
            let response: Value = serde_json::from_slice(&body)?;
            if response["id"] != 1 {
                continue;
            }
            if !response["error"].is_null() {
                bail!("Copilot model discovery failed");
            }
            return Ok::<_, anyhow::Error>(parse_efforts(&response["result"]["models"]));
        }
    })
    .await;
    let _ = child.kill().await;
    result.context("Copilot model discovery timed out")?
}

fn parse_efforts(models: &Value) -> HashMap<String, EffortCapabilities> {
    models
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|m| {
            let id = m["id"].as_str()?;
            let levels = m["supportedReasoningEfforts"].as_array()?;
            let ids = levels.iter().filter_map(Value::as_str).collect::<Vec<_>>();
            Some((
                id.into(),
                EffortCapabilities::new(&ids, m["defaultReasoningEffort"].as_str()),
            ))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn preserves_model_specific_catalog() {
        let catalog = parse_efforts(&json!([
            {"id":"one", "supportedReasoningEfforts":["low", "high"], "defaultReasoningEffort":"low"},
            {"id":"two", "supportedReasoningEfforts":[]}, {"id":"unknown"}
        ]));
        assert!(catalog["one"].supports("high"));
        assert!(!catalog["one"].supports("xhigh"));
        assert_eq!(catalog["one"].default.as_deref(), Some("low"));
        assert!(catalog["two"].levels.is_empty());
        assert!(!catalog.contains_key("unknown"));
    }
}
