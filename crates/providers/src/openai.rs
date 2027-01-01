//! OpenAI-compatible endpoints (OpenRouter, OpenAI, local servers) and the
//! offline development upstream.

use std::sync::Arc;

use agent_core::{ModelInfo, ProviderKind};
use anyhow::{Context as _, Result};
use futures::future::BoxFuture;
use model_gateway::{CHAT_PATH, MESSAGES_PATH, OpenAiUpstream, RESPONSES_PATH};
use serde::{Deserialize, Deserializer, de::DeserializeOwned};
use serde_json::Value;

use crate::{
    Connection, DEV_ID, ListedModel, Provider, USAGE_TIMEOUT, Usage, catalog_effort,
    registry::EndpointConfig, usage,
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
                listed.iter().map(ListedModel::upstream_model).collect(),
            ));
            Ok(Some(Connection {
                account: host(&self.config.base_url),
                detail: None,
                models: listed.iter().map(ListedModel::model_info).collect(),
                upstream: Some(upstream),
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
            let v: serde_json::Value = http()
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
) -> Result<Vec<ListedModel>> {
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
    Ok(parse_models(&resp.json().await?, &endpoints))
}

/// The models in a `GET /models` response, sorted by id, each served on
/// `endpoints`.
pub(crate) fn parse_models(body: &Value, endpoints: &[String]) -> Vec<ListedModel> {
    let list = body["data"]
        .as_array()
        .or_else(|| body.as_array())
        .cloned()
        .unwrap_or_default();
    let mut models: Vec<ListedModel> = list
        .into_iter()
        .filter_map(|m| {
            let entry: ListingEntry = serde_json::from_value(m).ok()?;
            let id = entry.id?;
            let caps = entry.capabilities.unwrap_or_default();
            let support = caps.supports.and_then(|s| s.reasoning_effort);
            let levels = entry
                .supported_reasoning_efforts
                .or(caps.supported_reasoning_efforts)
                .or(caps.reasoning_effort)
                .or(match &support {
                    Some(EffortSupport::Levels(levels)) => Some(levels.clone()),
                    _ => None,
                });
            Some(ListedModel {
                name: entry.name.filter(|n| !n.is_empty()).unwrap_or(id.clone()),
                vendor: id.split('/').next().unwrap_or_default().to_string(),
                endpoints: endpoints.to_vec(),
                enabled: true,
                listed: true,
                multiplier: None,
                effort: catalog_effort(
                    levels.as_deref(),
                    entry
                        .default_reasoning_effort
                        .or(caps.default_reasoning_effort)
                        .as_deref(),
                    matches!(support, Some(EffortSupport::Flag(false))),
                ),
                context_window: entry
                    .context_length
                    .or(entry.max_model_len)
                    .filter(|n| *n > 0),
                id,
            })
        })
        .collect();
    models.sort_by(|a, b| a.id.cmp(&b.id));
    models
}

/// An entry of a `GET /models` listing. A field of an unexpected shape reads
/// as missing rather than dropping the model.
#[derive(Deserialize)]
struct ListingEntry {
    #[serde(default, deserialize_with = "lenient")]
    id: Option<String>,
    #[serde(default, deserialize_with = "lenient")]
    name: Option<String>,
    #[serde(
        default,
        deserialize_with = "lenient",
        alias = "supportedReasoningEfforts"
    )]
    supported_reasoning_efforts: Option<Vec<String>>,
    #[serde(
        default,
        deserialize_with = "lenient",
        alias = "defaultReasoningEffort"
    )]
    default_reasoning_effort: Option<String>,
    #[serde(default, deserialize_with = "lenient")]
    capabilities: Option<ListingCapabilities>,
    /// The context window, as OpenRouter lists it.
    #[serde(default, deserialize_with = "lenient")]
    context_length: Option<u64>,
    /// The context window, as vLLM lists it.
    #[serde(default, deserialize_with = "lenient")]
    max_model_len: Option<u64>,
}

#[derive(Default, Deserialize)]
struct ListingCapabilities {
    /// The accepted levels, as xAI lists them.
    #[serde(default, deserialize_with = "lenient")]
    reasoning_effort: Option<Vec<String>>,
    #[serde(default, deserialize_with = "lenient")]
    default_reasoning_effort: Option<String>,
    #[serde(
        default,
        deserialize_with = "lenient",
        alias = "supportedReasoningEfforts"
    )]
    supported_reasoning_efforts: Option<Vec<String>>,
    #[serde(default, deserialize_with = "lenient")]
    supports: Option<ListingSupports>,
}

#[derive(Deserialize)]
struct ListingSupports {
    #[serde(default, deserialize_with = "lenient")]
    reasoning_effort: Option<EffortSupport>,
}

/// `supports.reasoning_effort` is either a flag or the accepted levels.
#[derive(Deserialize)]
#[serde(untagged)]
enum EffortSupport {
    Flag(bool),
    Levels(Vec<String>),
}

fn lenient<'de, D: Deserializer<'de>, T: DeserializeOwned>(d: D) -> Result<Option<T>, D::Error> {
    Ok(serde_json::from_value(Value::deserialize(d)?).ok())
}

fn http() -> reqwest::Client {
    agent_core::http::streaming_client()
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

/// `GIRARD_DEV_UPSTREAM=<base url>`: an offline fake model API for UI
/// development (`scripts/fake_anthropic.py`, Messages only) and the simulated
/// live harness suite (`scripts/harness-sim.sh`, Messages and Chat
/// Completions). Claude Code and Codex reach it through the gateway on
/// Messages, Copilot CLI directly on Chat Completions. Only Sonnet takes an
/// effort, as on Copilot's catalog.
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
            let models: Vec<ListedModel> =
                ["claude-sonnet-4.5", "claude-opus-4.1", "claude-haiku-4.5"]
                    .iter()
                    .map(|id| ListedModel {
                        id: id.to_string(),
                        name: id.to_string(),
                        vendor: "Anthropic".into(),
                        endpoints: vec![MESSAGES_PATH.into(), CHAT_PATH.into()],
                        enabled: true,
                        listed: true,
                        effort: if id.contains("sonnet") {
                            crate::catalog_effort(
                                Some(&["low".into(), "medium".into(), "high".into()]),
                                Some("medium"),
                                false,
                            )
                        } else {
                            crate::catalog_effort(None, None, true)
                        },
                        context_window: Some(200_000),
                        ..Default::default()
                    })
                    .collect();
            let mut infos: Vec<ModelInfo> = models.iter().map(ListedModel::model_info).collect();
            infos[0].is_default = true;
            Ok(Some(Connection {
                account: self.base_url.clone(),
                detail: Some("offline fake".into()),
                models: infos,
                upstream: Some(Arc::new(OpenAiUpstream::new(
                    &self.base_url,
                    "dev",
                    models.iter().map(ListedModel::upstream_model).collect(),
                ))),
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

    #[test]
    fn parses_listed_models() {
        let body = serde_json::json!({"data": [
            {"id": "openai/gpt-5", "name": "GPT-5",
             "supported_reasoning_efforts": ["low", "high"], "default_reasoning_effort": "low",
             "context_length": 400_000},
            {"id": "anthropic/claude", "supportedReasoningEfforts": ["medium"],
             "defaultReasoningEffort": "medium"},
            {"id": "local", "name": "", "max_model_len": 32_768, "capabilities": {"supports": {"reasoning_effort": ["low", "xhigh"]}}},
            {"id": "flagged", "context_length": "long", "capabilities": {"supports": {"reasoning_effort": false}}},
            {"id": "ollama", "capabilities": ["completion", "tools"], "name": 7},
            {"name": "no id"},
        ]});
        let endpoints = [CHAT_PATH.to_string()];
        let models = parse_models(&body, &endpoints);
        let ids: Vec<&str> = models.iter().map(|m| m.id.as_str()).collect();
        assert_eq!(
            ids,
            [
                "anthropic/claude",
                "flagged",
                "local",
                "ollama",
                "openai/gpt-5"
            ]
        );
        let info: Vec<ModelInfo> = models.iter().map(ListedModel::model_info).collect();
        let [claude, flagged, local, ollama, gpt] = &info[..] else {
            panic!("{info:?}");
        };
        let gpt_effort = gpt.effort.as_ref().unwrap();
        assert!(gpt_effort.supports("high"));
        assert_eq!(gpt_effort.default.as_deref(), Some("low"));
        assert_eq!(gpt.name, "GPT-5");
        assert_eq!(gpt.context_window, Some(400_000));
        assert_eq!(local.context_window, Some(32_768));
        assert_eq!(flagged.context_window, None);
        assert_eq!(models[4].vendor, "openai");
        assert!(claude.effort.as_ref().unwrap().supports("medium"));
        assert!(local.effort.as_ref().unwrap().supports("xhigh"));
        assert_eq!(local.name, "local");
        assert!(flagged.effort.as_ref().unwrap().levels.is_empty());
        assert!(ollama.effort.is_none());
        assert_eq!(ollama.name, "ollama");
        assert_eq!(gpt.wires, [agent_core::WireApi::ChatCompletions]);
        assert!(models.iter().all(|m| m.enabled && m.listed));
    }
}
