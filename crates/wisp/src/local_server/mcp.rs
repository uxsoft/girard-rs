//! The MCP endpoint sessions reach Wisp's tools through.

use std::{collections::BTreeSet, sync::Arc};

use axum::{
    body::Bytes,
    extract::{Path, State},
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Response},
};
use futures::channel::oneshot;
use serde_json::{Value, json};

use super::{
    AppState, BROWSER_GROUP, DisabledTools, PROTOCOL_VERSIONS, SERVER_NAME, Scope, TOOL_GROUPS,
    ToolCall, ToolRequest, ToolSender, agent_allows, browser_tools_on, enabled_now,
    tools::{Tool, instructions, tool},
};

pub(super) async fn not_allowed() -> StatusCode {
    StatusCode::METHOD_NOT_ALLOWED
}

pub(super) async fn project_mcp(
    state: State<Arc<AppState>>,
    session_id: Path<String>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    mcp(state, session_id, Scope::Project, headers, body).await
}

pub(super) async fn assistant_mcp(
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
    let allowed = state
        .session_tools
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .get(&session_id)
        .cloned();
    let handle = |message| {
        handle_session_rpc(
            message,
            &session_id,
            scope,
            &state.tx,
            &state.disabled,
            allowed.as_ref(),
        )
    };
    let reply = match message {
        Value::Array(batch) => {
            let mut replies = Vec::new();
            for message in batch {
                replies.extend(handle(message).await);
            }
            (!replies.is_empty()).then_some(Value::Array(replies))
        }
        message => handle(message).await,
    };
    match reply {
        Some(reply) => axum::Json(reply).into_response(),
        None => StatusCode::ACCEPTED.into_response(),
    }
}

/// [`handle_session_rpc`] for a session without an agent.
#[cfg(test)]
pub async fn handle_rpc(
    message: Value,
    caller: &str,
    scope: Scope,
    tx: &ToolSender,
    disabled: &DisabledTools,
) -> Option<Value> {
    handle_session_rpc(message, caller, scope, tx, disabled, None).await
}

/// Answers one JSON-RPC message from session `caller` through the tools of
/// `scope` that settings turn on and its agent's `allowed` list lets
/// through; `None` for notifications and responses, which get no reply.
pub async fn handle_session_rpc(
    message: Value,
    caller: &str,
    scope: Scope,
    tx: &ToolSender,
    disabled: &DisabledTools,
    allowed: Option<&BTreeSet<String>>,
) -> Option<Value> {
    let enabled = || -> Vec<&'static str> {
        enabled_now(disabled, scope)
            .into_iter()
            .filter(|tool| agent_allows(allowed, tool))
            .collect()
    };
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
                        &enabled(),
                        browser_tools_on(&disabled.read().unwrap_or_else(|e| e.into_inner()))
                            && agent_allows(allowed, BROWSER_GROUP),
                    ),
                }),
            )
        }
        "ping" => result(id, json!({})),
        "tools/list" => {
            let tools: Vec<Value> = enabled()
                .into_iter()
                .filter_map(tool)
                .map(Tool::definition)
                .collect();
            result(id, json!({ "tools": tools }))
        }
        "tools/call" => {
            let name = params.get("name").and_then(Value::as_str).unwrap_or("");
            let args = params.get("arguments").cloned().unwrap_or(json!({}));
            let group = TOOL_GROUPS.iter().find(|g| g.has(name));
            let outcome = match (group, tool(name)) {
                (Some(group), Some(tool)) if group.scopes.contains(&scope) => {
                    if !enabled_now(disabled, scope).contains(&name) {
                        Err("This tool is turned off in Wisp settings.".into())
                    } else if !agent_allows(allowed, name) {
                        Err("This session's agent doesn't allow this tool.".into())
                    } else {
                        match (tool.parse)(&args) {
                            Ok(call) => request(caller, scope, call, tx).await,
                            Err(e) => Err(e),
                        }
                    }
                }
                _ => Err(format!("Unknown tool: {name}")),
            };
            result(id, tool_result(outcome))
        }
        _ => error(id, -32601, &format!("Method not found: {method}")),
    })
}

async fn request(
    caller: &str,
    scope: Scope,
    call: ToolCall,
    tx: &ToolSender,
) -> Result<Value, String> {
    let (reply, response) = oneshot::channel();
    tx.unbounded_send(ToolRequest {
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
