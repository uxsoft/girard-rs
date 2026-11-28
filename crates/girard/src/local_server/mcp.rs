//! The MCP endpoint sessions reach Girard's tools through. It speaks both
//! eras of the protocol ([`crate::mcp_protocol`]): the `initialize`
//! handshake, and the stateless 2026-07-28 revision, where it also runs
//! calls that wait for the user as tasks and serves Girard's skills.

use std::sync::Arc;

use axum::{
    body::Bytes,
    extract::{Path, State},
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Response},
};
use futures::channel::oneshot;
use serde_json::{Value, json};

use super::{
    AppState, BROWSER_GROUP, CONTENT_KEY, DisabledTools, SERVER_NAME, SessionScope, ToolCall,
    ToolRequest, ToolSender, agent_allows, browser_tools_on, enabled_now, graph_tools, home_only,
    needs_project, session_allows, skill_server,
    tasks::TaskStore,
    tools::{Tool, instructions, tool},
    waits_for_user, without_native_questions,
};
use crate::mcp_protocol::{self as protocol, Era, MODERN};

/// What a session without a project hears when calling a project's tool.
const NEEDS_PROJECT: &str = "This tool needs a project, and your session doesn't belong to one.";

pub(super) async fn not_allowed() -> StatusCode {
    StatusCode::METHOD_NOT_ALLOWED
}

pub(super) async fn project_mcp(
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
    // The stateless revision takes no batches, so a modern request can't
    // slip past the header checks inside one.
    if let Value::Array(batch) = &message
        && batch
            .iter()
            .any(|m| m.get("params").and_then(protocol::version_of).is_some())
    {
        return (
            StatusCode::BAD_REQUEST,
            axum::Json(error(
                Value::Null,
                -32600,
                "Requests of the 2026-07-28 revision can't be batched.",
            )),
        )
            .into_response();
    }
    if let Some(mismatch) = header_mismatch(&headers, &message) {
        return (StatusCode::BAD_REQUEST, axum::Json(mismatch)).into_response();
    }
    let scope = state
        .session_tools
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .get(&session_id)
        .cloned()
        .unwrap_or_default();
    let rpc = Rpc {
        caller: &session_id,
        tx: &state.tx,
        disabled: &state.disabled,
        scope: &scope,
        tasks: &state.tasks,
    };
    let reply = match message {
        Value::Array(batch) => {
            let mut replies = Vec::new();
            for message in batch {
                replies.extend(rpc.answer(message).await);
            }
            (!replies.is_empty()).then_some(Value::Array(replies))
        }
        message => rpc.answer(message).await,
    };
    match reply {
        Some(reply) => (status_of(&reply), axum::Json(reply)).into_response(),
        None => StatusCode::ACCEPTED.into_response(),
    }
}

/// The HTTP status a modern reply goes out with: its errors about the
/// request itself are client errors.
fn status_of(reply: &Value) -> StatusCode {
    match reply["error"]["code"].as_i64() {
        Some(protocol::HEADER_MISMATCH | protocol::UNSUPPORTED_VERSION) => StatusCode::BAD_REQUEST,
        Some(protocol::METHOD_NOT_FOUND) if reply["error"]["data"]["modern"] == true => {
            StatusCode::NOT_FOUND
        }
        _ => StatusCode::OK,
    }
}

/// The `-32020` error for a modern request whose `MCP-Protocol-Version`,
/// `Mcp-Method` or `Mcp-Name` header disagrees with its body.
fn header_mismatch(headers: &HeaderMap, message: &Value) -> Option<Value> {
    let params = message.get("params")?;
    let version = protocol::version_of(params)?;
    let method = message.get("method").and_then(Value::as_str)?;
    let id = message.get("id").cloned().unwrap_or(Value::Null);
    let header = |name: &str| {
        headers
            .get(name)
            .and_then(|v| v.to_str().ok())
            .and_then(protocol::header_value_decode)
    };
    let mismatch = |name: &str| {
        Some(error(
            id.clone(),
            protocol::HEADER_MISMATCH,
            &format!("The {name} header doesn't match the request."),
        ))
    };
    if header(protocol::HEADER_PROTOCOL_VERSION).as_deref() != Some(version) {
        return mismatch("MCP-Protocol-Version");
    }
    if header(protocol::HEADER_METHOD).as_deref() != Some(method) {
        return mismatch("Mcp-Method");
    }
    if let Some(name) = protocol::name_of(method, params)
        && header(protocol::HEADER_NAME).as_deref() != Some(name.as_str())
    {
        return mismatch("Mcp-Name");
    }
    None
}

/// One session's request, and what answering it needs.
pub(super) struct Rpc<'a> {
    pub caller: &'a str,
    pub tx: &'a ToolSender,
    pub disabled: &'a DisabledTools,
    pub scope: &'a SessionScope,
    pub tasks: &'a TaskStore,
}

/// [`Rpc::answer`] for a project session without an agent.
#[cfg(test)]
pub async fn handle_rpc(
    message: Value,
    caller: &str,
    tx: &ToolSender,
    disabled: &DisabledTools,
) -> Option<Value> {
    handle_session_rpc(message, caller, tx, disabled, &SessionScope::default()).await
}

/// [`Rpc::answer`] for session `caller` with `scope`, keeping no tasks.
#[cfg(test)]
pub async fn handle_session_rpc(
    message: Value,
    caller: &str,
    tx: &ToolSender,
    disabled: &DisabledTools,
    scope: &SessionScope,
) -> Option<Value> {
    let tasks = TaskStore::default();
    Rpc {
        caller,
        tx,
        disabled,
        scope,
        tasks: &tasks,
    }
    .answer(message)
    .await
}

impl Rpc<'_> {
    /// The tools that settings turn on and the scope lets through.
    fn enabled(&self) -> Vec<&'static str> {
        enabled_now(self.disabled)
            .into_iter()
            .filter(|tool| session_allows(self.scope, tool) && graph_tools::ready(tool))
            .collect()
    }

    fn instructions(&self) -> String {
        instructions(
            &self.enabled(),
            browser_tools_on(&self.disabled.read().unwrap_or_else(|e| e.into_inner()))
                && session_allows(self.scope, BROWSER_GROUP),
        )
    }

    /// [`Self::instructions`] for a harness on the handshake. A session set
    /// up to read its skills over MCP has none in its context, and the
    /// handshake doesn't serve them, so they come with the instructions.
    fn legacy_instructions(&self) -> String {
        let mut text = self.instructions();
        if let Some(names) = &self.scope.mcp_skills {
            let skills: Vec<_> = names.iter().filter_map(|n| crate::skills::get(n)).collect();
            let block = crate::skills::context_block(&skills);
            if !block.is_empty() {
                text = format!("{text}\n\n{block}");
            }
        }
        text
    }

    fn tool_definitions(&self) -> Vec<Value> {
        self.enabled()
            .into_iter()
            .filter_map(tool)
            .map(Tool::definition)
            .collect()
    }

    /// Answers one JSON-RPC message; `None` for notifications and
    /// responses, which get no reply.
    pub async fn answer(&self, message: Value) -> Option<Value> {
        let id = message.get("id").cloned()?;
        let method = message.get("method").and_then(Value::as_str)?;
        let params = message.get("params").cloned().unwrap_or(Value::Null);
        Some(match protocol::era_of(&params) {
            Era::Legacy => self.legacy(id, method, &params).await,
            Era::Modern => self.modern(id, method, &params).await,
        })
    }

    async fn legacy(&self, id: Value, method: &str, params: &Value) -> Value {
        match method {
            "initialize" => {
                let requested = params.get("protocolVersion").and_then(Value::as_str);
                let version = requested
                    .filter(|v| protocol::LEGACY.contains(v))
                    .unwrap_or(protocol::LEGACY[0]);
                result(
                    id,
                    json!({
                        "protocolVersion": version,
                        "capabilities": { "tools": {} },
                        "serverInfo": server_info(),
                        "instructions": self.legacy_instructions(),
                    }),
                )
            }
            "ping" => result(id, json!({})),
            "tools/list" => result(id, json!({ "tools": self.tool_definitions() })),
            "tools/call" => {
                let (name, args) = call_of(params);
                result(id, tool_result(self.call(name, args, false).await))
            }
            _ => error(
                id,
                protocol::METHOD_NOT_FOUND,
                &format!("Method not found: {method}"),
            ),
        }
    }

    async fn modern(&self, id: Value, method: &str, params: &Value) -> Value {
        let requested = protocol::version_of(params).unwrap_or_default();
        if requested != MODERN {
            return error_with(
                id,
                protocol::UNSUPPORTED_VERSION,
                "Unsupported protocol version",
                json!({ "supported": [MODERN], "requested": requested }),
            );
        }
        let skills = self.scope.mcp_skills.as_deref();
        let complete = |id, value| result(id, protocol::complete(value, server_info()));
        match method {
            "server/discover" => {
                let mut extensions = serde_json::Map::new();
                extensions.insert(protocol::EXT_TASKS.into(), json!({}));
                let mut capabilities = json!({ "tools": {} });
                if skills.is_some() {
                    extensions.insert(
                        protocol::EXT_SKILLS.into(),
                        json!({ "directoryRead": false }),
                    );
                    capabilities["resources"] = json!({});
                }
                capabilities["extensions"] = Value::Object(extensions);
                complete(
                    id,
                    protocol::uncached(json!({
                        "supportedVersions": [MODERN],
                        "capabilities": capabilities,
                        "instructions": self.instructions(),
                    })),
                )
            }
            "tools/list" => complete(
                id,
                protocol::uncached(json!({ "tools": self.tool_definitions() })),
            ),
            "tools/call" => {
                let (name, args) = call_of(params);
                let as_task = waits_for_user(name)
                    && protocol::client_has_extension(params, protocol::EXT_TASKS);
                if as_task && let Some(call) = self.prepare(name, &args) {
                    let tx = self.tx.clone();
                    let caller = self.caller.to_string();
                    let task = self.tasks.start(self.caller, async move {
                        protocol::complete(
                            tool_result(match call {
                                Ok(call) => request(&caller, call, &tx, true).await,
                                Err(e) => Err(e),
                            }),
                            server_info(),
                        )
                    });
                    return result(id, task);
                }
                complete(id, tool_result(self.call(name, args, false).await))
            }
            "tasks/get" | "tasks/cancel" => {
                let task_id = params.get("taskId").and_then(Value::as_str).unwrap_or("");
                let task = if method == "tasks/get" {
                    self.tasks.get(self.caller, task_id)
                } else {
                    self.tasks.cancel(self.caller, task_id)
                };
                match task {
                    Some(task) => complete(id, task),
                    None => error(
                        id,
                        protocol::INVALID_PARAMS,
                        &format!("Unknown task: {task_id}"),
                    ),
                }
            }
            "skills/list" | "skills/get" | "resources/list" | "resources/read"
                if skills.is_some() =>
            {
                let skills = skills.unwrap_or_default();
                let uri = params.get("uri").and_then(Value::as_str).unwrap_or("");
                let answer = match method {
                    "skills/list" => Ok(skill_server::list(skills)),
                    "skills/get" => skill_server::get(skills, uri),
                    "resources/list" => Ok(json!({ "resources": [] })),
                    _ => skill_server::read(skills, uri),
                };
                match answer {
                    Ok(value) => complete(id, value),
                    Err(message) => error(id, protocol::INVALID_PARAMS, &message),
                }
            }
            _ => error_with(
                id,
                protocol::METHOD_NOT_FOUND,
                &format!("Method not found: {method}"),
                json!({ "modern": true }),
            ),
        }
    }

    /// Checks that the session may call tool `name` now and parses `args`:
    /// `None` for an unknown tool, else the call or why it can't be made.
    fn prepare(&self, name: &str, args: &Value) -> Option<Result<ToolCall, String>> {
        let tool = tool(name)?;
        Some(if !enabled_now(self.disabled).contains(&name) {
            Err("This tool is turned off in Girard settings.".into())
        } else if !agent_allows(self.scope.allowed.as_ref(), name) {
            Err("This session's agent doesn't allow this tool.".into())
        } else if self.scope.no_project && needs_project(name) {
            Err(NEEDS_PROJECT.into())
        } else if !self.scope.ask_user && without_native_questions(name) {
            Err("Your harness has a question tool of its own; use it.".into())
        } else if !self.scope.home_brief && home_only(name) {
            Err("Only the Home brief automation publishes to Home.".into())
        } else if !graph_tools::ready(name) {
            Err(
                "Microsoft 365 isn't connected for this tool's area. Ask the user to \
set it up in Girard's Settings › Microsoft 365."
                    .into(),
            )
        } else {
            (tool.parse)(args)
        })
    }

    /// Calls tool `name` and waits for its outcome; `patient` when nothing
    /// limits how long it may wait for the user.
    async fn call(&self, name: &str, args: Value, patient: bool) -> Result<Value, String> {
        match self.prepare(name, &args) {
            Some(Ok(call)) => request(self.caller, call, self.tx, patient).await,
            Some(Err(e)) => Err(e),
            None => Err(format!("Unknown tool: {name}")),
        }
    }
}

fn call_of(params: &Value) -> (&str, Value) {
    let name = params.get("name").and_then(Value::as_str).unwrap_or("");
    let args = params.get("arguments").cloned().unwrap_or(json!({}));
    (name, args)
}

fn server_info() -> Value {
    json!({ "name": SERVER_NAME, "version": env!("CARGO_PKG_VERSION") })
}

async fn request(
    caller: &str,
    call: ToolCall,
    tx: &ToolSender,
    patient: bool,
) -> Result<Value, String> {
    let (reply, response) = oneshot::channel();
    tx.unbounded_send(ToolRequest {
        caller: caller.to_string(),
        call,
        patient,
        reply,
    })
    .map_err(|_| "Girard is shutting down.".to_string())?;
    response
        .await
        .map_err(|_| "Girard could not handle the request.".to_string())?
}

fn tool_result(outcome: Result<Value, String>) -> Value {
    match outcome {
        Ok(Value::Object(mut map)) if map.len() == 1 && map.contains_key(CONTENT_KEY) => {
            json!({ "content": map.remove(CONTENT_KEY).unwrap_or_default() })
        }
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

fn error_with(id: Value, code: i64, message: &str, data: Value) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "error": { "code": code, "message": message, "data": data },
    })
}
