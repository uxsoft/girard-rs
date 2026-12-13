//! Girard's own agent harness. It runs inside the app and calls models
//! through the gateway's in-process client, so it reaches every provider
//! the gateway serves. Following Freehand (arXiv 2612.02442), it gives a
//! frontier model a shell, its own context and a meter, and leaves the rest
//! to the model; a guided profile adds presets for smaller models (see
//! `docs/girard-harness.md`).

mod agent;
mod context;
mod fs;
mod mcp;
mod meter;
pub mod plugins;
mod process;
mod profile;
mod prompt;
mod sandbox;
mod subagent;
mod tools;
mod transcript;

use std::{
    path::PathBuf,
    sync::{
        Arc, Mutex, PoisonError, RwLock,
        atomic::{AtomicBool, Ordering},
    },
};

use agent_core::{
    AgentProcess, Binding, Event, EventStream, Harness, HarnessKind, ModeInfo, SpawnRequest,
    WireApi,
};
use anyhow::{Context as _, Result, bail};
use futures::FutureExt as _;
use model_gateway::Client;

pub use profile::{
    CHOICES as PROFILE_CHOICES, OVERRIDES_VAR, Overrides, PROFILE_VAR, Profile, Settings,
    save_choice as save_profile_choice, saved_choice as saved_profile_choice,
};

pub const MANUAL: &str = "manual";
pub const AUTO: &str = "auto";
pub const PLAN: &str = "plan";
pub const FULL_ACCESS: &str = "full-access";

/// How a turn that failed because the provider refused the credentials
/// starts its message.
pub const AUTH_FAILED: &str = "The provider refused the sign-in";

static CLIENTS: RwLock<Vec<Client>> = RwLock::new(Vec::new());

/// Hands the harness the gateway it calls models through. Girard has one;
/// tests start several, so a session takes the latest that serves its
/// provider.
pub fn set_model_client(client: Client) {
    CLIENTS
        .write()
        .unwrap_or_else(PoisonError::into_inner)
        .insert(0, client);
}

fn model_client(provider: &str) -> Option<Client> {
    let clients = CLIENTS.read().unwrap_or_else(PoisonError::into_inner);
    clients
        .iter()
        .find(|c| c.has_provider(provider))
        .or(clients.first())
        .cloned()
}

/// A mode id this harness knows, or Manual.
pub fn normalize_mode(mode: &str) -> String {
    match mode {
        MANUAL | AUTO | PLAN | FULL_ACCESS => mode.to_string(),
        // Other harnesses' names for the same modes.
        "default" | "read-only" | "agent" => MANUAL.into(),
        "acceptEdits" | "bypassPermissions" | "autopilot" => FULL_ACCESS.into(),
        _ => MANUAL.into(),
    }
}

/// The format the transcript file uses for `model`: the one its provider
/// serves it on natively, richest first.
pub(crate) async fn transcript_wire(client: &Client, provider: &str, model: &str) -> WireApi {
    use model_gateway::{CHAT_PATH, MESSAGES_PATH, RESPONSES_PATH};
    let models = client.models(provider).await;
    let claude = agent_core::models::claude_family(model).is_some();
    let endpoints = models
        .iter()
        .find(|m| m.id == model)
        .map(|m| m.endpoints.clone())
        .unwrap_or_default();
    let serves = |path: &str| endpoints.iter().any(|e| e == path);
    if serves(MESSAGES_PATH) && (claude || !serves(RESPONSES_PATH)) {
        WireApi::Messages
    } else if serves(RESPONSES_PATH) {
        WireApi::Responses
    } else if serves(CHAT_PATH) {
        WireApi::ChatCompletions
    } else if claude {
        WireApi::Messages
    } else {
        WireApi::ChatCompletions
    }
}

pub struct GirardHarness;

impl Harness for GirardHarness {
    fn kind(&self) -> HarnessKind {
        HarnessKind::Girard
    }

    fn modes(&self) -> Vec<ModeInfo> {
        vec![
            ModeInfo::new(MANUAL, "Manual", "Asks before commands that change things"),
            ModeInfo::new(
                AUTO,
                "Auto",
                "Girard reviews each command and asks only when unsure",
            ),
            ModeInfo::new(
                PLAN,
                "Plan",
                "Can't change the project; proposes a plan for approval",
            ),
            ModeInfo::new(
                FULL_ACCESS,
                "Full access",
                "Runs every command without asking",
            ),
        ]
    }

    fn normalize_mode(&self, mode: &str) -> String {
        normalize_mode(mode)
    }

    fn plan_mode(&self) -> Option<String> {
        Some(PLAN.into())
    }

    fn denial_carries_text(&self) -> bool {
        true
    }

    fn spawn(&self, req: SpawnRequest) -> Result<(Box<dyn AgentProcess>, EventStream)> {
        let Binding::InProcess { provider_id, .. } = req.binding.clone() else {
            bail!("Girard's harness runs inside Girard and needs an in-process binding");
        };
        let client = model_client(&provider_id).context("Girard's model gateway isn't running")?;
        let (events, stream) = futures::channel::mpsc::unbounded();
        let (commands, receiver) = tokio::sync::mpsc::unbounded_channel();
        let shared = Arc::new(process::Shared {
            events,
            commands,
            gate: Mutex::default(),
            cancel: Mutex::default(),
            live: Mutex::new(process::Live {
                model: req.model.clone().unwrap_or_default(),
                effort: req.effort.clone().or(req.default_effort.clone()),
                mode: normalize_mode(&req.mode),
            }),
            permissions: Mutex::default(),
            elicitations: Mutex::default(),
            context: Mutex::default(),
            background: Mutex::default(),
            ended: AtomicBool::new(false),
            actor_done: AtomicBool::new(false),
        });
        let start = start(shared.clone(), client, provider_id, req, receiver);
        let actor = shared.clone();
        tokio::spawn(async move {
            let ended = std::panic::AssertUnwindSafe(start).catch_unwind().await;
            let code = match ended {
                Ok(Ok(())) => 0,
                Ok(Err(e)) => {
                    actor.emit(Event::Stderr(format!("{e:#}")));
                    1
                }
                Err(panic) => {
                    let what = panic
                        .downcast_ref::<String>()
                        .cloned()
                        .or_else(|| panic.downcast_ref::<&str>().map(|s| s.to_string()))
                        .unwrap_or_else(|| "a panic".into());
                    tracing::error!("Girard's harness failed: {what}");
                    actor.emit(Event::Stderr(format!("Girard's harness failed: {what}")));
                    101
                }
            };
            actor.actor_done.store(true, Ordering::SeqCst);
            actor.emit(Event::Exited {
                code: Some(code),
                signal: None,
            });
        });
        Ok((Box::new(process::GirardProcess { shared }), stream))
    }
}

/// Sets the session up and runs it until it ends.
async fn start(
    shared: Arc<process::Shared>,
    client: Client,
    provider: String,
    req: SpawnRequest,
    commands: tokio::sync::mpsc::UnboundedReceiver<process::Command>,
) -> Result<()> {
    if !client.has_provider(&provider) {
        bail!("{provider} is not connected to Girard's gateway");
    }
    // Warm the price list for the meter.
    tokio::spawn(async {
        if let Err(e) = providers::api_cost::prices().await {
            tracing::debug!("no API prices for the meter: {e:#}");
        }
    });
    let sessions = req.state_dir.join("sessions");
    let (session_id, saved, history) = match &req.resume {
        Some(id) => {
            let dir = sessions.join(id);
            let saved: agent::SavedState = serde_json::from_slice(
                &std::fs::read(agent::Agent::state_path(&dir))
                    .with_context(|| format!("Conversation {id} can't be resumed"))?,
            )?;
            let wire = saved.wire.unwrap_or(WireApi::Messages);
            let history = transcript::Transcript::load(&dir.join("transcript.json"), wire)
                .unwrap_or_default();
            (id.clone(), Some(saved), history)
        }
        None => (uuid::Uuid::new_v4().to_string(), None, Vec::new()),
    };
    if shared.live().model.is_empty() {
        let model = match &saved {
            Some(s) if !s.model.is_empty() => s.model.clone(),
            _ => client
                .models(&provider)
                .await
                .into_iter()
                .find(|m| m.enabled && m.listed)
                .map(|m| m.id)
                .context("The provider offers no models")?,
        };
        shared.set_live(|l| l.model = model);
    }
    let model = shared.live().model;
    let session_dir = sessions.join(&session_id);
    std::fs::create_dir_all(&session_dir)
        .with_context(|| format!("Creating {}", session_dir.display()))?;
    let wire = match saved.as_ref().and_then(|s| s.wire) {
        Some(wire) => wire,
        None => transcript_wire(&client, &provider, &model).await,
    };
    let env_var = |name: &str| {
        req.env
            .iter()
            .find(|(k, _)| k == name)
            .map(|(_, v)| v.clone())
            .or_else(|| std::env::var(name).ok())
    };
    let choice = env_var(PROFILE_VAR).unwrap_or_else(|| profile::saved_choice(&req.state_dir));
    let profile = Profile::resolve(Some(&choice), &model);
    let settings = Settings::new(
        profile,
        &Overrides::parse(env_var(OVERRIDES_VAR).as_deref()),
    );
    let mut command_env = req.env.clone();
    command_env.extend(req.tags.iter().cloned());
    let plugins = plugins::load(&req.state_dir);
    let mut read_dirs = req.read_dirs.clone();
    read_dirs.extend(plugins.dirs.iter().cloned());
    let env = Arc::new(tools::Env::new(
        shared.clone(),
        req.cwd.clone(),
        command_env,
        req.container.clone(),
        session_dir.clone(),
        &read_dirs,
        settings,
    ));
    let mut meter = meter::Meter::default();
    if let Some(saved) = &saved {
        env.allow
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .extend(saved.allow.iter().cloned());
        if !saved.todos.is_null() {
            *env.todos.lock().unwrap_or_else(PoisonError::into_inner) = saved.todos.clone();
        }
        meter = saved.meter.clone();
    }
    meter.start();
    let mut servers = req.mcp_servers.clone();
    servers.extend(plugins.mcp_servers.iter().cloned());
    let hub = mcp::Hub::connect(&servers, &req, &env).await;
    let mut project_instructions = prompt::project_instructions(&req.cwd, req.state_dir.parent());
    if !plugins.skills.is_empty() {
        let mut index = String::from(
            "Skills from plugins: when one fits the task, read its SKILL.md first and follow it.",
        );
        for (name, description, path) in &plugins.skills {
            index.push_str(&format!("\n- {name}: {description} ({})", path.display()));
        }
        project_instructions.push((PathBuf::from("plugin skills"), index));
    }
    let ctx = Arc::new(agent::Ctx {
        shared: shared.clone(),
        env,
        client,
        provider,
        mcp: hub,
        agents: plugins.agents.clone(),
        project_instructions,
        plugin_commands: plugins.commands.clone(),
        hooks: plugins.hooks.clone(),
        session_context: Mutex::new(Vec::new()),
        meter: Mutex::new(meter),
        log: Mutex::new(session_dir.join("usage.jsonl")),
    });
    let agent = agent::Agent {
        transcript: transcript::Transcript::new(session_dir.join("transcript.json"), wire),
        ctx,
        session_id,
        session_dir,
        history,
    };
    agent.emit_init();
    agent.session_start().await;
    shared.emit(Event::Commands(agent.commands()));
    agent.run(commands).await;
    Ok(())
}
