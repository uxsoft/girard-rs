use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow, bail};
use serde::Deserialize;

use crate::copilot_auth::consts::{ACCESS_TOKEN_URL, CLIENT_ID, DEVICE_CODE_URL, OAUTH_SCOPE};

/// Per request; the device flow as a whole is bounded by the code's expiry.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);
/// Longest wait between polls after transient failures.
const MAX_INTERVAL: u64 = 30;

#[derive(Debug, Clone, Deserialize)]
pub struct DeviceCode {
    pub device_code: String,
    pub user_code: String,
    pub verification_uri: String,
    pub expires_in: u64,
    pub interval: u64,
}

pub async fn start_device_flow(http: &reqwest::Client) -> Result<DeviceCode> {
    let resp = http
        .post(DEVICE_CODE_URL)
        .header("accept", "application/json")
        .form(&[("client_id", CLIENT_ID), ("scope", OAUTH_SCOPE)])
        .timeout(REQUEST_TIMEOUT)
        .send()
        .await
        .context("Could not reach GitHub to start signing in")?;
    let status = resp.status();
    let body = resp
        .text()
        .await
        .context("Could not read GitHub's response")?;
    parse_device_code(status.as_u16(), &body)
}

fn parse_device_code(status: u16, body: &str) -> Result<DeviceCode> {
    if let Ok(code) = serde_json::from_str::<DeviceCode>(body) {
        return Ok(code);
    }
    tracing::warn!("device code response ({status}): {body}");
    // GitHub reports some errors as 200 with an `error` field.
    if let Ok(err) = serde_json::from_str::<AccessTokenResponse>(body)
        && let Some(error) = err.error
    {
        bail!(
            "GitHub refused to start signing in: {}",
            err.error_description.unwrap_or(error)
        );
    }
    if !(200..300).contains(&status) {
        bail!("GitHub refused to start signing in (HTTP {status})");
    }
    Err(anyhow!("GitHub returned an unexpected response"))
}

#[derive(Deserialize)]
struct AccessTokenResponse {
    access_token: Option<String>,
    error: Option<String>,
    error_description: Option<String>,
    interval: Option<u64>,
}

/// What one poll of the access-token endpoint means for the device flow.
#[derive(Debug, PartialEq)]
enum Step {
    Token(String),
    Pending,
    SlowDown(Option<u64>),
    /// A transient problem; keep polling.
    Retry(String),
    Fail(String),
}

fn classify(status: u16, body: &str) -> Step {
    if status == 429 || status >= 500 {
        return Step::Retry(format!("HTTP {status}"));
    }
    let Ok(resp) = serde_json::from_str::<AccessTokenResponse>(body) else {
        return Step::Retry(format!("unexpected response (HTTP {status})"));
    };
    if let Some(token) = resp.access_token {
        return Step::Token(token);
    }
    match resp.error.as_deref() {
        Some("authorization_pending") => Step::Pending,
        Some("slow_down") => Step::SlowDown(resp.interval),
        Some("expired_token") => Step::Fail("The sign-in code expired — sign in again".into()),
        Some("access_denied") => Step::Fail("Sign-in was cancelled on GitHub".into()),
        Some(other) => Step::Fail(format!(
            "GitHub sign-in failed: {}",
            resp.error_description.as_deref().unwrap_or(other)
        )),
        None => Step::Retry(format!("unexpected response (HTTP {status})")),
    }
}

/// Polls until the user authorizes the device, returning the GitHub OAuth token.
pub async fn poll_device_flow(http: &reqwest::Client, code: &DeviceCode) -> Result<String> {
    let mut interval = code.interval.max(1);
    let deadline = Instant::now() + Duration::from_secs(code.expires_in);
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            bail!("The sign-in code expired — sign in again");
        }
        tokio::time::sleep(Duration::from_secs(interval).min(remaining)).await;
        let sent = http
            .post(ACCESS_TOKEN_URL)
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
            Step::Token(token) => return Ok(token),
            Step::Pending => {}
            Step::SlowDown(next) => interval = next.unwrap_or(interval + 5),
            Step::Retry(reason) => {
                tracing::warn!("device flow poll failed, retrying: {reason}");
                interval = (interval + 5).min(MAX_INTERVAL);
            }
            Step::Fail(message) => bail!(message),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_poll_responses() {
        assert_eq!(
            classify(200, r#"{"access_token":"gho_x","token_type":"bearer"}"#),
            Step::Token("gho_x".into())
        );
        assert_eq!(
            classify(200, r#"{"error":"authorization_pending"}"#),
            Step::Pending
        );
        assert_eq!(
            classify(200, r#"{"error":"slow_down","interval":10}"#),
            Step::SlowDown(Some(10))
        );
        assert!(matches!(
            classify(200, r#"{"error":"expired_token"}"#),
            Step::Fail(m) if m.contains("expired")
        ));
        assert!(matches!(
            classify(200, r#"{"error":"access_denied"}"#),
            Step::Fail(m) if m.contains("cancelled")
        ));
        assert!(matches!(
            classify(200, r#"{"error":"bad","error_description":"Nope"}"#),
            Step::Fail(m) if m.contains("Nope")
        ));
    }

    #[test]
    fn transient_poll_failures_retry() {
        assert!(matches!(classify(200, "<html>oops</html>"), Step::Retry(_)));
        assert!(matches!(classify(502, "Bad gateway"), Step::Retry(_)));
        assert!(matches!(classify(429, "{}"), Step::Retry(_)));
        assert!(matches!(classify(200, "{}"), Step::Retry(_)));
    }

    #[test]
    fn device_code_errors_are_readable() {
        let ok = parse_device_code(
            200,
            r#"{"device_code":"d","user_code":"ABCD-1234","verification_uri":"https://github.com/login/device","expires_in":900,"interval":5}"#,
        )
        .unwrap();
        assert_eq!(ok.user_code, "ABCD-1234");
        let err = parse_device_code(
            200,
            r#"{"error":"unauthorized_client","error_description":"Device flow disabled"}"#,
        )
        .unwrap_err();
        assert!(err.to_string().contains("Device flow disabled"));
        let err = parse_device_code(503, "<html/>").unwrap_err();
        assert!(err.to_string().contains("503"));
        let err = parse_device_code(200, "<html/>").unwrap_err();
        assert_eq!(err.to_string(), "GitHub returned an unexpected response");
    }
}
