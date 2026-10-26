//! OpenAI Chat Completions (`/chat/completions`): Copilot CLI's format, and
//! the one most OpenAI-compatible endpoints serve.

mod stream;

use agent_core::WireApi;
use anyhow::Result;
use bytes::Bytes;
use futures::stream::BoxStream;
use serde_json::{Map, Value, json};

use super::{
    ByteStream, ClientContext, Codec, EventStream, call_arguments, joined_text, new_id,
    tool_as_function,
};
use crate::{
    CHAT_PATH,
    ir::{self, CallKind, Image, Message, Part, Role, Stop, ToolChoice, Usage},
};

pub(super) struct Chat;

/// The text of a message's `content`: a string, or an array of typed parts.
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

/// The parts of a message's `content`.
fn parts_of(content: &Value) -> Vec<Part> {
    match content {
        Value::Array(parts) => parts
            .iter()
            .filter_map(|p| match p["type"].as_str() {
                Some("text") => Some(Part::text(p["text"].as_str().unwrap_or_default())),
                Some("image_url") => {
                    let url = p["image_url"]["url"]
                        .as_str()
                        .or_else(|| p["image_url"].as_str())?;
                    Some(Part::Image(Image::from_url(url)))
                }
                _ => None,
            })
            .collect(),
        other => {
            let text = text_of(other);
            if text.is_empty() {
                Vec::new()
            } else {
                vec![Part::text(text)]
            }
        }
    }
}

/// Appends `parts` as a `role` message, joining the previous message when it
/// has the same role: tool results and the text after them form one turn.
pub(super) fn push(messages: &mut Vec<Message>, role: Role, parts: Vec<Part>) {
    if parts.is_empty() {
        return;
    }
    match messages.last_mut() {
        Some(last) if last.role == role => last.parts.extend(parts),
        _ => messages.push(Message::new(role, parts)),
    }
}

fn reasoning_text(msg: &Value) -> Option<&str> {
    ["reasoning_content", "reasoning", "reasoning_text"]
        .iter()
        .find_map(|k| msg[*k].as_str())
        .filter(|s| !s.is_empty())
}

fn stop_from(finish: Option<&str>) -> Stop {
    match finish {
        Some("length") => Stop::MaxTokens,
        Some("tool_calls" | "function_call") => Stop::ToolUse,
        Some("content_filter") => Stop::Refusal,
        _ => Stop::EndTurn,
    }
}

fn finish_reason(stop: Stop) -> &'static str {
    match stop {
        Stop::ToolUse => "tool_calls",
        Stop::MaxTokens => "length",
        Stop::Refusal => "content_filter",
        Stop::EndTurn | Stop::StopSequence => "stop",
    }
}

/// Reads the counts `usage` has into `into`.
fn read_usage(usage: &Value, into: &mut Usage) {
    if !usage.is_object() {
        return;
    }
    let count = |v: &Value, current: u64| v.as_u64().unwrap_or(current);
    into.input = count(&usage["prompt_tokens"], into.input);
    into.output = count(&usage["completion_tokens"], into.output);
    into.cache_read = count(
        &usage["prompt_tokens_details"]["cached_tokens"],
        into.cache_read,
    );
    into.reasoning = count(
        &usage["completion_tokens_details"]["reasoning_tokens"],
        into.reasoning,
    );
}

fn usage_json(u: Usage) -> Value {
    json!({
        "prompt_tokens": u.input,
        "completion_tokens": u.output,
        "total_tokens": u.input + u.output,
        "prompt_tokens_details": {"cached_tokens": u.cache_read},
        "completion_tokens_details": {"reasoning_tokens": u.reasoning},
    })
}

fn tool_call_json(call: &ir::ToolCall) -> Value {
    json!({
        "id": call.id,
        "type": "function",
        "function": {"name": call.name, "arguments": call_arguments(&call.kind)},
    })
}

fn content_json(parts: &[Part]) -> Option<Value> {
    if parts.is_empty() {
        return None;
    }
    if parts.iter().all(|p| p.as_text().is_some()) {
        return Some(Value::String(joined_text(parts, "\n")));
    }
    Some(Value::Array(
        parts
            .iter()
            .filter_map(|p| match p {
                Part::Text { text, .. } => Some(json!({"type": "text", "text": text})),
                Part::Image(image) => {
                    Some(json!({"type": "image_url", "image_url": {"url": image.url()}}))
                }
                _ => None,
            })
            .collect(),
    ))
}

impl Codec for Chat {
    fn wire(&self) -> WireApi {
        WireApi::ChatCompletions
    }

    fn path(&self) -> &'static str {
        CHAT_PATH
    }

    fn decode_request(&self, req: &Value) -> Result<(ir::Request, ClientContext)> {
        let mut out = ir::Request {
            model: req["model"].as_str().unwrap_or_default().to_string(),
            ..Default::default()
        };
        for msg in req["messages"].as_array().into_iter().flatten() {
            match msg["role"].as_str().unwrap_or("user") {
                "system" | "developer" => {
                    let text = text_of(&msg["content"]);
                    if !text.is_empty() {
                        out.system.push(Part::text(text));
                    }
                }
                "tool" => push(
                    &mut out.messages,
                    Role::User,
                    vec![Part::ToolResult {
                        call_id: msg["tool_call_id"].as_str().unwrap_or_default().into(),
                        content: parts_of(&msg["content"]),
                        is_error: false,
                    }],
                ),
                "assistant" => {
                    let mut parts = Vec::new();
                    let text = text_of(&msg["content"]);
                    if !text.is_empty() {
                        parts.push(Part::text(text));
                    }
                    for call in msg["tool_calls"].as_array().into_iter().flatten() {
                        parts.push(Part::ToolCall(ir::ToolCall {
                            id: call["id"].as_str().unwrap_or_default().into(),
                            name: call["function"]["name"].as_str().unwrap_or_default().into(),
                            kind: CallKind::Function {
                                arguments: call["function"]["arguments"]
                                    .as_str()
                                    .unwrap_or("{}")
                                    .into(),
                            },
                        }));
                    }
                    push(&mut out.messages, Role::Assistant, parts);
                }
                _ => push(&mut out.messages, Role::User, parts_of(&msg["content"])),
            }
        }
        out.max_tokens = ["max_tokens", "max_completion_tokens"]
            .iter()
            .find_map(|k| req[*k].as_u64());
        out.temperature = req["temperature"].as_f64();
        out.top_p = req["top_p"].as_f64();
        out.stop = match &req["stop"] {
            Value::String(s) => vec![s.clone()],
            Value::Array(a) => a
                .iter()
                .filter_map(|s| s.as_str().map(str::to_string))
                .collect(),
            _ => Vec::new(),
        };
        out.stream = req["stream"].as_bool().unwrap_or(false);
        out.parallel_tool_calls = req["parallel_tool_calls"].as_bool();
        if let Some(effort) = req["reasoning_effort"].as_str() {
            out.reasoning = Some(ir::Reasoning {
                effort: Some(effort.into()),
                ..Default::default()
            });
        }
        out.tools = req["tools"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|t| {
                let f = &t["function"];
                Some(ir::Tool {
                    name: f["name"].as_str()?.into(),
                    description: f["description"].as_str().unwrap_or_default().into(),
                    schema: f["parameters"].clone(),
                    kind: ir::ToolKind::Function,
                })
            })
            .collect();
        out.tool_choice = match &req["tool_choice"] {
            Value::String(s) => match s.as_str() {
                "required" => Some(ToolChoice::Any),
                "none" => Some(ToolChoice::None),
                "auto" => Some(ToolChoice::Auto),
                _ => None,
            },
            Value::Object(o) => o["function"]["name"]
                .as_str()
                .map(|name| ToolChoice::Tool(name.into())),
            _ => None,
        };
        Ok((out, ClientContext::default()))
    }

    fn encode_request(&self, r: &ir::Request) -> Value {
        let mut messages = Vec::new();
        for part in &r.system {
            if let Some(text) = part.as_text().filter(|t| !t.is_empty()) {
                messages.push(json!({"role": "system", "content": text}));
            }
        }
        for m in &r.messages {
            match m.role {
                Role::User => {
                    // Tool results must directly follow the assistant's calls.
                    for part in &m.parts {
                        if let Part::ToolResult {
                            call_id,
                            content,
                            is_error,
                        } = part
                        {
                            let mut text = joined_text(content, "\n");
                            if *is_error {
                                text = format!("Error: {text}");
                            }
                            messages.push(
                                json!({"role": "tool", "tool_call_id": call_id, "content": text}),
                            );
                        }
                    }
                    let rest: Vec<Part> = m
                        .parts
                        .iter()
                        .filter(|p| matches!(p, Part::Text { .. } | Part::Image(_)))
                        .cloned()
                        .collect();
                    if let Some(content) = content_json(&rest) {
                        messages.push(json!({"role": "user", "content": content}));
                    }
                }
                Role::Assistant => {
                    let text = joined_text(&m.parts, "");
                    let calls: Vec<Value> = m
                        .parts
                        .iter()
                        .filter_map(|p| match p {
                            Part::ToolCall(call) => Some(tool_call_json(call)),
                            _ => None,
                        })
                        .collect();
                    if text.is_empty() && calls.is_empty() {
                        continue;
                    }
                    let content = if text.is_empty() {
                        Value::Null
                    } else {
                        Value::String(text)
                    };
                    let mut msg = json!({"role": "assistant", "content": content});
                    if !calls.is_empty() {
                        msg["tool_calls"] = Value::Array(calls);
                    }
                    messages.push(msg);
                }
            }
        }

        let mut out = Map::new();
        if let Some(effort) = r.reasoning.as_ref().and_then(|r| r.effort.as_ref()) {
            out.insert("reasoning_effort".into(), json!(effort));
        }
        out.insert("model".into(), json!(r.model));
        out.insert("messages".into(), Value::Array(messages));
        if let Some(max) = r.max_tokens {
            out.insert("max_tokens".into(), json!(max));
        }
        if let Some(t) = r.temperature {
            out.insert("temperature".into(), json!(t));
        }
        if let Some(p) = r.top_p {
            out.insert("top_p".into(), json!(p));
        }
        if !r.stop.is_empty() {
            out.insert("stop".into(), json!(r.stop));
        }
        if r.stream {
            out.insert("stream".into(), json!(true));
            out.insert("stream_options".into(), json!({"include_usage": true}));
        }
        let tools: Vec<Value> = r
            .tools
            .iter()
            .filter_map(tool_as_function)
            .map(|(name, description, parameters)| {
                json!({"type": "function", "function": {
                    "name": name, "description": description, "parameters": parameters,
                }})
            })
            .collect();
        if !tools.is_empty() {
            out.insert("tools".into(), Value::Array(tools));
            if let Some(choice) = &r.tool_choice {
                let choice = match choice {
                    ToolChoice::Auto => json!("auto"),
                    ToolChoice::Any => json!("required"),
                    ToolChoice::None => json!("none"),
                    ToolChoice::Tool(name) => {
                        json!({"type": "function", "function": {"name": name}})
                    }
                };
                out.insert("tool_choice".into(), choice);
            }
            if let Some(parallel) = r.parallel_tool_calls {
                out.insert("parallel_tool_calls".into(), json!(parallel));
            }
        }
        Value::Object(out)
    }

    fn decode_response(&self, resp: &Value) -> Result<ir::Response> {
        let choice = &resp["choices"][0];
        let msg = &choice["message"];
        let mut parts = Vec::new();
        if let Some(text) = reasoning_text(msg) {
            parts.push(Part::Reasoning {
                text: text.into(),
                carrier: None,
            });
        }
        if let Some(text) = msg["content"].as_str().filter(|t| !t.is_empty()) {
            parts.push(Part::text(text));
        }
        for call in msg["tool_calls"].as_array().into_iter().flatten() {
            parts.push(Part::ToolCall(ir::ToolCall {
                id: call["id"]
                    .as_str()
                    .map(str::to_string)
                    .unwrap_or_else(|| new_id("call")),
                name: call["function"]["name"].as_str().unwrap_or_default().into(),
                kind: CallKind::Function {
                    arguments: call["function"]["arguments"]
                        .as_str()
                        .unwrap_or("{}")
                        .into(),
                },
            }));
        }
        let mut usage = Usage::default();
        read_usage(&resp["usage"], &mut usage);
        Ok(ir::Response {
            id: resp["id"].as_str().unwrap_or_default().into(),
            model: resp["model"].as_str().unwrap_or_default().into(),
            parts,
            stop: stop_from(choice["finish_reason"].as_str()),
            usage,
        })
    }

    fn encode_response(&self, resp: &ir::Response, ctx: &ClientContext) -> Value {
        let mut text = String::new();
        let mut reasoning = String::new();
        let mut tool_calls = Vec::new();
        for part in &resp.parts {
            match part {
                Part::Text { text: t, .. } => text.push_str(t),
                Part::Reasoning { text: t, .. } => reasoning.push_str(t),
                Part::ToolCall(call) => {
                    let mut call = tool_call_json(call);
                    call["index"] = json!(tool_calls.len());
                    tool_calls.push(call);
                }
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
            "id": if resp.id.is_empty() { new_id("chatcmpl") } else { resp.id.clone() },
            "object": "chat.completion",
            "created": 0,
            "model": if ctx.model.is_empty() { &resp.model } else { &ctx.model },
            "choices": [{
                "index": 0,
                "message": message,
                "finish_reason": finish_reason(resp.stop),
            }],
            "usage": usage_json(resp.usage),
        })
    }

    fn decode_stream(&self, input: ByteStream) -> EventStream {
        super::decode_with(input, stream::Decoder::default())
    }

    fn encode_stream(&self, events: EventStream, ctx: ClientContext) -> BoxStream<'static, Bytes> {
        super::encode_with(events, stream::Encoder::new(ctx))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_data_urls_and_merges_tool_results_into_one_turn() {
        let (req, _) = Chat
            .decode_request(&json!({
                "model": "m",
                "messages": [
                    {"role": "system", "content": "be brief"},
                    {"role": "user", "content": [
                        {"type": "text", "text": "look"},
                        {"type": "image_url", "image_url": {"url": "data:image/png;base64,AAAA"}},
                    ]},
                    {"role": "assistant", "content": "", "tool_calls": [
                        {"id": "t1", "type": "function", "function": {"name": "Bash", "arguments": "{}"}},
                        {"id": "t2", "type": "function", "function": {"name": "Bash", "arguments": "{}"}},
                    ]},
                    {"role": "tool", "tool_call_id": "t1", "content": "a"},
                    {"role": "tool", "tool_call_id": "t2", "content": "b"},
                ],
                "stop": "END",
            }))
            .unwrap();
        assert_eq!(req.system, [Part::text("be brief")]);
        assert_eq!(req.messages.len(), 3);
        assert_eq!(
            req.messages[0].parts[1],
            Part::Image(Image::Base64 {
                media_type: "image/png".into(),
                data: "AAAA".into()
            })
        );
        assert_eq!(req.messages[2].parts.len(), 2);
        assert_eq!(req.stop, ["END"]);
    }
}
