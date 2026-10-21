//! Anthropic Messages ⇄ OpenAI Chat Completions translation, used for models
//! that Copilot does not serve through `/v1/messages`.
//!
//! The reverse direction — for upstreams such as Bedrock that only speak
//! Anthropic — is in [`from_anthropic`].

mod from_anthropic;
pub use from_anthropic::{request_from_openai, response_to_openai, stream_anthropic_to_openai};

use bytes::Bytes;
use futures::{Stream, StreamExt};
use serde_json::{Map, Value, json};

fn text_of(content: &Value) -> String {
    match content {
        Value::String(s) => s.clone(),
        Value::Array(blocks) => blocks
            .iter()
            .filter_map(|b| b["text"].as_str())
            .collect::<Vec<_>>()
            .join("\n"),
        _ => String::new(),
    }
}

pub fn request_to_openai(req: &Value) -> Value {
    let mut messages = Vec::new();
    let system = text_of(&req["system"]);
    if !system.is_empty() {
        messages.push(json!({"role": "system", "content": system}));
    }
    for msg in req["messages"].as_array().into_iter().flatten() {
        let role = msg["role"].as_str().unwrap_or("user");
        let blocks = match &msg["content"] {
            Value::String(s) => {
                messages.push(json!({"role": role, "content": s}));
                continue;
            }
            Value::Array(b) => b,
            _ => continue,
        };
        if role == "assistant" {
            let text: Vec<&str> = blocks
                .iter()
                .filter(|b| b["type"] == "text")
                .filter_map(|b| b["text"].as_str())
                .collect();
            let tool_calls: Vec<Value> = blocks
                .iter()
                .filter(|b| b["type"] == "tool_use")
                .map(|b| {
                    json!({
                        "id": b["id"],
                        "type": "function",
                        "function": {"name": b["name"], "arguments": b["input"].to_string()},
                    })
                })
                .collect();
            let mut m = json!({"role": "assistant", "content": text.join("")});
            if !tool_calls.is_empty() {
                m["tool_calls"] = Value::Array(tool_calls);
            }
            messages.push(m);
        } else {
            // Tool results must directly follow the assistant tool calls.
            for b in blocks.iter().filter(|b| b["type"] == "tool_result") {
                let mut content = text_of(&b["content"]);
                if b["is_error"].as_bool() == Some(true) {
                    content = format!("Error: {content}");
                }
                messages.push(json!({
                    "role": "tool",
                    "tool_call_id": b["tool_use_id"],
                    "content": content,
                }));
            }
            let parts: Vec<Value> = blocks
                .iter()
                .filter_map(|b| match b["type"].as_str() {
                    Some("text") => Some(json!({"type": "text", "text": b["text"]})),
                    Some("image") if b["source"]["type"] == "base64" => Some(json!({
                        "type": "image_url",
                        "image_url": {"url": format!(
                            "data:{};base64,{}",
                            b["source"]["media_type"].as_str().unwrap_or("image/png"),
                            b["source"]["data"].as_str().unwrap_or_default()
                        )},
                    })),
                    _ => None,
                })
                .collect();
            if !parts.is_empty() {
                messages.push(json!({"role": "user", "content": parts}));
            }
        }
    }

    let mut out = Map::new();
    if let Some(effort) = req["output_config"]["effort"].as_str() {
        out.insert("reasoning_effort".into(), Value::String(effort.into()));
    }
    out.insert("model".into(), req["model"].clone());
    out.insert("messages".into(), Value::Array(messages));
    for (from, to) in [
        ("max_tokens", "max_tokens"),
        ("temperature", "temperature"),
        ("top_p", "top_p"),
        ("stop_sequences", "stop"),
        ("stream", "stream"),
    ] {
        if !req[from].is_null() {
            out.insert(to.into(), req[from].clone());
        }
    }
    if req["stream"].as_bool() == Some(true) {
        out.insert("stream_options".into(), json!({"include_usage": true}));
    }
    if let Some(tools) = req["tools"].as_array()
        && !tools.is_empty()
    {
        let tools: Vec<Value> = tools
            .iter()
            .filter(|t| t["input_schema"].is_object())
            .map(|t| {
                json!({"type": "function", "function": {
                    "name": t["name"],
                    "description": t["description"],
                    "parameters": t["input_schema"],
                }})
            })
            .collect();
        out.insert("tools".into(), Value::Array(tools));
    }
    let choice = &req["tool_choice"];
    match choice["type"].as_str() {
        Some("auto") => _ = out.insert("tool_choice".into(), json!("auto")),
        Some("any") => _ = out.insert("tool_choice".into(), json!("required")),
        Some("none") => _ = out.insert("tool_choice".into(), json!("none")),
        Some("tool") => {
            _ = out.insert(
                "tool_choice".into(),
                json!({"type": "function", "function": {"name": choice["name"]}}),
            )
        }
        _ => {}
    }
    Value::Object(out)
}

fn stop_reason(finish: Option<&str>) -> &'static str {
    match finish {
        Some("length") => "max_tokens",
        Some("tool_calls") | Some("function_call") => "tool_use",
        _ => "end_turn",
    }
}

pub fn response_from_openai(resp: &Value, model: &str) -> Value {
    let choice = &resp["choices"][0];
    let msg = &choice["message"];
    let mut content = Vec::new();
    if let Some(text) = msg["content"].as_str()
        && !text.is_empty()
    {
        content.push(json!({"type": "text", "text": text}));
    }
    for call in msg["tool_calls"].as_array().into_iter().flatten() {
        let input: Value = call["function"]["arguments"]
            .as_str()
            .and_then(|a| serde_json::from_str(a).ok())
            .unwrap_or_else(|| json!({}));
        content.push(json!({
            "type": "tool_use",
            "id": call["id"],
            "name": call["function"]["name"],
            "input": input,
        }));
    }
    json!({
        "id": resp["id"].as_str().map(|s| s.to_string()).unwrap_or_else(|| "msg_proxy".into()),
        "type": "message",
        "role": "assistant",
        "model": model,
        "content": content,
        "stop_reason": stop_reason(choice["finish_reason"].as_str()),
        "stop_sequence": null,
        "usage": {
            "input_tokens": resp["usage"]["prompt_tokens"].as_u64().unwrap_or(0),
            "output_tokens": resp["usage"]["completion_tokens"].as_u64().unwrap_or(0),
        },
    })
}

fn sse(event: &str, data: Value) -> Bytes {
    Bytes::from(format!("event: {event}\ndata: {data}\n\n"))
}

#[derive(Default)]
struct StreamState {
    started: bool,
    block_index: Option<usize>,
    next_index: usize,
    block_is_text: bool,
    tool_indices: Vec<(u64, usize)>,
    finish: Option<String>,
    input_tokens: u64,
    output_tokens: u64,
}

impl StreamState {
    fn close_block(&mut self, out: &mut Vec<Bytes>) {
        if let Some(idx) = self.block_index.take() {
            out.push(sse(
                "content_block_stop",
                json!({"type": "content_block_stop", "index": idx}),
            ));
        }
    }

    fn handle_chunk(&mut self, chunk: &Value, model: &str, out: &mut Vec<Bytes>) {
        if !self.started {
            self.started = true;
            out.push(sse(
                "message_start",
                json!({"type": "message_start", "message": {
                    "id": chunk["id"].as_str().unwrap_or("msg_proxy"),
                    "type": "message", "role": "assistant", "model": model,
                    "content": [], "stop_reason": null, "stop_sequence": null,
                    "usage": {"input_tokens": 0, "output_tokens": 0},
                }}),
            ));
        }
        if let Some(usage) = chunk.get("usage").filter(|u| u.is_object()) {
            self.input_tokens = usage["prompt_tokens"].as_u64().unwrap_or(self.input_tokens);
            self.output_tokens = usage["completion_tokens"]
                .as_u64()
                .unwrap_or(self.output_tokens);
        }
        let Some(choice) = chunk["choices"].get(0) else {
            return;
        };
        let delta = &choice["delta"];
        if let Some(text) = delta["content"].as_str()
            && !text.is_empty()
        {
            if !(self.block_index.is_some() && self.block_is_text) {
                self.close_block(out);
                let idx = self.next_index;
                self.next_index += 1;
                self.block_index = Some(idx);
                self.block_is_text = true;
                out.push(sse(
                    "content_block_start",
                    json!({"type": "content_block_start", "index": idx,
                           "content_block": {"type": "text", "text": ""}}),
                ));
            }
            out.push(sse(
                "content_block_delta",
                json!({"type": "content_block_delta", "index": self.block_index,
                       "delta": {"type": "text_delta", "text": text}}),
            ));
        }
        for call in delta["tool_calls"].as_array().into_iter().flatten() {
            let oai_index = call["index"].as_u64().unwrap_or(0);
            let existing = self
                .tool_indices
                .iter()
                .find(|(i, _)| *i == oai_index)
                .map(|(_, b)| *b);
            let idx = match existing {
                Some(idx) => idx,
                None => {
                    self.close_block(out);
                    let idx = self.next_index;
                    self.next_index += 1;
                    self.tool_indices.push((oai_index, idx));
                    self.block_index = Some(idx);
                    self.block_is_text = false;
                    out.push(sse(
                        "content_block_start",
                        json!({"type": "content_block_start", "index": idx, "content_block": {
                            "type": "tool_use", "id": call["id"], "name": call["function"]["name"], "input": {},
                        }}),
                    ));
                    idx
                }
            };
            if let Some(args) = call["function"]["arguments"].as_str()
                && !args.is_empty()
            {
                out.push(sse(
                    "content_block_delta",
                    json!({"type": "content_block_delta", "index": idx,
                           "delta": {"type": "input_json_delta", "partial_json": args}}),
                ));
            }
        }
        if let Some(f) = choice["finish_reason"].as_str() {
            self.finish = Some(f.to_string());
        }
    }

    fn finish(&mut self, out: &mut Vec<Bytes>) {
        self.close_block(out);
        out.push(sse(
            "message_delta",
            json!({"type": "message_delta",
                   "delta": {"stop_reason": stop_reason(self.finish.as_deref()), "stop_sequence": null},
                   "usage": {"input_tokens": self.input_tokens, "output_tokens": self.output_tokens}}),
        ));
        out.push(sse("message_stop", json!({"type": "message_stop"})));
    }
}

/// Converts an OpenAI chat-completions SSE byte stream into Anthropic SSE events.
pub fn stream_openai_to_anthropic<S, E>(input: S, model: String) -> impl Stream<Item = Bytes>
where
    S: Stream<Item = Result<Bytes, E>> + Send + 'static,
    E: std::fmt::Display,
{
    async_stream::stream! {
        let mut state = StreamState::default();
        let mut lines = agent_core::sse::Lines::default();
        let mut done = false;
        futures::pin_mut!(input);
        while let Some(chunk) = input.next().await {
            let chunk = match chunk {
                Ok(c) => c,
                Err(e) => {
                    yield sse("error", json!({"type": "error", "error": {"type": "api_error", "message": e.to_string()}}));
                    return;
                }
            };
            for line in lines.push(&chunk) {
                let Some(data) = line.strip_prefix("data:").map(str::trim) else { continue };
                let mut out = Vec::new();
                if data == "[DONE]" {
                    if !done {
                        done = true;
                        state.finish(&mut out);
                    }
                } else if let Ok(v) = serde_json::from_str::<Value>(data) {
                    state.handle_chunk(&v, &model, &mut out);
                }
                for b in out {
                    yield b;
                }
            }
        }
        if !done {
            let mut out = Vec::new();
            state.finish(&mut out);
            for b in out {
                yield b;
            }
        }
    }
}

#[cfg(test)]
mod tests {

    #[test]
    fn preserves_effort_when_translating_messages() {
        let original = json!({"model":"model", "messages":[], "output_config":{"effort":"max"}});
        assert_eq!(request_to_openai(&original)["reasoning_effort"], "max");
        assert!(
            request_to_openai(&json!({"model":"model", "messages":[]}))
                .get("reasoning_effort")
                .is_none()
        );
    }

    use super::*;

    #[test]
    fn translates_tool_round_trip_request() {
        let req = json!({
            "model": "m", "max_tokens": 100, "stream": true,
            "system": [{"type": "text", "text": "sys"}],
            "tools": [{"name": "Read", "description": "d", "input_schema": {"type": "object"}}],
            "messages": [
                {"role": "user", "content": "hi"},
                {"role": "assistant", "content": [
                    {"type": "text", "text": "ok"},
                    {"type": "tool_use", "id": "t1", "name": "Read", "input": {"p": 1}}
                ]},
                {"role": "user", "content": [{"type": "tool_result", "tool_use_id": "t1", "content": "data"}]}
            ]
        });
        let out = request_to_openai(&req);
        let msgs = out["messages"].as_array().unwrap();
        assert_eq!(msgs[0]["role"], "system");
        assert_eq!(
            msgs[2]["tool_calls"][0]["function"]["arguments"],
            "{\"p\":1}"
        );
        assert_eq!(msgs[3]["role"], "tool");
        assert_eq!(msgs[3]["content"], "data");
        assert_eq!(out["tools"][0]["function"]["name"], "Read");
        assert_eq!(out["stream_options"]["include_usage"], true);
    }

    #[tokio::test]
    async fn translates_stream() {
        let chunks = [
            r#"data: {"id":"c1","choices":[{"delta":{"content":"Hel"}}]}"#,
            r#"data: {"id":"c1","choices":[{"delta":{"content":"lo"}}]}"#,
            r#"data: {"id":"c1","choices":[{"delta":{"tool_calls":[{"index":0,"id":"t1","function":{"name":"Bash","arguments":"{\"c"}}]}}]}"#,
            r#"data: {"id":"c1","choices":[{"delta":{"tool_calls":[{"index":0,"function":{"arguments":"\":1}"}}]},"finish_reason":"tool_calls"}]}"#,
            r#"data: {"id":"c1","choices":[],"usage":{"prompt_tokens":5,"completion_tokens":7}}"#,
            "data: [DONE]",
        ];
        let input = futures::stream::iter(
            chunks.map(|c| Ok::<_, std::io::Error>(Bytes::from(format!("{c}\n\n")))),
        );
        let out: Vec<Bytes> = stream_openai_to_anthropic(input, "m".into())
            .collect()
            .await;
        let text: String = out
            .iter()
            .map(|b| String::from_utf8_lossy(b).to_string())
            .collect();
        assert!(text.starts_with("event: message_start"));
        assert!(text.contains(r#""text":"Hel""#));
        assert!(text.contains(r#""type":"tool_use""#));
        assert!(text.contains(r#""stop_reason":"tool_use""#));
        assert!(text.contains(r#""output_tokens":7"#));
        assert!(text.trim_end().ends_with(r#"{"type":"message_stop"}"#));
    }
}
