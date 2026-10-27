//! GitHub Copilot authentication: GitHub device flow, Copilot API token
//! exchange/refresh, and model discovery.
//!
//! Copilot's API is not a documented public API. Every endpoint, client id and
//! header that mimics an official client lives in [`consts`] so it can be
//! adjusted in one place.

pub mod consts;
mod device;
mod models;
mod session;
pub mod store;

pub use device::{DeviceCode, poll_device_flow, start_device_flow};
pub use models::{Model, ReasoningEffortSupport, claude_models, list_models};
pub use session::{
    CopilotSession, CopilotToken, GithubUser, exchange_token, fetch_quota, fetch_user,
};

/// No overall timeout: the gateway streams long responses through this client.
pub fn http_client() -> reqwest::Client {
    // Copilot's API wants the user agent of the editor it was made for.
    agent_core::http::builder()
        .user_agent(consts::USER_AGENT)
        .connect_timeout(std::time::Duration::from_secs(10))
        .build()
        .unwrap_or_else(|err| {
            tracing::warn!("http client: {err}; using defaults");
            reqwest::Client::new()
        })
}
