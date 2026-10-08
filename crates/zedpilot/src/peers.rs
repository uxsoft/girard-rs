//! A loopback MCP server through which agents see the other sessions of
//! their project and message them. Each session reaches it at its own URL,
//! so a call always knows which session made it.

use std::collections::BTreeSet;
use std::sync::{Arc, RwLock};

use agent_core::{McpServer, McpTransport};
use anyhow::Result;
use axum::{
    Router,
    body::Bytes,
    extract::{Path, State},
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Response},
    routing::post,
};
use futures::channel::{mpsc, oneshot};
use serde_json::{Value, json};

/// The MCP server's name, as agents see it in tool names.
pub const SERVER_NAME: &str = "wisp";
/// Longest message `send_message` accepts, in characters.
pub const MAX_MESSAGE_CHARS: usize = 8000;

const PROTOCOL_VERSIONS: [&str; 3] = ["2025-06-18", "2025-03-26", "2024-11-05"];

/// A set of tools that settings turn on or off together.
pub struct ToolGroup {
    pub id: &'static str,
    pub name: &'static str,
    pub description: &'static str,
    pub tools: &'static [&'static str],
}

pub const TOOL_GROUPS: [ToolGroup; 1] = [ToolGroup {
    id: "intercom",
    name: "Agent Intercom",
    description: "Let agents see the other sessions in their project and message them.",
    tools: &["list_sessions", "send_message"],
}];

/// The group ids and tool names turned off in settings, shared with the
/// server. A tool is offered when neither it nor its group is in the set.
pub type DisabledTools = Arc<RwLock<BTreeSet<String>>>;

/// The tools `disabled` leaves on, in [`TOOL_GROUPS`] order.
pub fn enabled_tools(disabled: &BTreeSet<String>) -> Vec<&'static str> {
    TOOL_GROUPS
        .iter()
        .filter(|g| !disabled.contains(g.id))
        .flat_map(|g| g.tools.iter().copied())
        .filter(|tool| !disabled.contains(*tool))
        .collect()
}

fn enabled_now(disabled: &DisabledTools) -> Vec<&'static str> {
    enabled_tools(&disabled.read().unwrap_or_else(|e| e.into_inner()))
}

fn instructions(tools: &[&str]) -> String {
    let list = tools.contains(&"list_sessions");
    let send = tools.contains(&"send_message");
    let mut text = String::from("Wisp runs other agent sessions in this project alongside you.");
    match (list, send) {
        (true, true) => text.push_str(
            " Use list_sessions to see what they are working on and send_message to message \
them; a message reaches the session immediately, interrupting its turn if needed.",
        ),
        (true, false) => text.push_str(" Use list_sessions to see what they are working on."),
        (false, true) => text.push_str(
            " Use send_message to message them; a message reaches the session immediately, \
interrupting its turn if needed.",
        ),
        (false, false) => {}
    }
    text
}

/// What a session asks the workspace for.
#[derive(Debug, PartialEq)]
pub enum PeerCall {
    List,
    Send { to: Vec<String>, message: String },
}

pub struct PeerRequest {
    /// The calling session's id.
    pub caller: String,
    pub call: PeerCall,
    pub reply: oneshot::Sender<Result<Value, String>>,
}

pub type PeerSender = mpsc::UnboundedSender<PeerRequest>;

pub struct PeerServer {
    pub base_url: String,
    secret: String,
    _task: tokio::task::JoinHandle<()>,
}

impl PeerServer {
    /// Binds a random localhost port and serves on the shared tokio runtime.
    pub fn start(tx: PeerSender, disabled: DisabledTools) -> Result<Self> {
        let listener = std::net::TcpListener::bind("127.0.0.1:0")?;
        listener.set_nonblocking(true)?;
        let addr = listener.local_addr()?;
        let secret = format!("zp-{}", uuid::Uuid::new_v4().simple());
        let app = router(secret.clone(), tx, disabled);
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
            _task: task,
        })
    }

    /// The MCP server handed to session `session_id`'s harness.
    pub fn mcp_server(&self, session_id: &str) -> McpServer {
        McpServer {
            name: SERVER_NAME.into(),
            transport: McpTransport::Http {
                url: format!("{}/mcp/{session_id}", self.base_url),
                headers: vec![("Authorization".into(), format!("Bearer {}", self.secret))],
            },
        }
    }
}

struct AppState {
    secret: String,
    tx: PeerSender,
    disabled: DisabledTools,
}

fn router(secret: String, tx: PeerSender, disabled: DisabledTools) -> Router {
    Router::new()
        .route(
            "/mcp/{session_id}",
            post(mcp).get(not_allowed).delete(not_allowed),
        )
        .with_state(Arc::new(AppState {
            secret,
            tx,
            disabled,
        }))
}

async fn not_allowed() -> StatusCode {
    StatusCode::METHOD_NOT_ALLOWED
}

async fn mcp(
    State(state): State<Arc<AppState>>,
    Path(session_id): Path<String>,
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
                replies.extend(handle_rpc(message, &session_id, &state.tx, &state.disabled).await);
            }
            (!replies.is_empty()).then_some(Value::Array(replies))
        }
        message => handle_rpc(message, &session_id, &state.tx, &state.disabled).await,
    };
    match reply {
        Some(reply) => axum::Json(reply).into_response(),
        None => StatusCode::ACCEPTED.into_response(),
    }
}

/// Answers one JSON-RPC message from session `caller`; `None` for
/// notifications and responses, which get no reply.
pub async fn handle_rpc(
    message: Value,
    caller: &str,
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
                    "instructions": instructions(&enabled_now(disabled)),
                }),
            )
        }
        "ping" => result(id, json!({})),
        "tools/list" => {
            let tools: Vec<Value> = enabled_now(disabled)
                .into_iter()
                .map(tool_definition)
                .collect();
            result(id, json!({ "tools": tools }))
        }
        "tools/call" => {
            let name = params.get("name").and_then(Value::as_str).unwrap_or("");
            let args = params.get("arguments").cloned().unwrap_or(json!({}));
            let known = TOOL_GROUPS.iter().any(|g| g.tools.contains(&name));
            let outcome = if known && !enabled_now(disabled).contains(&name) {
                Err("This tool is turned off in Wisp settings.".into())
            } else {
                match parse_call(name, &args) {
                    Ok(call) => request(caller, call, tx).await,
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
    (ticket, master, chat, agent), Kanban stage, status, branch and what they are working on \
    (ticket description, plan, latest request)."
        }
        "send_message" => {
            "Send a message to other sessions of this project. It is delivered immediately: \
    injected into a running turn (or interrupting it), or starting a turn if the session is \
    idle. Use session ids from list_sessions, or \"all\" for every listed session."
        }
        _ => "",
    }
}

fn tool_definition(name: &str) -> Value {
    let input_schema = match name {
        "send_message" => json!({
            "type": "object",
            "properties": {
                "to": {
                    "type": "array",
                    "items": { "type": "string" },
                    "description": "Session ids, or [\"all\"].",
                },
                "message": {
                    "type": "string",
                    "description": "The message, written for the receiving agent.",
                },
            },
            "required": ["to", "message"],
        }),
        _ => json!({ "type": "object", "properties": {} }),
    };
    json!({
        "name": name,
        "description": tool_description(name),
        "inputSchema": input_schema,
    })
}

fn parse_call(name: &str, args: &Value) -> Result<PeerCall, String> {
    match name {
        "list_sessions" => Ok(PeerCall::List),
        "send_message" => {
            let to = match args.get("to") {
                Some(Value::String(id)) => vec![id.clone()],
                Some(Value::Array(ids)) => ids
                    .iter()
                    .filter_map(|id| id.as_str().map(str::to_string))
                    .collect(),
                _ => Vec::new(),
            };
            if to.is_empty() {
                return Err("`to` needs at least one session id, or \"all\".".into());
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
        _ => Err(format!("Unknown tool: {name}")),
    }
}

async fn request(caller: &str, call: PeerCall, tx: &PeerSender) -> Result<Value, String> {
    let (reply, response) = oneshot::channel();
    tx.unbounded_send(PeerRequest {
        caller: caller.to_string(),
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

/// The first line of a delivered message, naming its sender for the agent.
pub fn message_header(from_label: &str, from_id: Option<&str>) -> String {
    match from_id {
        Some(id) => format!(
            "[Wisp message from session \"{from_label}\" (id {id}). Reply with the {SERVER_NAME} \
send_message tool if a response is needed.]"
        ),
        None => format!("[Wisp message from {from_label}]"),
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
