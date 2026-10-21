//! Model providers: where a harness's models come from.
//!
//! A [`Provider`] signs in (or is configured), reports the account and the
//! models it offers, and — when its models are reachable over HTTP — hands
//! the gateway an [`Upstream`]. [`launch`] combines a provider connection with
//! the [`agent_core::route`] matrix into the [`Binding`] a harness is spawned
//! with.

pub mod api_cost;
mod bedrock;
mod chatgpt;
mod claude;
mod copilot;
mod openai;
mod registry;
mod usage;

use std::{fmt, sync::Arc};

use agent_core::{
    Binding, HarnessKind, ModelInfo, ProviderKind, Route, WireApi,
    models::{ClaudeFamily, claude_family, newest_of},
};
use anyhow::{Result, bail};
use futures::future::BoxFuture;
use gateway::{CHAT_PATH, MESSAGES_PATH, ProxyHandle, RESPONSES_PATH, Upstream, UpstreamModel};

pub use bedrock::{BedrockConfig, BedrockProvider, BedrockUpstream};
pub use chatgpt::ChatGptProvider;
pub use claude::ClaudeProvider;
pub use copilot::{CopilotProvider, CopilotUpstream};
pub use openai::{DevProvider, OpenAiCompatibleProvider};
pub use registry::{EndpointConfig, PRESETS, Preset, Registry};
pub use usage::{ApiValue, Spend, Usage, UsageMeter, money};

pub const CLAUDE_ID: &str = "claude";
pub const CHATGPT_ID: &str = "chatgpt";
pub const COPILOT_ID: &str = "copilot";
pub const DEV_ID: &str = "dev";

/// Runs blocking work (keychain access, which may wait on a system prompt)
/// off the async workers.
pub(crate) async fn blocking<T: Send + 'static>(
    f: impl FnOnce() -> Result<T> + Send + 'static,
) -> Result<T> {
    tokio::task::spawn_blocking(f).await?
}

/// Something the user has to do to finish signing in.
#[derive(Clone, Debug, PartialEq)]
pub enum LoginPrompt {
    /// Enter `code` at `url`.
    DeviceCode { url: String, code: String },
    /// Complete sign-in in the browser at `url`. `opened` when the CLI has
    /// already tried to open it.
    Browser { url: String, opened: bool },
}

pub type PromptFn = Arc<dyn Fn(LoginPrompt) + Send + Sync>;

/// A signed-in provider.
#[derive(Clone)]
pub struct Connection {
    /// Who is signed in (login, email, host...).
    pub account: String,
    /// Plan or other detail worth showing.
    pub detail: Option<String>,
    pub models: Vec<ModelInfo>,
    /// Served through the gateway, for [`Route::Gateway`].
    pub upstream: Option<Arc<dyn Upstream>>,
    /// Base URL and API key, for [`Route::Direct`].
    pub direct: Option<(String, String)>,
    /// Environment for harnesses using the provider natively.
    pub env: Vec<(String, String)>,
}

impl fmt::Debug for Connection {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Connection")
            .field("account", &self.account)
            .field("detail", &self.detail)
            .field("models", &self.models.len())
            .field("upstream", &self.upstream.is_some())
            .finish_non_exhaustive()
    }
}

impl Connection {
    pub fn default_model(&self) -> Option<&ModelInfo> {
        self.models
            .iter()
            .find(|m| m.is_default)
            .or(self.models.first())
    }

    pub fn has_model(&self, id: &str) -> bool {
        self.models.iter().any(|m| m.id == id)
    }
}

pub trait Provider: Send + Sync {
    /// Stable id, used in stored sessions and gateway routes.
    fn id(&self) -> &str;
    fn kind(&self) -> ProviderKind;
    fn name(&self) -> String;
    /// Checks the sign-in and loads the models. `Ok(None)` when signed out.
    fn connect(&self) -> BoxFuture<'_, Result<Option<Connection>>>;
    /// Signs in interactively, reporting what the user has to do via `prompt`.
    fn login(&self, prompt: PromptFn) -> BoxFuture<'_, Result<()>> {
        let _ = prompt;
        Box::pin(async { bail!("this provider is configured, not signed in to") })
    }
    fn logout(&self) -> BoxFuture<'_, Result<()>>;
    /// User-added providers can be removed from settings.
    fn removable(&self) -> bool {
        false
    }
    /// The account's plan, usage limits and spend; `Ok(None)` when the
    /// provider doesn't report any.
    fn usage(&self) -> BoxFuture<'_, Result<Option<Usage>>> {
        Box::pin(async { Ok(None) })
    }
}

/// How long a usage request may take.
pub(crate) const USAGE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(15);

/// Wire formats a Copilot/OpenAI model listing says the model is served on.
pub fn wires_from_endpoints(endpoints: &[String]) -> Vec<WireApi> {
    let mut wires = Vec::new();
    for (path, wire) in [
        (MESSAGES_PATH, WireApi::Messages),
        (RESPONSES_PATH, WireApi::Responses),
        (CHAT_PATH, WireApi::ChatCompletions),
    ] {
        if endpoints.iter().any(|e| e == path) {
            wires.push(wire);
        }
    }
    wires
}

/// What the gateway needs to know of a model in a Copilot-style listing.
pub fn upstream_model(m: &copilot_auth::Model) -> UpstreamModel {
    UpstreamModel {
        id: m.id.clone(),
        name: m.display_name().to_string(),
        vendor: m.vendor.clone(),
        endpoints: m.supported_endpoints.clone(),
        enabled: m.is_enabled(),
        listed: m.model_picker_enabled,
    }
}

pub fn model_info(m: &copilot_auth::Model) -> ModelInfo {
    let mut info = ModelInfo::new(&m.id, m.display_name());
    info.wires = wires_from_endpoints(&m.supported_endpoints);
    info.multiplier = m.multiplier();
    if let Some(levels) = m.reasoning_levels() {
        info.effort = Some(agent_core::EffortCapabilities::new(
            &levels.iter().map(String::as_str).collect::<Vec<_>>(),
            m.default_reasoning_effort.as_deref(),
        ));
    } else if m.reasoning_effort_unsupported() {
        info.effort = Some(agent_core::EffortCapabilities::default());
    }
    info
}

/// Whether a harness reaching the provider over `route` can use `model`.
pub fn usable(route: Route, model: &ModelInfo) -> bool {
    match route {
        Route::Native => true,
        // The gateway translates to Chat Completions when needed.
        Route::Gateway(wire) => {
            model.wires.is_empty()
                || model.wires.contains(&wire)
                || model.wires.contains(&WireApi::ChatCompletions)
        }
        Route::Direct(wire) => model.wires.is_empty() || model.wires.contains(&wire),
    }
}

/// Model for Claude Code's background work when `model` is a Claude model.
fn small_model(models: &[ModelInfo], model: Option<&str>) -> Option<String> {
    claude_family(model?)?;
    newest_of(models, ClaudeFamily::Haiku).map(|m| m.id.clone())
}

/// How to launch `harness` against `provider`'s `model`.
pub fn launch(
    harness: HarnessKind,
    provider: &dyn Provider,
    conn: &Connection,
    gateway: Option<&ProxyHandle>,
    model: Option<&str>,
) -> Result<(Binding, Vec<(String, String)>)> {
    let Some(route) = agent_core::route(harness, provider.kind()) else {
        bail!("{} can't use {}", harness.label(), provider.name());
    };
    let endpoint = |base_url: String, api_key: String, wire: WireApi| Binding::Endpoint {
        base_url,
        api_key,
        wire,
        small_model: if wire == WireApi::Messages {
            small_model(&conn.models, model)
        } else {
            None
        },
        provider_name: provider.name(),
    };
    Ok(match route {
        Route::Native => (Binding::Native, conn.env.clone()),
        Route::Gateway(wire) => {
            let Some(gateway) = gateway.filter(|g| g.has_upstream(provider.id())) else {
                bail!("{} is not connected to the gateway", provider.name());
            };
            let base = match wire {
                WireApi::Messages => gateway.anthropic_base(provider.id()),
                _ => gateway.openai_base(provider.id()),
            };
            (endpoint(base, gateway.secret.clone(), wire), Vec::new())
        }
        Route::Direct(wire) => {
            let Some((base, key)) = conn.direct.clone() else {
                bail!("{} has no endpoint to connect to directly", provider.name());
            };
            (endpoint(base, key, wire), Vec::new())
        }
    })
}

#[cfg(test)]
mod tests {

    #[test]
    fn effort_capabilities_are_provider_data_not_model_names() {
        let known: copilot_auth::Model = serde_json::from_value(serde_json::json!({
            "id":"same-model", "supportedReasoningEfforts":["low","high"], "defaultReasoningEffort":"low"
        })).unwrap();
        let unknown: copilot_auth::Model =
            serde_json::from_value(serde_json::json!({"id":"same-model"})).unwrap();
        let unsupported: copilot_auth::Model = serde_json::from_value(serde_json::json!({"id":"same-model", "capabilities":{"supports":{"reasoning_effort":false}}})).unwrap();
        assert!(model_info(&known).effort.unwrap().supports("high"));
        assert!(model_info(&unknown).effort.is_none());
        assert!(model_info(&unsupported).effort.unwrap().levels.is_empty());
        let listed: copilot_auth::Model = serde_json::from_value(serde_json::json!({"id":"same-model", "capabilities":{"supports":{"reasoning_effort":["low","xhigh"]}}})).unwrap();
        let listed = model_info(&listed).effort.unwrap();
        assert!(listed.supports("xhigh"));
        assert!(!listed.supports("max"));
    }

    use super::*;

    fn model(id: &str, wires: &[WireApi]) -> ModelInfo {
        let mut m = ModelInfo::new(id, id);
        m.wires = wires.to_vec();
        m
    }

    #[test]
    fn filters_models_by_route() {
        let gemini = model("gemini", &[WireApi::ChatCompletions]);
        let gpt = model("gpt", &[WireApi::Responses]);
        let any = model("x", &[]);
        assert!(usable(Route::Gateway(WireApi::Messages), &gemini));
        assert!(!usable(Route::Gateway(WireApi::Messages), &gpt));
        assert!(usable(Route::Gateway(WireApi::Responses), &gpt));
        assert!(!usable(Route::Direct(WireApi::ChatCompletions), &gpt));
        assert!(usable(Route::Direct(WireApi::ChatCompletions), &any));
        assert!(usable(Route::Native, &gpt));
    }

    #[test]
    fn maps_endpoints_and_small_models() {
        let wires = wires_from_endpoints(&["/v1/messages".into(), "/chat/completions".into()]);
        assert_eq!(wires, [WireApi::Messages, WireApi::ChatCompletions]);
        let models = [
            model("claude-haiku-4.5", &[]),
            model("claude-sonnet-5", &[]),
        ];
        assert_eq!(
            small_model(&models, Some("claude-sonnet-5")).as_deref(),
            Some("claude-haiku-4.5")
        );
        assert_eq!(small_model(&models, Some("gpt-5")), None);
    }
}
