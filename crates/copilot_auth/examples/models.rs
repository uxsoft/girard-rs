//! Lists the models the signed-in Copilot account can use.

use anyhow::Context as _;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let oauth = copilot_auth::store::load_oauth_token()?.context("not signed in")?;
    let session = copilot_auth::CopilotSession::new(copilot_auth::http_client(), oauth);
    let token = session.token().await?;
    for m in copilot_auth::list_models(session.http(), &token).await? {
        if m.is_enabled() {
            println!(
                "{:<32} {:?} x{:?}",
                m.id,
                m.supported_endpoints,
                m.multiplier()
            );
        }
    }
    Ok(())
}
