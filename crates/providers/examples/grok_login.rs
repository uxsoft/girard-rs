//! `cargo run -p providers --example grok_login` — signs in to Grok (if
//! needed) and lists the models the API offers the account.
use anyhow::{Context as _, Result};
use providers::grok_auth::{consts, session};

#[tokio::main]
async fn main() -> Result<()> {
    let session = session();
    let token = match session.access_token().await? {
        Some(token) => token,
        None => {
            let code = session.start_sign_in().await?;
            println!("Open {} and enter code: {}", code.url(), code.user_code);
            session.finish_sign_in(&code).await?;
            session.access_token().await?.context("not signed in")?
        }
    };
    println!("signed in as {:?}", session.email(&token).await);
    let resp = reqwest::Client::new()
        .get(format!("{}/models", consts::API_BASE))
        .header("user-agent", agent_core::http::USER_AGENT)
        .bearer_auth(&token)
        .send()
        .await?;
    println!("models: HTTP {}", resp.status());
    println!("{}", resp.text().await?);
    Ok(())
}
