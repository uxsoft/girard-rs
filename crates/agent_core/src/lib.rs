//! Shared vocabulary for Girard's agent harnesses and model providers.
//!
//! A **provider** is where models come from (a Claude or ChatGPT subscription,
//! GitHub Copilot, an OpenAI-compatible endpoint). A **harness** is the coding
//! agent CLI that drives a conversation (Claude Code, Codex, Copilot CLI).
//! [`route`] decides how a harness reaches a provider; harnesses translate
//! their wire protocol into the common [`Event`] stream.

mod attachments;
pub mod cli_login;
pub mod container;
mod effort;
mod events;
mod harness_spec;
pub mod http;
pub use attachments::{Attachment, files_note, with_files_note};
pub use effort::{EffortCapabilities, EffortLevel};
mod locked;
mod mcp;
pub mod models;
pub mod patch;
pub mod process_tree;
pub mod read_only;
pub mod rpc;
pub mod sse;
mod tools;
pub use locked::Locked;

use std::path::PathBuf;

use anyhow::Result;
use futures::channel::mpsc::UnboundedReceiver;
use serde::{Deserialize, Serialize};

pub use events::{
    BackgroundTask, ContentBlock, ContextCategory, ContextKind, ContextSection, ContextUsage,
    ElicitationAction, ElicitationRequest, Event, ImageData, PermissionDecision, PermissionRequest,
    ResultInfo, SlashCommand, ToolResult, Usage, todo_write_events,
};
pub use harness_spec::{CLAUDE_PROVIDER_FLAGS, HarnessSpec};
pub use mcp::{McpServer, McpTransport, missing_commands, secret_var, unique_keys};
pub use tools::find_tool;

/// Headers harnesses send to Girard's local gateway.
pub mod gateway_headers {
    /// `true` when the request's reasoning effort is the user's explicit
    /// choice, so the gateway must not drop it silently.
    pub const EXPLICIT_EFFORT: &str = "x-girard-explicit-effort";
    /// The session's small model, whose requests carry the session's effort
    /// although nobody chose one for it.
    pub const SMALL_MODEL: &str = "x-girard-small-model";
    /// `agent` or `user`: who started the request, when Girard knows better
    /// than the request's messages show. Girard's own requests on the
    /// agent's behalf (auto mode reviews) aren't the user's, and a provider
    /// such as Copilot bills those differently.
    pub const INITIATOR: &str = "x-girard-initiator";
}

/// The model API wire formats Girard can speak or translate between.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum WireApi {
    /// Anthropic Messages (`/v1/messages`).
    Messages,
    /// OpenAI Responses (`/responses`).
    Responses,
    /// OpenAI Chat Completions (`/chat/completions`).
    ChatCompletions,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ProviderKind {
    /// Claude Pro/Max subscription, signed in through Claude Code.
    ClaudeSubscription,
    /// ChatGPT Plus/Pro subscription, signed in through Codex.
    ChatGpt,
    /// GitHub Copilot subscription.
    Copilot,
    /// SuperGrok or X Premium+ subscription, signed in through xAI.
    Grok,
    /// Claude models on Amazon Bedrock, reached with an AWS profile's
    /// credentials.
    Bedrock,
    /// Any OpenAI-compatible endpoint with an API key (OpenRouter, ...).
    OpenAiCompatible,
    /// Local models served by an Ollama server the user installed.
    Ollama,
    /// Claude models on Anthropic's API, with an API key.
    AnthropicApi,
}

impl ProviderKind {
    pub fn label(self) -> &'static str {
        match self {
            Self::ClaudeSubscription => "Claude subscription",
            Self::ChatGpt => "ChatGPT subscription",
            Self::Copilot => "GitHub Copilot",
            Self::Grok => "Grok subscription",
            Self::Bedrock => "AWS Bedrock",
            Self::OpenAiCompatible => "OpenAI-compatible",
            Self::Ollama => "Ollama",
            Self::AnthropicApi => "Anthropic API",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum HarnessKind {
    #[default]
    ClaudeCode,
    Codex,
    CopilotCli,
    /// Girard's own harness, which runs inside the app.
    Girard,
}

impl HarnessKind {
    pub const ALL: [HarnessKind; 4] = [
        Self::ClaudeCode,
        Self::Codex,
        Self::CopilotCli,
        Self::Girard,
    ];

    pub fn id(self) -> &'static str {
        match self {
            Self::ClaudeCode => "claude-code",
            Self::Codex => "codex",
            Self::CopilotCli => "copilot-cli",
            Self::Girard => "girard",
        }
    }

    pub fn from_id(id: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|h| h.id() == id)
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::ClaudeCode => "Claude Code",
            Self::Codex => "Codex",
            Self::CopilotCli => "Copilot CLI",
            Self::Girard => "Girard",
        }
    }
}

/// How a harness reaches a provider's models.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Route {
    /// The harness signs in to the provider itself.
    Native,
    /// Through Girard's local gateway, speaking this wire format.
    Gateway(WireApi),
    /// The harness runs inside Girard and calls the provider through the
    /// gateway's in-process client.
    InProcess,
}

/// The compatibility matrix: which harness can use which provider, and how
/// (see [`HarnessSpec::route`]).
pub fn route(harness: HarnessKind, provider: ProviderKind) -> Option<Route> {
    harness.spec().route(provider)
}

/// A model offered by a provider.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ModelInfo {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub description: String,
    /// Wire formats the provider serves this model on natively (empty: unknown).
    #[serde(default)]
    pub wires: Vec<WireApi>,
    /// Premium-request multiplier (Copilot).
    #[serde(default)]
    pub multiplier: Option<f64>,
    #[serde(default)]
    pub is_default: bool,
    /// None means unknown; an empty list means explicitly unsupported.
    #[serde(default)]
    pub effort: Option<EffortCapabilities>,
    /// The most input the model takes, in tokens (`None`: unknown).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_window: Option<u64>,
    /// Modes the harness refuses for this model (empty: none known).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unsupported_modes: Vec<String>,
}

impl ModelInfo {
    pub fn new(id: impl Into<String>, name: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            name: name.into(),
            description: String::new(),
            wires: Vec::new(),
            multiplier: None,
            is_default: false,
            effort: None,
            context_window: None,
            unsupported_modes: Vec::new(),
        }
    }

    pub fn display_name(&self) -> &str {
        if self.name.is_empty() {
            &self.id
        } else {
            &self.name
        }
    }
}

/// What a permission mode lets the agent do, whatever its harness calls it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ModeKind {
    /// Asks before anything that needs permission.
    Ask,
    /// Reads and answers; asks before any change.
    ReadOnly,
    /// Edits files without asking; asks before the rest.
    AcceptEdits,
    /// Explores, then proposes a plan for approval.
    Plan,
    /// A reviewer approves what it can and asks about the rest.
    Auto,
    /// Runs everything without asking.
    FullAccess,
}

impl ModeKind {
    /// The kind of every harness's mode `id`; an unknown one asks.
    pub fn of(id: &str) -> Self {
        match id {
            "read-only" => Self::ReadOnly,
            "acceptEdits" => Self::AcceptEdits,
            "plan" => Self::Plan,
            "auto" => Self::Auto,
            "full-access" | "bypassPermissions" | "autopilot" => Self::FullAccess,
            _ => Self::Ask,
        }
    }
}

/// A permission mode a harness supports.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ModeInfo {
    pub id: String,
    pub kind: ModeKind,
    pub label: String,
    pub description: String,
}

impl ModeInfo {
    pub fn new(id: &str, label: &str, description: &str) -> Self {
        Self {
            id: id.into(),
            kind: ModeKind::of(id),
            label: label.into(),
            description: description.into(),
        }
    }
}

/// The concrete connection a harness process is launched with.
#[derive(Clone, Debug, PartialEq)]
pub enum Binding {
    /// Use the harness's own sign-in.
    Native,
    /// Send model traffic to `base_url`. For [`WireApi::Messages`] this is an
    /// Anthropic base URL (without `/v1`); for the OpenAI wires it is the base
    /// the API paths are appended to (usually ending in `/v1`).
    Endpoint {
        base_url: String,
        api_key: String,
        wire: WireApi,
        /// Model for background tasks (titles, summaries, small subagents).
        small_model: Option<String>,
        /// Shown by harnesses that label their provider.
        provider_name: String,
        /// The endpoint is Girard's gateway, which reads [`gateway_headers`];
        /// otherwise it is the provider's own.
        gateway: bool,
    },
    /// Call the provider registered with the gateway as `provider_id`, in
    /// process (an in-process harness).
    InProcess {
        provider_id: String,
        provider_name: String,
        /// Model for background tasks (titles, summaries, compaction).
        small_model: Option<String>,
    },
}

#[derive(Clone, Debug)]
pub struct SpawnRequest {
    pub effort: Option<String>,
    /// Model default used to clear sticky runtime overrides on resume.
    pub default_effort: Option<String>,
    pub cwd: PathBuf,
    pub model: Option<String>,
    /// A mode id from [`Harness::modes`].
    pub mode: String,
    /// Harness conversation id to resume.
    pub resume: Option<String>,
    pub binding: Binding,
    /// Scratch directory for per-process files.
    pub runtime_dir: PathBuf,
    /// Extra environment for the harness process (e.g. a provider credential
    /// for [`Binding::Native`]).
    pub env: Vec<(String, String)>,
    /// Environment set on the harness process itself, inherited by
    /// everything it starts, so Girard can tell its processes apart.
    pub tags: Vec<(String, String)>,
    /// MCP servers to give the agent, secrets resolved.
    pub mcp_servers: Vec<McpServer>,
    /// Folders outside `cwd` the agent may read without asking: Girard's
    /// skills.
    pub read_dirs: Vec<PathBuf>,
    /// Run the harness in this container rather than on the host. Its CLI
    /// is then the image's, found on the image's `PATH`.
    pub container: Option<container::ContainerExec>,
    /// Girard, not the harness, reviews permission requests in the `auto`
    /// mode: the harness has no auto mode for the model (Claude Code on an
    /// upstream that doesn't answer its server-side check), so it runs in a
    /// mode that asks, and Girard's reviewer answers.
    pub auto_by_girard: bool,
    /// Where an in-process harness keeps its conversations (Girard's data
    /// folder); CLI harnesses keep their own.
    pub state_dir: PathBuf,
    /// The provider's models, for a harness that has to be told about them
    /// (Codex), with the efforts it can ask of each.
    pub models: Vec<ModelInfo>,
}

impl SpawnRequest {
    /// Starts in `cwd` in `mode`, with everything else empty and scratch
    /// and state in the temporary folder.
    pub fn new(cwd: impl Into<PathBuf>, mode: impl Into<String>, binding: Binding) -> Self {
        Self {
            effort: None,
            default_effort: None,
            cwd: cwd.into(),
            model: None,
            mode: mode.into(),
            resume: None,
            binding,
            runtime_dir: std::env::temp_dir(),
            env: Vec::new(),
            tags: Vec::new(),
            mcp_servers: Vec::new(),
            read_dirs: Vec::new(),
            container: None,
            auto_by_girard: false,
            state_dir: std::env::temp_dir(),
            models: Vec::new(),
        }
    }
}

/// Writes `body` to a new file in `dir` only the user can read.
pub fn write_private_file(
    dir: &std::path::Path,
    prefix: &str,
    body: &serde_json::Value,
) -> Result<PathBuf> {
    std::fs::create_dir_all(dir)?;
    let path = dir.join(format!("{prefix}-{}.json", uuid::Uuid::new_v4().simple()));
    let body = serde_json::to_vec_pretty(body)?;
    #[cfg(unix)]
    {
        use std::io::Write;
        use std::os::unix::fs::OpenOptionsExt;
        let mut f = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&path)?;
        f.write_all(&body)?;
    }
    #[cfg(not(unix))]
    std::fs::write(&path, body)?;
    Ok(path)
}

pub type EventStream = UnboundedReceiver<Event>;

/// A running harness process. Dropping it kills the process.
pub trait AgentProcess: Send {
    fn send_user_message(&self, text: &str, attachments: &[Attachment]);
    /// Adds `text` to the turn in progress without stopping it. Returns false
    /// when the harness can't, and the turn has to be interrupted instead.
    fn steer(&self, _text: &str, _attachments: &[Attachment]) -> bool {
        false
    }
    fn respond_permission(&self, request_id: &str, decision: PermissionDecision);
    /// Answers an [`Event::Elicitation`]; `content` holds the form's values
    /// when accepting one. Harnesses that never ask keep the default.
    fn respond_elicitation(
        &self,
        _request_id: &str,
        _action: ElicitationAction,
        _content: Option<serde_json::Value>,
    ) {
    }
    fn interrupt(&self);
    /// Stops the background tasks `ids` ([`Event::BackgroundTasks`]).
    /// Harnesses that report none keep the default.
    fn stop_background_tasks(&self, _ids: &[String]) {}
    fn set_mode(&self, mode: &str);
    /// Switches the model in place. Returns false when the harness has to be
    /// restarted (and the conversation resumed) to change it.
    fn set_model(&self, model: &str) -> bool;
    /// Asks for a context window breakdown. True when an
    /// [`Event::ContextUsage`] or [`Event::ContextUsageFailed`] will follow;
    /// harnesses that push usage on their own keep the default.
    fn request_context_usage(&self) -> bool {
        false
    }
    /// False asks the session to restart and resume after the current turn.
    fn set_effort(&self, _effort: Option<&str>, _default: Option<&str>) -> bool {
        false
    }
    /// Ends the process, letting it finish what it is writing first; for an
    /// idle harness.
    fn kill(&self);
    /// Ends the process mid-turn, without letting it go on with the turn.
    fn terminate(&self) {
        self.kill();
    }
    /// Whether the process has ended (after [`Self::kill`], say).
    fn ended(&self) -> bool {
        true
    }
    /// The harness's pid on this computer; `None` inside a container.
    fn pid(&self) -> Option<u32> {
        None
    }
}

/// A coding agent CLI Girard can drive.
pub trait Harness: Send + Sync {
    fn kind(&self) -> HarnessKind;

    /// Path of the CLI, if installed.
    fn binary(&self) -> Option<PathBuf> {
        self.kind().spec().find()
    }

    fn modes(&self) -> Vec<ModeInfo>;

    fn default_mode(&self) -> String {
        self.modes()
            .first()
            .map(|m| m.id.clone())
            .unwrap_or_default()
    }

    /// Maps a stored mode id (possibly from another harness or an older
    /// version) onto one this harness supports: the same id, else one of
    /// the same [`ModeKind`], else the harness's first mode (Codex's Auto,
    /// the others' asking mode). So Claude Code's Accept edits becomes
    /// Girard's Manual rather than Full access, and Codex's legacy
    /// `bypass_permissions`, which no kind names, becomes Auto.
    fn normalize_mode(&self, mode: &str) -> String {
        let modes = self.modes();
        let kind = ModeKind::of(mode);
        modes
            .iter()
            .find(|m| m.id == mode)
            .or_else(|| modes.iter().find(|m| m.kind == kind))
            .or(modes.first())
            .map(|m| m.id.clone())
            .unwrap_or_default()
    }

    /// The mode in which the agent proposes a plan for approval, if any.
    fn plan_mode(&self) -> Option<String> {
        self.modes()
            .into_iter()
            .find(|m| m.kind == ModeKind::Plan)
            .map(|m| m.id)
    }

    /// Whether `mode` is [`Self::plan_mode`].
    fn is_plan_mode(&self, mode: &str) -> bool {
        self.plan_mode().as_deref() == Some(mode)
    }

    /// Launches the CLI. Must be called from within a tokio runtime context.
    fn spawn(&self, req: SpawnRequest) -> Result<(Box<dyn AgentProcess>, EventStream)>;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn full_matrix() {
        use HarnessKind::*;
        use ProviderKind::*;
        use WireApi::*;
        let expected = [
            (ClaudeCode, ClaudeSubscription, Some(Route::Native)),
            (ClaudeCode, ChatGpt, None),
            (ClaudeCode, Copilot, Some(Route::Gateway(Messages))),
            (ClaudeCode, Bedrock, Some(Route::Gateway(Messages))),
            (ClaudeCode, OpenAiCompatible, Some(Route::Gateway(Messages))),
            (Codex, ClaudeSubscription, None),
            (Codex, ChatGpt, Some(Route::Native)),
            (Codex, Copilot, Some(Route::Gateway(Responses))),
            (Codex, Bedrock, Some(Route::Gateway(Responses))),
            (Codex, OpenAiCompatible, Some(Route::Gateway(Responses))),
            (CopilotCli, ClaudeSubscription, None),
            (CopilotCli, ChatGpt, None),
            (CopilotCli, Copilot, Some(Route::Native)),
            (CopilotCli, Bedrock, Some(Route::Gateway(ChatCompletions))),
            (
                CopilotCli,
                OpenAiCompatible,
                Some(Route::Gateway(ChatCompletions)),
            ),
            // Local models go through the gateway on every harness, so it
            // can size the model's context window and repair its errors.
            (ClaudeCode, Ollama, Some(Route::Gateway(Messages))),
            (Codex, Ollama, Some(Route::Gateway(Responses))),
            (CopilotCli, Ollama, Some(Route::Gateway(ChatCompletions))),
            // Girard's own harness reaches every provider the gateway
            // serves, in process; never the subscriptions.
            (Girard, ClaudeSubscription, None),
            (Girard, ChatGpt, None),
            (Girard, Copilot, Some(Route::InProcess)),
            (Girard, Bedrock, Some(Route::InProcess)),
            (Girard, OpenAiCompatible, Some(Route::InProcess)),
            (Girard, Ollama, Some(Route::InProcess)),
            (Girard, AnthropicApi, Some(Route::InProcess)),
            (ClaudeCode, AnthropicApi, Some(Route::Gateway(Messages))),
            (Codex, AnthropicApi, Some(Route::Gateway(Responses))),
            (
                CopilotCli,
                AnthropicApi,
                Some(Route::Gateway(ChatCompletions)),
            ),
        ];
        for (harness, provider, route_) in expected {
            assert_eq!(route(harness, provider), route_, "{harness:?} {provider:?}");
        }
        assert_eq!(
            HarnessKind::Codex.spec().install_hint(),
            "Install with `npm i -g @openai/codex` (or `mise install` in the Girard repo), or set \
GIRARD_CODEX_PATH."
        );
        for h in HarnessKind::ALL {
            assert_eq!(HarnessKind::from_id(h.id()), Some(h));
        }
    }
}
