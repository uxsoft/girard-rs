//! The providers the user can sign in to, their connection state, and the
//! local gateway that serves their models to harnesses that can't reach them
//! natively.

use agent_core::models::{claude_family, cmp_newest};
use std::{
    collections::HashMap,
    sync::Arc,
    time::{Duration, Instant},
};

use agent_core::{HarnessKind, ModelInfo, ProviderKind};
use anyhow::Result;
use futures::{FutureExt as _, StreamExt as _, channel::mpsc};
use gpui_kit::*;
use model_gateway::GatewayHandle;
use providers::{
    BedrockConfig, Connection, EndpointConfig, LoginPrompt, PromptFn, Provider, Registry, Usage,
};

use crate::{
    harnesses,
    runtime::{on_tokio, on_tokio_cancellable},
    session::SpawnContext,
    store,
};

/// How long checking a provider's sign-in and models may take.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(60);
/// How soon, and at most how seldom, Ollama is looked for again while a
/// chat waits for it: starting Ollama is then enough.
const OLLAMA_RECHECK_FIRST: Duration = Duration::from_secs(5);
const OLLAMA_RECHECK_MAX: Duration = Duration::from_secs(60);
/// Usage is re-read at most this often unless asked; Anthropic rate-limits
/// its usage endpoint.
const USAGE_MAX_AGE: Duration = Duration::from_secs(5 * 60);

/// What's known about a provider's plan usage.
#[derive(Clone, Default)]
pub struct UsageEntry {
    pub usage: Option<Arc<Usage>>,
    pub loading: bool,
    pub error: Option<String>,
    /// The provider answered that it reports no usage.
    pub unsupported: bool,
    fetched: Option<Instant>,
}

#[derive(Clone, Debug)]
pub enum ProviderStatus {
    Checking,
    SignedOut,
    /// Waiting for the user to finish signing in (once we know what to show).
    SigningIn(Option<LoginPrompt>),
    Connected(Arc<Connection>),
    Error(String),
    /// Ollama is missing, stopped or unreachable: a state to show, not a
    /// failure.
    Unavailable(providers::ollama::Unavailable),
}

/// How a sign-in started with [`ProviderHub::sign_in`] goes.
#[derive(Clone, Debug)]
pub enum SignInProgress {
    /// What the user is to do; the hub already opened the page.
    Prompt(LoginPrompt),
    /// It ended: signed in, or why not.
    Done(Result<(), String>),
}

/// A model offered to the composer: which provider serves it, and the model.
#[derive(Clone, Debug, PartialEq)]
pub struct ModelChoice {
    pub provider_id: String,
    pub provider_name: String,
    pub model: ModelInfo,
}

/// Whether `id` names a small, fast chat model, good for Girard's own quick
/// requests: `haiku`, `flash` or `mini` as a word of the id (so not
/// `gemini` or `minimax`), and never a reasoning model like `o4-mini`, which
/// spends its answer on thinking.
pub(crate) fn is_small_model(id: &str) -> bool {
    let id = id.to_ascii_lowercase();
    let words: Vec<&str> = id
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|w| !w.is_empty())
        .collect();
    let reasoning = |w: &str| {
        let mut chars = w.chars();
        chars.next() == Some('o') && chars.next().is_some_and(|c| c.is_ascii_digit())
    };
    if words.iter().any(|w| reasoning(w) || *w == "thinking") {
        return false;
    }
    words
        .iter()
        .any(|w| matches!(*w, "haiku" | "flash" | "mini"))
}

/// An OpenAI-style chat endpoint on the gateway, for Girard's own requests.
#[derive(Clone, Debug)]
pub struct UtilityEndpoint {
    pub base_url: String,
    pub api_key: String,
    pub model: String,
}

/// How a side chat reaches a model: no tools, no files.
#[derive(Clone, Debug, PartialEq)]
pub enum SideChatVia {
    /// The gateway's OpenAI-style chat route for the provider.
    Gateway { base_url: String, api_key: String },
    /// A tool-less Claude Code on the Claude subscription, which the
    /// gateway can't reach.
    ClaudeCode { env: Vec<(String, String)> },
}

/// A model a side chat can use, and how it is reached.
#[derive(Clone, Debug, PartialEq)]
pub struct SideChatChoice {
    pub choice: ModelChoice,
    pub via: SideChatVia,
}

pub enum HubEvent {
    /// The provider was signed out of or removed.
    Disconnected(String),
    /// The user signed in to the provider, from wherever they did.
    SignedIn(String),
}

pub struct ProviderHub {
    registry: Registry,
    gateway: Option<GatewayHandle>,
    gateway_error: Option<String>,
    status: HashMap<String, ProviderStatus>,
    tasks: HashMap<String, Task<()>>,
    usage: HashMap<String, UsageEntry>,
    usage_tasks: HashMap<String, Task<()>>,
    /// [`Self::models_for`] by harness, until providers change: pickers ask
    /// on every redraw of the workspace.
    models: std::cell::RefCell<HashMap<HarnessKind, Arc<[ModelChoice]>>>,
    /// Looks for Ollama again while something waits for it.
    ollama_recheck: Option<Task<()>>,
    /// A chat on a local model waits for Ollama (its banner shows).
    ollama_wanted: bool,
    /// Ollama's models changed (a download finished, a model was deleted,
    /// Ollama started or stopped), wherever that was seen.
    _ollama_models: Option<Subscription>,
    /// Who decides auto mode's permission requests (Settings → Auto mode).
    auto_decider: crate::auto_mode::Decider,
    /// The decision model's API key, read from the keychain when the
    /// decider is set rather than on every spawn.
    decider_key: Option<String>,
    _gateway_task: Task<()>,
}

impl EventEmitter<HubEvent> for ProviderHub {}

impl ProviderHub {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let registry = Registry::load(&store::data_dir().join("providers.json"));
        let gateway_task = cx.spawn(async move |this, cx| {
            let result = on_tokio(model_gateway::start()).await;
            this.update(cx, |this, cx| {
                match result {
                    Ok(gateway) => {
                        tracing::info!("gateway listening on {}", gateway.base_url);
                        for (id, status) in &this.status {
                            if let ProviderStatus::Connected(conn) = status
                                && let Some(upstream) = &conn.upstream
                            {
                                gateway.set_upstream(id, upstream.clone());
                            }
                        }
                        girard_harness::set_model_client(gateway.client());
                        this.gateway = Some(gateway);
                    }
                    Err(err) => {
                        tracing::error!("gateway failed to start: {err:#}");
                        this.gateway_error = Some(format!("{err:#}"));
                    }
                }
                cx.notify();
            })
            .ok();
        });
        let mut this = Self {
            registry,
            gateway: None,
            gateway_error: None,
            status: HashMap::new(),
            tasks: HashMap::new(),
            usage: HashMap::new(),
            usage_tasks: HashMap::new(),
            models: Default::default(),
            ollama_recheck: None,
            ollama_wanted: false,
            _ollama_models: None,
            auto_decider: Default::default(),
            decider_key: None,
            _gateway_task: gateway_task,
        };
        this.load_decider(crate::auto_mode::load(), cx);
        // The model manager lives as long as the app, so downloads and
        // deletes finishing after Settings closed still reach the pickers.
        let models = crate::ollama_models::models(cx, &this.registry.ollama_host());
        this._ollama_models = Some(cx.subscribe(
            &models,
            |this, _, event: &crate::ollama_models::OllamaEvent, cx| match event {
                crate::ollama_models::OllamaEvent::ModelsChanged => {
                    this.refresh_quietly(providers::OLLAMA_ID, cx)
                }
            },
        ));
        this.refresh_all(cx);
        this
    }

    /// A hub with no gateway and no providers checked yet.
    #[cfg(test)]
    pub(crate) fn empty(_: &mut Context<Self>) -> Self {
        Self {
            registry: Registry::load(&store::data_dir().join("providers.json")),
            gateway: None,
            gateway_error: None,
            status: HashMap::new(),
            tasks: HashMap::new(),
            usage: HashMap::new(),
            usage_tasks: HashMap::new(),
            models: Default::default(),
            ollama_recheck: None,
            ollama_wanted: false,
            _ollama_models: None,
            auto_decider: Default::default(),
            decider_key: None,
            _gateway_task: Task::ready(()),
        }
    }

    #[cfg(test)]
    pub(crate) fn seed_usage_preview(&mut self, provider_id: &str) {
        self.tasks.clear();
        self.usage_tasks.clear();
        let id = provider_id.to_string();
        self.gateway_error = None;
        self.models.get_mut().clear();
        self.status.insert(
            id.clone(),
            ProviderStatus::Connected(Arc::new(Connection {
                account: "preview@example.invalid".into(),
                detail: None,
                models: vec![],
                upstream: None,
                env: vec![],
            })),
        );
        let mut usage = Usage::new(Some("Pro+".into()), None);
        usage.meters.push(providers::UsageMeter {
            label: "Premium requests".into(),
            used_percent: 42.,
            detail: None,
            resets_at: None,
        });
        self.usage.insert(
            id,
            UsageEntry {
                usage: Some(Arc::new(usage)),
                fetched: Some(Instant::now()),
                ..Default::default()
            },
        );
    }

    /// Connects `provider_id` as [`Self::seed_usage_preview`] does, with `models`.
    #[cfg(test)]
    pub(crate) fn seed_models(&mut self, provider_id: &str, models: Vec<agent_core::ModelInfo>) {
        self.seed_usage_preview(provider_id);
        if let Some(ProviderStatus::Connected(conn)) = self.status.get_mut(provider_id)
            && let Some(conn) = Arc::get_mut(conn)
        {
            conn.models = models;
        }
    }

    /// Connects `provider_id` with `models` served by `upstream`, through a
    /// gateway of its own (started here when there is none yet).
    #[cfg(test)]
    pub(crate) fn seed_upstream(
        &mut self,
        provider_id: &str,
        models: Vec<agent_core::ModelInfo>,
        upstream: Arc<dyn model_gateway::Upstream>,
    ) {
        self.seed_models(provider_id, models);
        if let Some(ProviderStatus::Connected(conn)) = self.status.get_mut(provider_id)
            && let Some(conn) = Arc::get_mut(conn)
        {
            conn.upstream = Some(upstream.clone());
        }
        let gateway = self.gateway.get_or_insert_with(|| {
            crate::runtime::rt()
                .block_on(model_gateway::start())
                .expect("gateway")
        });
        gateway.set_upstream(provider_id, upstream);
    }

    /// A Claude Max plan part-way through its week, with what its use would
    /// cost at API prices.
    #[cfg(test)]
    pub(crate) fn seed_claude_usage_preview(&mut self) {
        let id = providers::CLAUDE_ID;
        self.seed_usage_preview(id);
        let now = chrono::Utc::now();
        let mut usage = Usage::new(Some("Max 5x".into()), Some(100.));
        for (label, used, reset) in [
            ("Current session", 38., chrono::Duration::minutes(130)),
            ("Weekly · all models", 64., chrono::Duration::hours(70)),
            ("Weekly · Opus", 81., chrono::Duration::hours(70)),
        ] {
            usage.meters.push(providers::UsageMeter {
                label: label.into(),
                used_percent: used,
                detail: None,
                resets_at: Some(now + reset),
            });
        }
        usage.api_value = Some(providers::ApiValue {
            amount_usd: 412.,
            tokens: 38_400_000,
            unpriced: vec![],
            source: "Claude Code on this computer".into(),
        });
        self.usage.insert(
            id.into(),
            UsageEntry {
                usage: Some(Arc::new(usage)),
                fetched: Some(Instant::now()),
                ..Default::default()
            },
        );
    }

    /// Copilot and any endpoints connected, Claude signed out and ChatGPT
    /// failing, as the providers settings show them.
    #[cfg(test)]
    pub(crate) fn seed_providers_preview(&mut self) {
        self.tasks.clear();
        let connected = |account: &str, models: &[&str]| {
            ProviderStatus::Connected(Arc::new(Connection {
                account: account.into(),
                detail: None,
                models: models
                    .iter()
                    .map(|name| ModelInfo::new(name.to_lowercase().replace(' ', "-"), *name))
                    .collect(),
                upstream: None,
                env: vec![],
            }))
        };
        let ids: Vec<String> = self
            .providers()
            .iter()
            .map(|p| p.id().to_string())
            .collect();
        for id in ids {
            let status = match id.as_str() {
                providers::COPILOT_ID => connected(
                    "uxsoft",
                    &["Claude Sonnet 4.5", "GPT-5", "Gemini 2.5 Pro", "Claude Haiku 4.5", "GPT-5 mini", "o4-mini"],
                ),
                providers::CLAUDE_ID => ProviderStatus::SignedOut,
                providers::GROK_ID => {
                    connected("preview@example.invalid", &["Grok 4.7", "Grok Build 0.1"])
                }
                providers::CHATGPT_ID => ProviderStatus::Error(
                    "Codex not found. Install it with `npm i -g @openai/codex`, or set GIRARD_CODEX_PATH."
                        .into(),
                ),
                providers::OLLAMA_ID => {
                    let status = providers::ollama::OllamaStatus::NotRunning { installed: true };
                    ProviderStatus::Unavailable(providers::ollama::Unavailable {
                        message: status
                            .problem(providers::ollama::DEFAULT_HOST)
                            .unwrap_or_default(),
                        status,
                    })
                }
                _ => connected("openrouter.ai", &["DeepSeek V3.1", "Qwen3 Coder", "Kimi K2"]),
            };
            self.status.insert(id, status);
        }
    }

    /// Ollama's row in a preview: connected with `models`, or `error`.
    #[cfg(test)]
    pub(crate) fn seed_ollama_preview(
        &mut self,
        error: Option<providers::ollama::OllamaStatus>,
        models: &[&str],
    ) {
        self.tasks.clear();
        self.ollama_recheck = None;
        let status = match error {
            Some(status) => ProviderStatus::Unavailable(providers::ollama::Unavailable {
                message: status
                    .problem(providers::ollama::DEFAULT_HOST)
                    .unwrap_or_default(),
                status,
            }),
            None => ProviderStatus::Connected(Arc::new(Connection {
                account: "localhost:11434".into(),
                detail: Some("v0.23.1".into()),
                models: models.iter().map(|m| ModelInfo::new(*m, *m)).collect(),
                upstream: None,
                env: vec![],
            })),
        };
        self.status.insert(providers::OLLAMA_ID.into(), status);
    }

    #[cfg(test)]
    pub(crate) fn seed_effort_preview(&mut self) {
        self.seed_usage_preview(providers::CHATGPT_ID);
        let mut model = ModelInfo::new("effort-model", "Reasoning model");
        model.effort = Some(agent_core::EffortCapabilities::new(
            &["low", "high"],
            Some("low"),
        ));
        self.models.get_mut().clear();
        self.status.insert(
            providers::CHATGPT_ID.into(),
            ProviderStatus::Connected(Arc::new(Connection {
                account: "preview@example.invalid".into(),
                detail: None,
                models: vec![model, ModelInfo::new("basic-model", "Basic model")],
                upstream: None,
                env: vec![],
            })),
        );
    }

    pub fn providers(&self) -> &[Arc<dyn Provider>] {
        self.registry.providers()
    }

    /// The Ollama server Girard uses.
    pub fn ollama_host(&self) -> String {
        self.registry.ollama_host()
    }

    pub fn endpoint(&self, id: &str) -> Option<&EndpointConfig> {
        self.registry.endpoint(id)
    }

    pub fn bedrock(&self, id: &str) -> Option<&BedrockConfig> {
        self.registry.bedrock(id)
    }

    pub fn status(&self, id: &str) -> ProviderStatus {
        self.status
            .get(id)
            .cloned()
            .unwrap_or(ProviderStatus::Checking)
    }

    pub fn connection(&self, id: &str) -> Option<&Arc<Connection>> {
        match self.status.get(id)? {
            ProviderStatus::Connected(conn) => Some(conn),
            _ => None,
        }
    }

    /// Whether any provider is still being checked.
    pub fn checking(&self) -> bool {
        self.providers()
            .iter()
            .any(|p| matches!(self.status(p.id()), ProviderStatus::Checking))
    }

    pub fn connected_count(&self) -> usize {
        self.providers()
            .iter()
            .filter(|p| self.connection(p.id()).is_some())
            .count()
    }

    pub fn gateway_error(&self) -> Option<&str> {
        self.gateway_error.as_deref()
    }

    /// Why `providers.json` couldn't be read, if it couldn't.
    pub fn config_error(&self) -> Option<&str> {
        self.registry.load_error()
    }

    fn set_status(&mut self, id: &str, status: ProviderStatus, cx: &mut Context<Self>) {
        if let Some(gateway) = &self.gateway {
            match &status {
                ProviderStatus::Connected(conn) => match &conn.upstream {
                    Some(upstream) => gateway.set_upstream(id, upstream.clone()),
                    None => gateway.remove_upstream(id),
                },
                // Keep serving while re-checking; drop it once signed out.
                ProviderStatus::Checking | ProviderStatus::SigningIn(_) => {}
                ProviderStatus::SignedOut
                | ProviderStatus::Error(_)
                | ProviderStatus::Unavailable(_) => gateway.remove_upstream(id),
            }
        }
        if matches!(
            status,
            ProviderStatus::SignedOut | ProviderStatus::Error(_) | ProviderStatus::Unavailable(_)
        ) {
            self.usage.remove(id);
        }
        self.models.get_mut().clear();
        self.status.insert(id.to_string(), status);
        cx.notify();
    }

    /// Whether a chat on a local model waits for Ollama. While one does and
    /// Ollama isn't connected, Girard looks for it again, backing off from 5
    /// seconds to a minute, so starting Ollama is enough. Called as the
    /// workspace draws; nothing polls while nothing waits.
    pub fn want_ollama(&mut self, wanted: bool, cx: &mut Context<Self>) {
        self.ollama_wanted = wanted;
        if !wanted || self.ollama_recheck.is_some() {
            return;
        }
        self.ollama_recheck = Some(cx.spawn(async move |this, cx| {
            let mut delay = OLLAMA_RECHECK_FIRST;
            loop {
                cx.background_executor().timer(delay).await;
                let go_on = this
                    .update(cx, |this, cx| {
                        let down = !matches!(
                            this.status(providers::OLLAMA_ID),
                            ProviderStatus::Connected(_)
                        );
                        let go_on = this.ollama_wanted && down;
                        if go_on {
                            this.refresh_quietly(providers::OLLAMA_ID, cx);
                        } else {
                            this.ollama_recheck = None;
                        }
                        go_on
                    })
                    .unwrap_or(false);
                if !go_on {
                    break;
                }
                delay = (delay * 2).min(OLLAMA_RECHECK_MAX);
            }
        }));
    }

    pub fn usage(&self, id: &str) -> Option<&UsageEntry> {
        self.usage.get(id)
    }

    /// Reads provider `id`'s plan usage, unless it was read in the last few
    /// minutes and `force` is false.
    pub fn refresh_usage(&mut self, id: &str, force: bool, cx: &mut Context<Self>) {
        let Some(provider) = self.registry.get(id) else {
            return;
        };
        let entry = self.usage.entry(id.to_string()).or_default();
        let fresh = entry.fetched.is_some_and(|t| t.elapsed() < USAGE_MAX_AGE);
        if entry.loading || (fresh && !force) {
            return;
        }
        entry.loading = true;
        entry.error = None;
        cx.notify();
        let id = id.to_string();
        let task = cx.spawn({
            let id = id.clone();
            async move |this, cx| {
                let copilot = id == providers::COPILOT_ID;
                let result = on_tokio(async move {
                    let mut usage = provider.usage().await?;
                    if copilot && let Some(usage) = &mut usage {
                        let since = providers::api_cost::month_start();
                        let tally =
                            tokio::task::spawn_blocking(move || store::copilot_tally(since))
                                .await?;
                        usage.api_value =
                            providers::api_cost::estimate(tally, "Copilot CLI in Girard".into())
                                .await;
                    }
                    Ok(usage)
                })
                .await;
                this.update(cx, |this, cx| {
                    this.usage_tasks.remove(&id);
                    let entry = this.usage.entry(id.clone()).or_default();
                    entry.loading = false;
                    entry.fetched = Some(Instant::now());
                    match result {
                        Ok(Some(usage)) => {
                            entry.usage = Some(Arc::new(usage));
                            entry.unsupported = false;
                        }
                        Ok(None) => entry.unsupported = true,
                        Err(err) => {
                            tracing::warn!("{id} usage: {err:#}");
                            entry.error = Some(format!("{err:#}"));
                        }
                    }
                    cx.notify();
                })
                .ok();
            }
        });
        self.usage_tasks.insert(id, task);
    }

    pub fn refresh_all(&mut self, cx: &mut Context<Self>) {
        let ids: Vec<String> = self
            .providers()
            .iter()
            .map(|p| p.id().to_string())
            .collect();
        for id in ids {
            self.refresh(&id, cx);
        }
    }

    /// Checks the sign-in of provider `id` and loads its models.
    pub fn refresh(&mut self, id: &str, cx: &mut Context<Self>) {
        self.refresh_with(id, false, cx);
    }

    /// [`Self::refresh`] that keeps showing the current state meanwhile.
    pub fn refresh_quietly(&mut self, id: &str, cx: &mut Context<Self>) {
        self.refresh_with(id, true, cx);
    }

    fn refresh_with(&mut self, id: &str, quiet: bool, cx: &mut Context<Self>) {
        let Some(provider) = self.registry.get(id) else {
            return;
        };
        let id = id.to_string();
        if !quiet {
            self.set_status(&id, ProviderStatus::Checking, cx);
        }
        let task = cx.spawn({
            let id = id.clone();
            async move |this, cx| {
                let result = on_tokio(async move {
                    tokio::time::timeout(CONNECT_TIMEOUT, provider.connect())
                        .await
                        .map_err(|_| anyhow::anyhow!("Timed out checking the sign-in"))?
                })
                .await;
                this.update(cx, |this, cx| {
                    this.tasks.remove(&id);
                    let status = match result {
                        Ok(Some(conn)) => {
                            tracing::info!(
                                "{id}: connected as {} ({} models)",
                                conn.account,
                                conn.models.len()
                            );
                            ProviderStatus::Connected(Arc::new(conn))
                        }
                        Ok(None) => ProviderStatus::SignedOut,
                        Err(err) => match err.downcast_ref::<providers::ollama::Unavailable>() {
                            Some(unavailable) => {
                                tracing::info!("{id}: {unavailable}");
                                ProviderStatus::Unavailable(unavailable.clone())
                            }
                            None => {
                                tracing::warn!("{id}: {err:#}");
                                ProviderStatus::Error(format!("{err:#}"))
                            }
                        },
                    };
                    this.set_status(&id, status, cx);
                })
                .ok();
            }
        });
        self.tasks.insert(id, task);
    }

    /// Signs in to provider `id` interactively; the returned stream says
    /// how that goes, and ends early if the sign-in is cancelled.
    pub fn sign_in(
        &mut self,
        id: &str,
        cx: &mut Context<Self>,
    ) -> mpsc::UnboundedReceiver<SignInProgress> {
        let (progress, progress_rx) = mpsc::unbounded();
        let Some(provider) = self.registry.get(id) else {
            progress
                .unbounded_send(SignInProgress::Done(Err(format!("No provider {id}"))))
                .ok();
            return progress_rx;
        };
        let id = id.to_string();
        self.set_status(&id, ProviderStatus::SigningIn(None), cx);
        let (tx, mut prompts) = mpsc::unbounded();
        let prompt: PromptFn = Arc::new(move |p| {
            tx.unbounded_send(p).ok();
        });
        let task = cx.spawn({
            let id = id.clone();
            async move |this, cx| {
                let login =
                    on_tokio_cancellable(async move { provider.login(prompt).await }).fuse();
                futures::pin_mut!(login);
                let result = loop {
                    futures::select! {
                        p = prompts.next() => if let Some(p) = p {
                            progress.unbounded_send(SignInProgress::Prompt(p.clone())).ok();
                            this.update(cx, |this, cx| this.show_prompt(&id, p, cx)).ok();
                        },
                        result = login => break result,
                    }
                };
                this.update(cx, |this, cx| {
                    this.tasks.remove(&id);
                    match result {
                        Ok(()) => {
                            this.refresh(&id, cx);
                            progress.unbounded_send(SignInProgress::Done(Ok(()))).ok();
                            cx.emit(HubEvent::SignedIn(id.clone()));
                        }
                        Err(err) => {
                            tracing::warn!("{id}: sign-in failed: {err:#}");
                            let err = format!("{err:#}");
                            this.set_status(&id, ProviderStatus::Error(err.clone()), cx);
                            progress.unbounded_send(SignInProgress::Done(Err(err))).ok();
                        }
                    }
                })
                .ok();
            }
        });
        self.tasks.insert(id, task);
        progress_rx
    }

    fn show_prompt(&mut self, id: &str, prompt: LoginPrompt, cx: &mut Context<Self>) {
        match &prompt {
            LoginPrompt::DeviceCode { url, code } => {
                cx.write_to_clipboard(ClipboardItem::new_string(code.clone()));
                crate::launch::open_url(url);
            }
            LoginPrompt::Browser { url, opened: false } => {
                crate::launch::open_url(url);
            }
            LoginPrompt::Browser { opened: true, .. } => {}
        }
        self.set_status(id, ProviderStatus::SigningIn(Some(prompt)), cx);
    }

    pub fn cancel_sign_in(&mut self, id: &str, cx: &mut Context<Self>) {
        // Dropping the task cancels the sign-in.
        self.tasks.remove(id);
        self.refresh(id, cx);
    }

    pub fn sign_out(&mut self, id: &str, cx: &mut Context<Self>) {
        let Some(provider) = self.registry.get(id) else {
            return;
        };
        let id = id.to_string();
        self.set_status(&id, ProviderStatus::Checking, cx);
        cx.emit(HubEvent::Disconnected(id.clone()));
        let task = cx.spawn({
            let id = id.clone();
            async move |this, cx| {
                let result = on_tokio(async move { provider.logout().await }).await;
                this.update(cx, |this, cx| {
                    this.tasks.remove(&id);
                    let status = match result {
                        Ok(()) => ProviderStatus::SignedOut,
                        Err(err) => ProviderStatus::Error(format!("{err:#}")),
                    };
                    this.set_status(&id, status, cx);
                })
                .ok();
            }
        });
        self.tasks.insert(id, task);
    }

    /// Adds (or updates) an OpenAI-compatible endpoint and connects to it.
    /// Returns its provider id.
    pub fn save_endpoint(
        &mut self,
        id: Option<&str>,
        name: &str,
        base_url: &str,
        api_key: &str,
        supports_responses: bool,
        cx: &mut Context<Self>,
    ) -> Result<String> {
        let provider =
            self.registry
                .save_endpoint(id, name, base_url, api_key, supports_responses)?;
        let id = provider.id().to_string();
        self.refresh(&id, cx);
        Ok(id)
    }

    /// Adds (or updates) a Bedrock connection and connects to it. Returns its
    /// provider id.
    pub fn save_bedrock(
        &mut self,
        id: Option<&str>,
        name: &str,
        profile: &str,
        region: &str,
        cx: &mut Context<Self>,
    ) -> Result<String> {
        let provider = self.registry.save_bedrock(id, name, profile, region)?;
        let id = provider.id().to_string();
        self.refresh(&id, cx);
        Ok(id)
    }

    /// Removes a user-added provider: an endpoint or a Bedrock connection.
    pub fn remove_provider(&mut self, id: &str, cx: &mut Context<Self>) -> Result<()> {
        self.registry.remove_provider(id)?;
        self.tasks.remove(id);
        self.status.remove(id);
        self.models.get_mut().clear();
        if let Some(gateway) = &self.gateway {
            gateway.remove_upstream(id);
        }
        cx.emit(HubEvent::Disconnected(id.to_string()));
        cx.notify();
        Ok(())
    }

    /// The models `harness` can use, by provider, in provider order.
    pub fn models_for(&self, harness: HarnessKind) -> Arc<[ModelChoice]> {
        self.models
            .borrow_mut()
            .entry(harness)
            .or_insert_with(|| self.list_models_for(harness).into())
            .clone()
    }

    fn list_models_for(&self, harness: HarnessKind) -> Vec<ModelChoice> {
        let mut out = Vec::new();
        for p in self.providers() {
            if agent_core::route(harness, p.kind()).is_none() {
                continue;
            }
            let Some(conn) = self.connection(p.id()) else {
                continue;
            };
            let name = p.name();
            out.extend(conn.models.iter().map(|m| ModelChoice {
                provider_id: p.id().to_string(),
                provider_name: name.clone(),
                model: m.clone(),
            }));
        }
        out
    }

    /// Whether `harness` can use any connected provider.
    pub fn harness_usable(&self, harness: HarnessKind) -> bool {
        self.providers().iter().any(|p| {
            agent_core::route(harness, p.kind()).is_some() && self.connection(p.id()).is_some()
        })
    }

    /// The model to use with `harness`: `preferred` when available, else the
    /// default model of the preferred provider, else of the first provider.
    pub fn default_choice(
        &self,
        harness: HarnessKind,
        preferred_provider: Option<&str>,
        preferred_model: Option<&str>,
    ) -> Option<ModelChoice> {
        let models = self.models_for(harness);
        if let (Some(p), Some(m)) = (preferred_provider, preferred_model)
            && let Some(choice) = models
                .iter()
                .find(|c| c.provider_id == p && c.model.id == m)
        {
            return Some(choice.clone());
        }
        let provider_default = |provider: &str| {
            let conn = self.connection(provider)?;
            let ofp = || models.iter().filter(|c| c.provider_id == provider);
            harness_preferred(harness, ofp())
                .or_else(|| {
                    conn.default_model()
                        .and_then(|d| ofp().find(|c| c.model.id == d.id))
                })
                .or_else(|| ofp().next())
                .cloned()
        };
        preferred_provider
            .and_then(provider_default)
            .or_else(|| {
                // Prefer the provider the harness reaches natively.
                let native = self.providers().iter().find(|p| {
                    agent_core::route(harness, p.kind()) == Some(agent_core::Route::Native)
                        && models.iter().any(|c| c.provider_id == p.id())
                });
                native.and_then(|p| provider_default(p.id()))
            })
            .or_else(|| {
                models
                    .first()
                    .and_then(|c| provider_default(&c.provider_id))
            })
    }

    /// Where Girard sends a quick request of its own, outside any session
    /// (such as suggesting icons): the gateway's OpenAI route to the default
    /// provider, on a small model of it when one is listed.
    pub fn utility_endpoint(&self) -> Option<UtilityEndpoint> {
        let gateway = self.gateway.as_ref()?;
        let choice = self.default_choice(HarnessKind::Girard, None, None)?;
        if !gateway.has_upstream(&choice.provider_id) {
            return None;
        }
        let models = self.models_for(HarnessKind::Girard);
        let small = models
            .iter()
            .filter(|c| c.provider_id == choice.provider_id)
            .find(|c| is_small_model(&c.model.id))
            .map(|c| c.model.id.clone());
        Some(UtilityEndpoint {
            base_url: gateway.openai_base(&choice.provider_id),
            api_key: gateway.secret.clone(),
            model: small.unwrap_or(choice.model.id),
        })
    }

    /// The models a side chat can use, by provider, in provider order: every
    /// connected provider the gateway serves, and the Claude subscription
    /// through a tool-less Claude Code when it is installed.
    pub fn side_chat_choices(&self) -> Vec<SideChatChoice> {
        let mut out = Vec::new();
        for p in self.providers() {
            let Some(conn) = self.connection(p.id()) else {
                continue;
            };
            let via = match &self.gateway {
                Some(g) if g.has_upstream(p.id()) => SideChatVia::Gateway {
                    base_url: g.openai_base(p.id()),
                    api_key: g.secret.clone(),
                },
                _ if p.kind() == ProviderKind::ClaudeSubscription
                    && HarnessKind::ClaudeCode.spec().find().is_some() =>
                {
                    SideChatVia::ClaudeCode {
                        env: conn.env.clone(),
                    }
                }
                _ => continue,
            };
            let name = p.name();
            out.extend(conn.models.iter().map(|m| SideChatChoice {
                choice: ModelChoice {
                    provider_id: p.id().to_string(),
                    provider_name: name.clone(),
                    model: m.clone(),
                },
                via: via.clone(),
            }));
        }
        out
    }

    /// Effort supported by the complete provider/model/harness route.
    pub fn effort_capabilities(
        &self,
        harness: HarnessKind,
        provider: &str,
        model: Option<&str>,
    ) -> Option<agent_core::EffortCapabilities> {
        let p = self.registry.get(provider)?;
        self.connection(provider)?
            .models
            .iter()
            .find(|m| Some(m.id.as_str()) == model)?
            .effort_for(harness, p.kind())
    }

    /// Modes the harness refuses for `model` on `provider`.
    pub fn unsupported_modes(&self, provider: &str, model: Option<&str>) -> Vec<String> {
        self.connection(provider)
            .and_then(|c| c.models.iter().find(|m| Some(m.id.as_str()) == model))
            .map(|m| m.unsupported_modes.clone())
            .unwrap_or_default()
    }

    pub fn provider_connected(&self, provider: &str) -> bool {
        self.connection(provider).is_some()
    }

    /// The model offered first as auto mode's decider: a small, fast one
    /// of a connected provider Girard can reach, else any.
    pub fn suggested_decider_model(&self) -> Option<ModelChoice> {
        let models = self.models_for(HarnessKind::Girard);
        models
            .iter()
            .find(|c| is_small_model(&c.model.id))
            .or(models.first())
            .cloned()
    }

    /// Who decides auto mode's permission requests.
    pub fn auto_decider(&self) -> &crate::auto_mode::Decider {
        &self.auto_decider
    }

    /// Changes who decides, from the next message of each session on.
    pub fn set_auto_decider(&mut self, decider: crate::auto_mode::Decider, cx: &mut Context<Self>) {
        if decider == self.auto_decider {
            return;
        }
        if let Err(e) = crate::auto_mode::save(&decider) {
            tracing::warn!("saving auto mode's decider: {e:#}");
        }
        self.load_decider(decider, cx);
        cx.notify();
    }

    /// The decision model's key changed in the keychain.
    pub fn decider_key_changed(&mut self, cx: &mut Context<Self>) {
        self.load_decider(self.auto_decider.clone(), cx);
        cx.notify();
    }

    /// Makes `decider` the decider, and reads its key off the UI thread: the
    /// keychain may wait on an unlock prompt. Until it arrives, reviews go
    /// without a key.
    fn load_decider(&mut self, decider: crate::auto_mode::Decider, cx: &mut Context<Self>) {
        self.decider_key = None;
        self.auto_decider = decider.clone();
        let crate::auto_mode::Decider::DecisionModel { base_url, .. } = &decider else {
            return;
        };
        let base_url = base_url.clone();
        let read = cx.background_spawn(async move { crate::auto_mode::api_key(&base_url) });
        cx.spawn(async move |this, cx| {
            let key = read.await;
            this.update(cx, |this, cx| {
                if this.auto_decider == decider {
                    this.decider_key = key;
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    /// Whether Girard's gateway serves `provider`.
    fn reaches(&self, provider: &str) -> bool {
        self.gateway
            .as_ref()
            .is_some_and(|g| g.has_upstream(provider))
    }

    /// Whether the chosen decider can review at all: a model picked and
    /// connected, a decision model with an address and a model. The
    /// session's model depends on the session ([`Self::effective_decider`]).
    pub fn decider_reachable(&self) -> bool {
        use crate::auto_mode::Decider;
        match &self.auto_decider {
            Decider::HarnessDefault | Decider::SessionModel => true,
            Decider::Model {
                provider_id,
                model_id,
            } => !model_id.is_empty() && self.reaches(provider_id),
            Decider::DecisionModel {
                base_url, model, ..
            } => !base_url.trim().is_empty() && !model.trim().is_empty(),
        }
    }

    /// The decider for a session on `provider`: the chosen one where Girard
    /// can reach it, else the harness default, so a session never loses its
    /// harness's own reviewer to one that can't answer. (The session's model
    /// on a provider Girard doesn't serve, a Claude subscription or ChatGPT,
    /// can't review through Girard.)
    pub fn effective_decider(&self, provider: &str) -> crate::auto_mode::Decider {
        use crate::auto_mode::Decider;
        let reachable = match &self.auto_decider {
            Decider::SessionModel => self.reaches(provider),
            _ => self.decider_reachable(),
        };
        if reachable {
            self.auto_decider.clone()
        } else {
            Decider::HarnessDefault
        }
    }

    /// Girard's reviewer for a session on `provider`'s `model`, as the
    /// decider says; `None` when Girard can't reach a reviewer, and the user
    /// decides.
    pub fn reviewer(
        &self,
        provider: &str,
        model: Option<&str>,
    ) -> Option<crate::session::auto_review::Reviewer> {
        use crate::auto_mode::Decider;
        use crate::session::auto_review::Reviewer;
        let llm = |provider: &str, model: &str| {
            let gateway = self.gateway.as_ref()?;
            gateway.has_upstream(provider).then(|| Reviewer::Llm {
                base_url: gateway.openai_base(provider),
                api_key: gateway.secret.clone(),
                model: model.to_string(),
            })
        };
        match self.effective_decider(provider) {
            Decider::HarnessDefault | Decider::SessionModel => {
                llm(provider, model.unwrap_or_default())
            }
            Decider::Model {
                provider_id,
                model_id,
            } => llm(&provider_id, &model_id),
            Decider::DecisionModel {
                base_url,
                model,
                threshold,
            } => Some(Reviewer::DecisionModel {
                base_url,
                api_key: self.decider_key.clone(),
                model,
                threshold,
            }),
        }
    }

    /// How to launch `harness` against `provider`'s `model`, or why it can't
    /// be; `containerized` when it runs in its session's container rather than
    /// on the host.
    pub fn spawn_context(
        &self,
        harness: HarnessKind,
        provider: &str,
        model: Option<&str>,
        containerized: bool,
    ) -> Result<SpawnContext, String> {
        // A container's image has its own CLI.
        if !containerized && harnesses::binary(harness).is_none() {
            return Err(format!(
                "{} isn't installed. {}",
                harness.label(),
                harness.spec().install_hint()
            ));
        }
        let Some(p) = self.registry.get(provider) else {
            return Err(
                "This session's provider is no longer configured. Pick another model.".into(),
            );
        };
        let Some(conn) = self.connection(provider) else {
            if p.kind() == ProviderKind::Ollama {
                return Err(match self.status(provider) {
                    ProviderStatus::Unavailable(unavailable) => unavailable.message,
                    ProviderStatus::Error(err) => err,
                    _ => "Girard is still looking for Ollama; try again in a moment.".into(),
                });
            }
            return Err(format!(
                "Sign in to {} in Settings → Providers, or pick another model.",
                p.name()
            ));
        };
        if agent_core::route(harness, p.kind()).is_none() {
            return Err(format!(
                "{} can't use {} models. Pick another model.",
                harness.label(),
                p.name()
            ));
        }
        if self.gateway.is_none()
            && matches!(
                agent_core::route(harness, p.kind()),
                Some(agent_core::Route::Gateway(_) | agent_core::Route::InProcess)
            )
        {
            return Err(match &self.gateway_error {
                Some(err) => format!("The local gateway failed to start: {err}"),
                None => "The local gateway is still starting; try again in a moment.".into(),
            });
        }
        let (binding, env) = providers::launch(harness, &*p, conn, self.gateway.as_ref(), model)
            .map_err(|e| format!("{e:#}"))?;
        let auto_review = providers::auto_by_girard(
            harness,
            p.kind(),
            providers::upstream_reviews(conn, model),
            self.effective_decider(provider).girard_decides(),
        )
        .then(|| self.reviewer(provider, model))
        .flatten();
        // Only Codex is told about the provider's models, and only away from
        // its own sign-in.
        let models = match (harness, &binding) {
            (HarnessKind::Codex, agent_core::Binding::Endpoint { .. }) => conn
                .models
                .iter()
                .map(|m| agent_core::ModelInfo {
                    effort: m.effort_for(harness, p.kind()),
                    ..m.clone()
                })
                .collect(),
            _ => Vec::new(),
        };
        Ok(SpawnContext {
            effort: self.effort_capabilities(harness, provider, model),
            harness: harnesses::get(harness),
            binding,
            env,
            mcp_servers: Vec::new(),
            mcp_skipped: Vec::new(),
            container: None,
            agent_context: None,
            read_dirs: Vec::new(),
            unsupported_modes: self.unsupported_modes(provider, model),
            auto_review,
            models,
        })
    }
}

/// What the provider kind needs to connect, for the settings UI.
pub fn signs_in(kind: ProviderKind) -> bool {
    !matches!(kind, ProviderKind::OpenAiCompatible | ProviderKind::Ollama)
}

/// The model `harness` starts on when nothing was chosen before: the newest
/// of its preferred family, if it has one (Claude Code: Opus, not the
/// `opusplan` hybrid).
fn harness_preferred<'a>(
    harness: HarnessKind,
    choices: impl Iterator<Item = &'a ModelChoice>,
) -> Option<&'a ModelChoice> {
    let family = harness.spec().preferred_family?;
    choices
        .filter(|c| claude_family(&c.model.id) == Some(family))
        .max_by(|a, b| cmp_newest(&a.model.id, &b.model.id))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[::core::prelude::v1::test]
    fn small_models_are_whole_words_and_not_reasoning() {
        for id in [
            "claude-haiku-5-5",
            "haiku",
            "gemini-2.5-flash",
            "gpt-5-mini",
            "gpt-4.1-mini",
            "models/gemini-2.0-flash-lite",
        ] {
            assert!(is_small_model(id), "{id}");
        }
        for id in [
            "gemini-2.5-pro",
            "MiniMax-M2",
            "o4-mini",
            "o3-mini-high",
            "gemini-2.0-flash-thinking-exp",
            "claude-opus-5-5",
            "gpt-5",
        ] {
            assert!(!is_small_model(id), "{id}");
        }
    }

    fn choices(ids: &[&str]) -> Vec<ModelChoice> {
        ids.iter()
            .map(|id| ModelChoice {
                provider_id: "p".into(),
                provider_name: "P".into(),
                model: ModelInfo::new(*id, *id),
            })
            .collect()
    }

    #[::core::prelude::v1::test]
    fn claude_prefers_opus() {
        let native = choices(&["sonnet", "opus", "haiku", "opusplan"]);
        let pick = harness_preferred(HarnessKind::ClaudeCode, native.iter());
        assert_eq!(pick.map(|c| c.model.id.as_str()), Some("opus"));

        let copilot = choices(&[
            "claude-sonnet-5",
            "claude-opus-4.1",
            "claude-opus-4.5",
            "gpt-5",
        ]);
        let pick = harness_preferred(HarnessKind::ClaudeCode, copilot.iter());
        assert_eq!(pick.map(|c| c.model.id.as_str()), Some("claude-opus-4.5"));

        let versions = choices(&["claude-opus-4.10", "claude-opus-4.5"]);
        let pick = harness_preferred(HarnessKind::ClaudeCode, versions.iter());
        assert_eq!(pick.map(|c| c.model.id.as_str()), Some("claude-opus-4.10"));

        let none = choices(&["gpt-5"]);
        assert!(harness_preferred(HarnessKind::ClaudeCode, none.iter()).is_none());
        assert!(harness_preferred(HarnessKind::Codex, native.iter()).is_none());
    }
}

/// Outside `tests`, whose glob import shadows the test attribute the gpui
/// test macro expands to.
#[cfg(test)]
mod reviewer_tests {
    use std::sync::Arc;

    use agent_core::{HarnessKind, ModelInfo};
    use anyhow::Result;
    use futures::future::BoxFuture;
    use gpui_kit::{AppContext as _, TestAppContext};
    use model_gateway::{Upstream, UpstreamCredentials, UpstreamModel};

    use super::ProviderHub;

    /// An upstream answering Claude Code's `safeguards` for `reviews` only.
    struct Fake {
        reviews: &'static str,
    }

    impl Upstream for Fake {
        fn credentials(&self) -> BoxFuture<'_, Result<UpstreamCredentials>> {
            Box::pin(async { anyhow::bail!("not used") })
        }
        fn models(&self) -> BoxFuture<'_, Result<Vec<UpstreamModel>>> {
            Box::pin(async { Ok(Vec::new()) })
        }
        fn answers_safeguards(&self, model: &str) -> bool {
            model == self.reviews
        }
    }

    /// Claude Code gets Girard's reviewer wherever the upstream doesn't
    /// answer its `safeguards` for the session's model (Ollama, Copilot),
    /// and keeps its own auto mode where it does. Codex never gets it.
    #[gpui_kit::test]
    fn spawn_context_attaches_girards_reviewer_by_upstream(cx: &mut TestAppContext) {
        let hub = cx.new(ProviderHub::empty);
        let models = |ids: &[&str]| ids.iter().map(|id| ModelInfo::new(*id, *id)).collect();
        hub.update(cx, |hub, _| {
            hub.seed_upstream(
                providers::OLLAMA_ID,
                models(&["qwen3:8b"]),
                Arc::new(Fake { reviews: "" }),
            );
            hub.seed_upstream(
                providers::COPILOT_ID,
                models(&["claude-opus-4.5", "claude-sonnet-5"]),
                Arc::new(Fake {
                    reviews: "claude-sonnet-5",
                }),
            );
        });
        let reviewed = |harness, provider: &str, model: &str| {
            hub.read_with(cx, |hub, _| {
                hub.spawn_context(harness, provider, Some(model), true)
                    .map(|spawn| spawn.auto_review.is_some())
            })
        };
        let claude = HarnessKind::ClaudeCode;
        assert_eq!(reviewed(claude, providers::OLLAMA_ID, "qwen3:8b"), Ok(true));
        assert_eq!(
            reviewed(claude, providers::COPILOT_ID, "claude-opus-4.5"),
            Ok(true)
        );
        assert_eq!(
            reviewed(claude, providers::COPILOT_ID, "claude-sonnet-5"),
            Ok(false)
        );
        assert_eq!(
            reviewed(HarnessKind::Codex, providers::OLLAMA_ID, "qwen3:8b"),
            Ok(false)
        );
        // Every picker offers Auto for it.
        let unsupported = hub.read_with(cx, |hub, _| {
            hub.unsupported_modes(providers::OLLAMA_ID, Some("qwen3:8b"))
        });
        let modes = crate::harnesses::modes_for(claude, &unsupported);
        assert!(modes.iter().any(|m| m.id == "auto"), "{modes:?}");
    }

    /// A decider chosen in Settings › Auto mode reviews for every harness,
    /// Codex included: a chosen model through the gateway, a decision model
    /// at its own address. One Girard can't reach (a model not connected or
    /// not picked, the session's model on a provider the gateway doesn't
    /// serve) leaves each harness to its own reviewer.
    #[gpui_kit::test]
    fn a_chosen_decider_reviews_every_harness(cx: &mut TestAppContext) {
        use crate::auto_mode::Decider;
        use crate::session::auto_review::Reviewer;
        secrets::use_memory_store();
        let hub = cx.new(ProviderHub::empty);
        hub.update(cx, |hub, _| {
            hub.seed_upstream(
                providers::OLLAMA_ID,
                vec![ModelInfo::new("qwen3:8b", "qwen3:8b")],
                Arc::new(Fake { reviews: "" }),
            );
        });
        let mut reviewer = |decider: Decider, harness| {
            hub.update(cx, |hub, cx| {
                hub.load_decider(decider, cx);
                hub.spawn_context(harness, providers::OLLAMA_ID, Some("qwen3:8b"), true)
                    .map(|spawn| spawn.auto_review)
            })
        };
        let chosen = Decider::Model {
            provider_id: providers::OLLAMA_ID.into(),
            model_id: "qwen3:8b".into(),
        };
        assert!(matches!(
            reviewer(chosen, HarnessKind::Codex),
            Ok(Some(Reviewer::Llm { model, .. })) if model == "qwen3:8b"
        ));
        for unreachable in [
            Decider::Model {
                provider_id: "nowhere".into(),
                model_id: "m".into(),
            },
            Decider::Model {
                provider_id: String::new(),
                model_id: String::new(),
            },
        ] {
            assert!(matches!(
                reviewer(unreachable.clone(), HarnessKind::Codex),
                Ok(None)
            ));
            // Copilot CLI, with no reviewer of its own, gets Girard's on
            // the session's model.
            assert!(matches!(
                reviewer(unreachable, HarnessKind::CopilotCli),
                Ok(Some(Reviewer::Llm { model, .. })) if model == "qwen3:8b"
            ));
        }
        let laya = Decider::DecisionModel {
            base_url: "http://localhost:8000".into(),
            model: "english".into(),
            threshold: 0.8,
        };
        assert!(matches!(
            reviewer(laya, HarnessKind::Codex),
            Ok(Some(Reviewer::DecisionModel { model, threshold, .. }))
                if model == "english" && threshold == 0.8
        ));
        // The default leaves Codex to its own reviewer.
        assert!(matches!(
            reviewer(Decider::HarnessDefault, HarnessKind::Codex),
            Ok(None)
        ));
        // The session's model where the gateway doesn't serve the session's
        // provider (a Claude subscription) is the harness default there.
        hub.update(cx, |hub, cx| {
            hub.load_decider(Decider::SessionModel, cx);
            assert_eq!(
                hub.effective_decider(providers::CLAUDE_ID),
                Decider::HarnessDefault
            );
            assert_eq!(
                hub.effective_decider(providers::OLLAMA_ID),
                Decider::SessionModel
            );
        });
    }
}
