//! OpenAI Responses (`/responses`): Codex's format, and the one OpenAI's
//! newest models are served on.

mod stream;

use std::collections::{HashMap, HashSet};

use anyhow::Result;
use bytes::Bytes;
use futures::stream::BoxStream;
use serde_json::{Map, Value, json};

use super::{
    ByteStream, ClientContext, Codec, EventStream, LOCAL_SHELL, carrier_from_encrypted,
    carrier_to_encrypted, chat::push, client_call, joined_text, namespaced_name, new_id,
};
use crate::{
    RESPONSES_PATH,
    ir::{self, CallKind, Carrier, Image, Part, Role, Stop, ToolChoice, ToolKind, Usage},
};

pub(super) struct Responses;

/// The text of an item's content or a tool's output, whatever its shape.
fn text_of(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Array(parts) => parts
            .iter()
            .filter_map(|p| p["text"].as_str().or_else(|| p.as_str()))
            .collect::<Vec<_>>()
            .join("\n"),
        Value::Null => String::new(),
        Value::Object(o) => o
            .get("content")
            .map(text_of)
            .or_else(|| o.get("text").and_then(Value::as_str).map(str::to_string))
            .unwrap_or_else(|| v.to_string()),
        other => other.to_string(),
    }
}

/// The parts of a message's or a tool output's content.
fn parts_of(content: &Value) -> Vec<Part> {
    let Value::Array(items) = content else {
        let text = text_of(content);
        return if text.is_empty() {
            Vec::new()
        } else {
            vec![Part::text(text)]
        };
    };
    items
        .iter()
        .filter_map(|p| match p["type"].as_str() {
            Some("input_text" | "output_text" | "text") => {
                Some(Part::text(p["text"].as_str().unwrap_or_default()))
            }
            Some("input_image") => {
                let url = p["image_url"]
                    .as_str()
                    .or_else(|| p["image_url"]["url"].as_str())?;
                Some(Part::Image(Image::from_url(url)))
            }
            _ => p.as_str().map(Part::text),
        })
        .collect()
}

/// A reasoning item's text: its summary, or its full text where given.
fn reasoning_text(item: &Value) -> String {
    let texts = |key: &str| -> Vec<&str> {
        item[key]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|p| p["text"].as_str())
            .collect()
    };
    let summary = texts("summary");
    if summary.is_empty() {
        texts("content").join("\n\n")
    } else {
        summary.join("\n\n")
    }
}

/// The call an output or input item makes, if it makes one.
fn call_of(item: &Value) -> Option<ir::ToolCall> {
    let str_of = |key: &str| item[key].as_str().unwrap_or_default().to_string();
    let (name, kind) = match item["type"].as_str()? {
        "function_call" => (
            str_of("name"),
            CallKind::Function {
                arguments: item["arguments"].as_str().unwrap_or("{}").into(),
            },
        ),
        "custom_tool_call" => (
            str_of("name"),
            CallKind::Custom {
                input: str_of("input"),
            },
        ),
        "local_shell_call" => {
            let action = &item["action"];
            (
                LOCAL_SHELL.to_string(),
                CallKind::LocalShell {
                    command: action["command"].clone(),
                    workdir: action["working_directory"].clone(),
                    timeout_ms: action["timeout_ms"].clone(),
                },
            )
        }
        _ => return None,
    };
    let id = item["call_id"]
        .as_str()
        .or_else(|| item["id"].as_str())
        .map(str::to_string)
        .unwrap_or_else(|| new_id("call"));
    Some(ir::ToolCall { id, name, kind })
}

fn reasoning_of(item: &Value) -> Part {
    Part::Reasoning {
        text: reasoning_text(item),
        carrier: item["encrypted_content"]
            .as_str()
            .and_then(|c| carrier_from_encrypted(item["id"].as_str().unwrap_or_default(), c)),
    }
}

fn message_item(id: &str, text: &str) -> Value {
    json!({
        "type": "message", "id": id, "role": "assistant", "status": "completed",
        "content": [{"type": "output_text", "text": text, "annotations": []}],
    })
}

/// The reasoning item for an answer: its id is the upstream's when the
/// upstream was OpenAI, so the item can come back as it was.
fn reasoning_item(text: &str, carrier: Option<&Carrier>) -> Value {
    let id = match carrier {
        Some(Carrier::OpenAiEncrypted { id, .. }) if !id.is_empty() => id.clone(),
        _ => new_id("rs"),
    };
    let summary = if text.is_empty() {
        json!([])
    } else {
        json!([{"type": "summary_text", "text": text}])
    };
    let mut item = json!({"type": "reasoning", "id": id, "summary": summary});
    if let Some(carrier) = carrier {
        item["encrypted_content"] = json!(carrier_to_encrypted(carrier));
    }
    item
}

/// The item a client sees for `call`, as the tool it offered.
fn tool_item(call: &ir::ToolCall, ctx: &ClientContext) -> Value {
    let id = new_id("fc");
    match client_call(&call.name, call.kind.clone(), ctx) {
        CallKind::Function { arguments } => {
            let mut item = json!({
                "type": "function_call", "id": id, "call_id": call.id,
                "name": call.name, "arguments": arguments, "status": "completed",
            });
            if let Some((namespace, name)) = ctx.namespaced.get(&call.name) {
                item["namespace"] = json!(namespace);
                item["name"] = json!(name);
            }
            item
        }
        CallKind::Custom { input } => json!({
            "type": "custom_tool_call", "id": id, "call_id": call.id,
            "name": call.name, "input": input, "status": "completed",
        }),
        CallKind::LocalShell {
            command,
            workdir,
            timeout_ms,
        } => json!({
            "type": "local_shell_call", "id": id, "call_id": call.id, "status": "completed",
            "action": {
                "type": "exec",
                "command": command,
                "working_directory": workdir,
                "timeout_ms": timeout_ms,
                "env": {},
            },
        }),
    }
}

fn read_usage(usage: &Value, into: &mut Usage) {
    if !usage.is_object() {
        return;
    }
    let count = |v: &Value, current: u64| v.as_u64().unwrap_or(current);
    into.input = count(&usage["input_tokens"], into.input);
    into.output = count(&usage["output_tokens"], into.output);
    into.cache_read = count(
        &usage["input_tokens_details"]["cached_tokens"],
        into.cache_read,
    );
    into.reasoning = count(
        &usage["output_tokens_details"]["reasoning_tokens"],
        into.reasoning,
    );
}

fn usage_json(u: Usage) -> Value {
    json!({
        "input_tokens": u.input,
        "input_tokens_details": {"cached_tokens": u.cache_read},
        "output_tokens": u.output,
        "output_tokens_details": {"reasoning_tokens": u.reasoning},
        "total_tokens": u.input + u.output,
    })
}

fn response_object(
    id: &str,
    model: &str,
    status: &str,
    output: Vec<Value>,
    usage: Option<Usage>,
) -> Value {
    let created = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or_default();
    json!({
        "id": id, "object": "response", "created_at": created, "status": status,
        "model": model, "output": output,
        "usage": usage.map(usage_json),
    })
}

/// How a finished response stopped: on its calls, or where it was cut off.
fn stop_of(resp: &Value, called: bool) -> Stop {
    if resp["status"] == "incomplete" {
        return match resp["incomplete_details"]["reason"].as_str() {
            Some("content_filter") => Stop::Refusal,
            _ => Stop::MaxTokens,
        };
    }
    if called { Stop::ToolUse } else { Stop::EndTurn }
}

/// A request's tools, with each `namespace` tool's functions under flat
/// names, and the instructions of those namespaces, which their functions
/// would otherwise lose.
///
/// The other tools keep their names, so a function can't take one of them
/// or another function's (`namespaced_name`). A function marked
/// `defer_loading` is offered up front like the rest: the tool search that
/// would load it later doesn't cross the gateway, so leaving it out would
/// lose it. (Codex 0.167 sends neither to a custom provider.)
fn tools_of(tools: &[Value], ctx: &mut ClientContext) -> (Vec<ir::Tool>, Option<String>) {
    let plain: Vec<Option<ir::Tool>> = tools
        .iter()
        .map(|t| {
            if t["type"] == "namespace" {
                None
            } else {
                tool_of(t, ctx)
            }
        })
        .collect();
    let mut taken: HashSet<String> = plain.iter().flatten().map(|t| t.name.clone()).collect();
    let mut out = Vec::new();
    let mut groups = Vec::new();
    for (tool, plain) in tools.iter().zip(plain) {
        if let Some(plain) = plain {
            out.push(plain);
            continue;
        }
        let Some(namespace) = tool["name"]
            .as_str()
            .filter(|_| tool["type"] == "namespace")
        else {
            continue;
        };
        let mut names = Vec::new();
        for t in tool["tools"].as_array().into_iter().flatten() {
            let Some(inner) = t["name"].as_str().filter(|_| t["type"] == "function") else {
                continue;
            };
            let Some(name) = namespaced_name(namespace, inner, &taken) else {
                tracing::warn!("no free name for {namespace}.{inner}; not offered");
                continue;
            };
            taken.insert(name.clone());
            ctx.namespaced
                .insert(name.clone(), (namespace.to_string(), inner.to_string()));
            names.push(format!("`{name}`"));
            out.push(ir::Tool {
                name,
                description: t["description"].as_str().unwrap_or_default().to_string(),
                schema: t["parameters"].clone(),
                kind: ToolKind::Function,
            });
        }
        if let Some(description) = tool["description"].as_str().map(str::trim)
            && !description.is_empty()
            && !names.is_empty()
        {
            groups.push(format!(
                "## {namespace}\n\nFor the tools {}:\n\n{description}",
                names.join(", ")
            ));
        }
    }
    let groups = (!groups.is_empty()).then(|| format!("# Tool groups\n\n{}", groups.join("\n\n")));
    (out, groups)
}

fn tool_of(tool: &Value, ctx: &mut ClientContext) -> Option<ir::Tool> {
    let name = || tool["name"].as_str().unwrap_or_default().to_string();
    let description = tool["description"].as_str().unwrap_or_default().to_string();
    Some(match tool["type"].as_str()? {
        "function" => ir::Tool {
            name: tool["name"].as_str()?.into(),
            description,
            schema: tool["parameters"].clone(),
            kind: ToolKind::Function,
        },
        "custom" => {
            let name = tool["name"].as_str()?.to_string();
            ctx.custom_tools.insert(name.clone());
            ir::Tool {
                name,
                description,
                schema: Value::Null,
                kind: ToolKind::Custom {
                    format: Some(tool["format"].clone()).filter(|f| f.is_object()),
                },
            }
        }
        "local_shell" => {
            ctx.local_shell = true;
            ir::Tool {
                name: LOCAL_SHELL.into(),
                description,
                schema: Value::Null,
                kind: ToolKind::LocalShell,
            }
        }
        kind if kind.starts_with("web_search") => ir::Tool {
            name: name(),
            description,
            schema: Value::Null,
            kind: ToolKind::WebSearch,
        },
        _ => return None,
    })
}

fn tool_json(tool: &ir::Tool) -> Value {
    match &tool.kind {
        ToolKind::Function => json!({
            "type": "function", "name": tool.name, "description": tool.description,
            "parameters": if tool.schema.is_object() {
                tool.schema.clone()
            } else {
                json!({"type": "object", "properties": {}})
            },
        }),
        ToolKind::Custom { format } => {
            let mut t =
                json!({"type": "custom", "name": tool.name, "description": tool.description});
            if let Some(format) = format {
                t["format"] = format.clone();
            }
            t
        }
        ToolKind::LocalShell => json!({"type": "local_shell"}),
        ToolKind::WebSearch => json!({"type": "web_search"}),
    }
}

/// A tool output's `output`: a string, or content items when it has images.
fn output_json(content: &[Part], is_error: bool) -> Value {
    if content.iter().all(|p| p.as_text().is_some()) {
        let text = joined_text(content, "\n");
        return Value::String(if is_error {
            format!("Error: {text}")
        } else {
            text
        });
    }
    Value::Array(
        content
            .iter()
            .filter_map(|p| match p {
                Part::Text { text, .. } => Some(json!({"type": "input_text", "text": text})),
                Part::Image(image) => {
                    Some(json!({"type": "input_image", "image_url": image.url()}))
                }
                _ => None,
            })
            .collect(),
    )
}

impl Codec for Responses {
    fn path(&self) -> &'static str {
        RESPONSES_PATH
    }

    fn decode_request(&self, req: &Value) -> Result<(ir::Request, ClientContext)> {
        let mut ctx = ClientContext::default();
        let mut out = ir::Request {
            model: req["model"].as_str().unwrap_or_default().to_string(),
            ..Default::default()
        };
        if let Some(instructions) = req["instructions"].as_str().filter(|i| !i.is_empty()) {
            out.system.push(Part::text(instructions));
        }
        let tools = req["tools"]
            .as_array()
            .map(Vec::as_slice)
            .unwrap_or_default();
        let (tools, groups) = tools_of(tools, &mut ctx);
        out.tools = tools;
        out.system.extend(groups.map(Part::text));
        match &req["input"] {
            Value::String(s) => push(&mut out.messages, Role::User, vec![Part::text(s.as_str())]),
            Value::Array(items) => {
                for item in items {
                    let kind = item["type"]
                        .as_str()
                        .unwrap_or(if item["role"].is_string() {
                            "message"
                        } else {
                            ""
                        });
                    match kind {
                        "message" => {
                            let parts = parts_of(&item["content"]);
                            match item["role"].as_str() {
                                Some("developer" | "system") => out.system.extend(parts),
                                Some("assistant") => {
                                    push(&mut out.messages, Role::Assistant, parts)
                                }
                                _ => push(&mut out.messages, Role::User, parts),
                            }
                        }
                        "reasoning" => {
                            push(&mut out.messages, Role::Assistant, vec![reasoning_of(item)])
                        }
                        "function_call_output"
                        | "custom_tool_call_output"
                        | "local_shell_call_output" => push(
                            &mut out.messages,
                            Role::User,
                            vec![Part::ToolResult {
                                call_id: item["call_id"].as_str().unwrap_or_default().into(),
                                content: parts_of(&item["output"]),
                                is_error: false,
                            }],
                        ),
                        _ => {
                            if let Some(mut call) = call_of(item) {
                                // Codex replays calls of namespaced functions
                                // with their namespace: they go upstream
                                // under the flat name they were offered as.
                                if let Some(namespace) = item["namespace"].as_str() {
                                    call.name = ctx.flat_name(namespace, &call.name);
                                }
                                push(
                                    &mut out.messages,
                                    Role::Assistant,
                                    vec![Part::ToolCall(call)],
                                );
                            }
                        }
                    }
                }
            }
            _ => {}
        }
        out.max_tokens = req["max_output_tokens"].as_u64();
        out.temperature = req["temperature"].as_f64();
        out.top_p = req["top_p"].as_f64();
        out.stream = req["stream"].as_bool().unwrap_or(false);
        out.parallel_tool_calls = req["parallel_tool_calls"].as_bool();
        let reasoning = &req["reasoning"];
        if reasoning.is_object() {
            out.reasoning = Some(ir::Reasoning {
                effort: reasoning["effort"].as_str().map(str::to_string),
                budget: None,
                summary: !reasoning["summary"].is_null(),
            });
        }
        out.tool_choice = match &req["tool_choice"] {
            Value::String(s) => match s.as_str() {
                "auto" => Some(ToolChoice::Auto),
                "required" => Some(ToolChoice::Any),
                "none" => Some(ToolChoice::None),
                _ => None,
            },
            Value::Object(o) => o.get("name").and_then(Value::as_str).map(|name| {
                ToolChoice::Tool(match o.get("namespace").and_then(Value::as_str) {
                    Some(namespace) => ctx.flat_name(namespace, name),
                    None => name.into(),
                })
            }),
            _ => None,
        };
        Ok((out, ctx))
    }

    fn encode_request(&self, r: &ir::Request) -> Value {
        let mut input = Vec::new();
        // What each call was, so its output goes back as the right item.
        let mut calls: HashMap<&str, &CallKind> = HashMap::new();
        for m in &r.messages {
            match m.role {
                Role::User => {
                    let mut content = Vec::new();
                    for part in &m.parts {
                        match part {
                            Part::ToolResult {
                                call_id,
                                content: result,
                                is_error,
                            } => {
                                let kind = match calls.get(call_id.as_str()) {
                                    Some(CallKind::Custom { .. }) => "custom_tool_call_output",
                                    Some(CallKind::LocalShell { .. }) => "local_shell_call_output",
                                    _ => "function_call_output",
                                };
                                input.push(json!({
                                    "type": kind, "call_id": call_id,
                                    "output": output_json(result, *is_error),
                                }));
                            }
                            Part::Text { text, .. } if !text.is_empty() => {
                                content.push(json!({"type": "input_text", "text": text}))
                            }
                            Part::Image(image) => content
                                .push(json!({"type": "input_image", "image_url": image.url()})),
                            _ => {}
                        }
                    }
                    if !content.is_empty() {
                        input.push(json!({"type": "message", "role": "user", "content": content}));
                    }
                }
                Role::Assistant => {
                    for part in &m.parts {
                        match part {
                            Part::Text { text, .. } if !text.is_empty() => input.push(json!({
                                "type": "message", "role": "assistant",
                                "content": [{"type": "output_text", "text": text}],
                            })),
                            Part::Reasoning {
                                text,
                                carrier: Some(Carrier::OpenAiEncrypted { id, content }),
                            } => {
                                let summary = if text.is_empty() {
                                    json!([])
                                } else {
                                    json!([{"type": "summary_text", "text": text}])
                                };
                                input.push(json!({
                                    "type": "reasoning", "id": id, "summary": summary,
                                    "encrypted_content": content,
                                }));
                            }
                            Part::ToolCall(call) => {
                                calls.insert(&call.id, &call.kind);
                                input.push(match &call.kind {
                                    CallKind::Function { arguments } => json!({
                                        "type": "function_call", "call_id": call.id,
                                        "name": call.name, "arguments": arguments,
                                    }),
                                    CallKind::Custom { input } => json!({
                                        "type": "custom_tool_call", "call_id": call.id,
                                        "name": call.name, "input": input,
                                    }),
                                    CallKind::LocalShell {
                                        command,
                                        workdir,
                                        timeout_ms,
                                    } => json!({
                                        "type": "local_shell_call", "call_id": call.id,
                                        "status": "completed",
                                        "action": {
                                            "type": "exec", "command": command,
                                            "working_directory": workdir,
                                            "timeout_ms": timeout_ms, "env": {},
                                        },
                                    }),
                                });
                            }
                            _ => {}
                        }
                    }
                }
            }
        }

        let mut out = Map::new();
        out.insert("model".into(), json!(r.model));
        let instructions = joined_text(&r.system, "\n\n");
        if !instructions.is_empty() {
            out.insert("instructions".into(), json!(instructions));
        }
        out.insert("input".into(), Value::Array(input));
        if r.stream {
            out.insert("stream".into(), json!(true));
        }
        // Nothing is kept upstream; the reasoning comes back encrypted
        // instead, to be sent with the next request.
        out.insert("store".into(), json!(false));
        out.insert("include".into(), json!(["reasoning.encrypted_content"]));
        if let Some(max) = r.max_tokens {
            out.insert("max_output_tokens".into(), json!(max));
        }
        if let Some(t) = r.temperature {
            out.insert("temperature".into(), json!(t));
        }
        if let Some(p) = r.top_p {
            out.insert("top_p".into(), json!(p));
        }
        if let Some(reasoning) = &r.reasoning {
            let mut v = json!({"summary": "auto"});
            if let Some(effort) = &reasoning.effort {
                v["effort"] = json!(effort);
            }
            out.insert("reasoning".into(), v);
        }
        let tools: Vec<Value> = r.tools.iter().map(tool_json).collect();
        if !tools.is_empty() {
            out.insert("tools".into(), Value::Array(tools));
            if let Some(choice) = &r.tool_choice {
                let choice = match choice {
                    ToolChoice::Auto => json!("auto"),
                    ToolChoice::Any => json!("required"),
                    ToolChoice::None => json!("none"),
                    ToolChoice::Tool(name) => json!({"type": "function", "name": name}),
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
        let mut parts = Vec::new();
        for item in resp["output"].as_array().into_iter().flatten() {
            match item["type"].as_str() {
                Some("message") => {
                    let text = item["content"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(|c| c["text"].as_str().or_else(|| c["refusal"].as_str()))
                        .collect::<String>();
                    if !text.is_empty() {
                        parts.push(Part::text(text));
                    }
                }
                Some("reasoning") => parts.push(reasoning_of(item)),
                _ => parts.extend(call_of(item).map(Part::ToolCall)),
            }
        }
        let called = parts.iter().any(|p| matches!(p, Part::ToolCall(_)));
        let mut usage = Usage::default();
        read_usage(&resp["usage"], &mut usage);
        Ok(ir::Response {
            id: resp["id"].as_str().unwrap_or_default().into(),
            model: resp["model"].as_str().unwrap_or_default().into(),
            stop: stop_of(resp, called),
            parts,
            usage,
        })
    }

    fn encode_response(&self, resp: &ir::Response, ctx: &ClientContext) -> Value {
        let mut output = Vec::new();
        for part in &resp.parts {
            match part {
                Part::Reasoning { text, carrier } => {
                    output.push(reasoning_item(text, carrier.as_ref()))
                }
                Part::Text { text, .. } if !text.is_empty() => {
                    output.push(message_item(&new_id("msg"), text))
                }
                Part::ToolCall(call) => output.push(tool_item(call, ctx)),
                _ => {}
            }
        }
        let model = if ctx.model.is_empty() {
            &resp.model
        } else {
            &ctx.model
        };
        response_object(
            &new_id("resp"),
            model,
            "completed",
            output,
            Some(resp.usage),
        )
    }

    fn decode_stream(&self, input: ByteStream) -> EventStream {
        super::decode_with(input, stream::Decoder::default())
    }

    fn encode_stream(&self, events: EventStream, ctx: ClientContext) -> BoxStream<'static, Bytes> {
        super::encode_with(events, stream::Encoder::new(ctx))
    }
}
