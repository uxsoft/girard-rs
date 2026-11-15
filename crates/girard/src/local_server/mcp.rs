//! The MCP endpoint sessions reach Girard's tools through.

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
    AppState, BROWSER_GROUP, CONTENT_KEY, DisabledTools, PROTOCOL_VERSIONS, SERVER_NAME,
    SessionScope, ToolCall, ToolRequest, ToolSender, agent_allows, browser_tools_on, enabled_now,
    graph_tools, home_only, needs_project, session_allows,
    tools::{Tool, instructions, tool},
    without_native_questions,
};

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
    let scope = state
        .session_tools
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .get(&session_id)
        .cloned()
        .unwrap_or_default();
    let handle =
        |message| handle_session_rpc(message, &session_id, &state.tx, &state.disabled, &scope);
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

/// [`handle_session_rpc`] for a project session without an agent.
#[cfg(test)]
pub async fn handle_rpc(
    message: Value,
    caller: &str,
    tx: &ToolSender,
    disabled: &DisabledTools,
) -> Option<Value> {
    handle_session_rpc(message, caller, tx, disabled, &SessionScope::default()).await
}

/// Answers one JSON-RPC message from session `caller` through the tools
/// that settings turn on and its `scope` lets through; `None` for
/// notifications and responses, which get no reply.
pub async fn handle_session_rpc(
    message: Value,
    caller: &str,
    tx: &ToolSender,
    disabled: &DisabledTools,
    scope: &SessionScope,
) -> Option<Value> {
    let enabled = || -> Vec<&'static str> {
        enabled_now(disabled)
            .into_iter()
            .filter(|tool| session_allows(scope, tool) && graph_tools::ready(tool))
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
                            && session_allows(scope, BROWSER_GROUP),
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
            let outcome = match tool(name) {
                Some(tool) => {
                    if !enabled_now(disabled).contains(&name) {
                        Err("This tool is turned off in Girard settings.".into())
                    } else if !agent_allows(scope.allowed.as_ref(), name) {
                        Err("This session's agent doesn't allow this tool.".into())
                    } else if scope.no_project && needs_project(name) {
                        Err(NEEDS_PROJECT.into())
                    } else if !scope.ask_user && without_native_questions(name) {
                        Err("Your harness has a question tool of its own; use it.".into())
                    } else if !scope.home_brief && home_only(name) {
                        Err("Only the Home brief automation publishes to Home.".into())
                    } else if !graph_tools::ready(name) {
                        Err(
                            "Microsoft 365 isn't connected for this tool's area. Ask the user to \
set it up in Girard's Settings › Microsoft 365."
                                .into(),
                        )
                    } else {
                        match (tool.parse)(&args) {
                            Ok(call) => request(caller, call, tx).await,
                            Err(e) => Err(e),
                        }
                    }
                }
                None => Err(format!("Unknown tool: {name}")),
            };
            result(id, tool_result(outcome))
        }
        _ => error(id, -32601, &format!("Method not found: {method}")),
    })
}

async fn request(caller: &str, call: ToolCall, tx: &ToolSender) -> Result<Value, String> {
    let (reply, response) = oneshot::channel();
    tx.unbounded_send(ToolRequest {
        caller: caller.to_string(),
        call,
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
