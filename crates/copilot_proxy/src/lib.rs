//! Wisp's local model gateway.
//!
//! One localhost server, many upstreams: each signed-in provider registers an
//! [`Upstream`] under an id and is served at `/p/<id>/v1/...` in whichever wire
//! format a harness speaks:
//!
//! * `/v1/messages` — Anthropic Messages (Claude Code). Passed through when the
//!   upstream serves Messages for the model, otherwise translated to Chat
//!   Completions (see [`translate`]).
//! * `/v1/responses` — OpenAI Responses (Codex). Passed through when served,
//!   otherwise translated to Chat Completions (see [`responses`]).
//! * `/v1/chat/completions` — passed through.
//!
//! Requests are authenticated with a per-launch secret; upstream credentials
//! (refreshed Copilot tokens, API keys) never leave the app.

pub mod responses;
mod server;
mod sse;
pub mod translate;

use std::sync::Arc;

use anyhow::{Result, bail};
use futures::future::BoxFuture;

pub use server::{ProxyHandle, start};

/// Endpoint paths, relative to [`UpstreamCredentials::api_base`].
pub const MESSAGES_PATH: &str = "/v1/messages";
pub const CHAT_PATH: &str = "/chat/completions";
pub const RESPONSES_PATH: &str = "/responses";

/// Where to send upstream requests and how to authenticate them.
#[derive(Clone, Debug)]
pub struct UpstreamCredentials {
    pub api_base: String,
    pub headers: Vec<(String, String)>,
}

/// Upstream-specific behaviour the gateway needs to know about.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Flavor {
    /// GitHub Copilot: initiator headers for premium-request billing, model id
    /// mapping, and Messages request repairs.
    Copilot,
    /// A plain OpenAI-compatible API.
    OpenAi,
}

/// Something that can produce fresh upstream credentials and model metadata.
pub trait Upstream: Send + Sync + 'static {
    fn flavor(&self) -> Flavor {
        Flavor::OpenAi
    }
    fn credentials(&self) -> BoxFuture<'_, Result<UpstreamCredentials>>;
    /// Models with their `supported_endpoints` (see the `*_PATH` constants).
    fn models(&self) -> BoxFuture<'_, Result<Vec<copilot_auth::Model>>>;
}

/// [`Upstream`] backed by a signed-in Copilot session. Caches the model list.
pub struct CopilotUpstream {
    session: Arc<copilot_auth::CopilotSession>,
    models: tokio::sync::Mutex<Option<Vec<copilot_auth::Model>>>,
}

impl CopilotUpstream {
    pub fn new(session: Arc<copilot_auth::CopilotSession>) -> Self {
        Self {
            session,
            models: Default::default(),
        }
    }
}

impl Upstream for CopilotUpstream {
    fn flavor(&self) -> Flavor {
        Flavor::Copilot
    }

    fn credentials(&self) -> BoxFuture<'_, Result<UpstreamCredentials>> {
        Box::pin(async move {
            let tok = self.session.token().await?;
            Ok(UpstreamCredentials {
                api_base: tok.api_base(),
                headers: copilot_auth::consts::copilot_api_headers(&tok.token)
                    .into_iter()
                    .map(|(k, v)| (k.to_string(), v))
                    .collect(),
            })
        })
    }

    fn models(&self) -> BoxFuture<'_, Result<Vec<copilot_auth::Model>>> {
        Box::pin(async move {
            let mut guard = self.models.lock().await;
            if let Some(models) = guard.as_ref() {
                return Ok(models.clone());
            }
            let tok = self.session.token().await?;
            let models = copilot_auth::list_models(self.session.http(), &tok).await?;
            *guard = Some(models.clone());
            Ok(models)
        })
    }
}

/// [`Upstream`] for an OpenAI-compatible endpoint (OpenRouter, a local server, ...).
pub struct OpenAiUpstream {
    http: reqwest::Client,
    api_base: String,
    api_key: String,
    /// Endpoints every model is assumed to support.
    endpoints: Vec<String>,
    models: tokio::sync::Mutex<Option<Vec<copilot_auth::Model>>>,
}

impl OpenAiUpstream {
    /// `api_base` is the URL the API paths hang off, e.g. `https://openrouter.ai/api/v1`.
    pub fn new(api_base: &str, api_key: &str, supports_responses: bool) -> Self {
        let mut endpoints = vec![CHAT_PATH.to_string()];
        if supports_responses {
            endpoints.push(RESPONSES_PATH.to_string());
        }
        Self {
            http: copilot_auth::http_client(),
            api_base: api_base.trim_end_matches('/').to_string(),
            api_key: api_key.to_string(),
            endpoints,
            models: Default::default(),
        }
    }

    /// An upstream with a fixed model list instead of `GET /models`.
    pub fn with_models(api_base: &str, api_key: &str, models: Vec<copilot_auth::Model>) -> Self {
        let upstream = Self::new(api_base, api_key, false);
        *upstream.models.try_lock().expect("fresh mutex") = Some(models);
        upstream
    }

    /// Fetches `GET /models`, bypassing the cache.
    pub async fn fetch_models(&self) -> Result<Vec<copilot_auth::Model>> {
        let mut req = self.http.get(format!("{}/models", self.api_base));
        if !self.api_key.is_empty() {
            req = req.bearer_auth(&self.api_key);
        }
        let resp = req.send().await?;
        let status = resp.status();
        if !status.is_success() {
            let body = resp.text().await.unwrap_or_default();
            bail!("listing models failed ({status}): {}", truncate(&body, 300));
        }
        let body: serde_json::Value = resp.json().await?;
        let list = body["data"]
            .as_array()
            .or_else(|| body.as_array())
            .cloned()
            .unwrap_or_default();
        let mut models: Vec<copilot_auth::Model> = list
            .into_iter()
            .filter_map(|m| {
                let id = m["id"].as_str()?.to_string();
                Some(copilot_auth::Model {
                    name: m["name"].as_str().unwrap_or(&id).to_string(),
                    vendor: id.split('/').next().unwrap_or_default().to_string(),
                    id,
                    preview: false,
                    model_picker_enabled: true,
                    supported_endpoints: self.endpoints.clone(),
                    capabilities: serde_json::from_value(m["capabilities"].clone()).ok(),
                    supported_reasoning_efforts: serde_json::from_value(
                        m.get("supported_reasoning_efforts")
                            .or_else(|| m.get("supportedReasoningEfforts"))
                            .cloned()
                            .unwrap_or_default(),
                    )
                    .ok(),
                    default_reasoning_effort: m
                        .get("default_reasoning_effort")
                        .or_else(|| m.get("defaultReasoningEffort"))
                        .and_then(|v| v.as_str())
                        .map(str::to_string),
                    policy: None,
                    billing: None,
                })
            })
            .collect();
        models.sort_by(|a, b| a.id.cmp(&b.id));
        Ok(models)
    }
}

impl Upstream for OpenAiUpstream {
    fn credentials(&self) -> BoxFuture<'_, Result<UpstreamCredentials>> {
        Box::pin(async move {
            let mut headers = Vec::new();
            if !self.api_key.is_empty() {
                headers.push((
                    "authorization".to_string(),
                    format!("Bearer {}", self.api_key),
                ));
            }
            Ok(UpstreamCredentials {
                api_base: self.api_base.clone(),
                headers,
            })
        })
    }

    fn models(&self) -> BoxFuture<'_, Result<Vec<copilot_auth::Model>>> {
        Box::pin(async move {
            let mut guard = self.models.lock().await;
            if let Some(models) = guard.as_ref() {
                return Ok(models.clone());
            }
            let models = self.fetch_models().await?;
            *guard = Some(models.clone());
            Ok(models)
        })
    }
}

fn truncate(s: &str, n: usize) -> String {
    if s.chars().count() <= n {
        s.to_string()
    } else {
        format!("{}…", s.chars().take(n).collect::<String>())
    }
}

#[cfg(test)]
mod stream_tests;
