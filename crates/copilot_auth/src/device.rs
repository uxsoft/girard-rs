use std::time::Duration;

use anyhow::{Context, Result, bail};
use serde::Deserialize;

use crate::consts::{ACCESS_TOKEN_URL, CLIENT_ID, DEVICE_CODE_URL, OAUTH_SCOPE};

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
        .send()
        .await
        .context("requesting device code")?
        .error_for_status()?;
    Ok(resp.json().await?)
}

#[derive(Deserialize)]
struct AccessTokenResponse {
    access_token: Option<String>,
    error: Option<String>,
    error_description: Option<String>,
    interval: Option<u64>,
}

/// Polls until the user authorizes the device, returning the GitHub OAuth token.
pub async fn poll_device_flow(http: &reqwest::Client, code: &DeviceCode) -> Result<String> {
    let mut interval = code.interval.max(1);
    let deadline = std::time::Instant::now() + Duration::from_secs(code.expires_in);
    loop {
        tokio::time::sleep(Duration::from_secs(interval)).await;
        if std::time::Instant::now() > deadline {
            bail!("device code expired; please sign in again");
        }
        let resp: AccessTokenResponse = http
            .post(ACCESS_TOKEN_URL)
            .header("accept", "application/json")
            .form(&[
                ("client_id", CLIENT_ID),
                ("device_code", code.device_code.as_str()),
                ("grant_type", "urn:ietf:params:oauth:grant-type:device_code"),
            ])
            .send()
            .await?
            .json()
            .await?;
        if let Some(token) = resp.access_token {
            return Ok(token);
        }
        match resp.error.as_deref() {
            Some("authorization_pending") => {}
            Some("slow_down") => interval = resp.interval.unwrap_or(interval + 5),
            Some(other) => bail!(
                "device flow failed: {other}: {}",
                resp.error_description.unwrap_or_default()
            ),
            None => bail!("unexpected device flow response"),
        }
    }
}
