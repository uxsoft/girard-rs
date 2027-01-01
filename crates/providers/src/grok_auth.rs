//! Grok subscription authentication: xAI's device flow, and a session that
//! keeps the access token fresh.
//!
//! xAI registers no OAuth clients for other apps, so signing in uses the
//! public client id of its own Grok CLI, as OpenCode does. Every address and
//! id of xAI's lives in [`consts`] so it can be adjusted in one place.

pub mod consts;
mod device;
mod session;
#[cfg(test)]
mod tests;

use std::sync::{Arc, LazyLock};

use anyhow::Result;
use serde::Deserialize;

pub use device::DeviceCode;
pub use session::{GrokSession, TokenStore};

/// For sign-in and account requests, which carry tokens: it follows no
/// redirect, so they can't be sent on to another address.
pub(crate) fn http_client() -> reqwest::Client {
    agent_core::http::builder()
        .connect_timeout(std::time::Duration::from_secs(10))
        .redirect(reqwest::redirect::Policy::none())
        .build()
        // Nothing but a broken TLS setup fails here, and every request would.
        .expect("HTTP client")
}

/// The one session of this process. xAI replaces the refresh token whenever
/// it is used, so two sessions would sign each other out.
pub fn session() -> &'static Arc<GrokSession> {
    static SESSION: LazyLock<Arc<GrokSession>> =
        LazyLock::new(|| Arc::new(GrokSession::new(consts::ISSUER, Arc::new(Keychain))));
    &SESSION
}

/// The refresh token in the OS keychain. The access token is only kept in
/// memory: it lasts hours, and both don't fit a Windows credential.
struct Keychain;

const ACCOUNT: &str = "refresh-token";

fn service() -> String {
    format!("{}grok", secrets::SERVICE_PREFIX)
}

impl TokenStore for Keychain {
    fn load(&self) -> Result<Option<String>> {
        secrets::load(&service(), ACCOUNT)
    }

    fn save(&self, refresh_token: &str) -> Result<()> {
        secrets::save(&service(), ACCOUNT, refresh_token)
    }

    fn clear(&self) -> Result<()> {
        secrets::clear(&service(), ACCOUNT)
    }
}

/// What the token endpoint answers, whether or not it gives a token.
#[derive(Default, Deserialize)]
pub(crate) struct TokenReply {
    pub access_token: Option<String>,
    pub refresh_token: Option<String>,
    pub expires_in: Option<u64>,
    pub error: Option<String>,
    pub error_description: Option<String>,
}
