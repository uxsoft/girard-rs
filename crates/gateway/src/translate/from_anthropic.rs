//! OpenAI Chat Completions → Anthropic Messages: the mirror of [`super`].
//!
//! The gateway translates Anthropic requests into OpenAI ones for upstreams
//! that only speak Chat Completions. Bedrock is the opposite case — an
//! upstream that only speaks Anthropic — so Codex and Copilot CLI, which talk
//! OpenAI wire formats, need the translation the other way round. Codex
//! reaches this through the existing Responses → Chat step, so both OpenAI
//! harnesses share one path.

use bytes::Bytes;
use futures::{Stream, StreamExt};
use serde_json::{Map, Value, json};

/// Anthropic requires `max_tokens`; OpenAI clients may leave it out.
const DEFAULT_MAX_TOKENS: u64 = 8192;

/// The text of an OpenAI message's `content`, which is either a string or
/// an array of typed parts.
fn text_of(content: &Value) -> String {
    match content {
        Value::String(s) => s.clone(),
        Value::Array(parts) => parts
            .iter()
            .filter_map(|p| p["text"].as_str())
            .collect::<Vec<_>>()
            .join(""),
        _ => String::new(),
    }
}

/// An Anthropic content block for an OpenAI content part.
fn block_from_part(part: &Value) -> Option<Value> {
    match part["type"].as_str() {
        Some("text") => Some(json!({"type": "text", "text": part["text"]})),
        Some("image_url") => {
            // `data:image/png;base64,AAAA` — Anthropic takes the two halves apart.
            let url = part["image_url"]["url"].as_str()?;
            let rest = url.strip_prefix("data:")?;
            let (media_type, data) = rest.split_once(";base64,")?;
            Some(json!({"type": "image", "source": {
                "type": "base64", "media_type": media_type, "data": data,
            }}))
        }
        _ => None,
    }
}

/// Appends `blocks` to the last message when it is already a user message,
/// so tool results and the text that follows them stay in one turn — which
/// is what Anthropic expects after a run of assistant tool calls.
fn push_user(messages: &mut Vec<Value>, blocks: Vec<Value>) {
    if blocks.is_empty() {
        return;
    }
    if let Some(last) = messages.last_mut()
        && last["role"] == "user"
        && let Some(content) = last["content"].as_array_mut()
    {
        content.extend(blocks);
        return;
    }
    messages.push(json!({"role": "user", "content": blocks}));
}

/// Translates an OpenAI Chat Completions request into an Anthropic Messages
/// request. `model` and `stream` are carried through; the caller decides what
/// to do with them.
pub fn request_from_openai(req: &Value) -> Value {
    let mut system = Vec::new();
    let mut messages: Vec<Value> = Vec::new();
    for msg in req["messages"].as_array().into_iter().flatten() {
        match msg["role"].as_str().unwrap_or("user") {
            "system" | "developer" => system.push(text_of(&msg["content"])),
            "tool" => push_user(
                &mut messages,
                vec![json!({
                    "type": "tool_result",
                    "tool_use_id": msg["tool_call_id"],
                    "content": text_of(&msg["content"]),
                })],
            ),
            "assistant" => {
                let mut blocks = Vec::new();
                let text = text_of(&msg["content"]);
                if !text.is_empty() {
                    blocks.push(json!({"type": "text", "text": text}));
                }
                for call in msg["tool_calls"].as_array().into_iter().flatten() {
                    let input: Value = call["function"]["arguments"]
                        .as_str()
                        .and_then(|a| serde_json::from_str(a).ok())
                        .unwrap_or_else(|| json!({}));
                    blocks.push(json!({
                        "type": "tool_use",
                        "id": call["id"],
                        "name": call["function"]["name"],
                        "input": input,
                    }));
                }
                // An assistant turn with neither text nor tool calls would be
                // an empty content array, which Anthropic rejects.
                if !blocks.is_empty() {
                    messages.push(json!({"role": "assistant", "content": blocks}));
                }
            }
            _ => {
                let blocks = match &msg["content"] {
                    Value::Array(parts) => parts.iter().filter_map(block_from_part).collect(),
                    other => {
                        let text = text_of(other);
                        if text.is_empty() {
                            Vec::new()
                        } else {
                            vec![json!({"type": "text", "text": text})]
                        }
                    }
                };
                push_user(&mut messages, blocks);
            }
        }
    }

    let mut out = Map::new();
    out.insert("model".into(), req["model"].clone());
    out.insert("messages".into(), Value::Array(messages));
    let system = system.join("\n");
    if !system.is_empty() {
        out.insert("system".into(), Value::String(system));
    }
    let max_tokens = ["max_tokens", "max_completion_tokens"]
        .iter()
        .find_map(|k| req[*k].as_u64())
        .unwrap_or(DEFAULT_MAX_TOKENS);
    out.insert("max_tokens".into(), json!(max_tokens));
    for key in ["temperature", "top_p", "stream"] {
        if !req[key].is_null() {
            out.insert(key.into(), req[key].clone());
        }
    }
    match &req["stop"] {
        Value::String(s) => _ = out.insert("stop_sequences".into(), json!([s])),
        Value::Array(a) => _ = out.insert("stop_sequences".into(), Value::Array(a.clone())),
        _ => {}
    }
    if let Some(tools) = req["tools"].as_array()
        && !tools.is_empty()
    {
        let tools: Vec<Value> = tools
            .iter()
            .filter_map(|t| {
                let f = &t["function"];
                let schema = match &f["parameters"] {
                    Value::Object(_) => f["parameters"].clone(),
                    // Anthropic insists on an object schema even for a tool
                    // that takes nothing.
                    _ => json!({"type": "object", "properties": {}}),
                };
                let name = f["name"].as_str()?;
                let mut tool = json!({"name": name, "input_schema": schema});
                if let Some(d) = f["description"].as_str() {
                    tool["description"] = Value::String(d.into());
                }
                Some(tool)
            })
            .collect();
        out.insert("tools".into(), Value::Array(tools));
    }
    match &req["tool_choice"] {
        Value::String(s) => {
            let choice = match s.as_str() {
                "required" => Some(json!({"type": "any"})),
                "none" => Some(json!({"type": "none"})),
                "auto" => Some(json!({"type": "auto"})),
                _ => None,
            };
            if let Some(choice) = choice {
                out.insert("tool_choice".into(), choice);
            }
        }
        Value::Object(o) => {
            if let Some(name) = o["function"]["name"].as_str() {
                out.insert("tool_choice".into(), json!({"type": "tool", "name": name}));
            }
        }
        _ => {}
    }
    Value::Object(out)
}

fn finish_reason(stop: Option<&str>) -> &'static str {
    match stop {
        Some("tool_use") => "tool_calls",
        Some("max_tokens") => "length",
        _ => "stop",
    }
}

fn usage(anthropic: &Value) -> Value {
    let input = anthropic["input_tokens"].as_u64().unwrap_or(0);
    let output = anthropic["output_tokens"].as_u64().unwrap_or(0);
    json!({
        "prompt_tokens": input,
        "completion_tokens": output,
        "total_tokens": input + output,
    })
}

/// Translates a non-streaming Anthropic message into a Chat Completion.
pub fn response_to_openai(msg: &Value, model: &str) -> Value {
    let mut text = String::new();
    let mut reasoning = String::new();
    let mut tool_calls = Vec::new();
    for block in msg["content"].as_array().into_iter().flatten() {
        match block["type"].as_str() {
            Some("text") => text.push_str(block["text"].as_str().unwrap_or_default()),
            Some("thinking") => reasoning.push_str(block["thinking"].as_str().unwrap_or_default()),
            Some("tool_use") => tool_calls.push(json!({
                "index": tool_calls.len(),
                "id": block["id"],
                "type": "function",
                "function": {
                    "name": block["name"],
                    "arguments": block["input"].to_string(),
                },
            })),
            _ => {}
        }
    }
    let mut message = json!({"role": "assistant", "content": text});
    if !reasoning.is_empty() {
        message["reasoning_content"] = Value::String(reasoning);
    }
    if !tool_calls.is_empty() {
        message["tool_calls"] = Value::Array(tool_calls);
    }
    json!({
        "id": msg["id"].as_str().unwrap_or("chatcmpl_proxy"),
        "object": "chat.completion",
        "created": 0,
        "model": model,
        "choices": [{
            "index": 0,
            "message": message,
            "finish_reason": finish_reason(msg["stop_reason"].as_str()),
        }],
        "usage": usage(&msg["usage"]),
    })
}

fn data(chunk: Value) -> Bytes {
    Bytes::from(format!("data: {chunk}\n\n"))
}

/// What has to be remembered between Anthropic events to emit OpenAI chunks:
/// Anthropic numbers every content block, OpenAI numbers only tool calls.
#[derive(Default)]
struct StreamState {
    id: String,
    model: String,
    /// Anthropic block index → OpenAI tool-call index.
    tools: Vec<(u64, usize)>,
    finish: Option<String>,
    input_tokens: u64,
    output_tokens: u64,
}

impl StreamState {
    fn chunk(&self, delta: Value, finish: Option<&str>) -> Bytes {
        data(json!({
            "id": self.id,
            "object": "chat.completion.chunk",
            "created": 0,
            "model": self.model,
            "choices": [{"index": 0, "delta": delta, "finish_reason": finish}],
        }))
    }

    fn handle(&mut self, event: &Value, out: &mut Vec<Bytes>) {
        let index = event["index"].as_u64().unwrap_or(0);
        match event["type"].as_str() {
            Some("message_start") => {
                let msg = &event["message"];
                if let Some(id) = msg["id"].as_str() {
                    self.id = id.to_string();
                }
                self.input_tokens = msg["usage"]["input_tokens"]
                    .as_u64()
                    .unwrap_or(self.input_tokens);
                out.push(self.chunk(json!({"role": "assistant", "content": ""}), None));
            }
            Some("content_block_start") => {
                let block = &event["content_block"];
                if block["type"] == "tool_use" {
                    let tool_index = self.tools.len();
                    self.tools.push((index, tool_index));
                    out.push(self.chunk(
                        json!({"tool_calls": [{
                            "index": tool_index,
                            "id": block["id"],
                            "type": "function",
                            "function": {"name": block["name"], "arguments": ""},
                        }]}),
                        None,
                    ));
                }
            }
            Some("content_block_delta") => {
                let delta = &event["delta"];
                match delta["type"].as_str() {
                    Some("text_delta") => {
                        out.push(self.chunk(json!({"content": delta["text"]}), None))
                    }
                    // Codex reads reasoning from this field; other clients ignore it.
                    Some("thinking_delta") => {
                        out.push(self.chunk(json!({"reasoning_content": delta["thinking"]}), None))
                    }
                    Some("input_json_delta") => {
                        let Some((_, tool_index)) =
                            self.tools.iter().find(|(block, _)| *block == index).copied()
                        else {
                            return;
                        };
                        out.push(self.chunk(
                            json!({"tool_calls": [{
                                "index": tool_index,
                                "function": {"arguments": delta["partial_json"]},
                            }]}),
                            None,
                        ));
                    }
                    _ => {}
                }
            }
            Some("message_delta") => {
                if let Some(stop) = event["delta"]["stop_reason"].as_str() {
                    self.finish = Some(stop.to_string());
                }
                self.output_tokens = event["usage"]["output_tokens"]
                    .as_u64()
                    .unwrap_or(self.output_tokens);
            }
            _ => {}
        }
    }

    /// The final chunk carries the finish reason, then a usage-only chunk as
    /// `stream_options.include_usage` asks for, then the sentinel.
    fn finish(&self, out: &mut Vec<Bytes>) {
        out.push(self.chunk(json!({}), Some(finish_reason(self.finish.as_deref()))));
        out.push(data(json!({
            "id": self.id,
            "object": "chat.completion.chunk",
            "created": 0,
            "model": self.model,
            "choices": [],
            "usage": usage(&json!({
                "input_tokens": self.input_tokens,
                "output_tokens": self.output_tokens,
            })),
        })));
        out.push(Bytes::from_static(b"data: [DONE]\n\n"));
    }
}

/// Converts a stream of Anthropic events into a Chat Completions SSE stream.
pub fn stream_anthropic_to_openai<S, E>(input: S, model: String) -> impl Stream<Item = Bytes>
where
    S: Stream<Item = Result<Value, E>> + Send + 'static,
    E: std::fmt::Display,
{
    async_stream::stream! {
        let mut state = StreamState {
            id: "chatcmpl_proxy".into(),
            model,
            ..Default::default()
        };
        futures::pin_mut!(input);
        while let Some(event) = input.next().await {
            let event = match event {
                Ok(event) => event,
                Err(e) => {
                    yield data(json!({"error": {"type": "api_error", "message": e.to_string()}}));
                    yield Bytes::from_static(b"data: [DONE]\n\n");
                    return;
                }
            };
            let mut out = Vec::new();
            state.handle(&event, &mut out);
            for b in out {
                yield b;
            }
        }
        let mut out = Vec::new();
        state.finish(&mut out);
        for b in out {
            yield b;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn translates_a_request_with_tools_and_a_result() {
        let req = json!({
            "model": "us.anthropic.claude-opus-5-5",
            "max_tokens": 100,
            "stop": "END",
            "messages": [
                {"role": "system", "content": "be brief"},
                {"role": "user", "content": "hi"},
                {"role": "assistant", "content": "", "tool_calls": [
                    {"id": "t1", "type": "function",
                     "function": {"name": "Bash", "arguments": "{\"c\":1}"}}
                ]},
                {"role": "tool", "tool_call_id": "t1", "content": "done"},
            ],
            "tools": [{"type": "function", "function": {
                "name": "Bash", "description": "run", "parameters": {"type": "object"}
            }}],
            "tool_choice": "required",
        });
        let out = request_from_openai(&req);
        assert_eq!(out["system"], "be brief");
        assert_eq!(out["max_tokens"], 100);
        assert_eq!(out["stop_sequences"][0], "END");
        let msgs = out["messages"].as_array().unwrap();
        assert_eq!(msgs.len(), 3);
        assert_eq!(msgs[0]["content"][0]["text"], "hi");
        assert_eq!(msgs[1]["content"][0]["type"], "tool_use");
        assert_eq!(msgs[1]["content"][0]["input"]["c"], 1);
        assert_eq!(msgs[2]["role"], "user");
        assert_eq!(msgs[2]["content"][0]["tool_use_id"], "t1");
        assert_eq!(out["tools"][0]["input_schema"]["type"], "object");
        assert_eq!(out["tool_choice"]["type"], "any");
    }

    #[test]
    fn defaults_max_tokens_and_reads_data_urls() {
        let out = request_from_openai(&json!({
            "model": "m",
            "messages": [{"role": "user", "content": [
                {"type": "text", "text": "look"},
                {"type": "image_url", "image_url": {"url": "data:image/png;base64,AAAA"}},
            ]}],
        }));
        assert_eq!(out["max_tokens"], DEFAULT_MAX_TOKENS);
        let blocks = out["messages"][0]["content"].as_array().unwrap();
        assert_eq!(blocks[1]["source"]["media_type"], "image/png");
        assert_eq!(blocks[1]["source"]["data"], "AAAA");
    }

    #[test]
    fn translates_a_non_streaming_response() {
        let out = response_to_openai(
            &json!({
                "id": "msg_1",
                "content": [
                    {"type": "text", "text": "hello"},
                    {"type": "tool_use", "id": "t1", "name": "Bash", "input": {"c": 1}},
                ],
                "stop_reason": "tool_use",
                "usage": {"input_tokens": 5, "output_tokens": 7},
            }),
            "m",
        );
        let choice = &out["choices"][0];
        assert_eq!(choice["message"]["content"], "hello");
        assert_eq!(
            choice["message"]["tool_calls"][0]["function"]["arguments"],
            "{\"c\":1}"
        );
        assert_eq!(choice["finish_reason"], "tool_calls");
        assert_eq!(out["usage"]["total_tokens"], 12);
    }

    #[tokio::test]
    async fn translates_a_stream() {
        let events = [
            json!({"type": "message_start", "message": {"id": "msg_1", "usage": {"input_tokens": 5}}}),
            json!({"type": "content_block_start", "index": 0,
                   "content_block": {"type": "text", "text": ""}}),
            json!({"type": "content_block_delta", "index": 0,
                   "delta": {"type": "text_delta", "text": "Hel"}}),
            json!({"type": "content_block_start", "index": 1,
                   "content_block": {"type": "tool_use", "id": "t1", "name": "Bash"}}),
            json!({"type": "content_block_delta", "index": 1,
                   "delta": {"type": "input_json_delta", "partial_json": "{\"c\":1}"}}),
            json!({"type": "message_delta", "delta": {"stop_reason": "tool_use"},
                   "usage": {"output_tokens": 7}}),
            json!({"type": "message_stop"}),
        ];
        let input = futures::stream::iter(events.map(Ok::<_, std::io::Error>));
        let out: Vec<Bytes> = stream_anthropic_to_openai(input, "m".into())
            .collect()
            .await;
        let text: String = out
            .iter()
            .map(|b| String::from_utf8_lossy(b).to_string())
            .collect();
        assert!(text.contains(r#""id":"msg_1""#));
        assert!(text.contains(r#""content":"Hel""#));
        assert!(text.contains(r#""name":"Bash""#));
        assert!(text.contains(r#""arguments":"{\"c\":1}""#));
        assert!(text.contains(r#""finish_reason":"tool_calls""#));
        assert!(text.contains(r#""total_tokens":12"#));
        assert!(text.trim_end().ends_with("data: [DONE]"));
    }

    #[tokio::test]
    async fn reports_a_broken_stream_and_closes_it() {
        let input = futures::stream::iter([Err::<Value, _>(std::io::Error::other("boom"))]);
        let out: Vec<Bytes> = stream_anthropic_to_openai(input, "m".into())
            .collect()
            .await;
        let text: String = out
            .iter()
            .map(|b| String::from_utf8_lossy(b).to_string())
            .collect();
        assert!(text.contains("boom"));
        assert!(text.trim_end().ends_with("data: [DONE]"));
    }
}
