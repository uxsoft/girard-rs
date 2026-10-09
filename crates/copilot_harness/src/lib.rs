//! [`Harness`] for the GitHub Copilot CLI, driven through the Agent Client
//! Protocol (`copilot --acp --stdio`). ACP tool kinds are mapped onto Claude
//! Code's tool names so the chat view renders them the same way.

mod models;
pub use models::model_efforts;

use std::{collections::HashMap, path::PathBuf, sync::Arc, time::Instant};

use agent_core::{
    AgentProcess, Attachment, Binding, ContentBlock, Event, EventStream, Harness, HarnessKind,
    ImageData, McpServer, McpTransport, ModeInfo, PermissionDecision, PermissionRequest,
    ResultInfo, SlashCommand, SpawnRequest, ToolResult, Usage, WireApi,
    rpc::{Incoming, RpcClient},
    unique_keys,
};
use anyhow::{Result, bail};
use futures::channel::mpsc as fmpsc;
use serde_json::{Value, json};
use tokio::sync::mpsc;

pub fn find_copilot_binary() -> Option<PathBuf> {
    agent_core::find_tool("copilot", "WISP_COPILOT_PATH")
}

const MODE_URI: &str = "https://agentclientprotocol.com/protocol/session-modes#";

const MODES: [(&str, &str, &str); 3] = [
    (
        "agent",
        "Agent",
        "Ask before running commands or editing files",
    ),
    ("plan", "Plan", "Plan multi-step work before making changes"),
    (
        "autopilot",
        "Autopilot",
        "Allow everything and run until the task is done (experimental)",
    ),
];

#[derive(Default)]
pub struct CopilotHarness;

impl Harness for CopilotHarness {
    fn kind(&self) -> HarnessKind {
        HarnessKind::CopilotCli
    }

    fn binary(&self) -> Option<PathBuf> {
        find_copilot_binary()
    }

    fn modes(&self) -> Vec<ModeInfo> {
        MODES
            .iter()
            .map(|(id, label, description)| ModeInfo::new(id, label, description))
            .collect()
    }

    fn normalize_mode(&self, mode: &str) -> String {
        let mode = mode.strip_prefix(MODE_URI).unwrap_or(mode);
        match mode {
            m if MODES.iter().any(|(id, ..)| *id == m) => m,
            "bypassPermissions" | "full-access" => "autopilot",
            _ => "agent",
        }
        .to_string()
    }

    fn plan_mode(&self) -> Option<String> {
        Some("plan".into())
    }

    fn spawn(&self, req: SpawnRequest) -> Result<(Box<dyn AgentProcess>, EventStream)> {
        let binary = self.binary().ok_or_else(|| {
            anyhow::anyhow!("Copilot CLI not found. Install it or set WISP_COPILOT_PATH.")
        })?;
        let cmd = launch_command(binary, &req)?;
        let (rpc, incoming) = RpcClient::spawn(cmd)?;
        let (events_tx, events_rx) = fmpsc::unbounded();
        let (cmd_tx, cmd_rx) = mpsc::unbounded_channel();
        let driver = Driver {
            rpc: rpc.clone(),
            events: events_tx,
            commands: cmd_tx.clone(),
            session_id: String::new(),
            mode: self.normalize_mode(&req.mode),
            prompt_images: false,
            loading: false,
            pending: HashMap::new(),
            next_request: 0,
            tools: HashMap::new(),
            turn_started: None,
            last_text: String::new(),
            in_message: false,
        };
        tokio::spawn(driver.run(req, incoming, cmd_rx));
        Ok((
            Box::new(CopilotProcess {
                rpc,
                commands: cmd_tx,
            }),
            events_rx,
        ))
    }
}

enum Command {
    Send(String, Vec<Attachment>),
    Permission(String, PermissionDecision),
    Interrupt,
    Mode(String),
    Model(String),
    PromptDone(Result<Value>),
}

struct Driver {
    rpc: Arc<RpcClient>,
    events: fmpsc::UnboundedSender<Event>,
    commands: mpsc::UnboundedSender<Command>,
    session_id: String,
    mode: String,
    /// The agent accepts image blocks in prompts.
    prompt_images: bool,
    /// `session/load` replays the conversation; the UI already has it.
    loading: bool,
    /// Our request id → (JSON-RPC id, options).
    pending: HashMap<String, (Value, Vec<Value>)>,
    next_request: u64,
    /// Tool call id → mapped tool name, for updates.
    tools: HashMap<String, String>,
    turn_started: Option<Instant>,
    last_text: String,
    in_message: bool,
}

impl Driver {
    fn emit(&self, event: Event) {
        let _ = self.events.unbounded_send(event);
    }
}

mod launch;
use launch::acp_mcp_servers;
use launch::launch_command;
mod driver;
mod events;
mod items;
mod permissions;
use items::current_mode;
use items::map_tool;
use items::prompt_blocks;
use items::tool_content;
use items::tool_images;
#[cfg(test)]
mod tests;

mod process;
pub use process::CopilotProcess;
