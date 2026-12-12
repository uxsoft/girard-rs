//! End-to-end check: Codex -> Girard gateway -> GitHub Copilot.
//!
//! `cargo run -p codex_harness --example codex_smoke -- [model] [prompt]`

use std::sync::Arc;

use agent_core::{Binding, Event, Harness, PermissionDecision, SpawnRequest, WireApi};
use anyhow::Context as _;
use futures::StreamExt;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(std::env::var("RUST_LOG").unwrap_or_else(|_| "warn".into()))
        .init();
    let mut args = std::env::args().skip(1);
    let model = args.next().unwrap_or_else(|| "gpt-5-mini".into());
    let prompt = args
        .next()
        .unwrap_or_else(|| "Run `echo hello` in the shell, then reply with exactly: done".into());

    let oauth = copilot_auth::store::load_oauth_token()?.context("not signed in to Copilot")?;
    let session = Arc::new(copilot_auth::CopilotSession::new(
        copilot_auth::http_client(),
        oauth,
    ));
    let gateway = model_gateway::start().await?;
    gateway.set_upstream(
        "copilot",
        Arc::new(providers::CopilotUpstream::new(session)),
    );

    let cwd = std::env::temp_dir().join("girard-codex-smoke");
    std::fs::create_dir_all(&cwd)?;
    let (proc, mut events) = codex_harness::CodexHarness.spawn(SpawnRequest {
        effort: None,
        default_effort: None,
        mcp_servers: Vec::new(),
        read_dirs: Vec::new(),
        container: None,
        auto_by_girard: false,
        state_dir: std::env::temp_dir(),
        models: Vec::new(),
        cwd: cwd.clone(),
        model: Some(model.clone()),
        mode: "auto".into(),
        resume: None,
        binding: Binding::Endpoint {
            base_url: gateway.openai_base("copilot"),
            api_key: gateway.secret.clone(),
            wire: WireApi::Responses,
            small_model: None,
            provider_name: "GitHub Copilot".into(),
            gateway: true,
        },
        runtime_dir: cwd.join(".run"),
        env: Vec::new(),
        tags: Vec::new(),
    })?;
    let mut sent = false;
    while let Some(ev) = events.next().await {
        match &ev {
            Event::Init { .. } if !sent => {
                println!("{ev:?}");
                proc.send_user_message(&prompt, &[]);
                sent = true;
            }
            Event::TextDelta { .. } | Event::ThinkingDelta { .. } => {}
            Event::PermissionRequest(req) => {
                println!("permission: {} {}", req.tool_name, req.input);
                proc.respond_permission(
                    &req.request_id,
                    PermissionDecision::Allow {
                        updated_input: req.input.clone(),
                    },
                );
            }
            Event::Result(info) => {
                println!("{ev:?}");
                if info.is_error {
                    std::process::exit(1);
                }
                break;
            }
            _ => println!("{ev:?}"),
        }
    }
    proc.kill();
    Ok(())
}
