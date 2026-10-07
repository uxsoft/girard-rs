//! OpenAI-compatible endpoints (OpenRouter, OpenAI, local servers) and the
//! offline development upstream.

use std::sync::Arc;

use agent_core::{ModelInfo, ProviderKind, WireApi};
use anyhow::{Context as _, Result};
use copilot_proxy::{MESSAGES_PATH, OpenAiUpstream, Upstream};
use futures::future::BoxFuture;

use crate::{Connection, DEV_ID, Provider, model_info, registry::EndpointConfig};

const KEY_ACCOUNT: &str = "api-key";

fn key_entry(id: &str) -> Result<keyring::Entry> {
    Ok(keyring::Entry::new(
        &format!("dev.zedpilot.provider.{id}"),
        KEY_ACCOUNT,
    )?)
}

pub(crate) fn load_key(id: &str) -> Result<Option<String>> {
    match key_entry(id)?.get_password() {
        Ok(key) => Ok(Some(key)),
        Err(keyring::Error::NoEntry) => Ok(None),
        Err(e) => Err(e.into()),
    }
}

pub(crate) fn save_key(id: &str, key: &str) -> Result<()> {
    if key.is_empty() {
        return clear_key(id);
    }
    key_entry(id)?.set_password(key)?;
    Ok(())
}

pub(crate) fn clear_key(id: &str) -> Result<()> {
    match key_entry(id)?.delete_credential() {
        Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
        Err(e) => Err(e.into()),
    }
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
            let key = crate::blocking(move || load_key(&id)).await?.unwrap_or_default();
            let upstream = Arc::new(OpenAiUpstream::new(
                &self.config.base_url,
                &key,
                self.config.supports_responses,
            ));
            let models: Vec<ModelInfo> = upstream
                .models()
                .await
                .with_context(|| format!("Could not reach {}", self.config.base_url))?
                .iter()
                .map(model_info)
                .collect();
            Ok(Some(Connection {
                account: host(&self.config.base_url),
                detail: None,
                models,
                upstream: Some(upstream),
                direct: Some((self.config.base_url.clone(), key)),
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

fn host(url: &str) -> String {
    let rest = url.split_once("://").map_or(url, |(_, r)| r);
    rest.split('/').next().unwrap_or(rest).to_string()
}

/// `ZEDPILOT_DEV_UPSTREAM=<anthropic-compatible base url>`: an offline fake
/// Messages API (see `scripts/fake_anthropic.py`) for UI development.
pub struct DevProvider {
    base_url: String,
}

impl DevProvider {
    pub fn from_env() -> Option<Self> {
        let base_url = std::env::var("ZEDPILOT_DEV_UPSTREAM").ok()?;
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
                upstream: Some(Arc::new(OpenAiUpstream::with_models(
                    &self.base_url,
                    "dev",
                    models,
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
