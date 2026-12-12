//! End-to-end check of the Copilot CLI harness (native sign-in), including a
//! resume via `session/load`.
//!
//! `cargo run -p copilot_harness --example copilot_smoke -- [model] [prompt]`

use agent_core::{Binding, Event, EventStream, Harness, PermissionDecision, SpawnRequest};
use futures::StreamExt;

async fn turn(
    proc: &dyn agent_core::AgentProcess,
    events: &mut EventStream,
    prompt: &str,
) -> Option<String> {
    let mut session = None;
    while let Some(ev) = events.next().await {
        match &ev {
            Event::Init { session_id, .. } if session.is_none() => {
                println!("{ev:?}");
                session = Some(session_id.clone());
                proc.send_user_message(prompt, &[]);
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
                return session;
            }
            Event::Exited { .. } => {
                println!("{ev:?}");
                std::process::exit(1);
            }
            _ => println!("{ev:?}"),
        }
    }
    None
}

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

    let cwd = std::env::temp_dir().join("girard-copilot-smoke");
    std::fs::create_dir_all(&cwd)?;
    let req = |resume: Option<String>| SpawnRequest {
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
        mode: "agent".into(),
        resume,
        binding: Binding::Native,
        runtime_dir: cwd.join(".run"),
        env: Vec::new(),
        tags: Vec::new(),
    };
    let (proc, mut events) = copilot_harness::CopilotHarness.spawn(req(None))?;
    let session = turn(proc.as_ref(), &mut events, &prompt).await;
    drop(proc);

    println!("--- resuming {session:?}");
    let (proc, mut events) = copilot_harness::CopilotHarness.spawn(req(session))?;
    turn(
        proc.as_ref(),
        &mut events,
        "What shell command did you run earlier? Reply with just the command.",
    )
    .await;
    Ok(())
}
