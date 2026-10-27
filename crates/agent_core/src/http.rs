//! What every HTTP client of Girard's has in common.

/// `girard/<version>`, sent with every request Girard makes as itself.
pub const USER_AGENT: &str = concat!("girard/", env!("CARGO_PKG_VERSION"));

/// A client builder that sends [`USER_AGENT`]; callers add their timeouts.
pub fn builder() -> reqwest::ClientBuilder {
    reqwest::Client::builder().user_agent(USER_AGENT)
}

/// A client for responses streamed for as long as the model writes: it
/// gives up on connecting, never on a slow body.
pub fn streaming_client() -> reqwest::Client {
    builder()
        .connect_timeout(std::time::Duration::from_secs(10))
        .build()
        .unwrap_or_default()
}
