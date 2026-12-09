//! Ollama: local models the user runs with their own Ollama install.
//!
//! Every harness reaches them through Girard's gateway, which speaks Chat
//! Completions to Ollama's OpenAI-compatible API. That API can't set a
//! model's context window per request, and Ollama's default is too small
//! for a harness's prompts, so before the first request for a model the
//! gateway has Ollama make a copy of it with its full context window
//! ([`client::context_variant`]) and sends requests there.

pub mod client;
pub mod search;
#[cfg(test)]
mod tests;

use std::{
    collections::{HashMap, HashSet},
    sync::{Arc, Mutex, RwLock},
};

use agent_core::{ModelInfo, ProviderKind};
use anyhow::{Result, bail};
use futures::future::BoxFuture;
use model_gateway::{CHAT_PATH, OpenAiUpstream, Upstream, UpstreamCredentials, UpstreamModel};

pub use client::{
    DEFAULT_HOST, LocalModel, ModelDetails, OllamaClient, OllamaStatus, PullProgress,
    context_variant, display_host, installed, is_local, resolve_host,
};
pub use search::{LibraryModel, LibraryTag, SearchResults, exact_name, search, tag_size};

use crate::{Connection, ListedModel, OLLAMA_ID, Provider, catalog_effort};

/// The models whose context copy exists, by the name agents use.
type Prepared = Arc<RwLock<HashSet<String>>>;

/// Ollama on `host`. Always listed: it needs no sign-in, and says so plainly
/// when Ollama is missing or stopped.
pub struct OllamaProvider {
    client: OllamaClient,
    /// Details by model digest, which only changes when the model does.
    details: Mutex<HashMap<String, ModelDetails>>,
}

impl OllamaProvider {
    pub fn new(host: &str) -> Self {
        Self {
            client: OllamaClient::new(host),
            details: Mutex::default(),
        }
    }

    pub fn client(&self) -> &OllamaClient {
        &self.client
    }

    /// Each installed model with what it can do.
    async fn models(&self) -> Result<Vec<(LocalModel, ModelDetails)>> {
        let models = self.client.tags().await?;
        let details = futures::future::join_all(models.iter().map(|m| self.details_of(m))).await;
        Ok(models.into_iter().zip(details).collect())
    }

    async fn details_of(&self, model: &LocalModel) -> ModelDetails {
        let cached = self
            .details
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&model.digest)
            .cloned();
        if let Some(details) = cached {
            return details;
        }
        match self.client.show(&model.name).await {
            Ok(details) => {
                self.details
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .insert(model.digest.clone(), details.clone());
                details
            }
            Err(error) => {
                tracing::warn!("reading {}'s details: {error:#}", model.name);
                ModelDetails::default()
            }
        }
    }
}

/// The picker's entry for an installed model.
fn model_info(model: &LocalModel, details: &ModelDetails) -> ListedModel {
    // Ollama maps reasoning effort onto gpt-oss's thinking levels; other
    // models only switch thinking on or off, which effort can't express.
    let effort = if model.family.starts_with("gptoss") || model.name.starts_with("gpt-oss") {
        catalog_effort(
            Some(&["low".into(), "medium".into(), "high".into()]),
            Some("medium"),
            false,
        )
    } else {
        catalog_effort(None, None, true)
    };
    ListedModel {
        id: model.name.clone(),
        name: model.name.clone(),
        vendor: model.family.clone(),
        endpoints: vec![CHAT_PATH.to_string()],
        enabled: true,
        listed: details.tools(),
        multiplier: None,
        effort,
    }
}

impl Provider for OllamaProvider {
    fn id(&self) -> &str {
        OLLAMA_ID
    }

    fn kind(&self) -> ProviderKind {
        ProviderKind::Ollama
    }

    fn name(&self) -> String {
        "Ollama".into()
    }

    fn connect(&self) -> BoxFuture<'_, Result<Option<Connection>>> {
        Box::pin(async move {
            let status = self.client.probe().await;
            let OllamaStatus::Running { version } = &status else {
                bail!("{}", status.problem(self.client.base()).unwrap_or_default());
            };
            let models = self.models().await?;
            // Agents need tool calls: models without them aren't offered.
            let listed: Vec<ListedModel> = models
                .iter()
                .map(|(m, d)| model_info(m, d))
                .filter(|m| m.listed)
                .collect();
            let upstream = Arc::new(OllamaUpstream {
                inner: OpenAiUpstream::new(
                    &self.client.openai_base(),
                    "",
                    listed.iter().map(ListedModel::upstream_model).collect(),
                ),
                client: self.client.clone(),
                prepared: Prepared::default(),
            });
            Ok(Some(Connection {
                account: display_host(self.client.base()),
                detail: (!version.is_empty()).then(|| format!("v{version}")),
                models: listed.iter().map(ListedModel::model_info).collect(),
                upstream: Some(upstream),
                direct: None,
                env: Vec::new(),
            }))
        })
    }

    fn logout(&self) -> BoxFuture<'_, Result<()>> {
        Box::pin(async { Ok(()) })
    }
}

/// The gateway's view of Ollama: its OpenAI-compatible API, with requests
/// for a model sent to its context copy, made before the first one.
pub struct OllamaUpstream {
    inner: OpenAiUpstream,
    client: OllamaClient,
    prepared: Prepared,
}

impl OllamaUpstream {
    /// Checks `model` can run agents and makes its copy with the full
    /// context window. A new upstream (after models change) makes it again,
    /// so a re-pulled model's copy follows it.
    async fn prepare_model(&self, model: &str) -> Result<()> {
        let details = match self.client.show(model).await {
            Ok(details) => details,
            Err(error) => {
                let status = self.client.probe().await;
                if let Some(problem) = status.problem(self.client.base()) {
                    bail!("{problem}");
                }
                tracing::debug!("reading {model}: {error:#}");
                bail!(
                    "{model} isn't installed in Ollama. Download it in Girard's Settings → Providers → Ollama, or pick another model."
                );
            }
        };
        if !details.tools() {
            bail!("{model} can't call tools, so agents can't use it. Pick another model.");
        }
        // Ollama's own default when the model doesn't say.
        let num_ctx = details.context_length.unwrap_or(4096);
        self.client.ensure_context_variant(model, num_ctx).await?;
        self.prepared
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .insert(model.to_string());
        Ok(())
    }
}

impl Upstream for OllamaUpstream {
    fn credentials(&self) -> BoxFuture<'_, Result<UpstreamCredentials>> {
        self.inner.credentials()
    }

    fn models(&self) -> BoxFuture<'_, Result<Vec<UpstreamModel>>> {
        self.inner.models()
    }

    fn prepare(&self, model: &str) -> Option<BoxFuture<'_, Result<()>>> {
        let done = self
            .prepared
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .contains(model);
        let model = model.to_string();
        (!done && !model.is_empty())
            .then(|| Box::pin(async move { self.prepare_model(&model).await }) as BoxFuture<'_, _>)
    }

    fn map_model(&self, requested: &str, _models: &[UpstreamModel]) -> Option<String> {
        self.prepared
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .contains(requested)
            .then(|| context_variant(requested))
    }
}

/// The picker's model list for `models`, for tests and callers that list
/// Ollama's models themselves.
pub fn agent_models(models: &[(LocalModel, ModelDetails)]) -> Vec<ModelInfo> {
    models
        .iter()
        .map(|(m, d)| model_info(m, d))
        .filter(|m| m.listed)
        .map(|m| m.model_info())
        .collect()
}
