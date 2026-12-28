//! A loopback MCP server through which agents see the other sessions of
//! their project, message them, work with the project's Kanban tickets,
//! show files in the canvas, keep Girard's global skills, schedule wake-up
//! calls and manage MCP servers; sessions without a project get only the
//! tools that don't need one. It also carries the DevTools
//! connections of the agents' browser tools to the canvas browser, and
//! their requests to OAuth MCP servers ([`crate::mcp_oauth`]).
//! Each session reaches it at its own URL,
//! so a call always knows which session made it.

use std::collections::{BTreeSet, HashMap};
use std::path::Path as FsPath;
use std::sync::{Arc, OnceLock, RwLock};

use agent_core::{McpServer, McpTransport};
use anyhow::Result;
use axum::{
    Router,
    routing::{get, post},
};
use futures::channel::{mpsc, oneshot};
use serde_json::{Value, json};

use crate::canvas::browser::host::BrowserHost;

use crate::kanban::Stage;

mod cdp;
mod computer_tools;
pub mod graph_tools;
mod mcp;
mod mcp_tools;
mod skill_server;
mod tasks;
mod tools;
pub use computer_tools::ComputerCall;
pub use graph_tools::GraphCall;
pub use mcp_tools::{McpCall, McpChange};
pub use tools::{BROWSER_GROUP, QUESTIONS_GROUP, SEARCH_GROUP, TOOL_GROUPS, ToolGroup};
#[cfg(test)]
use {
    mcp::{handle_rpc, handle_session_rpc},
    tools::instructions,
};

/// The MCP server's name, as agents see it in tool names.
pub const SERVER_NAME: &str = "girard";
/// Longest message `send_message` accepts, in characters.
pub const MAX_MESSAGE_CHARS: usize = 8000;
/// Longest ticket title `create_ticket` and `edit_ticket` accept, in characters.
pub const MAX_TITLE_CHARS: usize = 200;
/// Longest ticket description they accept, in characters.
pub const MAX_DESCRIPTION_CHARS: usize = 20_000;
/// Longest path the canvas tools accept, in characters.
pub const MAX_PATH_CHARS: usize = 4096;

/// Characters `read_document` returns unless asked for fewer or more, and
/// the most it returns.
pub const DEFAULT_DOCUMENT_CHARS: usize = 20_000;
pub const MAX_DOCUMENT_CHARS: usize = 50_000;

/// How long harnesses wait for one of Girard's tool calls. Some wait for the
/// user, who gets [`DECISION_TIMEOUT`] to answer.
pub const TOOL_TIMEOUT_SECS: u64 = 60 * 60;
/// How long a tool call waits for the user's answer, a little under
/// [`TOOL_TIMEOUT_SECS`] so the harness gets the outcome.
pub const DECISION_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(55 * 60);
/// How long a call waits for the user when it runs as an MCP task, which the
/// harness polls without a tool timeout.
pub const TASK_DECISION_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(24 * 60 * 60);

/// How long a call waits for the user's answer: [`TASK_DECISION_TIMEOUT`]
/// when it is `patient` (a task), else [`DECISION_TIMEOUT`].
pub fn decision_timeout(patient: bool) -> std::time::Duration {
    if patient {
        TASK_DECISION_TIMEOUT
    } else {
        DECISION_TIMEOUT
    }
}

/// The chrome-devtools-mcp release agents get.
pub const CHROME_DEVTOOLS_MCP: &str = "chrome-devtools-mcp@1.10.1";
/// The browser tools' server name, as agents see it in tool names.
pub const BROWSER_SERVER_NAME: &str = "browser";

/// The group ids and tool names turned off in settings, shared with the
/// server. A tool is offered when neither it nor its group is in the set.
pub type DisabledTools = Arc<RwLock<BTreeSet<String>>>;

/// The tools that `disabled` leaves on, in [`TOOL_GROUPS`] order.
pub fn enabled_tools(disabled: &BTreeSet<String>) -> Vec<&'static str> {
    TOOL_GROUPS
        .iter()
        .filter(|g| !disabled.contains(g.id))
        .flat_map(|g| g.tools.iter().map(|t| t.name))
        .filter(|tool| !disabled.contains(*tool))
        .collect()
}

fn enabled_now(disabled: &DisabledTools) -> Vec<&'static str> {
    enabled_tools(&disabled.read().unwrap_or_else(|e| e.into_inner()))
}

/// Which of Girard's tools a session may use, beyond those settings turn on.
#[derive(Clone, Debug, Default)]
pub struct SessionScope {
    /// What the session's agent allows: tool names, and ids of groups
    /// without tools of their own; `None` for no agent.
    pub allowed: Option<BTreeSet<String>>,
    /// The session belongs to no project, so it can't use the project's tools.
    pub no_project: bool,
    /// The session's harness has no question tool of its own, so it gets
    /// the Questions group.
    pub ask_user: bool,
    /// The session is the Home brief automation's, so it gets the Home
    /// Brief group.
    pub home_brief: bool,
    /// The global skills the session reads over MCP (Skills over MCP),
    /// instead of in its context; `None` when it reads them there.
    pub mcp_skills: Option<Vec<String>>,
}

/// Each session's scope, by session id. Sessions without an entry belong to
/// a project, have a harness with a question tool of its own, and may use
/// every other tool turned on in settings.
pub type SessionTools = Arc<RwLock<HashMap<String, SessionScope>>>;

/// Whether an agent's `allowed` list (`None` for no agent) lets `tool` (a
/// tool name, or a group id) through. The Questions group stands in for a
/// harness's own question tool, which agents' lists don't limit either, so
/// it always gets through.
pub fn agent_allows(allowed: Option<&BTreeSet<String>>, tool: &str) -> bool {
    without_native_questions(tool)
        || allowed.is_none_or(|allowed| {
            allowed.contains(tool)
                || TOOL_GROUPS
                    .iter()
                    .any(|g| g.has(tool) && allowed.contains(g.id))
        })
}

/// Whether `tool` (a tool name, or a group id) only works in a project's
/// sessions.
pub fn needs_project(tool: &str) -> bool {
    TOOL_GROUPS
        .iter()
        .any(|g| g.project_only && (g.id == tool || g.has(tool)))
}

/// Whether `tool` (a tool name, or a group id) is only for sessions whose
/// harness has no question tool of its own.
pub fn without_native_questions(tool: &str) -> bool {
    TOOL_GROUPS
        .iter()
        .any(|g| g.id == QUESTIONS_GROUP && (g.id == tool || g.has(tool)))
}

/// Whether tool `name` waits for the user, so that harnesses that take MCP
/// tasks get it as one.
pub fn waits_for_user(name: &str) -> bool {
    matches!(
        name,
        "ask_user"
            | "create_mcp_server"
            | "update_mcp_server"
            | "delete_mcp_server"
            | "request_mcp_secrets"
            | "request_mcp_sign_in"
            | "request_computer_access"
    ) || graph_tools::writes(name)
}

/// Whether `tool` (a tool name, or a group id) is only for the Home brief
/// automation's session.
pub fn home_only(tool: &str) -> bool {
    TOOL_GROUPS
        .iter()
        .any(|g| g.id == tools::HOME_GROUP && (g.id == tool || g.has(tool)))
}

/// Whether a session with `scope` may use `tool` (a tool name, or a group id).
pub fn session_allows(scope: &SessionScope, tool: &str) -> bool {
    allows(
        scope.allowed.as_ref(),
        !scope.no_project,
        scope.ask_user,
        scope.home_brief,
        tool,
    )
}

/// [`session_allows`] for the parts of a [`SessionScope`]: an agent's
/// `allowed` list, whether the session has a project, whether its harness
/// lacks a question tool of its own (`ask_user`), and whether it is the
/// Home brief automation's (`home_brief`).
pub fn allows(
    allowed: Option<&BTreeSet<String>>,
    has_project: bool,
    ask_user: bool,
    home_brief: bool,
    tool: &str,
) -> bool {
    agent_allows(allowed, tool)
        && (has_project || !needs_project(tool))
        && (ask_user || !without_native_questions(tool))
        && (home_brief || !home_only(tool))
}

/// Whether sessions get the browser tools: the group is on and Node.js's
/// `npx` is there to run them.
pub fn browser_tools_on(disabled: &BTreeSet<String>) -> bool {
    !disabled.contains(BROWSER_GROUP) && crate::canvas::browser::npx().is_some()
}

/// What a session asks the workspace for.
#[derive(Debug, PartialEq)]
pub enum ToolCall {
    List,
    Send {
        to: Vec<String>,
        message: String,
    },
    /// The project's tickets in `stages`, or in every stage when empty.
    ListTickets {
        stages: Vec<Stage>,
    },
    /// `attachments` are file paths, which may be relative to the
    /// caller's working directory.
    CreateTicket {
        title: String,
        description: String,
        attachments: Vec<String>,
    },
    /// `add_attachments` are file paths as for [`Self::CreateTicket`];
    /// `remove_attachments` are attachment names.
    EditTicket {
        id: String,
        title: Option<String>,
        description: Option<String>,
        add_attachments: Vec<String>,
        remove_attachments: Vec<String>,
    },
    /// Shows a file in the caller's canvas; `path` may be relative to the
    /// caller's working directory.
    OpenMarkdown {
        path: String,
    },
    /// Shows an Office document in the caller's canvas; `path` as for
    /// [`Self::OpenMarkdown`].
    OpenDocument {
        path: String,
    },
    /// Up to `max_chars` characters of an Office document's text from
    /// character `offset`.
    ReadDocument {
        path: String,
        offset: usize,
        max_chars: usize,
    },
    ListSkills,
    /// Creates or updates a global skill. `description` and `body` may be
    /// left out for an existing skill, to keep them; `files` writes (`Some`)
    /// or removes (`None`) supporting files.
    SaveSkill {
        name: String,
        description: Option<String>,
        body: Option<String>,
        files: std::collections::BTreeMap<String, Option<String>>,
    },
    /// Due at `at` or in `in_minutes`; exactly one is set.
    ScheduleWakeup {
        at: Option<String>,
        in_minutes: Option<u64>,
        message: String,
    },
    ListWakeups,
    CancelWakeup {
        id: String,
    },
    /// Shows `questions` (`{"questions": [...]}`, as `AskUserQuestion`
    /// takes them) in the caller's question card and answers once the user
    /// has.
    AskUser {
        questions: Value,
    },
    /// Replaces the brief Home shows.
    PublishHomeBrief(crate::home::Brief),
    /// Searches the web with the provider chosen in settings.
    WebSearch {
        query: String,
        max_results: usize,
    },
    /// One of the MCP Servers tools, for the caller's own MCP servers.
    Mcp(McpCall),
    /// One of the Microsoft 365 tools; writes wait for the user.
    Graph(GraphCall),
    /// One of the Computer Use tools.
    Computer(ComputerCall),
}

/// The key under which a tool's result carries MCP content blocks as they
/// are, such as a screenshot, instead of being sent as JSON text.
const CONTENT_KEY: &str = "$mcp_content";

/// A tool result made of these MCP content `blocks`.
pub fn mcp_content(blocks: Vec<Value>) -> Value {
    json!({ CONTENT_KEY: blocks })
}

/// An MCP image content block of a PNG.
pub fn png_block(png: &[u8]) -> Value {
    use base64::Engine as _;
    json!({
        "type": "image",
        "data": base64::engine::general_purpose::STANDARD.encode(png),
        "mimeType": "image/png",
    })
}

/// An MCP text content block.
pub fn text_block(text: impl Into<String>) -> Value {
    json!({ "type": "text", "text": text.into() })
}

pub struct ToolRequest {
    /// The calling session's id.
    pub caller: String,
    pub call: ToolCall,
    /// The call runs as an MCP task, so it may wait for the user for
    /// [`TASK_DECISION_TIMEOUT`].
    pub patient: bool,
    pub reply: oneshot::Sender<Result<Value, String>>,
}

pub type ToolSender = mpsc::UnboundedSender<ToolRequest>;

/// An agent's browser tools connecting to the canvas browser of its
/// session's scope; answered with that browser once it runs.
pub struct BrowserConnect {
    pub caller: String,
    pub reply: oneshot::Sender<Result<Arc<BrowserHost>, String>>,
}

pub type BrowserSender = mpsc::UnboundedSender<BrowserConnect>;

/// The bearer token of each session's DevTools connection, by session id.
type CdpTokens = Arc<RwLock<HashMap<String, String>>>;

pub struct LocalServer {
    pub base_url: String,
    secret: String,
    browser: Arc<OnceLock<BrowserSender>>,
    cdp_tokens: CdpTokens,
    session_tools: SessionTools,
    _task: tokio::task::JoinHandle<()>,
}

impl LocalServer {
    /// Binds a random localhost port and serves on the shared tokio runtime.
    pub fn start(tx: ToolSender, disabled: DisabledTools) -> Result<Self> {
        let listener = std::net::TcpListener::bind("127.0.0.1:0")?;
        listener.set_nonblocking(true)?;
        let addr = listener.local_addr()?;
        let secret = format!("girard-{}", uuid::Uuid::new_v4().simple());
        let browser = Arc::new(OnceLock::new());
        let cdp_tokens = CdpTokens::default();
        let session_tools = SessionTools::default();
        let app = router(
            secret.clone(),
            tx,
            disabled,
            browser.clone(),
            cdp_tokens.clone(),
            session_tools.clone(),
        )
        .merge(crate::mcp_oauth::proxy().router());
        crate::mcp_oauth::proxy().start(format!("http://{addr}"), secret.clone());
        let task = crate::runtime::rt().spawn(async move {
            let result = match tokio::net::TcpListener::from_std(listener) {
                Ok(listener) => axum::serve(listener, app).await,
                Err(e) => Err(e),
            };
            if let Err(e) = result {
                tracing::error!("session messaging server stopped: {e}");
            }
        });
        tracing::info!("session messaging server listening on http://{addr}");
        Ok(Self {
            base_url: format!("http://{addr}"),
            secret,
            browser,
            cdp_tokens,
            session_tools,
            _task: task,
        })
    }

    /// Limits session `session_id` to the Girard tools its agent allows
    /// (`None` for no limit) and, without a project, to those that don't
    /// need one. `ask_user` sessions, whose harness has no question tool of
    /// its own, also get the Questions group.
    pub fn set_session_tools(
        &self,
        session_id: &str,
        allowed: Option<BTreeSet<String>>,
        has_project: bool,
        ask_user: bool,
        home_brief: bool,
        mcp_skills: Option<Vec<String>>,
    ) {
        let mut map = self
            .session_tools
            .write()
            .unwrap_or_else(|e| e.into_inner());
        if allowed.is_none() && has_project && !ask_user && !home_brief && mcp_skills.is_none() {
            map.remove(session_id);
        } else {
            map.insert(
                session_id.to_string(),
                SessionScope {
                    allowed,
                    no_project: !has_project,
                    ask_user,
                    home_brief,
                    mcp_skills,
                },
            );
        }
    }

    /// Where agents' browser tools ask for the canvas browser.
    pub fn set_browser(&self, tx: BrowserSender) {
        self.browser.set(tx).ok();
    }

    /// The chrome-devtools-mcp server handed to session `session_id`'s
    /// harness, run with `npx` and connected to the canvas browser through
    /// this server. Its token is on that process's command line, the only
    /// way chrome-devtools-mcp takes headers; it reaches only the
    /// session's own pages.
    pub fn browser_mcp_server(&self, session_id: &str, npx: &FsPath) -> McpServer {
        let token = self
            .cdp_tokens
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .entry(session_id.to_string())
            .or_insert_with(|| format!("girard-cdp-{}", uuid::Uuid::new_v4().simple()))
            .clone();
        let endpoint = format!(
            "{}/cdp/{session_id}",
            self.base_url.replacen("http://", "ws://", 1)
        );
        McpServer {
            name: BROWSER_SERVER_NAME.into(),
            transport: McpTransport::Stdio {
                command: npx.to_string_lossy().into_owned(),
                args: vec![
                    "-y".into(),
                    CHROME_DEVTOOLS_MCP.into(),
                    "--wsEndpoint".into(),
                    endpoint,
                    "--wsHeaders".into(),
                    json!({ "Authorization": format!("Bearer {token}") }).to_string(),
                    "--no-usage-statistics".into(),
                    "--no-performance-crux".into(),
                ],
                env: vec![("CHROME_DEVTOOLS_MCP_NO_UPDATE_CHECKS".into(), "1".into())],
            },
            tool_timeout_secs: None,
            trusted: true,
        }
    }

    /// The MCP server handed to session `session_id`'s harness.
    pub fn mcp_server(&self, session_id: &str) -> McpServer {
        McpServer {
            name: SERVER_NAME.into(),
            transport: McpTransport::Http {
                url: format!("{}/mcp/{session_id}", self.base_url),
                headers: vec![("Authorization".into(), format!("Bearer {}", self.secret))],
            },
            tool_timeout_secs: Some(TOOL_TIMEOUT_SECS),
            trusted: true,
        }
    }
}

/// What the routes share.
struct AppState {
    secret: String,
    tx: ToolSender,
    disabled: DisabledTools,
    browser: Arc<OnceLock<BrowserSender>>,
    cdp_tokens: CdpTokens,
    session_tools: SessionTools,
    tasks: tasks::TaskStore,
}

fn router(
    secret: String,
    tx: ToolSender,
    disabled: DisabledTools,
    browser: Arc<OnceLock<BrowserSender>>,
    cdp_tokens: CdpTokens,
    session_tools: SessionTools,
) -> Router {
    Router::new()
        .route(
            "/mcp/{session_id}",
            post(mcp::project_mcp)
                .get(mcp::not_allowed)
                .delete(mcp::not_allowed),
        )
        .route("/cdp/{session_id}", get(cdp::cdp_socket))
        .with_state(Arc::new(AppState {
            secret,
            tx,
            disabled,
            browser,
            cdp_tokens,
            session_tools,
            tasks: tasks::TaskStore::default(),
        }))
}

/// Who a delivered message is from.
#[derive(Clone, Copy, Debug)]
pub enum Sender<'a> {
    Session {
        name: &'a str,
        id: &'a str,
    },
    Girard,
    /// A wake-up call the receiving session scheduled itself.
    Wakeup,
    /// A run of the automation the receiving session belongs to.
    Automation {
        name: &'a str,
    },
    /// The user, from a paired device (docs/remote-control.md).
    Remote {
        device: &'a str,
    },
}

impl Sender<'_> {
    /// The sender's name, as the chat shows it.
    pub fn name(&self) -> &str {
        match self {
            Sender::Session { name, .. } | Sender::Automation { name } => name,
            Sender::Remote { device } => device,
            Sender::Girard => "Girard",
            Sender::Wakeup => "Wake-up call",
        }
    }
}

/// The first line of a delivered message, naming its sender for the agent.
pub fn message_header(from: Sender) -> String {
    match from {
        Sender::Session { name, id } => format!(
            "[Girard message from session \"{name}\" (id {id}). Reply with the {SERVER_NAME} \
send_message tool if a response is needed.]"
        ),
        Sender::Girard => "[Girard message from Girard]".into(),
        Sender::Wakeup => "[Girard message from your scheduled wake-up call]".into(),
        Sender::Remote { device } => format!(
            "[Girard message from the user's device \"{device}\". It is the user's own message.]"
        ),
        Sender::Automation { name } => {
            format!("[Girard message from your scheduled automation \"{name}\"]")
        }
    }
}

/// The message without the header line added by [`message_header`].
pub fn message_body(text: &str) -> &str {
    match text.split_once('\n') {
        Some((first, rest)) if first.starts_with("[Girard message from ") => rest,
        _ => text,
    }
}

#[cfg(test)]
mod tests;
