//! OpenAI-compatible endpoints (OpenRouter, OpenAI, local servers) and the
//! offline development upstream.

use std::sync::Arc;

use agent_core::{ModelInfo, ProviderKind, WireApi};
use anyhow::{Context as _, Result};
use futures::future::BoxFuture;
use gateway::{CHAT_PATH, MESSAGES_PATH, OpenAiUpstream, RESPONSES_PATH};

use crate::{
    Connection, DEV_ID, Provider, USAGE_TIMEOUT, Usage, model_info, registry::EndpointConfig,
    upstream_model, usage,
};

const KEY_ACCOUNT: &str = "api-key";

fn key_service(id: &str) -> String {
    format!("{}provider.{id}", secrets::SERVICE_PREFIX)
}

pub(crate) fn load_key(id: &str) -> Result<Option<String>> {
    secrets::load(&key_service(id), KEY_ACCOUNT)
}

pub(crate) fn save_key(id: &str, key: &str) -> Result<()> {
    secrets::save(&key_service(id), KEY_ACCOUNT, key)
}

pub(crate) fn clear_key(id: &str) -> Result<()> {
    secrets::clear(&key_service(id), KEY_ACCOUNT)
}

/// A user-configured OpenAI-compatible endpoint; the API key lives in the
/// OS keychain.
pub struct OpenAiCompatibleProvider {
    config: EndpointConfig,
}

impl OpenAiCompatibleProvider {
    pub fn new(config: EndpointConfig) -> Self {
        Self { config }
    }

    pub fn config(&self) -> &EndpointConfig {
        &self.config
    }
}

impl Provider for OpenAiCompatibleProvider {
    fn id(&self) -> &str {
        &self.config.id
    }

    fn kind(&self) -> ProviderKind {
        ProviderKind::OpenAiCompatible
    }

    fn name(&self) -> String {
        self.config.name.clone()
    }

    fn connect(&self) -> BoxFuture<'_, Result<Option<Connection>>> {
        Box::pin(async move {
            let id = self.config.id.clone();
            let key = crate::blocking(move || load_key(&id))
                .await?
                .unwrap_or_default();
            let listed = fetch_models(&self.config.base_url, &key, self.config.supports_responses)
                .await
                .with_context(|| format!("Could not reach {}", self.config.base_url))?;
            let upstream = Arc::new(OpenAiUpstream::new(
                &self.config.base_url,
                &key,
                listed.iter().map(upstream_model).collect(),
            ));
            Ok(Some(Connection {
                account: host(&self.config.base_url),
                detail: None,
                models: listed.iter().map(model_info).collect(),
                upstream: Some(upstream),
                direct: Some((self.config.base_url.clone(), key)),
                env: Vec::new(),
            }))
        })
    }

    /// Only OpenRouter reports usage, for the key's spend and limit.
    fn usage(&self) -> BoxFuture<'_, Result<Option<Usage>>> {
        Box::pin(async move {
            if host(&self.config.base_url) != "openrouter.ai" {
                return Ok(None);
            }
            let id = self.config.id.clone();
            let key = crate::blocking(move || load_key(&id))
                .await?
                .unwrap_or_default();
            let url = format!("{}/key", self.config.base_url.trim_end_matches('/'));
            let v: serde_json::Value = reqwest::Client::new()
                .get(&url)
                .bearer_auth(key)
                .timeout(USAGE_TIMEOUT)
                .send()
                .await?
                .error_for_status()
                .context("Could not read OpenRouter usage")?
                .json()
                .await?;
            let mut result = Usage::new(None, None);
            usage::parse_openrouter_key(&v, &mut result);
            Ok(Some(result))
        })
    }

    fn logout(&self) -> BoxFuture<'_, Result<()>> {
        let id = self.config.id.clone();
        Box::pin(crate::blocking(move || clear_key(&id)))
    }

    fn removable(&self) -> bool {
        true
    }
}

/// The models `GET /models` lists at `api_base`, each assumed served on
/// Chat Completions, and on Responses when the endpoint `supports_responses`.
async fn fetch_models(
    api_base: &str,
    api_key: &str,
    supports_responses: bool,
) -> Result<Vec<copilot_auth::Model>> {
    let mut endpoints = vec![CHAT_PATH.to_string()];
    if supports_responses {
        endpoints.push(RESPONSES_PATH.to_string());
    }
    let mut req = http().get(format!("{}/models", api_base.trim_end_matches('/')));
    if !api_key.is_empty() {
        req = req.bearer_auth(api_key);
    }
    let resp = req.send().await?;
    let status = resp.status();
    if !status.is_success() {
        let body = resp.text().await.unwrap_or_default();
        anyhow::bail!("listing models failed ({status}): {}", truncate(&body, 300));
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
                supported_endpoints: endpoints.clone(),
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

fn http() -> reqwest::Client {
    reqwest::Client::builder()
        .user_agent(concat!("girard/", env!("CARGO_PKG_VERSION")))
        .connect_timeout(std::time::Duration::from_secs(10))
        .build()
        .unwrap_or_default()
}

fn truncate(s: &str, n: usize) -> String {
    if s.chars().count() <= n {
        s.to_string()
    } else {
        format!("{}…", s.chars().take(n).collect::<String>())
    }
}

fn host(url: &str) -> String {
    let rest = url.split_once("://").map_or(url, |(_, r)| r);
    rest.split('/').next().unwrap_or(rest).to_string()
}

/// `GIRARD_DEV_UPSTREAM=<anthropic-compatible base url>`: an offline fake
/// Messages API (see `scripts/fake_anthropic.py`) for UI development.
pub struct DevProvider {
    base_url: String,
}

impl DevProvider {
    pub fn from_env() -> Option<Self> {
        let base_url = std::env::var("GIRARD_DEV_UPSTREAM").ok()?;
        (!base_url.is_empty()).then(|| Self {
            base_url: base_url.trim_end_matches('/').to_string(),
        })
    }
}

impl Provider for DevProvider {
    fn id(&self) -> &str {
        DEV_ID
    }

    fn kind(&self) -> ProviderKind {
        ProviderKind::OpenAiCompatible
    }

    fn name(&self) -> String {
        "Dev upstream".into()
    }

    fn connect(&self) -> BoxFuture<'_, Result<Option<Connection>>> {
        Box::pin(async move {
            let models: Vec<copilot_auth::Model> =
                ["claude-sonnet-4.5", "claude-opus-4.1", "claude-haiku-4.5"]
                    .iter()
                    .map(|id| {
                        serde_json::from_value(serde_json::json!({
                            "id": id, "name": id, "vendor": "Anthropic",
                            "model_picker_enabled": true,
                            "supported_endpoints": [MESSAGES_PATH],
                        }))
                    })
                    .collect::<Result<_, _>>()?;
            let mut infos: Vec<ModelInfo> = models.iter().map(model_info).collect();
            infos[0].is_default = true;
            for m in &mut infos {
                m.wires = vec![WireApi::Messages];
            }
            Ok(Some(Connection {
                account: self.base_url.clone(),
                detail: Some("offline fake".into()),
                models: infos,
                upstream: Some(Arc::new(OpenAiUpstream::new(
                    &self.base_url,
                    "dev",
                    models.iter().map(upstream_model).collect(),
                ))),
                direct: None,
                env: Vec::new(),
            }))
        })
    }

    fn logout(&self) -> BoxFuture<'_, Result<()>> {
        Box::pin(async { Ok(()) })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_host() {
        assert_eq!(host("https://openrouter.ai/api/v1"), "openrouter.ai");
        assert_eq!(host("http://localhost:11434/v1"), "localhost:11434");
    }
}
