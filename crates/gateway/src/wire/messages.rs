//! Anthropic Messages (`/v1/messages`): Claude Code's format, and the one
//! Claude models are served on (Copilot, Bedrock).

mod generation;
mod stream;

use agent_core::WireApi;
use anyhow::Result;
use bytes::Bytes;
use futures::stream::BoxStream;
use serde_json::{Map, Value, json};

use super::{
    ByteStream, ClientContext, Codec, EventStream, call_input, carrier_from_signature,
    carrier_to_signature, chat::push, joined_text, new_id, tool_as_function,
};
use crate::{
    MESSAGES_PATH,
    ir::{self, CallKind, Carrier, Image, Part, Role, Stop, ToolChoice, Usage},
};
use generation::{Generation, adaptive_effort, starts_turn, thinking_budget};

pub(super) struct Messages;

fn image_of(source: &Value) -> Option<Image> {
    match source["type"].as_str()? {
        "base64" => Some(Image::Base64 {
            media_type: source["media_type"]
                .as_str()
                .unwrap_or("image/png")
                .to_string(),
            data: source["data"].as_str().unwrap_or_default().to_string(),
        }),
        "url" => Some(Image::Url(source["url"].as_str()?.to_string())),
        _ => None,
    }
}

fn image_block(image: &Image) -> Value {
    match image {
        Image::Base64 { media_type, data } => json!({"type": "image", "source": {
            "type": "base64", "media_type": media_type, "data": data,
        }}),
        Image::Url(url) => json!({"type": "image", "source": {"type": "url", "url": url}}),
    }
}

/// The parts of a message's `content`: a string, or an array of blocks.
fn parts_of(content: &Value) -> Vec<Part> {
    let blocks = match content {
        Value::String(s) if !s.is_empty() => return vec![Part::text(s.as_str())],
        Value::Array(blocks) => blocks,
        _ => return Vec::new(),
    };
    blocks.iter().filter_map(part_of).collect()
}

fn part_of(block: &Value) -> Option<Part> {
    let str_of = |key: &str| block[key].as_str().unwrap_or_default().to_string();
    Some(match block["type"].as_str()? {
        "text" => Part::Text {
            text: str_of("text"),
            cache: block["cache_control"].is_object(),
        },
        "image" => Part::Image(image_of(&block["source"])?),
        "tool_use" => Part::ToolCall(ir::ToolCall {
            id: str_of("id"),
            name: str_of("name"),
            kind: CallKind::Function {
                arguments: block["input"].to_string(),
            },
        }),
        "tool_result" => Part::ToolResult {
            call_id: str_of("tool_use_id"),
            content: parts_of(&block["content"]),
            is_error: block["is_error"].as_bool() == Some(true),
        },
        "thinking" => Part::Reasoning {
            text: str_of("thinking"),
            carrier: carrier_from_signature(&str_of("signature")),
        },
        "redacted_thinking" => Part::Reasoning {
            text: String::new(),
            carrier: Some(Carrier::AnthropicRedacted(str_of("data"))),
        },
        _ => return None,
    })
}

/// The block for `part`; `None` for what Anthropic can't take: empty text,
/// and reasoning another vendor signed (or nobody did).
fn block_of(part: &Part) -> Option<Value> {
    Some(match part {
        Part::Text { text, cache } => {
            if text.is_empty() {
                return None;
            }
            let mut block = json!({"type": "text", "text": text});
            if *cache {
                block["cache_control"] = json!({"type": "ephemeral"});
            }
            block
        }
        Part::Image(image) => image_block(image),
        Part::ToolCall(call) => json!({
            "type": "tool_use", "id": call.id, "name": call.name, "input": call_input(&call.kind),
        }),
        Part::ToolResult {
            call_id,
            content,
            is_error,
        } => {
            let content = if content.iter().all(|p| p.as_text().is_some()) {
                Value::String(joined_text(content, "\n"))
            } else {
                Value::Array(content.iter().filter_map(block_of).collect())
            };
            let mut block =
                json!({"type": "tool_result", "tool_use_id": call_id, "content": content});
            if *is_error {
                block["is_error"] = json!(true);
            }
            block
        }
        Part::Reasoning {
            text,
            carrier: Some(Carrier::AnthropicSignature(signature)),
        } => json!({"type": "thinking", "thinking": text, "signature": signature}),
        Part::Reasoning {
            carrier: Some(Carrier::AnthropicRedacted(data)),
            ..
        } => json!({"type": "redacted_thinking", "data": data}),
        Part::Reasoning { .. } => return None,
    })
}

/// The block a client sees for an answer's `part`, with reasoning another
/// vendor signed carried in the signature so it can come back.
fn answer_block(part: &Part) -> Option<Value> {
    match part {
        Part::Reasoning {
            text,
            carrier: Some(carrier @ Carrier::OpenAiEncrypted { .. }),
        } => Some(json!({
            "type": "thinking", "thinking": text, "signature": carrier_to_signature(carrier),
        })),
        other => block_of(other),
    }
}

fn is_thinking(block: &Value) -> bool {
    matches!(
        block["type"].as_str(),
        Some("thinking" | "redacted_thinking")
    )
}

/// Marks the end of `message` as a prompt-cache breakpoint.
fn cache_breakpoint(message: &mut Value) {
    if let Some(last) = message["content"].as_array_mut().and_then(|c| c.last_mut()) {
        last["cache_control"] = json!({"type": "ephemeral"});
    }
}

fn stop_from(reason: Option<&str>) -> Stop {
    match reason {
        Some("tool_use") => Stop::ToolUse,
        Some("max_tokens") => Stop::MaxTokens,
        Some("stop_sequence") => Stop::StopSequence,
        Some("refusal") => Stop::Refusal,
        _ => Stop::EndTurn,
    }
}

fn stop_reason(stop: Stop) -> &'static str {
    match stop {
        Stop::EndTurn => "end_turn",
        Stop::ToolUse => "tool_use",
        Stop::MaxTokens => "max_tokens",
        Stop::StopSequence => "stop_sequence",
        Stop::Refusal => "refusal",
    }
}

/// Reads the counts `usage` has into `into`. Anthropic counts cached input
/// apart from `input_tokens`.
fn read_usage(usage: &Value, into: &mut Usage) {
    let count = |key: &str| usage[key].as_u64();
    if let Some(input) = count("input_tokens") {
        let read = count("cache_read_input_tokens").unwrap_or(0);
        let write = count("cache_creation_input_tokens").unwrap_or(0);
        into.input = input + read + write;
        into.cache_read = read;
        into.cache_write = write;
    }
    if let Some(output) = count("output_tokens") {
        into.output = output;
    }
}

fn usage_json(u: Usage) -> Value {
    json!({
        "input_tokens": u.input.saturating_sub(u.cache_read + u.cache_write),
        "output_tokens": u.output,
        "cache_read_input_tokens": u.cache_read,
        "cache_creation_input_tokens": u.cache_write,
    })
}

/// Status of an Anthropic error `type`: the inverse of [`crate::error_type`].
fn error_status(kind: Option<&str>) -> u16 {
    match kind {
        Some("invalid_request_error") => 400,
        Some("authentication_error") => 401,
        Some("permission_error") => 403,
        Some("not_found_error") => 404,
        Some("request_too_large") => 413,
        Some("rate_limit_error") => 429,
        Some("overloaded_error") => 529,
        _ => 500,
    }
}

impl Codec for Messages {
    fn wire(&self) -> WireApi {
        WireApi::Messages
    }

    fn path(&self) -> &'static str {
        MESSAGES_PATH
    }

    fn decode_request(&self, req: &Value) -> Result<(ir::Request, ClientContext)> {
        let mut out = ir::Request {
            model: req["model"].as_str().unwrap_or_default().to_string(),
            system: parts_of(&req["system"]),
            ..Default::default()
        };
        for msg in req["messages"].as_array().into_iter().flatten() {
            let role = match msg["role"].as_str() {
                Some("assistant") => Role::Assistant,
                _ => Role::User,
            };
            push(&mut out.messages, role, parts_of(&msg["content"]));
        }
        out.tools = req["tools"]
            .as_array()
            .into_iter()
            .flatten()
            // Tools without a schema are the server's own (web search...).
            .filter(|t| t["input_schema"].is_object())
            .map(|t| ir::Tool {
                name: t["name"].as_str().unwrap_or_default().into(),
                description: t["description"].as_str().unwrap_or_default().into(),
                schema: t["input_schema"].clone(),
                kind: ir::ToolKind::Function,
            })
            .collect();
        let choice = &req["tool_choice"];
        out.tool_choice = match choice["type"].as_str() {
            Some("auto") => Some(ToolChoice::Auto),
            Some("any") => Some(ToolChoice::Any),
            Some("none") => Some(ToolChoice::None),
            Some("tool") => choice["name"]
                .as_str()
                .map(|name| ToolChoice::Tool(name.into())),
            _ => None,
        };
        if choice["disable_parallel_tool_use"] == true {
            out.parallel_tool_calls = Some(false);
        }
        out.max_tokens = req["max_tokens"].as_u64();
        out.temperature = req["temperature"].as_f64();
        out.top_p = req["top_p"].as_f64();
        out.stop = req["stop_sequences"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|s| s.as_str().map(str::to_string))
            .collect();
        out.stream = req["stream"].as_bool().unwrap_or(false);
        let effort = req["output_config"]["effort"].as_str().map(str::to_string);
        let budget = (req["thinking"]["type"] == "enabled")
            .then(|| req["thinking"]["budget_tokens"].as_u64())
            .flatten();
        if effort.is_some() || budget.is_some() {
            out.reasoning = Some(ir::Reasoning {
                effort,
                budget,
                summary: false,
            });
        }
        Ok((out, ClientContext::default()))
    }

    /// Fills in what a Claude model needs and an OpenAI client doesn't send,
    /// by the model's [`Generation`].
    fn encode_request(&self, r: &ir::Request) -> Value {
        let mut messages: Vec<Value> = Vec::new();
        for m in &r.messages {
            let (role, mut blocks) = match m.role {
                Role::User => (
                    "user",
                    m.parts.iter().filter_map(block_of).collect::<Vec<_>>(),
                ),
                Role::Assistant => (
                    "assistant",
                    m.parts.iter().filter_map(block_of).collect::<Vec<_>>(),
                ),
            };
            // Tool results come first in the turn after the calls.
            blocks.sort_by_key(|b| b["type"] != "tool_result");
            if blocks.is_empty() {
                continue;
            }
            match messages.last_mut() {
                Some(last) if last["role"] == role => {
                    if let Some(content) = last["content"].as_array_mut() {
                        content.extend(blocks);
                    }
                }
                _ => messages.push(json!({"role": role, "content": blocks})),
            }
        }

        let generation = Generation::of(&r.model);
        let caches = generation.caches(&r.model);
        let marked = r
            .system
            .iter()
            .chain(r.messages.iter().flat_map(|m| &m.parts))
            .any(|p| matches!(p, Part::Text { cache: true, .. }));
        if !caches {
            for block in messages
                .iter_mut()
                .filter_map(|m| m["content"].as_array_mut())
                .flatten()
            {
                block.as_object_mut().map(|b| b.remove("cache_control"));
            }
        } else if !marked {
            // An agent resends its whole conversation every turn: cache up
            // to the end of this request, and up to the user's previous
            // message so the next request finds this one's prefix.
            let users: Vec<usize> = messages
                .iter()
                .enumerate()
                .filter(|(_, m)| m["role"] == "user")
                .map(|(i, _)| i)
                .collect();
            let previous = users.iter().rev().nth(1).copied();
            if let Some(last) = messages.last_mut() {
                cache_breakpoint(last);
            }
            if let Some(i) = previous.filter(|i| *i + 1 != messages.len()) {
                cache_breakpoint(&mut messages[i]);
            }
        }
        let new_turn = starts_turn(&messages);
        // A tool loop can keep thinking when the model's signed thinking
        // came back with the calls.
        let signed = messages
            .iter()
            .rev()
            .find(|m| m["role"] == "assistant")
            .and_then(|m| m["content"].get(0))
            .is_some_and(is_thinking);

        let mut out = Map::new();
        out.insert("model".into(), json!(r.model));
        let system = joined_text(&r.system, "\n");
        if !system.is_empty() {
            let mut block = json!({"type": "text", "text": system});
            let system_marked = r
                .system
                .iter()
                .any(|p| matches!(p, Part::Text { cache: true, .. }));
            if caches && (!marked || system_marked) {
                block["cache_control"] = json!({"type": "ephemeral"});
            }
            out.insert("system".into(), json!([block]));
        }
        let mut max_tokens = r
            .max_tokens
            .unwrap_or_else(|| generation.default_max_tokens());
        if r.stream {
            out.insert("stream".into(), json!(true));
        }
        if !r.stop.is_empty() {
            out.insert("stop_sequences".into(), json!(r.stop));
        }
        let tools: Vec<Value> = r
            .tools
            .iter()
            .filter_map(tool_as_function)
            .map(|(name, description, schema)| {
                let mut tool = json!({"name": name, "input_schema": schema});
                if !description.is_empty() {
                    tool["description"] = Value::String(description);
                }
                tool
            })
            .collect();
        let has_tools = !tools.is_empty();
        if has_tools {
            out.insert("tools".into(), Value::Array(tools));
        }
        let mut tool_choice = r.tool_choice.as_ref().map(|c| match c {
            ToolChoice::Auto => json!({"type": "auto"}),
            ToolChoice::Any => json!({"type": "any"}),
            ToolChoice::None => json!({"type": "none"}),
            ToolChoice::Tool(name) => json!({"type": "tool", "name": name}),
        });
        let forced = tool_choice
            .as_ref()
            .is_some_and(|c| c["type"] == "any" || c["type"] == "tool");
        // The adaptive models reject forced tool use; the tools stay offered.
        if forced && generation.adaptive() {
            tool_choice = Some(json!({"type": "auto"}));
        }
        if r.parallel_tool_calls == Some(false) && has_tools {
            let choice = tool_choice.get_or_insert_with(|| json!({"type": "auto"}));
            if choice["type"] != "none" {
                choice["disable_parallel_tool_use"] = Value::Bool(true);
            }
        }
        if let Some(choice) = tool_choice {
            out.insert("tool_choice".into(), choice);
        }

        let reasoning = r.reasoning.as_ref();
        let effort = reasoning.and_then(|r| r.effort.as_deref());
        // Sampling parameters don't mix with thinking, and the adaptive
        // models reject them (or both together) whether or not they think.
        let mut sampling = !generation.adaptive();
        let mut thinking = false;
        if generation.adaptive() {
            if let Some(effort) = effort.and_then(|e| adaptive_effort(e, generation)) {
                out.insert("thinking".into(), json!({"type": "adaptive"}));
                out.insert("output_config".into(), json!({"effort": effort}));
                thinking = true;
            }
        } else if !generation.before_extended_thinking()
            && (new_turn || signed)
            && !forced
            && let Some(budget) = reasoning
                .and_then(|r| r.budget)
                .or_else(|| effort.and_then(thinking_budget))
        {
            out.insert(
                "thinking".into(),
                json!({"type": "enabled", "budget_tokens": budget}),
            );
            max_tokens = max_tokens.max(budget + 4096);
            sampling = false;
            thinking = true;
        }
        if !thinking {
            for m in &mut messages {
                if let Some(content) = m["content"].as_array_mut() {
                    content.retain(|b| !is_thinking(b));
                }
            }
            messages.retain(|m| m["content"].as_array().is_some_and(|c| !c.is_empty()));
        }
        out.insert("messages".into(), Value::Array(messages));
        out.insert("max_tokens".into(), json!(max_tokens));
        if sampling {
            // Never both: newer models refuse `temperature` with `top_p`.
            if let Some(t) = r.temperature {
                out.insert("temperature".into(), json!(t));
            } else if let Some(p) = r.top_p {
                out.insert("top_p".into(), json!(p));
            }
        }
        Value::Object(out)
    }

    fn decode_response(&self, msg: &Value) -> Result<ir::Response> {
        let mut usage = Usage::default();
        read_usage(&msg["usage"], &mut usage);
        Ok(ir::Response {
            id: msg["id"].as_str().unwrap_or_default().into(),
            model: msg["model"].as_str().unwrap_or_default().into(),
            parts: parts_of(&msg["content"]),
            stop: stop_from(msg["stop_reason"].as_str()),
            usage,
        })
    }

    fn encode_response(&self, resp: &ir::Response, ctx: &ClientContext) -> Value {
        let content: Vec<Value> = resp.parts.iter().filter_map(answer_block).collect();
        json!({
            "id": if resp.id.is_empty() { new_id("msg") } else { resp.id.clone() },
            "type": "message",
            "role": "assistant",
            "model": if ctx.model.is_empty() { &resp.model } else { &ctx.model },
            "content": content,
            "stop_reason": stop_reason(resp.stop),
            "stop_sequence": null,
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
