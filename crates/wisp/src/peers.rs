//! A loopback MCP server through which agents see the other sessions of
//! their project, message them, and work with the project's Kanban tickets,
//! through which assistants see and message each other, and through which
//! both show files in the canvas, keep Wisp's global skills, schedule
//! wake-up calls and manage MCP servers. It also carries the DevTools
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
    body::Bytes,
    extract::{
        Path, State,
        ws::{Message, WebSocketUpgrade},
    },
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use futures::channel::{mpsc, oneshot};
use serde_json::{Value, json};

use crate::canvas::browser::host::BrowserHost;

use crate::kanban::Stage;

mod mcp_tools;
pub use mcp_tools::{McpCall, McpChange};

/// The MCP server's name, as agents see it in tool names.
pub const SERVER_NAME: &str = "wisp";
/// Longest message `send_message` accepts, in characters.
pub const MAX_MESSAGE_CHARS: usize = 8000;
/// Longest ticket title `create_ticket` and `edit_ticket` accept, in characters.
pub const MAX_TITLE_CHARS: usize = 200;
/// Longest ticket description they accept, in characters.
pub const MAX_DESCRIPTION_CHARS: usize = 20_000;
/// Longest path `open_markdown` accepts, in characters.
pub const MAX_PATH_CHARS: usize = 4096;

/// How long harnesses wait for one of Wisp's tool calls. Some wait for the
/// user, who gets [`DECISION_TIMEOUT`] to answer.
pub const TOOL_TIMEOUT_SECS: u64 = 60 * 60;
/// How long a tool call waits for the user's answer, a little under
/// [`TOOL_TIMEOUT_SECS`] so the harness gets the outcome.
pub const DECISION_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(55 * 60);

pub(crate) const PROTOCOL_VERSIONS: [&str; 3] = ["2025-06-18", "2025-03-26", "2024-11-05"];

/// Which sessions a set of tools is for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Scope {
    /// Sessions of a project: Master, tickets and chats.
    Project,
    /// Persistent assistants, outside any project.
    Assistants,
}

/// A set of tools that settings turn on or off together.
pub struct ToolGroup {
    pub id: &'static str,
    pub name: &'static str,
    pub description: &'static str,
    /// The sessions the tools are offered to.
    pub scopes: &'static [Scope],
    pub tools: &'static [&'static str],
}

/// The group of the agents' browser tools, which come from
/// chrome-devtools-mcp rather than this server.
pub const BROWSER_GROUP: &str = "browser";
/// The chrome-devtools-mcp release agents get.
pub const CHROME_DEVTOOLS_MCP: &str = "chrome-devtools-mcp@1.10.1";
/// The browser tools' server name, as agents see it in tool names.
pub const BROWSER_SERVER_NAME: &str = "browser";
/// The web search group, whose settings also pick the search provider.
pub const SEARCH_GROUP: &str = "search";

pub const TOOL_GROUPS: [ToolGroup; 9] = [
    ToolGroup {
        id: "intercom",
        name: "Agent Intercom",
        description: "Let agents see the other sessions in their project and message them.",
        scopes: &[Scope::Project],
        tools: &["list_sessions", "send_message"],
    },
    ToolGroup {
        id: "tickets",
        name: "Kanban Tickets",
        description: "Let agents see their project's Kanban board and add or edit To Do tickets. \
Moving tickets stays with you.",
        scopes: &[Scope::Project],
        tools: &["list_tickets", "create_ticket", "edit_ticket"],
    },
    ToolGroup {
        id: "assistant_intercom",
        name: "Assistant Intercom",
        description: "Let assistants see each other and message one another.",
        scopes: &[Scope::Assistants],
        tools: &["list_assistants", "send_assistant_message"],
    },
    ToolGroup {
        id: "canvas",
        name: "Canvas",
        description: "Let agents and assistants show Markdown files they wrote in the canvas \
viewer.",
        scopes: &[Scope::Project, Scope::Assistants],
        tools: &["open_markdown"],
    },
    ToolGroup {
        id: BROWSER_GROUP,
        name: "Browser",
        description: "Give agents and assistants Chrome DevTools (chrome-devtools-mcp, needs \
Node.js) in Wisp's built-in browser. Pages they open show in the canvas; they only see the tabs \
they opened.",
        scopes: &[Scope::Project, Scope::Assistants],
        tools: &[],
    },
    ToolGroup {
        id: SEARCH_GROUP,
        name: "Web Search",
        description: "Let agents and assistants search the web through DuckDuckGo or Serper \
(Google). Sessions on GitHub Copilot or an OpenAI-compatible endpoint rely on it, since their \
harness's own web search doesn't work there.",
        scopes: &[Scope::Project, Scope::Assistants],
        tools: &["web_search"],
    },
    ToolGroup {
        id: "skills",
        name: "Global Skills",
        description: "Let agents and assistants list the global skills and create or update \
them. Deleting skills stays with you.",
        scopes: &[Scope::Project, Scope::Assistants],
        tools: &["list_skills", "save_skill"],
    },
    ToolGroup {
        id: "wakeups",
        name: "Wake-up Calls",
        description: "Let agents and assistants schedule a message to themselves for later, to \
continue work after waiting — for example until a new hire appears in HR systems.",
        scopes: &[Scope::Project, Scope::Assistants],
        tools: &["schedule_wakeup", "list_wakeups", "cancel_wakeup"],
    },
    ToolGroup {
        id: "mcp",
        name: "MCP Servers",
        description: "Let agents add, change, remove and test MCP servers, and ask you for \
secret values. Every change needs your approval; agents never see secret values.",
        scopes: &[Scope::Project, Scope::Assistants],
        tools: mcp_tools::TOOLS,
    },
];

/// The group ids and tool names turned off in settings, shared with the
/// server. A tool is offered when neither it nor its group is in the set.
pub type DisabledTools = Arc<RwLock<BTreeSet<String>>>;

/// The tools of `scope` that `disabled` leaves on, in [`TOOL_GROUPS`] order.
pub fn enabled_tools(disabled: &BTreeSet<String>, scope: Scope) -> Vec<&'static str> {
    TOOL_GROUPS
        .iter()
        .filter(|g| g.scopes.contains(&scope) && !disabled.contains(g.id))
        .flat_map(|g| g.tools.iter().copied())
        .filter(|tool| !disabled.contains(*tool))
        .collect()
}

fn enabled_now(disabled: &DisabledTools, scope: Scope) -> Vec<&'static str> {
    enabled_tools(&disabled.read().unwrap_or_else(|e| e.into_inner()), scope)
}

/// Whether sessions get the browser tools: the group is on and Node.js's
/// `npx` is there to run them.
pub fn browser_tools_on(disabled: &BTreeSet<String>) -> bool {
    !disabled.contains(BROWSER_GROUP) && crate::canvas::browser::npx().is_some()
}

fn instructions(tools: &[&str], browser: bool) -> String {
    let mut parts = Vec::new();
    let list = tools.contains(&"list_assistants");
    let send = tools.contains(&"send_assistant_message");
    if list || send {
        let mut text = String::from("Wisp runs other persistent assistants alongside you.");
        match (list, send) {
            (true, true) => text.push_str(
                " Use list_assistants to see who they are and what they are doing, and \
send_assistant_message to message them; a message reaches the assistant immediately, \
interrupting its turn if needed.",
            ),
            (true, false) => {
                text.push_str(" Use list_assistants to see who they are and what they are doing.")
            }
            _ => text.push_str(
                " Use send_assistant_message to message them; a message reaches the assistant \
immediately, interrupting its turn if needed.",
            ),
        }
        parts.push(text);
    }
    let list = tools.contains(&"list_sessions");
    let send = tools.contains(&"send_message");
    if list || send {
        let mut text =
            String::from("Wisp runs other agent sessions in this project alongside you.");
        match (list, send) {
            (true, true) => text.push_str(
                " Use list_sessions to see what they are working on and send_message to message \
them; a message reaches the session immediately, interrupting its turn if needed.",
            ),
            (true, false) => text.push_str(" Use list_sessions to see what they are working on."),
            _ => text.push_str(
                " Use send_message to message them; a message reaches the session immediately, \
interrupting its turn if needed.",
            ),
        }
        parts.push(text);
    }
    let uses: Vec<&str> = [
        (
            "list_tickets",
            "list_tickets to see this project's Kanban board",
        ),
        ("create_ticket", "create_ticket to add To Do tickets"),
        (
            "edit_ticket",
            "edit_ticket to change tickets still in To Do",
        ),
    ]
    .into_iter()
    .filter(|(tool, _)| tools.contains(tool))
    .map(|(_, use_)| use_)
    .collect();
    if let Some((last, rest)) = uses.split_last() {
        let uses = if rest.is_empty() {
            last.to_string()
        } else {
            format!("{} and {last}", rest.join(", "))
        };
        parts.push(format!(
            "Use {uses}. Only the user moves tickets between columns."
        ));
    }
    if tools.contains(&"open_markdown") {
        parts.push(
            "Use open_markdown to show the user a Markdown file you wrote, such as a report, \
plan or document, in Wisp's canvas next to the conversation."
                .into(),
        );
    }
    if browser {
        parts.push(format!(
            "Your `{BROWSER_SERVER_NAME}` MCP tools (Chrome DevTools) drive Wisp's built-in \
browser: pages you open with new_page appear in the canvas next to the conversation, where the \
user can see and use them. You only see pages you opened."
        ));
    }
    if tools.contains(&"web_search") {
        parts.push("Use web_search to search the web for current information and sources.".into());
    }
    let list = tools.contains(&"list_skills");
    let save = tools.contains(&"save_skill");
    if list || save {
        let mut text = String::from("Wisp keeps global skills that every conversation can use.");
        if list {
            text.push_str(" Use list_skills to see them.");
        }
        if save {
            text.push_str(
                " Use save_skill to create or update one; to make one of your own skills \
global, pass its description and instructions to save_skill.",
            );
        }
        parts.push(text);
    }
    let uses: Vec<&str> = [
        (
            "schedule_wakeup",
            "schedule_wakeup to have Wisp message you again at a later time, for example the \
next day once something you wait for has happened",
        ),
        ("list_wakeups", "list_wakeups to see the ones you scheduled"),
        ("cancel_wakeup", "cancel_wakeup to cancel one"),
    ]
    .into_iter()
    .filter(|(tool, _)| tools.contains(tool))
    .map(|(_, use_)| use_)
    .collect();
    if let Some((last, rest)) = uses.split_last() {
        let uses = if rest.is_empty() {
            last.to_string()
        } else {
            format!("{} and {last}", rest.join(", "))
        };
        parts.push(format!(
            "Use {uses}. Wake-up calls survive Wisp restarts; one that falls due while Wisp is \
closed arrives when it starts again. It is now {} in the user's time zone.",
            crate::wakeups::now_description()
        ));
    }
    if mcp_tools::TOOLS.iter().any(|t| tools.contains(t)) {
        parts.push(mcp_tools::INSTRUCTIONS.into());
    }
    parts.join(" ")
}

/// What a session asks the workspace for.
#[derive(Debug, PartialEq)]
pub enum PeerCall {
    List,
    Send {
        to: Vec<String>,
        message: String,
    },
    /// The project's tickets in `stages`, or in every stage when empty.
    ListTickets {
        stages: Vec<Stage>,
    },
    CreateTicket {
        title: String,
        description: String,
    },
    EditTicket {
        id: String,
        title: Option<String>,
        description: Option<String>,
    },
    /// Shows a file in the caller's canvas; `path` may be relative to the
    /// caller's working directory.
    OpenMarkdown {
        path: String,
    },
    ListSkills,
    /// Creates or replaces a global skill.
    SaveSkill {
        name: String,
        description: String,
        body: String,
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
    /// Searches the web with the provider chosen in settings.
    WebSearch {
        query: String,
        max_results: usize,
    },
    /// One of the MCP Servers tools, for the caller's own MCP servers.
    Mcp(McpCall),
}

pub struct PeerRequest {
    /// The calling session's id.
    pub caller: String,
    /// Whose tools the call came through.
    pub scope: Scope,
    pub call: PeerCall,
    pub reply: oneshot::Sender<Result<Value, String>>,
}

pub type PeerSender = mpsc::UnboundedSender<PeerRequest>;

/// An agent's browser tools connecting to the canvas browser of its
/// session's scope; answered with that browser once it runs.
pub struct BrowserConnect {
    pub caller: String,
    pub reply: oneshot::Sender<Result<Arc<BrowserHost>, String>>,
}

pub type BrowserSender = mpsc::UnboundedSender<BrowserConnect>;

/// The bearer token of each session's DevTools connection, by session id.
type CdpTokens = Arc<RwLock<HashMap<String, String>>>;

pub struct PeerServer {
    pub base_url: String,
    secret: String,
    browser: Arc<OnceLock<BrowserSender>>,
    cdp_tokens: CdpTokens,
    _task: tokio::task::JoinHandle<()>,
}

impl PeerServer {
    /// Binds a random localhost port and serves on the shared tokio runtime.
    pub fn start(tx: PeerSender, disabled: DisabledTools) -> Result<Self> {
        let listener = std::net::TcpListener::bind("127.0.0.1:0")?;
        listener.set_nonblocking(true)?;
        let addr = listener.local_addr()?;
        let secret = format!("zp-{}", uuid::Uuid::new_v4().simple());
        let browser = Arc::new(OnceLock::new());
        let cdp_tokens = CdpTokens::default();
        let app = router(
            secret.clone(),
            tx,
            disabled,
            browser.clone(),
            cdp_tokens.clone(),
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
            _task: task,
        })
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
            .or_insert_with(|| format!("zp-cdp-{}", uuid::Uuid::new_v4().simple()))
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
        }
    }

    /// The MCP server handed to session `session_id`'s harness, offering
    /// the tools of `scope`.
    pub fn mcp_server(&self, session_id: &str, scope: Scope) -> McpServer {
        let path = match scope {
            Scope::Project => "mcp",
            Scope::Assistants => "mcp/assistant",
        };
        McpServer {
            name: SERVER_NAME.into(),
            transport: McpTransport::Http {
                url: format!("{}/{path}/{session_id}", self.base_url),
                headers: vec![("Authorization".into(), format!("Bearer {}", self.secret))],
            },
            tool_timeout_secs: Some(TOOL_TIMEOUT_SECS),
        }
    }
}

struct AppState {
    secret: String,
    tx: PeerSender,
    disabled: DisabledTools,
    browser: Arc<OnceLock<BrowserSender>>,
    cdp_tokens: CdpTokens,
}

fn router(
    secret: String,
    tx: PeerSender,
    disabled: DisabledTools,
    browser: Arc<OnceLock<BrowserSender>>,
    cdp_tokens: CdpTokens,
) -> Router {
    Router::new()
        .route(
            "/mcp/{session_id}",
            post(project_mcp).get(not_allowed).delete(not_allowed),
        )
        .route(
            "/mcp/assistant/{session_id}",
            post(assistant_mcp).get(not_allowed).delete(not_allowed),
        )
        .route("/cdp/{session_id}", get(cdp_socket))
        .with_state(Arc::new(AppState {
            secret,
            tx,
            disabled,
            browser,
            cdp_tokens,
        }))
}

/// A session's browser tools connecting over the DevTools protocol; they
/// reach the canvas browser through [`crate::canvas::browser::proxy`].
async fn cdp_socket(
    State(state): State<Arc<AppState>>,
    Path(session_id): Path<String>,
    headers: HeaderMap,
    ws: WebSocketUpgrade,
) -> Response {
    let token = state
        .cdp_tokens
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .get(&session_id)
        .cloned();
    let presented = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "));
    if token.is_none() || presented != token.as_deref() {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    if state
        .disabled
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .contains(BROWSER_GROUP)
    {
        return (
            StatusCode::FORBIDDEN,
            "The Browser tools are turned off in Wisp settings.",
        )
            .into_response();
    }
    let Some(browser) = state.browser.get() else {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    };
    let (reply, answer) = oneshot::channel();
    if browser
        .unbounded_send(BrowserConnect {
            caller: session_id.clone(),
            reply,
        })
        .is_err()
    {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    }
    let host = match answer.await {
        Ok(Ok(host)) => host,
        Ok(Err(message)) => return (StatusCode::SERVICE_UNAVAILABLE, message).into_response(),
        Err(_) => return StatusCode::SERVICE_UNAVAILABLE.into_response(),
    };
    ws.on_upgrade(move |socket| async move {
        use futures::{SinkExt as _, StreamExt as _};
        let (mut sink, stream) = socket.split();
        let incoming = stream
            .take_while(|message| futures::future::ready(message.is_ok()))
            .filter_map(|message| {
                futures::future::ready(match message {
                    Ok(Message::Text(text)) => Some(text.to_string()),
                    Ok(Message::Binary(bytes)) => String::from_utf8(bytes.to_vec()).ok(),
                    _ => None,
                })
            });
        let (outgoing, mut to_client) = mpsc::unbounded::<String>();
        let writer = tokio::spawn(async move {
            while let Some(text) = to_client.next().await {
                if sink.send(Message::Text(text.into())).await.is_err() {
                    break;
                }
            }
        });
        crate::canvas::browser::proxy::run(host, session_id, Box::pin(incoming), outgoing).await;
        writer.abort();
    })
}

async fn not_allowed() -> StatusCode {
    StatusCode::METHOD_NOT_ALLOWED
}

async fn project_mcp(
    state: State<Arc<AppState>>,
    session_id: Path<String>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    mcp(state, session_id, Scope::Project, headers, body).await
}

async fn assistant_mcp(
    state: State<Arc<AppState>>,
    session_id: Path<String>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    mcp(state, session_id, Scope::Assistants, headers, body).await
}

async fn mcp(
    State(state): State<Arc<AppState>>,
    Path(session_id): Path<String>,
    scope: Scope,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let authorized = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        == Some(state.secret.as_str());
    if !authorized {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    let message: Value = match serde_json::from_slice(&body) {
        Ok(message) => message,
        Err(e) => {
            return (
                StatusCode::BAD_REQUEST,
                axum::Json(error(Value::Null, -32700, &format!("Parse error: {e}"))),
            )
                .into_response();
        }
    };
    let reply = match message {
        Value::Array(batch) => {
            let mut replies = Vec::new();
            for message in batch {
                replies.extend(
                    handle_rpc(message, &session_id, scope, &state.tx, &state.disabled).await,
                );
            }
            (!replies.is_empty()).then_some(Value::Array(replies))
        }
        message => handle_rpc(message, &session_id, scope, &state.tx, &state.disabled).await,
    };
    match reply {
        Some(reply) => axum::Json(reply).into_response(),
        None => StatusCode::ACCEPTED.into_response(),
    }
}

/// Answers one JSON-RPC message from session `caller` through the tools of
/// `scope`; `None` for notifications and responses, which get no reply.
pub async fn handle_rpc(
    message: Value,
    caller: &str,
    scope: Scope,
    tx: &PeerSender,
    disabled: &DisabledTools,
) -> Option<Value> {
    let id = message.get("id").cloned()?;
    let method = message.get("method").and_then(Value::as_str)?;
    let params = message.get("params").cloned().unwrap_or(Value::Null);
    Some(match method {
        "initialize" => {
            let requested = params.get("protocolVersion").and_then(Value::as_str);
            let version = requested
                .filter(|v| PROTOCOL_VERSIONS.contains(v))
                .unwrap_or(PROTOCOL_VERSIONS[0]);
            result(
                id,
                json!({
                    "protocolVersion": version,
                    "capabilities": { "tools": {} },
                    "serverInfo": { "name": SERVER_NAME, "version": env!("CARGO_PKG_VERSION") },
                    "instructions": instructions(
                        &enabled_now(disabled, scope),
                        browser_tools_on(&disabled.read().unwrap_or_else(|e| e.into_inner())),
                    ),
                }),
            )
        }
        "ping" => result(id, json!({})),
        "tools/list" => {
            let tools: Vec<Value> = enabled_now(disabled, scope)
                .into_iter()
                .map(tool_definition)
                .collect();
            result(id, json!({ "tools": tools }))
        }
        "tools/call" => {
            let name = params.get("name").and_then(Value::as_str).unwrap_or("");
            let args = params.get("arguments").cloned().unwrap_or(json!({}));
            let group = TOOL_GROUPS.iter().find(|g| g.tools.contains(&name));
            let outcome = if group.is_some_and(|g| !g.scopes.contains(&scope)) {
                Err(format!("Unknown tool: {name}"))
            } else if group.is_some() && !enabled_now(disabled, scope).contains(&name) {
                Err("This tool is turned off in Wisp settings.".into())
            } else {
                match parse_call(name, &args) {
                    Ok(call) => request(caller, scope, call, tx).await,
                    Err(e) => Err(e),
                }
            };
            result(id, tool_result(outcome))
        }
        _ => error(id, -32601, &format!("Method not found: {method}")),
    })
}

/// What `name` does, as agents and the settings dialog see it.
pub fn tool_description(name: &str) -> &'static str {
    match name {
        "list_sessions" => {
            "List the other live agent sessions in this Wisp project: their id, title, kind \
    (ticket, master, chat), Kanban stage, status, branch and what they are working on \
    (ticket description, plan, latest request)."
        }
        "send_message" => {
            "Send a message to other sessions of this project. It is delivered immediately: \
    injected into a running turn (or interrupting it), or starting a turn if the session is \
    idle. Use session ids from list_sessions, or \"all\" for every listed session."
        }
        "list_assistants" => {
            "List the other Wisp assistants: their id, name, status, repository folder, a \
    summary of their instructions and their latest request."
        }
        "send_assistant_message" => {
            "Send a message to other Wisp assistants. It is delivered immediately: injected \
    into a running turn (or interrupting it), or starting a turn if the assistant is idle. Use \
    assistant ids from list_assistants, or \"all\" for every listed assistant."
        }
        "list_tickets" => {
            "List this project's Kanban tickets in board order: their id, title, stage (todo, \
    planning, in_progress, merge, done), whether you may edit them, and their description. \
    Tickets past To Do also show their session id and branch."
        }
        "create_ticket" => {
            "Add a ticket to the bottom of this project's To Do column, with a title and a \
    description written as the prompt for the agent that will work on it. The user decides when \
    it moves on."
        }
        "edit_ticket" => {
            "Change the title or description of a ticket that is still in To Do. Tickets in \
    later stages cannot be edited; moving tickets through the board is up to the user."
        }
        "open_markdown" => {
            "Show a Markdown file in Wisp's canvas viewer, next to the conversation. It renders \
    GitHub-flavoured Markdown with tables and highlighted code, Mermaid diagrams (```mermaid \
    fences) and LaTeX math ($…$ inline, $$…$$ blocks), and reloads as the file changes. Use it \
    for reports, plans or documents you wrote for the user."
        }
        "list_skills" => {
            "List Wisp's global skills, available in every conversation: their name, \
    description, whether they are on, and the path of their SKILL.md file."
        }
        "save_skill" => {
            "Create or update a global Wisp skill, available in every conversation. Saving \
    an existing name replaces that skill. Use it to make one of your own skills global."
        }
        "schedule_wakeup" => {
            "Schedule a wake-up call: at the given time Wisp sends your note back to you as a \
    message, starting a turn, so you can continue work that had to wait (for example until a new \
    hire appears in the HR systems). Give `at` or `in_minutes`. Write the note for your future self: \
    what you were waiting for and how to continue. Wake-up calls survive Wisp restarts; one that \
    falls due while Wisp is closed arrives when it starts again. To wait again, schedule another."
        }
        "list_wakeups" => {
            "List the wake-up calls you scheduled that haven't arrived yet: their id, when they \
    are due and your note, with the current time."
        }
        "cancel_wakeup" => "Cancel a wake-up call you scheduled, by its id from list_wakeups.",
        "web_search" => {
            "Search the web. Returns titles, URLs and snippets of the top results; read \
    promising pages with your fetch tool or the browser."
        }
        _ => mcp_tools::description(name),
    }
}

fn tool_definition(name: &str) -> Value {
    let input_schema = match name {
        "send_message" | "send_assistant_message" => json!({
            "type": "object",
            "properties": {
                "to": {
                    "type": "array",
                    "items": { "type": "string" },
                    "description": if name == "send_message" {
                        "Session ids, or [\"all\"]."
                    } else {
                        "Assistant ids, or [\"all\"]."
                    },
                },
                "message": {
                    "type": "string",
                    "description": "The message, written for the receiving agent.",
                },
            },
            "required": ["to", "message"],
        }),
        "list_tickets" => json!({
            "type": "object",
            "properties": {
                "stages": {
                    "type": "array",
                    "items": { "type": "string", "enum": Stage::ALL.map(Stage::id) },
                    "description": "Only tickets in these stages. Leave out for every stage.",
                },
            },
        }),
        "create_ticket" => json!({
            "type": "object",
            "properties": {
                "title": { "type": "string", "description": "A short ticket title." },
                "description": {
                    "type": "string",
                    "description": "What should be done, written as the prompt for the agent \
        that will plan and implement the ticket.",
                },
            },
            "required": ["title", "description"],
        }),
        "edit_ticket" => json!({
            "type": "object",
            "properties": {
                "id": { "type": "string", "description": "A ticket id from list_tickets." },
                "title": { "type": "string", "description": "The new title." },
                "description": { "type": "string", "description": "The new description." },
            },
            "required": ["id"],
        }),
        "open_markdown" => json!({
            "type": "object",
            "properties": {
                "path": {
                    "type": "string",
                    "description": "The file, absolute or relative to your working directory.",
                },
            },
            "required": ["path"],
        }),
        "save_skill" => json!({
            "type": "object",
            "properties": {
                "name": {
                    "type": "string",
                    "description": "Lowercase letters, digits and dashes, like `release-notes`.",
                },
                "description": {
                    "type": "string",
                    "description": "One line saying what the skill does and when to use it.",
                },
                "body": {
                    "type": "string",
                    "description": "The skill's Markdown instructions, without front matter.",
                },
            },
            "required": ["name", "description", "body"],
        }),
        "schedule_wakeup" => json!({
            "type": "object",
            "properties": {
                "at": {
                    "type": "string",
                    "description": "When to wake up: a date and time in the user's time zone, \
        like 2026-10-10T09:00, or with an offset, like 2026-10-10T09:00+02:00.",
                },
                "in_minutes": {
                    "type": "integer",
                    "minimum": 1,
                    "description": "Or: how many minutes from now.",
                },
                "message": {
                    "type": "string",
                    "description": "Your note to your future self, sent back verbatim: what you \
        were waiting for and how to continue.",
                },
            },
            "required": ["message"],
        }),
        "web_search" => json!({
            "type": "object",
            "properties": {
                "query": { "type": "string", "description": "What to search for." },
                "max_results": {
                    "type": "integer",
                    "minimum": 1,
                    "maximum": web_search::MAX_RESULTS,
                    "description": format!(
                        "How many results to return; {} when left out.",
                        web_search::DEFAULT_RESULTS
                    ),
                },
            },
            "required": ["query"],
        }),
        "cancel_wakeup" => json!({
            "type": "object",
            "properties": {
                "id": { "type": "string", "description": "A wake-up call id from list_wakeups." },
            },
            "required": ["id"],
        }),
        _ => mcp_tools::input_schema(name),
    };
    json!({
        "name": name,
        "description": tool_description(name),
        "inputSchema": input_schema,
    })
}

fn parse_call(name: &str, args: &Value) -> Result<PeerCall, String> {
    match name {
        "list_sessions" | "list_assistants" => Ok(PeerCall::List),
        "send_message" | "send_assistant_message" => {
            let to = match args.get("to") {
                Some(Value::String(id)) => vec![id.clone()],
                Some(Value::Array(ids)) => ids
                    .iter()
                    .filter_map(|id| id.as_str().map(str::to_string))
                    .collect(),
                _ => Vec::new(),
            };
            if to.is_empty() {
                let whom = if name == "send_message" {
                    "session"
                } else {
                    "assistant"
                };
                return Err(format!("`to` needs at least one {whom} id, or \"all\"."));
            }
            let message = args
                .get("message")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .to_string();
            if message.is_empty() {
                return Err("`message` cannot be empty.".into());
            }
            if message.chars().count() > MAX_MESSAGE_CHARS {
                return Err(format!(
                    "`message` is longer than {MAX_MESSAGE_CHARS} characters."
                ));
            }
            Ok(PeerCall::Send { to, message })
        }
        "list_tickets" => {
            let stages = match args.get("stages") {
                None | Some(Value::Null) => Vec::new(),
                Some(Value::Array(ids)) => ids
                    .iter()
                    .map(|id| {
                        id.as_str().and_then(Stage::from_id).ok_or_else(|| {
                            format!(
                                "Unknown stage {id}. Use {}.",
                                Stage::ALL.map(Stage::id).join(", ")
                            )
                        })
                    })
                    .collect::<Result<_, _>>()?,
                Some(_) => return Err("`stages` must be a list of stage names.".into()),
            };
            Ok(PeerCall::ListTickets { stages })
        }
        "create_ticket" => Ok(PeerCall::CreateTicket {
            title: text_arg(args, "title", MAX_TITLE_CHARS)?.ok_or("`title` is required.")?,
            description: text_arg(args, "description", MAX_DESCRIPTION_CHARS)?
                .ok_or("`description` is required.")?,
        }),
        "edit_ticket" => {
            let id = args
                .get("id")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|id| !id.is_empty())
                .ok_or("`id` needs a ticket id from list_tickets.")?
                .to_string();
            let title = text_arg(args, "title", MAX_TITLE_CHARS)?;
            let description = text_arg(args, "description", MAX_DESCRIPTION_CHARS)?;
            if title.is_none() && description.is_none() {
                return Err("Give a new `title`, `description`, or both.".into());
            }
            Ok(PeerCall::EditTicket {
                id,
                title,
                description,
            })
        }
        "open_markdown" => Ok(PeerCall::OpenMarkdown {
            path: text_arg(args, "path", MAX_PATH_CHARS)?.ok_or("`path` is required.")?,
        }),
        "list_skills" => Ok(PeerCall::ListSkills),
        "save_skill" => {
            let name = text_arg(args, "name", crate::skills::MAX_NAME_CHARS)?
                .ok_or("`name` is required.")?;
            crate::skills::validate_name(&name).map_err(|e| e.to_string())?;
            let description = text_arg(args, "description", crate::skills::MAX_DESCRIPTION_CHARS)?
                .ok_or("`description` is required.")?;
            let body = text_arg(args, "body", crate::skills::MAX_FILE_BYTES)?
                .ok_or("`body` is required.")?;
            Ok(PeerCall::SaveSkill {
                name,
                description,
                body,
            })
        }
        "schedule_wakeup" => {
            let at = text_arg(args, "at", 100)?;
            let in_minutes = match args.get("in_minutes") {
                None | Some(Value::Null) => None,
                Some(value) => Some(
                    value
                        .as_u64()
                        .filter(|m| *m > 0)
                        .ok_or("`in_minutes` must be a whole number of minutes, at least 1.")?,
                ),
            };
            match (&at, in_minutes) {
                (Some(_), Some(_)) => {
                    return Err("Give either `at` or `in_minutes`, not both.".into());
                }
                (None, None) => return Err("Give `at` or `in_minutes`.".into()),
                _ => {}
            }
            Ok(PeerCall::ScheduleWakeup {
                at,
                in_minutes,
                message: text_arg(args, "message", MAX_MESSAGE_CHARS)?
                    .ok_or("`message` is required.")?,
            })
        }
        "list_wakeups" => Ok(PeerCall::ListWakeups),
        "cancel_wakeup" => Ok(PeerCall::CancelWakeup {
            id: text_arg(args, "id", 100)?
                .ok_or("`id` needs a wake-up call id from list_wakeups.")?,
        }),
        "web_search" => Ok(PeerCall::WebSearch {
            query: text_arg(args, "query", 1000)?.ok_or("`query` is required.")?,
            max_results: match args.get("max_results") {
                None | Some(Value::Null) => web_search::DEFAULT_RESULTS,
                Some(value) => value
                    .as_u64()
                    .ok_or("`max_results` must be a whole number.")?
                    .clamp(1, web_search::MAX_RESULTS as u64)
                    as usize,
            },
        }),
        _ => mcp_tools::parse(name, args).map(PeerCall::Mcp),
    }
}

/// The trimmed text argument `key`; `None` when left out.
fn text_arg(args: &Value, key: &str, max: usize) -> Result<Option<String>, String> {
    let text = match args.get(key) {
        None | Some(Value::Null) => return Ok(None),
        Some(Value::String(text)) => text.trim(),
        Some(_) => return Err(format!("`{key}` must be text.")),
    };
    if text.is_empty() {
        return Err(format!("`{key}` cannot be empty."));
    }
    if text.chars().count() > max {
        return Err(format!("`{key}` is longer than {max} characters."));
    }
    Ok(Some(text.to_string()))
}

async fn request(
    caller: &str,
    scope: Scope,
    call: PeerCall,
    tx: &PeerSender,
) -> Result<Value, String> {
    let (reply, response) = oneshot::channel();
    tx.unbounded_send(PeerRequest {
        caller: caller.to_string(),
        scope,
        call,
        reply,
    })
    .map_err(|_| "Wisp is shutting down.".to_string())?;
    response
        .await
        .map_err(|_| "Wisp could not handle the request.".to_string())?
}

fn tool_result(outcome: Result<Value, String>) -> Value {
    match outcome {
        Ok(value) => json!({
            "content": [{
                "type": "text",
                "text": serde_json::to_string_pretty(&value).unwrap_or_default(),
            }],
        }),
        Err(message) => json!({
            "content": [{ "type": "text", "text": message }],
            "isError": true,
        }),
    }
}

fn result(id: Value, result: Value) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "result": result })
}

fn error(id: Value, code: i64, message: &str) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": message } })
}

/// Who a delivered message is from.
#[derive(Clone, Copy, Debug)]
pub enum Sender<'a> {
    Session {
        name: &'a str,
        id: &'a str,
    },
    Assistant {
        name: &'a str,
        id: &'a str,
    },
    Wisp,
    /// A wake-up call the receiving session scheduled itself.
    Wakeup,
}

impl Sender<'_> {
    /// The sender's name, as the chat shows it.
    pub fn name(&self) -> &str {
        match self {
            Sender::Session { name, .. } | Sender::Assistant { name, .. } => name,
            Sender::Wisp => "Wisp",
            Sender::Wakeup => "Wake-up call",
        }
    }
}

/// The first line of a delivered message, naming its sender for the agent.
pub fn message_header(from: Sender) -> String {
    match from {
        Sender::Session { name, id } => format!(
            "[Wisp message from session \"{name}\" (id {id}). Reply with the {SERVER_NAME} \
send_message tool if a response is needed.]"
        ),
        Sender::Assistant { name, id } => format!(
            "[Wisp message from assistant \"{name}\" (id {id}). Reply with the {SERVER_NAME} \
send_assistant_message tool if a response is needed.]"
        ),
        Sender::Wisp => "[Wisp message from Wisp]".into(),
        Sender::Wakeup => "[Wisp message from your scheduled wake-up call]".into(),
    }
}

/// The message without the header line added by [`message_header`].
pub fn message_body(text: &str) -> &str {
    match text.split_once('\n') {
        Some((first, rest)) if first.starts_with("[Wisp message from ") => rest,
        _ => text,
    }
}

/// `text` cut to at most `max` characters, marking the cut.
pub fn excerpt(text: &str, max: usize) -> String {
    let text = text.trim();
    if text.chars().count() <= max {
        return text.to_string();
    }
    let mut cut: String = text.chars().take(max).collect();
    cut.push('…');
    cut
}

#[cfg(test)]
mod tests;
