//! Model providers: where a harness's models come from.
//!
//! A [`Provider`] signs in (or is configured), reports the account and the
//! models it offers, and — when its models are reachable over HTTP — hands
//! the gateway an [`Upstream`]. [`launch`] combines a provider connection with
//! the [`agent_core::route`] matrix into the [`Binding`] a harness is spawned
//! with.

mod anthropic;
pub mod api_cost;
mod bedrock;
mod chatgpt;
mod claude;
pub use claude::{sign_in_expiry, subscription_access_token};
mod copilot;
pub mod copilot_auth;
mod grok;
pub mod grok_auth;
pub mod ollama;
mod openai;
mod registry;
mod safeguards;
mod usage;

use std::{fmt, sync::Arc};

use agent_core::{
    Binding, EffortCapabilities, HarnessKind, ModelInfo, ProviderKind, Route, WireApi,
    models::{ClaudeFamily, claude_family, newest_of},
};
use anyhow::{Result, bail};
use futures::future::BoxFuture;
use model_gateway::{
    CHAT_PATH, GatewayHandle, MESSAGES_PATH, RESPONSES_PATH, Upstream, UpstreamModel,
};

pub use anthropic::{ANTHROPIC_API_BASE, AnthropicProvider, is_anthropic};
pub use bedrock::{BedrockConfig, BedrockProvider};
pub use chatgpt::ChatGptProvider;
pub use claude::ClaudeProvider;
pub use copilot::{CopilotProvider, CopilotUpstream};
pub use grok::{GrokProvider, GrokUpstream};
pub use ollama::OllamaProvider;
pub use openai::{DevProvider, OpenAiCompatibleProvider};
pub use registry::{EndpointConfig, PRESETS, Preset, Registry};
pub use usage::{ApiValue, Spend, Usage, UsageMeter, money};

pub const CLAUDE_ID: &str = "claude";
pub const CHATGPT_ID: &str = "chatgpt";
pub const COPILOT_ID: &str = "copilot";
/// Not `grok`, which an endpoint the user named Grok has.
pub const GROK_ID: &str = "grok-subscription";
pub const DEV_ID: &str = "dev";
pub const OLLAMA_ID: &str = "ollama";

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

/// Whether Girard, rather than `harness`, reviews the auto mode's
/// permission requests on `kind`'s models, given whether the upstream
/// answers Claude Code's `safeguards` for the session's model
/// ([`upstream_reviews`]) and whether the user chose a decider of Girard's
/// for every harness (`girard_decides`). Otherwise Claude Code's own auto
/// mode needs that server-side check (its local fallback is being retired)
/// and a Claude model; on any gateway upstream that doesn't answer it,
/// Girard's reviewer stands in. Codex keeps its own `auto_review`.
pub fn auto_by_girard(
    harness: HarnessKind,
    kind: ProviderKind,
    upstream_reviews: bool,
    girard_decides: bool,
) -> bool {
    if girard_decides {
        return true;
    }
    match harness {
        // Girard's own harness and Copilot CLI have no reviewer of their
        // own: Girard's answers.
        HarnessKind::Girard | HarnessKind::CopilotCli => true,
        HarnessKind::ClaudeCode => {
            matches!(agent_core::route(harness, kind), Some(Route::Gateway(_))) && !upstream_reviews
        }
        _ => false,
    }
}

/// Whether `conn`'s upstream answers Claude Code's auto mode `safeguards`
/// for `model`.
pub fn upstream_reviews(conn: &Connection, model: Option<&str>) -> bool {
    conn.upstream
        .as_ref()
        .is_some_and(|u| u.answers_safeguards(model.unwrap_or_default()))
}

/// How long a usage request may take.
pub(crate) const USAGE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(15);

/// Wire formats a model listing says the model is served on.
fn wires_from_endpoints(endpoints: &[String]) -> Vec<WireApi> {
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

/// A model as a provider's catalog lists it; the picker's [`ModelInfo`] and
/// the gateway's [`UpstreamModel`] are both built from it.
#[derive(Clone, Debug, Default)]
pub(crate) struct ListedModel {
    pub id: String,
    pub name: String,
    pub vendor: String,
    /// API paths it is served on.
    pub endpoints: Vec<String>,
    /// The account may use it.
    pub enabled: bool,
    /// Offered in model pickers.
    pub listed: bool,
    pub multiplier: Option<f64>,
    /// `None` when the catalog says nothing about reasoning effort.
    pub effort: Option<EffortCapabilities>,
    /// The most input the model takes, in tokens, when the catalog says.
    pub context_window: Option<u64>,
}

impl ListedModel {
    /// What the gateway needs to know of the model.
    pub(crate) fn upstream_model(&self) -> UpstreamModel {
        UpstreamModel {
            id: self.id.clone(),
            name: self.name.clone(),
            vendor: self.vendor.clone(),
            endpoints: self.endpoints.clone(),
            enabled: self.enabled,
            listed: self.listed,
        }
    }

    pub(crate) fn model_info(&self) -> ModelInfo {
        let mut info = ModelInfo::new(&self.id, &self.name);
        info.wires = wires_from_endpoints(&self.endpoints);
        info.multiplier = self.multiplier;
        info.effort = self.effort.clone();
        info.context_window = self.context_window;
        info
    }
}

/// Effort support from a catalog's levels and default, or no levels at all
/// when the catalog says the model takes no reasoning effort.
pub(crate) fn catalog_effort(
    levels: Option<&[String]>,
    default: Option<&str>,
    unsupported: bool,
) -> Option<EffortCapabilities> {
    if let Some(levels) = levels {
        Some(EffortCapabilities::new(
            &levels.iter().map(String::as_str).collect::<Vec<_>>(),
            default,
        ))
    } else if unsupported {
        Some(EffortCapabilities::default())
    } else {
        None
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
    gateway: Option<&GatewayHandle>,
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
        gateway: matches!(route, Route::Gateway(_)),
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
        Route::InProcess => {
            if !gateway.is_some_and(|g| g.has_upstream(provider.id())) {
                bail!("{} is not connected to the gateway", provider.name());
            }
            let binding = Binding::InProcess {
                provider_id: provider.id().to_string(),
                provider_name: provider.name(),
                small_model: small_model(&conn.models, model),
            };
            (binding, Vec::new())
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn model(id: &str, wires: &[WireApi]) -> ModelInfo {
        let mut m = ModelInfo::new(id, id);
        m.wires = wires.to_vec();
        m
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

    fn models(ids: &[&str]) -> Vec<ModelInfo> {
        ids.iter().map(|id| model(id, &[])).collect()
    }

    struct FakeProvider(ProviderKind);

    impl Provider for FakeProvider {
        fn id(&self) -> &str {
            "fake"
        }
        fn kind(&self) -> ProviderKind {
            self.0
        }
        fn name(&self) -> String {
            "Fake".into()
        }
        fn connect(&self) -> BoxFuture<'_, Result<Option<Connection>>> {
            Box::pin(async { Ok(None) })
        }
        fn logout(&self) -> BoxFuture<'_, Result<()>> {
            Box::pin(async { Ok(()) })
        }
    }

    /// Reviews tool calls for every model but `refused`.
    struct FakeUpstream {
        refused: &'static str,
    }

    impl Upstream for FakeUpstream {
        fn credentials(&self) -> BoxFuture<'_, Result<model_gateway::UpstreamCredentials>> {
            Box::pin(async { anyhow::bail!("not used") })
        }
        fn models(&self) -> BoxFuture<'_, Result<Vec<UpstreamModel>>> {
            Box::pin(async { Ok(Vec::new()) })
        }
        fn answers_safeguards(&self, model: &str) -> bool {
            model != self.refused
        }
    }

    /// No gateway session is told to skip Claude Code's server-side check
    /// (Girard reviews where nothing answers it); a native one keeps its
    /// connection's environment. Whether the upstream reviews goes by the
    /// session's model, as what a provider reviews is found out per model.
    #[tokio::test]
    async fn launch_leaves_auto_mode_to_the_server_or_girard() {
        let gateway = model_gateway::start().await.unwrap();
        gateway.set_upstream(
            "fake",
            Arc::new(model_gateway::OpenAiUpstream::new(
                "http://x",
                "",
                Vec::new(),
            )),
        );
        let conn = |upstream: Arc<dyn Upstream>| Connection {
            account: "a".into(),
            detail: None,
            models: models(&["claude-sonnet-5"]),
            upstream: Some(upstream),
            env: vec![("NATIVE".into(), "1".into())],
        };
        let keys = |harness, kind, upstream: &Arc<dyn Upstream>, model| {
            launch(
                harness,
                &FakeProvider(kind),
                &conn(upstream.clone()),
                Some(&gateway),
                model,
            )
            .unwrap()
            .1
            .into_iter()
            .map(|(key, _)| key)
            .collect::<Vec<_>>()
        };
        let plain: Arc<dyn Upstream> = Arc::new(model_gateway::OpenAiUpstream::new(
            "http://x",
            "",
            Vec::new(),
        ));
        let reviewing: Arc<dyn Upstream> = Arc::new(FakeUpstream { refused: "refused" });

        assert!(keys(HarnessKind::ClaudeCode, ProviderKind::Copilot, &plain, None).is_empty());
        for model in [None, Some("reviewed"), Some("refused")] {
            assert!(
                keys(
                    HarnessKind::ClaudeCode,
                    ProviderKind::Bedrock,
                    &reviewing,
                    model
                )
                .is_empty()
            );
        }
        let reviews =
            |upstream: &Arc<dyn Upstream>, model| upstream_reviews(&conn(upstream.clone()), model);
        assert!(!reviews(&plain, Some("reviewed")));
        assert!(reviews(&reviewing, Some("reviewed")));
        assert!(!reviews(&reviewing, Some("refused")));
        assert_eq!(
            keys(
                HarnessKind::ClaudeCode,
                ProviderKind::ClaudeSubscription,
                &plain,
                None
            ),
            ["NATIVE"]
        );
        assert!(keys(HarnessKind::Codex, ProviderKind::Bedrock, &plain, None).is_empty());
    }

    /// Every harness reaches Ollama through the gateway, so each runs with
    /// its vendor's server-side web search off (Claude Code's
    /// `--disallowedTools=WebSearch`, Codex's `web_search="disabled"`) and
    /// searches with Girard's `web_search` tool. Only Claude Code, which
    /// and Copilot CLI, which have no auto mode of their own on them, get
    /// Girard's reviewer.
    #[tokio::test]
    async fn ollama_runs_every_harness_through_the_gateway() {
        let gateway = model_gateway::start().await.unwrap();
        gateway.set_upstream(
            "fake",
            Arc::new(model_gateway::OpenAiUpstream::new(
                "http://x",
                "",
                Vec::new(),
            )),
        );
        let conn = Connection {
            account: "localhost:11434".into(),
            detail: None,
            models: models(&["qwen3:8b"]),
            upstream: Some(Arc::new(model_gateway::OpenAiUpstream::new(
                "http://x",
                "",
                Vec::new(),
            ))),
            env: Vec::new(),
        };
        for (harness, wire) in [
            (HarnessKind::ClaudeCode, WireApi::Messages),
            (HarnessKind::Codex, WireApi::Responses),
            (HarnessKind::CopilotCli, WireApi::ChatCompletions),
        ] {
            let (binding, env) = launch(
                harness,
                &FakeProvider(ProviderKind::Ollama),
                &conn,
                Some(&gateway),
                Some("qwen3:8b"),
            )
            .unwrap();
            let Binding::Endpoint {
                wire: got,
                gateway: through,
                ..
            } = binding
            else {
                panic!("{harness:?}: {binding:?}");
            };
            assert_eq!((got, through), (wire, true), "{harness:?}");
            // Claude Code isn't told to skip the server-side check: with
            // Girard reviewing it never runs in its own auto mode.
            assert!(env.is_empty(), "{harness:?}: {env:?}");
            assert_eq!(
                auto_by_girard(
                    harness,
                    ProviderKind::Ollama,
                    upstream_reviews(&conn, Some("qwen3:8b")),
                    false,
                ),
                harness != HarnessKind::Codex
            );
        }
    }

    /// Girard reviews for Claude Code wherever the gateway's upstream
    /// doesn't answer its `safeguards`: Claude Code's own auto mode needs
    /// that check. A Claude subscription talks to Anthropic, which does, and
    /// Codex has a reviewer of its own; Copilot CLI has none. With a decider
    /// the user chose, Girard reviews for every harness.
    #[test]
    fn girard_reviews_where_the_upstream_does_not() {
        use HarnessKind::*;
        use ProviderKind::*;
        for (harness, kind, reviews, want) in [
            (ClaudeCode, Copilot, false, true),
            (ClaudeCode, OpenAiCompatible, false, true),
            (ClaudeCode, Ollama, false, true),
            (ClaudeCode, Bedrock, false, true),
            (ClaudeCode, Bedrock, true, false),
            (ClaudeCode, AnthropicApi, true, false),
            (ClaudeCode, AnthropicApi, false, true),
            (ClaudeCode, ClaudeSubscription, false, false),
            (Codex, Copilot, false, false),
            (Codex, ChatGpt, false, false),
            (CopilotCli, Ollama, false, true),
            (CopilotCli, Copilot, false, true),
            (Girard, Copilot, true, true),
        ] {
            assert_eq!(
                auto_by_girard(harness, kind, reviews, false),
                want,
                "{harness:?} on {kind:?}, upstream reviews: {reviews}"
            );
            // A decider the user chose decides for every harness.
            assert!(auto_by_girard(harness, kind, reviews, true));
        }
    }
}
