//! Ollama: local models the user runs with their own Ollama install.
//!
//! Every harness reaches them through Girard's gateway, which speaks Chat
//! Completions to Ollama's OpenAI-compatible API. That API can't set a
//! model's context window per request, and Ollama's default is too small
//! for a harness's prompts, so before the first request for a model the
//! gateway has Ollama make a copy of it with a context window sized to the
//! model and this computer's memory ([`context_window`],
//! [`client::context_variant`]) and sends requests there.

pub mod client;
pub mod search;
#[cfg(test)]
mod tests;

use std::{
    collections::{HashMap, HashSet},
    fmt,
    sync::{Arc, LazyLock, Mutex, OnceLock, RwLock},
};

use agent_core::ProviderKind;
use anyhow::{Result, bail};
use futures::future::BoxFuture;
use model_gateway::{CHAT_PATH, OpenAiUpstream, Upstream, UpstreamCredentials, UpstreamModel};

pub use client::{
    DEFAULT_HOST, LocalModel, ModelDetails, OllamaClient, OllamaStatus, PullProgress,
    context_variant, display_host, installed, is_local, resolve_host,
};
pub use search::{LibraryModel, LibraryTag, SearchResults, exact_name, search, tag_size};

use crate::{Connection, ListedModel, OLLAMA_ID, Provider, catalog_effort};

/// Why Ollama can't be used now: missing, stopped or unreachable. It is the
/// error [`OllamaProvider::connect`] returns then, so callers can tell it
/// apart from a failure by downcasting rather than by its wording.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Unavailable {
    pub status: OllamaStatus,
    /// What to tell the user.
    pub message: String,
}

impl fmt::Display for Unavailable {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for Unavailable {}

/// Details by model digest, which only changes when the model does. Shared
/// by everything that lists Ollama's models, so each is read once.
static DETAILS: LazyLock<Mutex<HashMap<String, ModelDetails>>> = LazyLock::new(Mutex::default);

/// Each model installed in `client`'s Ollama, with what it can do. A model's
/// details are read from Ollama only the first time its digest is seen.
pub async fn installed_models(client: &OllamaClient) -> Result<Vec<(LocalModel, ModelDetails)>> {
    let models = client.tags().await?;
    let details = futures::future::join_all(models.iter().map(|m| details_of(client, m))).await;
    Ok(models.into_iter().zip(details).collect())
}

async fn details_of(client: &OllamaClient, model: &LocalModel) -> ModelDetails {
    let cached = (!model.digest.is_empty())
        .then(|| {
            DETAILS
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .get(&model.digest)
                .cloned()
        })
        .flatten();
    if let Some(details) = cached {
        return details;
    }
    match client.show(&model.name).await {
        Ok(details) => {
            if !model.digest.is_empty() {
                DETAILS
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .insert(model.digest.clone(), details.clone());
            }
            details
        }
        Err(error) => {
            tracing::warn!("reading {}'s details: {error:#}", model.name);
            ModelDetails::default()
        }
    }
}

/// The smallest window agents get when the model allows it: a harness's
/// system prompt and tools alone take most of 16K tokens.
const MIN_CONTEXT: u64 = 16_384;
/// The window when the model's memory needs can't be worked out.
const FALLBACK_CONTEXT: u64 = 32_768;
/// The share of memory the weights and the context may take together.
const MEMORY_SHARE: f64 = 0.8;

/// The context window agents run a model with: the model's own maximum,
/// cut to what fits in `memory` bytes beside its `weights`. A long window's
/// key/value cache can outgrow the weights many times over (gpt-oss:20b's
/// 128K window alone needs several GB), so without the cut a model that
/// fits would fail to load or spill onto the CPU.
pub fn context_window(details: &ModelDetails, weights: u64, memory: u64) -> u64 {
    let max = details.context_length.unwrap_or(4096).max(1);
    let floor = max.min(MIN_CONTEXT);
    let (Some(per_token), true) = (details.kv_bytes_per_token, memory > 0) else {
        return max.min(FALLBACK_CONTEXT);
    };
    let budget = (memory as f64 * MEMORY_SHARE) as u64;
    let fits = budget.saturating_sub(weights) / per_token.max(1);
    // Whole 1K steps, as Ollama's own sizes are.
    let fits = fits / 1024 * 1024;
    max.min(fits).max(floor)
}

/// This computer's memory in bytes; 0 when it can't be read.
pub fn total_memory() -> u64 {
    static MEMORY: OnceLock<u64> = OnceLock::new();
    *MEMORY.get_or_init(|| {
        sysinfo::System::new_with_specifics(
            sysinfo::RefreshKind::nothing()
                .with_memory(sysinfo::MemoryRefreshKind::nothing().with_ram()),
        )
        .map_or(0, |sys| sys.total_memory())
    })
}

/// Ollama on `host`. Always listed: it needs no sign-in, and says so plainly
/// when Ollama is missing or stopped.
pub struct OllamaProvider {
    client: OllamaClient,
}

impl OllamaProvider {
    pub fn new(host: &str) -> Self {
        Self {
            client: OllamaClient::new(host),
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
        // What the gateway's copy of the model runs with.
        context_window: Some(context_window(details, model.size, total_memory())),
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
                let message = status.problem(self.client.base()).unwrap_or_default();
                return Err(Unavailable { status, message }.into());
            };
            let models = installed_models(&self.client).await?;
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
                prepared: RwLock::default(),
                preparing: Mutex::default(),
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
    /// The models whose context copy exists, by the name agents use.
    prepared: RwLock<HashSet<String>>,
    /// One lock per model being prepared, so requests that arrive together
    /// (Claude Code's title request beside its turn) make the copy once.
    preparing: Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>,
}

impl OllamaUpstream {
    fn is_prepared(&self, model: &str) -> bool {
        self.prepared
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .contains(model)
    }

    /// Checks `model` can run agents and makes its copy with a context
    /// window sized to it and to this computer ([`context_window`]). A new
    /// upstream (after models change) makes it again, so a re-pulled
    /// model's copy follows it.
    async fn prepare_model(&self, model: &str) -> Result<()> {
        let lock = self
            .preparing
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .entry(model.to_string())
            .or_default()
            .clone();
        let _turn = lock.lock().await;
        // Another request made it while this one waited.
        if self.is_prepared(model) {
            return Ok(());
        }
        let found = match installed_models(&self.client).await {
            Ok(models) => models.into_iter().find(|(m, _)| m.name == model),
            Err(error) => {
                let status = self.client.probe().await;
                if let Some(problem) = status.problem(self.client.base()) {
                    bail!("{problem}");
                }
                return Err(error);
            }
        };
        let Some((local, details)) = found else {
            bail!(
                "{model} isn't installed in Ollama. Download it in Girard's Settings → Providers → Ollama, or pick another model."
            );
        };
        if !details.tools() {
            bail!("{model} can't call tools, so agents can't use it. Pick another model.");
        }
        let num_ctx = context_window(&details, local.size, total_memory());
        tracing::info!("running {model} with a {num_ctx}-token context window");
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
        let model = model.to_string();
        (!model.is_empty() && !self.is_prepared(&model))
            .then(|| Box::pin(async move { self.prepare_model(&model).await }) as BoxFuture<'_, _>)
    }

    fn map_model(&self, requested: &str, _models: &[UpstreamModel]) -> Option<String> {
        self.is_prepared(requested)
            .then(|| context_variant(requested))
    }
}
