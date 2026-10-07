//! `cargo run -p copilot_auth --example login` — signs in (if needed) and lists Claude models.
use anyhow::Result;
use copilot_auth::*;

#[tokio::main]
async fn main() -> Result<()> {
    let http = http_client();
    let oauth = match store::load_oauth_token()? {
        Some(t) => t,
        None => {
            let code = start_device_flow(&http).await?;
            println!(
                "Open {} and enter code: {}",
                code.verification_uri, code.user_code
            );
            let tok = poll_device_flow(&http, &code).await?;
            store::save_oauth_token(&tok)?;
            tok
        }
    };
    let user = fetch_user(&http, &oauth).await?;
    println!("signed in as {}", user.login);
    let session = CopilotSession::new(http.clone(), oauth);
    let token = session.token().await?;
    println!("api base: {} sku: {:?}", token.api_base(), token.sku);
    let models = list_models(&http, &token).await?;
    for m in &models {
        println!(
            "{:<32} vendor={:<10} picker={} endpoints={:?} policy={:?}",
            m.id,
            m.vendor,
            m.model_picker_enabled,
            m.supported_endpoints,
            m.policy.as_ref().map(|p| &p.state)
        );
    }
    println!("\nclaude picker models:");
    for m in claude_models(&models) {
        println!("  {} ({})", m.display_name(), m.id);
    }
    Ok(())
}
