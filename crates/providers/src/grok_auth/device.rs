use std::time::{Duration, Instant};

use anyhow::{Context as _, Result, bail};
use serde::Deserialize;

use super::{
    TokenReply,
    consts::{CLIENT_ID, REFERRER, SCOPE},
};

/// Per request; the device flow as a whole is bounded by the code's expiry.
pub(super) const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);
/// Longest wait between polls after transient failures.
const MAX_INTERVAL: u64 = 30;

#[derive(Clone, Deserialize)]
pub struct DeviceCode {
    pub(super) device_code: String,
    pub user_code: String,
    verification_uri: String,
    /// The same page with the code filled in.
    verification_uri_complete: Option<String>,
    #[serde(default = "default_expiry")]
    expires_in: u64,
    #[serde(default = "default_interval")]
    pub(super) interval: u64,
}

fn default_expiry() -> u64 {
    300
}

fn default_interval() -> u64 {
    5
}

impl DeviceCode {
    /// The page to approve the sign-in on.
    pub fn url(&self) -> &str {
        self.verification_uri_complete
            .as_deref()
            .unwrap_or(&self.verification_uri)
    }
}

pub(super) async fn start(http: &reqwest::Client, issuer: &str) -> Result<DeviceCode> {
    let resp = http
        .post(format!("{issuer}/device/code"))
        .header("accept", "application/json")
        .form(&[
            ("client_id", CLIENT_ID),
            ("scope", SCOPE),
            ("referrer", REFERRER),
        ])
        .timeout(REQUEST_TIMEOUT)
        .send()
        .await
        .context("Could not reach xAI to start signing in")?;
    let status = resp.status();
    let body = resp.text().await.context("Could not read xAI's response")?;
    if let Ok(code) = serde_json::from_str(&body) {
        return Ok(code);
    }
    let reply: TokenReply = serde_json::from_str(&body).unwrap_or_default();
    match reply.error_description.or(reply.error) {
        Some(why) => bail!("xAI refused to start signing in: {why}"),
        None => bail!("xAI refused to start signing in (HTTP {status})"),
    }
}

/// What one poll of the token endpoint means for the device flow.
pub(super) enum Step {
    Token(TokenReply),
    Pending,
    SlowDown,
    /// A transient problem; keep polling.
    Retry(String),
    Fail(String),
}

/// xAI answers a poll that gives no token yet with HTTP 400, so the body
/// counts before the status.
pub(super) fn classify(status: u16, body: &str) -> Step {
    let reply: TokenReply = serde_json::from_str(body).unwrap_or_default();
    if reply.access_token.is_some() {
        return if reply.refresh_token.is_some() {
            Step::Token(reply)
        } else {
            Step::Fail("xAI's sign-in gave no lasting token — sign in again".into())
        };
    }
    match reply.error.as_deref() {
        Some("authorization_pending") => Step::Pending,
        Some("slow_down") => Step::SlowDown,
        Some("expired_token") => Step::Fail("The sign-in code expired — sign in again".into()),
        Some("access_denied" | "authorization_denied") => {
            Step::Fail("Sign-in was cancelled on xAI's page".into())
        }
        Some(other) if status != 429 && status < 500 => Step::Fail(format!(
            "Grok sign-in failed: {}",
            reply.error_description.as_deref().unwrap_or(other)
        )),
        _ => Step::Retry(format!("HTTP {status}")),
    }
}

/// Polls until the user approves the sign-in.
pub(super) async fn poll(
    http: &reqwest::Client,
    issuer: &str,
    code: &DeviceCode,
) -> Result<TokenReply> {
    let mut interval = code.interval;
    let deadline = Instant::now() + Duration::from_secs(code.expires_in);
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            bail!("The sign-in code expired — sign in again");
        }
        tokio::time::sleep(Duration::from_secs(interval).min(remaining)).await;
        let sent = http
            .post(format!("{issuer}/token"))
            .header("accept", "application/json")
            .form(&[
                ("client_id", CLIENT_ID),
                ("device_code", code.device_code.as_str()),
                ("grant_type", "urn:ietf:params:oauth:grant-type:device_code"),
            ])
            .timeout(REQUEST_TIMEOUT)
            .send()
            .await;
        let step = match sent {
            Ok(resp) => {
                let status = resp.status().as_u16();
                match resp.text().await {
                    Ok(body) => classify(status, &body),
                    Err(err) => Step::Retry(err.to_string()),
                }
            }
            Err(err) => Step::Retry(err.to_string()),
        };
        match step {
            Step::Token(reply) => return Ok(reply),
            Step::Pending => {}
            Step::SlowDown => interval += 5,
            Step::Retry(reason) => {
                tracing::warn!("Grok sign-in poll failed, retrying: {reason}");
                interval = (interval + 5).min(MAX_INTERVAL);
            }
            Step::Fail(message) => bail!(message),
        }
    }
}
