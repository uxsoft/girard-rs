//! Persists the GitHub OAuth token in the OS keychain.

use anyhow::Result;

const ACCOUNT: &str = "oauth-token";

fn service() -> String {
    format!("{}github", secrets::SERVICE_PREFIX)
}

pub fn load_oauth_token() -> Result<Option<String>> {
    if let Ok(tok) = std::env::var("GIRARD_GITHUB_TOKEN")
        && !tok.is_empty()
    {
        return Ok(Some(tok));
    }
    secrets::load(&service(), ACCOUNT)
}

pub fn save_oauth_token(token: &str) -> Result<()> {
    secrets::save(&service(), ACCOUNT, token)
}

pub fn clear_oauth_token() -> Result<()> {
    secrets::clear(&service(), ACCOUNT)
}
