//! [`Harness`] for the GitHub Copilot CLI, driven through the Agent Client
//! Protocol (`copilot --acp --stdio`). ACP tool kinds are mapped onto Claude
//! Code's tool names so the chat view renders them the same way.

use std::{
    collections::{HashMap, HashSet},
    path::PathBuf,
    sync::Arc,
    time::Instant,
};

use agent_core::{
    AgentProcess, Attachment, Binding, ContentBlock, Event, EventStream, Harness, HarnessKind,
    ImageData, McpServer, McpTransport, ModeInfo, PermissionDecision, PermissionRequest,
    ResultInfo, SlashCommand, SpawnRequest, ToolResult, Usage, WireApi,
    rpc::{ChannelProcess, Driver as _, Incoming, ProcessCommand, RpcClient},
    unique_keys, write_private_file,
};
use anyhow::{Result, bail};
use futures::channel::mpsc as fmpsc;
use serde_json::{Value, json};
use tokio::sync::mpsc;

const MODE_URI: &str = "https://agentclientprotocol.com/protocol/session-modes#";

const MODES: [(&str, &str, &str); 4] = [
    (
        "agent",
        "Agent",
        "Ask before running commands or editing files",
    ),
    (
        "auto",
        "Auto",
        "Girard reviews each request and asks only when unsure",
    ),
    ("plan", "Plan", "Plan multi-step work before making changes"),
    (
        "autopilot",
        "Autopilot",
        "Allow everything and run until the task is done (experimental)",
    ),
];

/// The ACP mode Copilot runs `mode` in: Girard's auto mode is Copilot's
/// `agent`, whose permission requests Girard's reviewer answers.
fn acp_mode(mode: &str) -> String {
    let id = if mode == "auto" { "agent" } else { mode };
    format!("{MODE_URI}{id}")
}

#[derive(Default)]
pub struct CopilotHarness;

impl Harness for CopilotHarness {
    fn kind(&self) -> HarnessKind {
        HarnessKind::CopilotCli
    }

    fn modes(&self) -> Vec<ModeInfo> {
        MODES
            .iter()
            .map(|(id, label, description)| ModeInfo::new(id, label, description))
            .collect()
    }

    /// Also takes the ACP mode URIs Copilot reports.
    fn normalize_mode(&self, mode: &str) -> String {
        let mode = mode.strip_prefix(MODE_URI).unwrap_or(mode);
        let modes = self.modes();
        let kind = agent_core::ModeKind::of(mode);
        modes
            .iter()
            .find(|m| m.id == mode)
            .or_else(|| modes.iter().find(|m| m.kind == kind))
            .unwrap_or(&modes[0])
            .id
            .clone()
    }

    fn spawn(&self, req: SpawnRequest) -> Result<(Box<dyn AgentProcess>, EventStream)> {
        let binary = match &req.container {
            Some(_) => HarnessKind::CopilotCli.spec().binary.into(),
            None => HarnessKind::CopilotCli.locate()?,
        };
        let (cmd, mcp_file, log_dir) = launch_command(binary, &req)?;
        let spawned = RpcClient::spawn_agent(cmd, req.container.as_ref());
        if spawned.is_err()
            && let Some(path) = &mcp_file
        {
            std::fs::remove_file(path).ok();
        }
        let (rpc, incoming) = spawned?;
        let (events_tx, events_rx) = fmpsc::unbounded();
        let (cmd_tx, cmd_rx) = mpsc::unbounded_channel();
        // Off its own sign-in, the model is set at launch (`COPILOT_MODEL`).
        let native = matches!(req.binding, Binding::Native);
        let driver = Driver {
            rpc: rpc.clone(),
            events: events_tx,
            commands: cmd_tx.clone(),
            session_id: String::new(),
            left_sessions: HashSet::new(),
            cwd: req.cwd.display().to_string(),
            model: req.model.clone().filter(|_| native),
            mode: self.normalize_mode(&req.mode),
            prompt_images: false,
            loading: false,
            pending: HashMap::new(),
            next_request: 0,
            mcp_keys: unique_keys(&req.mcp_servers),
            mcp_calls: HashMap::new(),
            edits: HashMap::new(),
            turn_started: None,
            last_text: String::new(),
            in_message: false,
            usage_total: Usage::default(),
            read_dirs: agent_core::read_only::canonical_dirs(&req.read_dirs),
            mcp_file,
            log_dir,
        };
        tokio::spawn(driver.run(req, incoming, cmd_rx));
        let process = ChannelProcess::new(rpc, cmd_tx);
        let process = if native {
            process
        } else {
            process.fixed_model()
        };
        Ok((Box::new(process), events_rx))
    }
}

enum Command {
    Process(ProcessCommand),
    /// `session/prompt` answered: the turn is over.
    PromptDone(Result<Value>),
    /// `session/new` for `/clear` answered.
    Cleared(Result<Value>),
    /// Copilot logged that an MCP server failed: (server, why).
    McpProblem(String, String),
}

impl From<ProcessCommand> for Command {
    fn from(cmd: ProcessCommand) -> Self {
        Self::Process(cmd)
    }
}

struct Driver {
    rpc: Arc<RpcClient>,
    events: fmpsc::UnboundedSender<Event>,
    commands: mpsc::UnboundedSender<Command>,
    session_id: String,
    /// Sessions `/clear` left, whose late updates are dropped.
    left_sessions: HashSet<String>,
    cwd: String,
    /// The model to select in each new session (on Copilot's own sign-in).
    model: Option<String>,
    mode: String,
    /// The agent accepts image blocks in prompts.
    prompt_images: bool,
    /// `session/load` replays the conversation; the UI already has it.
    loading: bool,
    /// Our request id → (JSON-RPC id, options).
    pending: HashMap<String, (Value, Vec<Value>)>,
    next_request: u64,
    /// The keys of the MCP servers Girard passed, which the user can trust.
    mcp_keys: Vec<String>,
    /// The id → `<server>-<tool>` name of each MCP tool call running in
    /// this turn, for its permission request.
    mcp_calls: HashMap<String, String>,
    /// The input of running edits that came without their diff, by call.
    edits: HashMap<String, Value>,
    turn_started: Option<Instant>,
    last_text: String,
    in_message: bool,
    /// The usage `session/prompt` reported last: a running total for the
    /// session in this process.
    usage_total: Usage,
    /// Folders the agent reads without asking, canonical.
    read_dirs: Vec<PathBuf>,
    /// The MCP config Copilot reads at start-up, deleted once it has.
    mcp_file: Option<PathBuf>,
    /// The folder Copilot logs to, watched by [`mcp_log::watch`] and
    /// deleted when the process ends.
    log_dir: Option<PathBuf>,
}

mod launch;
use launch::launch_command;
mod driver;
mod events;
mod items;
mod mcp_log;
mod permissions;
mod read_only;
use items::MappedTool;
use items::current_mode;
use items::diffs;
use items::map_tool;
use items::prompt_blocks;
use items::server_of;
use items::tool_content;
use items::tool_images;
#[cfg(test)]
mod tests;
