//! [`Harness`] for OpenAI Codex, driven through `codex app-server` (JSON-RPC
//! over stdio). Codex threads, items and approvals are mapped onto the common
//! [`Event`] vocabulary using Claude Code's tool names (`Bash`, `Edit`, ...).

pub mod account;

use std::{
    collections::{HashMap, HashSet},
    path::PathBuf,
    sync::Arc,
};

use agent_core::{
    AgentProcess, Attachment, Binding, ContentBlock, Event, EventStream, Harness, HarnessKind,
    McpServer, McpTransport, ModeInfo, PermissionDecision, PermissionRequest, ResultInfo,
    SlashCommand, SpawnRequest, ToolResult, Usage, WireApi,
    rpc::{ChannelProcess, Driver as _, Incoming, ProcessCommand, RpcClient},
    secret_var, unique_keys,
};
use anyhow::{Result, bail};
use futures::channel::mpsc as fmpsc;
use serde_json::{Value, json};
use tokio::sync::mpsc;

pub use account::{Account, AppServer, PluginHook};

/// Env var holding the gateway secret for the custom model provider.
const GATEWAY_KEY_ENV: &str = "GIRARD_GATEWAY_KEY";
const PROVIDER_ID: &str = "girard";

struct Mode {
    id: &'static str,
    label: &'static str,
    description: &'static str,
    approval: &'static str,
    sandbox: &'static str,
    /// Who answers approval requests: `user`, or Codex's own `auto_review`
    /// subagent.
    reviewer: &'static str,
    /// Codex collaboration mode: `default` or `plan`.
    collaboration: &'static str,
}

const MODES: [Mode; 4] = [
    Mode {
        id: "auto",
        label: "Auto",
        description: "Edit and run commands in the workspace; Codex reviews anything outside it",
        approval: "on-request",
        sandbox: "workspace-write",
        reviewer: "auto_review",
        collaboration: "default",
    },
    Mode {
        id: "plan",
        label: "Plan",
        description: "Explore and propose a plan for approval before making changes",
        approval: "on-request",
        sandbox: "read-only",
        reviewer: "user",
        collaboration: "plan",
    },
    Mode {
        id: "read-only",
        label: "Read only",
        description: "Read files and answer questions; ask before any change",
        approval: "on-request",
        sandbox: "read-only",
        reviewer: "user",
        collaboration: "default",
    },
    Mode {
        id: "full-access",
        label: "Full access",
        description: "No sandbox and no approvals. Use with care",
        approval: "never",
        sandbox: "danger-full-access",
        reviewer: "user",
        collaboration: "default",
    },
];

/// Sent after the user approves a plan, as Codex's own TUI does.
const IMPLEMENT_PLAN: &str = "Implement the plan.";

/// Who answers `m`'s approval requests: in auto mode with Girard's
/// reviewer, Girard (as the `user`), so they reach it rather than Codex's
/// own `auto_review`.
fn reviewer(m: &Mode, auto_by_girard: bool) -> &'static str {
    if auto_by_girard && m.id == "auto" {
        "user"
    } else {
        m.reviewer
    }
}

fn mode(id: &str) -> &'static Mode {
    MODES.iter().find(|m| m.id == id).unwrap_or(&MODES[0])
}

fn sandbox_policy(sandbox: &str) -> Value {
    match sandbox {
        "read-only" => json!({"type": "readOnly"}),
        "danger-full-access" => json!({"type": "dangerFullAccess"}),
        _ => json!({"type": "workspaceWrite"}),
    }
}

#[derive(Default)]
pub struct CodexHarness;

impl Harness for CodexHarness {
    fn kind(&self) -> HarnessKind {
        HarnessKind::Codex
    }

    fn modes(&self) -> Vec<ModeInfo> {
        MODES
            .iter()
            .map(|m| ModeInfo::new(m.id, m.label, m.description))
            .collect()
    }

    fn spawn(&self, req: SpawnRequest) -> Result<(Box<dyn AgentProcess>, EventStream)> {
        let binary = match &req.container {
            Some(_) => HarnessKind::Codex.spec().binary.into(),
            None => HarnessKind::Codex.locate()?,
        };
        let (catalog, switches) = catalog::prepare(&req, || match &req.container {
            // Asking would take a second `podman exec`.
            Some(_) => bundled::Bundled::assumed(),
            None => bundled::Bundled::of(&binary, &req.env),
        });
        let (cmd, model_provider) = launch::command(binary.clone(), &req, catalog.as_ref())?;
        let in_place = launch::sets_effort_in_place(&req);
        let (rpc, incoming) = RpcClient::spawn_agent(cmd, req.container.as_ref())?;
        let (events_tx, events_rx) = fmpsc::unbounded();
        let (cmd_tx, cmd_rx) = mpsc::unbounded_channel();
        let driver = Driver {
            rpc: rpc.clone(),
            events: events_tx,
            thread_id: String::new(),
            cwd: req.cwd.clone(),
            model_provider: Some(model_provider),
            turn_id: None,
            interrupt_pending: false,
            stopping: false,
            mode: self.normalize_mode(&req.mode),
            auto_by_girard: req.auto_by_girard,
            model: req.model.clone(),
            effort: req.effort.clone(),
            default_effort: req.default_effort.clone(),
            pending: HashMap::new(),
            next_request: 0,
            files: HashMap::new(),
            usage: Usage::default(),
            usage_total: None,
            last_text: None,
            last_error: None,
            proposed_plan: None,
            review: None,
            implement_plan: false,
            read_dirs: agent_core::read_only::canonical_dirs(&req.read_dirs),
            subagents: HashMap::new(),
            commands: HashMap::new(),
        };
        tokio::spawn(async move {
            driver.run(req, incoming, cmd_rx).await;
            // Only once the process has ended.
            drop(catalog);
        });
        let mut process = ChannelProcess::new(rpc, cmd_tx)
            .steering()
            .switching_model(move |m| switches.allow(m));
        if in_place {
            process = process.setting_effort();
        }
        Ok((Box::new(process), events_rx))
    }
}

type Command = ProcessCommand;

enum Pending {
    /// Command or file-change approval: answered with `{decision}`.
    Approval(Value),
    /// An MCP tool call's approval, asked as an MCP elicitation: answered
    /// with `{action}`.
    McpApproval(Value),
    /// `item/tool/requestUserInput`: question text → question id.
    Questions(Value, Vec<(String, String)>),
    /// A proposed plan shown for approval. Codex has no request for it: the
    /// turn is already over, so approving starts the next one.
    Plan,
}

struct Driver {
    rpc: Arc<RpcClient>,
    events: fmpsc::UnboundedSender<Event>,
    thread_id: String,
    cwd: PathBuf,
    model_provider: Option<String>,
    turn_id: Option<String>,
    /// Stop arrived before the turn's id was known; sent once it is.
    interrupt_pending: bool,
    /// The turn is ending because the user pressed Stop, rather than being
    /// interrupted for another reason.
    stopping: bool,
    mode: String,
    /// Girard, not Codex's `auto_review`, answers auto mode's approval
    /// requests (see [`agent_core::SpawnRequest::auto_by_girard`]).
    auto_by_girard: bool,
    model: Option<String>,
    effort: Option<String>,
    default_effort: Option<String>,
    pending: HashMap<String, Pending>,
    next_request: u64,
    /// fileChange item id → (paths, diff), for approvals.
    files: HashMap<String, Value>,
    usage: Usage,
    /// The thread's token totals at the last usage update this turn.
    usage_total: Option<Usage>,
    last_text: Option<String>,
    last_error: Option<String>,
    /// The plan proposed in this turn, offered for approval when it ends.
    proposed_plan: Option<String>,
    /// The rendered findings of this turn's `/review`.
    review: Option<String>,
    /// A plan was approved: implement it once the mode leaves plan mode.
    implement_plan: bool,
    /// The folders the agent may read without asking (its skills),
    /// canonical.
    read_dirs: Vec<PathBuf>,
    /// Subagents' threads, by id: their items nest under the call that
    /// spawned them.
    subagents: HashMap<String, Subagent>,
    /// The shell commands each thread's running turn started, by item id:
    /// Codex leaves them running when the turn is stopped.
    commands: HashMap<String, HashSet<String>>,
}

/// A thread a `spawnAgent` call started.
#[derive(Default)]
struct Subagent {
    /// The spawning call's item id.
    call: String,
    /// The call the spawning call is in, when a subagent made it.
    within: Option<String>,
    /// The subagent's latest reply, its call's result.
    text: Option<String>,
    /// Its first turn ended, which ended the call.
    done: bool,
}

mod bundled;
mod catalog;
mod commands;
mod launch;
#[cfg(test)]
use launch::mcp_overrides;
mod driver;
mod events;
mod items;
mod permissions;
use items::file_change_input;
use items::join_text;
use items::user_input;
#[cfg(test)]
mod tests;
