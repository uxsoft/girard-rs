//! Persists the GitHub OAuth token in the OS keychain.

use anyhow::Result;

const SERVICE: &str = "dev.zedpilot.github";
const ACCOUNT: &str = "oauth-token";

pub fn load_oauth_token() -> Result<Option<String>> {
    if let Ok(tok) = std::env::var("ZEDPILOT_GITHUB_TOKEN")
        && !tok.is_empty()
    {
        return Ok(Some(tok));
    }
    secrets::load(SERVICE, ACCOUNT)
}

pub fn save_oauth_token(token: &str) -> Result<()> {
    secrets::save(SERVICE, ACCOUNT, token)
}

pub fn clear_oauth_token() -> Result<()> {
    secrets::clear(SERVICE, ACCOUNT)
}
