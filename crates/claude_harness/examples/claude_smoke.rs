//! End-to-end check: Claude Code -> (gateway to Copilot | fake upstream) with one tool call.
//!
//! `cargo run -p claude_harness --example claude_smoke -- [--fake http://127.0.0.1:PORT] [--model ID] [--mode manual|acceptEdits|plan|auto] [prompt]`
use std::{collections::BTreeMap, sync::Arc};

use agent_core::{Event, PermissionDecision};
use anyhow::{Context, Result};
use claude_harness::*;
use futures::StreamExt;

#[tokio::main]
async fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::from_default_env())
        .init();
    let mut args = std::env::args().skip(1);
    let mut fake = None;
    let mut model = None;
    let mut mode = PermissionMode::Manual;
    let mut prompt =
        "Run the shell command `echo hello-from-tool` and tell me its output.".to_string();
    while let Some(a) = args.next() {
        match a.as_str() {
            "--fake" => fake = args.next(),
            "--model" => model = args.next(),
            "--mode" => {
                mode = args
                    .next()
                    .as_deref()
                    .and_then(PermissionMode::from_cli)
                    .unwrap_or_default()
            }
            other => prompt = other.to_string(),
        }
    }

    let _gateway;
    let endpoint = if let Some(base_url) = fake {
        ModelEndpoint {
            base_url,
            secret: "fake".into(),
        }
    } else {
        let oauth = copilot_auth::store::load_oauth_token()?
            .context("not signed in; run `cargo run -p copilot_auth --example login` first")?;
        let session = Arc::new(copilot_auth::CopilotSession::new(
            copilot_auth::http_client(),
            oauth,
        ));
        let upstream = Arc::new(providers::CopilotUpstream::new(session));
        if model.is_none() {
            let models = model_gateway::Upstream::models(upstream.as_ref()).await?;
            model = models
                .iter()
                .filter(|m| m.enabled)
                .filter(|m| {
                    agent_core::models::claude_family(&m.id)
                        == Some(agent_core::models::ClaudeFamily::Sonnet)
                })
                .map(|m| m.id.clone())
                .max();
        }
        _gateway = model_gateway::start().await?;
        _gateway.set_upstream("copilot", upstream);
        ModelEndpoint {
            base_url: _gateway.anthropic_base("copilot"),
            secret: _gateway.secret.clone(),
        }
    };
    let cwd = std::env::temp_dir().join("girard-smoke");
    std::fs::create_dir_all(&cwd)?;
    println!("model={model:?} mode={mode:?} cwd={}", cwd.display());

    let (proc, mut events) = ClaudeProcess::spawn(SpawnOptions {
        claude_path: agent_core::HarnessKind::ClaudeCode.locate()?,
        cwd: cwd.clone(),
        model: model.clone(),
        mode,
        resume: None,
        endpoint: Some(endpoint),
        settings_env: BTreeMap::from([(
            "ANTHROPIC_DEFAULT_HAIKU_MODEL".to_string(),
            model.clone().unwrap_or_default(),
        )]),
        runtime_dir: cwd.join(".run"),
        mcp_servers: vec![],
        extra_args: vec![],
        tags: Vec::new(),
        container: None,
        auto_by_girard: false,
        state_dir: std::env::temp_dir(),
    })?;
    proc.send_user_message(&prompt, &[]);

    let mut deltas = 0;
    let timeout = tokio::time::sleep(std::time::Duration::from_secs(180));
    tokio::pin!(timeout);
    loop {
        let ev = tokio::select! {
            ev = events.next() => ev,
            _ = &mut timeout => { anyhow::bail!("timed out") }
        };
        let Some(ev) = ev else { break };
        match ev {
            Event::TextDelta { .. } => deltas += 1,
            Event::Stderr(l) => eprintln!("stderr: {l}"),
            Event::PermissionRequest(p) => {
                println!("PERMISSION {} {} -> allow", p.tool_name, p.input);
                proc.respond_permission(
                    &p.request_id,
                    PermissionDecision::Allow {
                        updated_input: p.input,
                    },
                );
            }
            Event::Result(r) => {
                println!("RESULT {r:?}");
                println!("text deltas: {deltas}");
                proc.kill();
            }
            Event::Exited { code, signal } => {
                println!("EXITED {code:?} signal {signal:?}");
                break;
            }
            other => println!("{other:?}"),
        }
    }
    Ok(())
}
