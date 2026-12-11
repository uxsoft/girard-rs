//! A scripted Messages API for `girard-bench smoke`: it solves a task by
//! having the agent apply the task's reference patch, then ends its turn.
//! It checks the runner end to end (working copies, the harness, events,
//! metrics, the check) without spending any model quota.

use std::{
    path::PathBuf,
    sync::{Arc, Mutex},
};

use axum::{Json, Router, response::IntoResponse, routing::post};
use serde_json::{Value, json};

fn sse(events: &[Value]) -> String {
    events
        .iter()
        .map(|e| {
            format!(
                "event: {}\ndata: {e}\n\n",
                e["type"].as_str().unwrap_or_default()
            )
        })
        .collect()
}

fn answer(text: Option<&str>, call: Option<(&str, Value)>) -> String {
    let mut events = vec![
        json!({"type": "message_start", "message": {"id": "msg_smoke",
        "type": "message", "role": "assistant", "model": "smoke", "content": [],
        "usage": {"input_tokens": 1200, "output_tokens": 0, "cache_read_input_tokens": 900}}}),
    ];
    let mut index = 0;
    if let Some(text) = text {
        events.push(json!({"type": "content_block_start", "index": index, "content_block": {"type": "text", "text": ""}}));
        events.push(json!({"type": "content_block_delta", "index": index, "delta": {"type": "text_delta", "text": text}}));
        events.push(json!({"type": "content_block_stop", "index": index}));
        index += 1;
    }
    let stop = if let Some((name, input)) = call {
        events.push(json!({"type": "content_block_start", "index": index, "content_block": {"type": "tool_use", "id": format!("toolu_smoke_{}", uuid::Uuid::new_v4().simple()), "name": name, "input": {}}}));
        events.push(json!({"type": "content_block_delta", "index": index, "delta": {"type": "input_json_delta", "partial_json": input.to_string()}}));
        events.push(json!({"type": "content_block_stop", "index": index}));
        "tool_use"
    } else {
        "end_turn"
    };
    events.push(json!({"type": "message_delta", "delta": {"stop_reason": stop}, "usage": {"output_tokens": 40}}));
    events.push(json!({"type": "message_stop"}));
    sse(&events)
}

/// Serves the scripted model; `patches` maps a task prompt to its patch.
pub async fn serve(patches: Vec<(String, PathBuf)>) -> anyhow::Result<String> {
    let patches = Arc::new(Mutex::new(patches));
    let app = Router::new().route(
        "/v1/messages",
        post(move |Json(body): Json<Value>| {
            let patches = patches.clone();
            async move {
                let norm = |s: &str| s.chars().filter(|c| c.is_alphanumeric()).collect::<String>();
                let messages = norm(&body["messages"].to_string());
                let answered = body["messages"]
                    .as_array()
                    .and_then(|m| m.last())
                    .is_some_and(|m| m.to_string().contains("tool_result"));
                let shell = body["tools"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|t| t["name"].as_str())
                    .find(|n| *n == "bash" || *n == "Bash")
                    .unwrap_or("bash")
                    .to_string();
                let patch = patches
                    .lock()
                    .unwrap()
                    .iter()
                    .find(|(prompt, _)| messages.contains(&norm(&prompt.chars().take(80).collect::<String>())))
                    .map(|(_, p)| p.clone());
                let body = match (answered, patch) {
                    (false, Some(patch)) => answer(
                        Some("Applying the fix."),
                        Some((&shell, json!({"command": format!("git apply --whitespace=nowarn {}", patch.display())}))),
                    ),
                    _ => answer(Some("Done."), None),
                };
                ([(axum::http::header::CONTENT_TYPE, "text/event-stream")], body).into_response()
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let base = format!("http://{}", listener.local_addr()?);
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    Ok(base)
}
