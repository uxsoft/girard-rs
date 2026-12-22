//! Anthropic's API with an API key: Claude models billed per token, for
//! harnesses that reach them through the gateway and for Girard's own
//! harness. Not the Claude subscription, whose sign-in belongs to Claude
//! Code (see `agent_core::ProviderKind::serves_gateway`).

use std::{sync::Arc, time::Instant};

use agent_core::{EffortCapabilities, ProviderKind, models::claude_family};
use anyhow::{Context as _, Result};
use futures::future::BoxFuture;
use model_gateway::{MESSAGES_PATH, Upstream, UpstreamCredentials, UpstreamModel};
use serde_json::Value;

use crate::{
    Connection, ListedModel, Provider,
    openai::{clear_key, load_key},
    registry::EndpointConfig,
    safeguards::SafeguardRefusals,
};

/// Anthropic's API, where the `/v1/...` paths hang off.
pub const ANTHROPIC_API_BASE: &str = "https://api.anthropic.com";

const ANTHROPIC_VERSION: &str = "2023-06-01";

/// Whether `base_url` is Anthropic's own API, which speaks Messages rather
/// than OpenAI's formats.
pub fn is_anthropic(base_url: &str) -> bool {
    let with_scheme = if base_url.contains("://") {
        base_url.trim().to_string()
    } else {
        format!("https://{}", base_url.trim())
    };
    reqwest::Url::parse(&with_scheme)
        .ok()
        .and_then(|url| {
            url.host_str()
                .map(|h| h.trim_end_matches('.').to_ascii_lowercase())
        })
        .is_some_and(|host| host == "api.anthropic.com")
}

/// An Anthropic API key, configured as an endpoint whose key lives in the
/// OS keychain.
pub struct AnthropicProvider {
    config: EndpointConfig,
}

impl AnthropicProvider {
    pub fn new(config: EndpointConfig) -> Self {
        Self { config }
    }

    /// The API base without a trailing `/v1`: the gateway appends
    /// [`MESSAGES_PATH`].
    fn base(&self) -> String {
        let base = self.config.base_url.trim_end_matches('/');
        base.strip_suffix("/v1").unwrap_or(base).to_string()
    }
}

impl Provider for AnthropicProvider {
    fn id(&self) -> &str {
        &self.config.id
    }

    fn kind(&self) -> ProviderKind {
        ProviderKind::AnthropicApi
    }

    fn name(&self) -> String {
        self.config.name.clone()
    }

    fn connect(&self) -> BoxFuture<'_, Result<Option<Connection>>> {
        Box::pin(async move {
            let id = self.config.id.clone();
            let key = crate::blocking(move || load_key(&id))
                .await?
                .filter(|k| !k.is_empty());
            let Some(key) = key else {
                return Ok(None);
            };
            let base = self.base();
            let listed = fetch_models(&base, &key)
                .await
                .with_context(|| format!("Could not reach {base}"))?;
            let upstream = Arc::new(AnthropicUpstream {
                base: base.clone(),
                key,
                models: listed.iter().map(ListedModel::upstream_model).collect(),
                safeguard_refusals: SafeguardRefusals::default(),
            });
            Ok(Some(Connection {
                account: "API key".into(),
                detail: None,
                models: listed.iter().map(ListedModel::model_info).collect(),
                upstream: Some(upstream),
                env: Vec::new(),
            }))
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

/// The models `GET /v1/models` lists, newest first as Anthropic lists them.
async fn fetch_models(base: &str, key: &str) -> Result<Vec<ListedModel>> {
    let resp = agent_core::http::streaming_client()
        .get(format!("{base}/v1/models?limit=100"))
        .header("x-api-key", key)
        .header("anthropic-version", ANTHROPIC_VERSION)
        .send()
        .await?;
    let status = resp.status();
    if !status.is_success() {
        let body = resp.text().await.unwrap_or_default();
        anyhow::bail!("listing models failed ({status}): {body}");
    }
    Ok(parse_models(&resp.json().await?))
}

fn parse_models(body: &Value) -> Vec<ListedModel> {
    body["data"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|m| {
            let id = m["id"].as_str()?.to_string();
            // Every current Claude model takes an effort; older ones are
            // left to the gateway's repairs.
            let effort = claude_family(&id)
                .map(|_| EffortCapabilities::new(&["low", "medium", "high", "xhigh", "max"], None));
            Some(ListedModel {
                name: m["display_name"].as_str().unwrap_or(&id).to_string(),
                vendor: "anthropic".into(),
                endpoints: vec![MESSAGES_PATH.to_string()],
                enabled: true,
                listed: true,
                multiplier: None,
                effort,
                context_window: m["max_input_tokens"].as_u64().filter(|n| *n > 0),
                id,
            })
        })
        .collect()
}

/// Anthropic's Messages API, authenticated with the key.
struct AnthropicUpstream {
    base: String,
    key: String,
    models: Vec<UpstreamModel>,
    /// Models Anthropic refused `safeguards` for (an older model, or a key
    /// without their beta): the gateway retried without them.
    safeguard_refusals: SafeguardRefusals,
}

impl Upstream for AnthropicUpstream {
    fn credentials(&self) -> BoxFuture<'_, Result<UpstreamCredentials>> {
        Box::pin(async move {
            Ok(UpstreamCredentials {
                api_base: self.base.clone(),
                headers: vec![("x-api-key".into(), self.key.clone())],
            })
        })
    }

    fn models(&self) -> BoxFuture<'_, Result<Vec<UpstreamModel>>> {
        Box::pin(async move { Ok(self.models.clone()) })
    }

    fn serves_unlisted(&self, path: &str) -> bool {
        path == MESSAGES_PATH
    }

    /// Anthropic's own API reviews auto mode's tool calls, unless it
    /// recently refused to for `model`; another endpoint speaking its API
    /// may not, so Girard reviews there.
    fn answers_safeguards(&self, model: &str) -> bool {
        is_anthropic(&self.base) && !self.safeguard_refusals.active(model, Instant::now())
    }

    fn refused_safeguards(&self, model: &str) {
        tracing::info!("Anthropic refused safeguards for {model}");
        self.safeguard_refusals.record(model, Instant::now());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_anthropics_model_listing() {
        let body = serde_json::json!({"data": [
            {"id": "claude-opus-5-5", "display_name": "Claude Opus 5.5", "type": "model",
             "max_input_tokens": 1_000_000},
            {"id": "claude-haiku-5-5", "type": "model"}
        ]});
        let models = parse_models(&body);
        assert_eq!(models.len(), 2);
        assert_eq!(models[0].name, "Claude Opus 5.5");
        assert_eq!(models[1].name, "claude-haiku-5-5");
        assert_eq!(models[0].endpoints, [MESSAGES_PATH]);
        assert!(models[0].effort.is_some());
        assert_eq!(models[0].context_window, Some(1_000_000));
        assert_eq!(models[1].context_window, None);
    }

    #[test]
    fn recognises_anthropics_api() {
        assert!(is_anthropic("https://api.anthropic.com"));
        assert!(is_anthropic("https://api.anthropic.com/v1"));
        assert!(!is_anthropic("https://openrouter.ai/api/v1"));
        // However the host is written.
        for base in [
            "https://api.anthropic.com:443",
            "https://API.Anthropic.com/v1",
            "https://api.anthropic.com./v1",
            "api.anthropic.com",
        ] {
            assert!(is_anthropic(base), "{base}");
        }
        assert!(!is_anthropic("https://api.anthropic.com.evil.example"));
        assert!(!is_anthropic("https://user@evil.example/api.anthropic.com"));
    }

    /// Anthropic's own API answers `safeguards` until it refuses them for a
    /// model; another endpoint speaking its API isn't taken to.
    #[test]
    fn answers_safeguards_on_anthropics_api_until_refused() {
        let upstream = |base: &str| AnthropicUpstream {
            base: base.into(),
            key: "k".into(),
            models: Vec::new(),
            safeguard_refusals: SafeguardRefusals::default(),
        };
        let own = upstream(ANTHROPIC_API_BASE);
        assert!(own.answers_safeguards("claude-opus-5-5"));
        own.refused_safeguards("claude-haiku-4-5");
        assert!(!own.answers_safeguards("claude-haiku-4-5"));
        assert!(own.answers_safeguards("claude-opus-5-5"));
        assert!(!upstream("https://llm.example.com").answers_safeguards("claude-opus-5-5"));
    }
}
