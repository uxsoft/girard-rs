//! Connects to one AWS profile and prints the Claude models it can reach,
//! then streams a one-word answer to prove invocation works.
//!
//! `cargo run -p bedrock --example bedrock_models -- [profile] [region]`

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "bedrock=debug".into()),
        )
        .init();
    let mut args = std::env::args().skip(1);
    let profile = args.next().unwrap_or_else(|| "default".into());
    let region = args.next().unwrap_or_else(|| "us-east-1".into());

    println!("profiles in ~/.aws/config:");
    for p in bedrock::profiles() {
        println!(
            "  {} ({})",
            p.name,
            p.region.as_deref().unwrap_or("no region")
        );
    }

    let session = bedrock::Session::new(&profile, &region);
    let Some(identity) = session.identity().await? else {
        println!("\n{profile}: not signed in — run `aws sso login --profile {profile}`");
        return Ok(());
    };
    println!(
        "\nconnected as {} ({})",
        identity.account,
        identity.detail.unwrap_or_default()
    );
    let models = session.models().await?;
    for m in &models {
        println!("  {} — {}", m.id, m.name);
    }

    // The newest Sonnet, as the provider's default model picks it — not the
    // first id, which sorts to a model the account may not be subscribed to.
    let model = models
        .iter()
        .filter(|m| m.id.contains("sonnet"))
        .max_by(|a, b| agent_core::models::cmp_newest(&a.id, &b.id))
        .or_else(|| models.first());
    let Some(model) = model else {
        return Ok(());
    };
    println!("\nstreaming from {}:", model.id);
    let body = bedrock::bedrock_body(
        &serde_json::json!({
            "model": model.id,
            "max_tokens": 64,
            "messages": [{"role": "user", "content": "Reply with the single word: ready"}],
        }),
        &[],
    );
    let mut events = Box::pin(session.invoke_stream(&model.id, &body).await?);
    use futures::StreamExt as _;
    while let Some(event) = events.next().await {
        let event = event?;
        if event["delta"]["type"] == "text_delta" {
            print!("{}", event["delta"]["text"].as_str().unwrap_or_default());
        }
        if event["type"] == "message_stop" {
            println!();
        }
    }
    Ok(())
}
