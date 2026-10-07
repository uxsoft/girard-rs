use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use tokio::sync::Mutex;

use crate::consts::{
    COPILOT_TOKEN_URL, COPILOT_USER_URL, DEFAULT_API_BASE, EDITOR_PLUGIN_VERSION, EDITOR_VERSION,
    GITHUB_USER_URL,
};

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct CopilotToken {
    pub token: String,
    pub expires_at: i64,
    #[serde(default)]
    pub refresh_in: Option<i64>,
    #[serde(default)]
    pub sku: Option<String>,
    #[serde(default)]
    pub endpoints: Option<Endpoints>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct Endpoints {
    pub api: Option<String>,
}

impl CopilotToken {
    pub fn api_base(&self) -> String {
        self.endpoints
            .as_ref()
            .and_then(|e| e.api.clone())
            .unwrap_or_else(|| DEFAULT_API_BASE.to_string())
            .trim_end_matches('/')
            .to_string()
    }

    fn expires_soon(&self) -> bool {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs() as i64)
            .unwrap_or_default();
        self.expires_at - now < 120
    }
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct GithubUser {
    pub login: String,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub avatar_url: Option<String>,
}

pub async fn exchange_token(http: &reqwest::Client, oauth_token: &str) -> Result<CopilotToken> {
    let resp = http
        .get(COPILOT_TOKEN_URL)
        .header("authorization", format!("token {oauth_token}"))
        .header("accept", "application/json")
        .header("editor-version", EDITOR_VERSION)
        .header("editor-plugin-version", EDITOR_PLUGIN_VERSION)
        .send()
        .await
        .context("requesting Copilot token")?;
    let status = resp.status();
    if !status.is_success() {
        let body = resp.text().await.unwrap_or_default();
        if status.as_u16() == 401 {
            bail!("GitHub sign-in expired (401). Please sign in again.");
        }
        if status.as_u16() == 403 || status.as_u16() == 404 {
            bail!("This GitHub account has no active Copilot subscription ({status}): {body}");
        }
        bail!("Copilot token exchange failed ({status}): {body}");
    }
    Ok(resp.json().await?)
}

pub async fn fetch_user(http: &reqwest::Client, oauth_token: &str) -> Result<GithubUser> {
    Ok(http
        .get(GITHUB_USER_URL)
        .header("authorization", format!("token {oauth_token}"))
        .header("accept", "application/vnd.github+json")
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?)
}

/// The account's Copilot plan and quotas (`copilot_plan`, `quota_snapshots`,
/// `quota_reset_date`), as raw JSON: the shape changes as billing does.
pub async fn fetch_quota(http: &reqwest::Client, oauth_token: &str) -> Result<serde_json::Value> {
    Ok(http
        .get(COPILOT_USER_URL)
        .header("authorization", format!("token {oauth_token}"))
        .header("accept", "application/json")
        .header("editor-version", EDITOR_VERSION)
        .header("editor-plugin-version", EDITOR_PLUGIN_VERSION)
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?)
}

/// A signed-in Copilot session that hands out fresh API tokens on demand.
pub struct CopilotSession {
    http: reqwest::Client,
    oauth_token: String,
    token: Mutex<Option<CopilotToken>>,
}

impl CopilotSession {
    pub fn new(http: reqwest::Client, oauth_token: String) -> Self {
        Self {
            http,
            oauth_token,
            token: Mutex::new(None),
        }
    }

    pub fn http(&self) -> &reqwest::Client {
        &self.http
    }

    pub fn oauth_token(&self) -> &str {
        &self.oauth_token
    }

    /// Returns a valid Copilot API token, refreshing it if it is about to expire.
    pub async fn token(&self) -> Result<CopilotToken> {
        let mut guard = self.token.lock().await;
        if let Some(tok) = guard.as_ref()
            && !tok.expires_soon()
        {
            return Ok(tok.clone());
        }
        let fresh = exchange_token(&self.http, &self.oauth_token).await?;
        *guard = Some(fresh.clone());
        Ok(fresh)
    }
}
