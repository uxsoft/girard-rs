//! Sends a Chat Completions request to Bedrock through the real upstream,
//! the way Codex and Copilot CLI reach it: translated to Anthropic on the way
//! in and back to Chat Completions on the way out.
//!
//! `cargo run -p providers --example bedrock_chat -- [profile] [region]`

use futures::StreamExt as _;
use model_gateway::{CHAT_PATH, UpstreamReply};
use serde_json::json;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let mut args = std::env::args().skip(1);
    let profile = args.next().unwrap_or_else(|| "default".into());
    let region = args.next().unwrap_or_else(|| "us-east-1".into());

    let provider = providers::BedrockProvider::new(providers::BedrockConfig {
        id: "bedrock".into(),
        name: "AWS Bedrock".into(),
        profile: profile.clone(),
        region,
    });
    let Some(conn) = providers::Provider::connect(&provider).await? else {
        println!("{profile}: not signed in — run `aws sso login --profile {profile}`");
        return Ok(());
    };
    let model = conn
        .default_model()
        .map(|m| m.id.clone())
        .unwrap_or_default();
    println!("{} models, default {model}", conn.models.len());
    let upstream = conn.upstream.as_ref().expect("Bedrock serves the gateway");

    // A tool call, which is where the translation does the most work.
    let request = json!({
        "model": model,
        "stream": true,
        "max_tokens": 256,
        "messages": [
            {"role": "system", "content": "You always use the tools you are given."},
            {"role": "user", "content": "Run `echo hi` with the bash tool."},
        ],
        "tools": [{"type": "function", "function": {
            "name": "bash",
            "description": "Run a shell command",
            "parameters": {"type": "object", "properties": {"command": {"type": "string"}},
                           "required": ["command"]},
        }}],
    });
    let reply = upstream
        .send(CHAT_PATH, &request, true, Default::default())
        .expect("Bedrock answers the chat path")
        .await?;
    let UpstreamReply::Sse(mut events) = reply else {
        anyhow::bail!("expected a stream");
    };
    println!("\nchat.completions stream:");
    while let Some(bytes) = events.next().await {
        print!("{}", String::from_utf8_lossy(&bytes));
    }
    Ok(())
}
