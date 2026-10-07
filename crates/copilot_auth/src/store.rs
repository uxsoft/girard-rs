//! Persists the GitHub OAuth token in the OS keychain.

use anyhow::Result;

const SERVICE: &str = "dev.zedpilot.github";
const ACCOUNT: &str = "oauth-token";

fn entry() -> Result<keyring::Entry> {
    Ok(keyring::Entry::new(SERVICE, ACCOUNT)?)
}

pub fn load_oauth_token() -> Result<Option<String>> {
    if let Ok(tok) = std::env::var("ZEDPILOT_GITHUB_TOKEN")
        && !tok.is_empty()
    {
        return Ok(Some(tok));
    }
    match entry()?.get_password() {
        Ok(tok) => Ok(Some(tok)),
        Err(keyring::Error::NoEntry) => Ok(None),
        Err(e) => Err(e.into()),
    }
}

pub fn save_oauth_token(token: &str) -> Result<()> {
    entry()?.set_password(token)?;
    Ok(())
}

pub fn clear_oauth_token() -> Result<()> {
    match entry()?.delete_credential() {
        Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
        Err(e) => Err(e.into()),
    }
}
