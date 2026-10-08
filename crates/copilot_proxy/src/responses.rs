//! OpenAI Responses ⇄ Chat Completions translation, so Codex (which only speaks
//! Responses) can use models an upstream serves through `/chat/completions`.

use std::collections::HashSet;

use bytes::Bytes;
use futures::{Stream, StreamExt};
use serde_json::{Map, Value, json};

/// What the response translation needs to remember about the request.
#[derive(Clone, Debug, Default)]
pub struct ChatContext {
    /// Freeform (`type: "custom"`) tools, sent as functions with one `input`
    /// string argument and mapped back to `custom_tool_call` items.
    pub custom_tools: HashSet<String>,
    /// Whether the built-in `local_shell` tool was offered.
    pub local_shell: bool,
}

const LOCAL_SHELL: &str = "local_shell";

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

fn push_tool_call(messages: &mut Vec<Value>, id: &Value, name: &str, arguments: String) {
    let call = json!({
        "id": id,
        "type": "function",
        "function": {"name": name, "arguments": arguments},
    });
    if let Some(last) = messages.last_mut()
        && last["role"] == "assistant"
    {
        match last["tool_calls"].as_array_mut() {
            Some(calls) => calls.push(call),
            None => last["tool_calls"] = json!([call]),
        }
        return;
    }
    messages.push(json!({"role": "assistant", "content": null, "tool_calls": [call]}));
}

fn message_to_chat(item: &Value) -> Option<Value> {
    let role = match item["role"].as_str() {
        Some("developer" | "system") => "system",
        Some("assistant") => "assistant",
        _ => "user",
    };
    let content = match &item["content"] {
        Value::String(s) => Value::String(s.clone()),
        Value::Array(parts) if role == "user" => {
            let parts: Vec<Value> = parts
                .iter()
                .filter_map(|p| match p["type"].as_str() {
                    Some("input_text" | "output_text" | "text") => {
                        Some(json!({"type": "text", "text": p["text"]}))
                    }
                    Some("input_image") => {
                        let url = p["image_url"]
                            .as_str()
                            .or_else(|| p["image_url"]["url"].as_str())?;
                        Some(json!({"type": "image_url", "image_url": {"url": url}}))
                    }
                    _ => None,
                })
                .collect();
            if parts.is_empty() {
                return None;
            }
            if parts.iter().all(|p| p["type"] == "text") {
                Value::String(text_of(&Value::Array(parts)))
            } else {
                Value::Array(parts)
            }
        }
        other => {
            let text = text_of(other);
            if text.is_empty() {
                return None;
            }
            Value::String(text)
        }
    };
    Some(json!({"role": role, "content": content}))
}

fn tool_to_chat(tool: &Value, ctx: &mut ChatContext) -> Option<Value> {
    let name = tool["name"].as_str();
    let (name, description, parameters) = match tool["type"].as_str()? {
        "function" => (
            name?.to_string(),
            tool["description"].as_str().unwrap_or_default().to_string(),
            if tool["parameters"].is_object() {
                tool["parameters"].clone()
            } else {
                json!({"type": "object", "properties": {}})
            },
        ),
        "custom" => {
            let name = name?.to_string();
            ctx.custom_tools.insert(name.clone());
            let mut description = tool["description"].as_str().unwrap_or_default().to_string();
            let format = &tool["format"];
            if let Some(definition) = format["definition"].as_str() {
                description.push_str(&format!(
                    "\n\nThe `input` argument is raw text following this {} grammar:\n{definition}",
                    format["syntax"].as_str().unwrap_or("")
                ));
            }
            (
                name,
                description,
                json!({
                    "type": "object",
                    "properties": {"input": {"type": "string", "description": "The raw tool input."}},
                    "required": ["input"],
                }),
            )
        }
        "local_shell" => {
            ctx.local_shell = true;
            (
                LOCAL_SHELL.to_string(),
                "Runs a shell command and returns its output.".to_string(),
                json!({
                    "type": "object",
                    "properties": {
                        "command": {"type": "array", "items": {"type": "string"}},
                        "workdir": {"type": "string"},
                        "timeout_ms": {"type": "number"},
                    },
                    "required": ["command"],
                }),
            )
        }
        _ => return None,
    };
    Some(json!({"type": "function", "function": {
        "name": name, "description": description, "parameters": parameters,
    }}))
}

/// Translates a Responses request into a Chat Completions request.
pub fn request_to_chat(req: &Value) -> (Value, ChatContext) {
    let mut ctx = ChatContext::default();
    let mut messages = Vec::new();
    if let Some(instructions) = req["instructions"].as_str()
        && !instructions.is_empty()
    {
        messages.push(json!({"role": "system", "content": instructions}));
    }
    match &req["input"] {
        Value::String(s) => messages.push(json!({"role": "user", "content": s})),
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
                    "message" => messages.extend(message_to_chat(item)),
                    "function_call" => push_tool_call(
                        &mut messages,
                        &item["call_id"],
                        item["name"].as_str().unwrap_or_default(),
                        item["arguments"].as_str().unwrap_or("{}").to_string(),
                    ),
                    "custom_tool_call" => push_tool_call(
                        &mut messages,
                        &item["call_id"],
                        item["name"].as_str().unwrap_or_default(),
                        json!({"input": item["input"]}).to_string(),
                    ),
                    "local_shell_call" => {
                        let action = &item["action"];
                        let id = if item["call_id"].is_string() {
                            &item["call_id"]
                        } else {
                            &item["id"]
                        };
                        push_tool_call(
                            &mut messages,
                            id,
                            LOCAL_SHELL,
                            json!({
                                "command": action["command"],
                                "workdir": action["working_directory"],
                                "timeout_ms": action["timeout_ms"],
                            })
                            .to_string(),
                        )
                    }
                    "function_call_output"
                    | "custom_tool_call_output"
                    | "local_shell_call_output" => messages.push(json!({
                        "role": "tool",
                        "tool_call_id": item["call_id"],
                        "content": text_of(&item["output"]),
                    })),
                    _ => {}
                }
            }
        }
        _ => {}
    }

    let mut out = Map::new();
    if let Some(effort) = req["reasoning"]["effort"].as_str() {
        out.insert("reasoning_effort".into(), Value::String(effort.into()));
    }
    out.insert("model".into(), req["model"].clone());
    out.insert("messages".into(), Value::Array(messages));
    for (from, to) in [
        ("max_output_tokens", "max_tokens"),
        ("temperature", "temperature"),
        ("top_p", "top_p"),
        ("parallel_tool_calls", "parallel_tool_calls"),
        ("stream", "stream"),
    ] {
        if !req[from].is_null() {
            out.insert(to.into(), req[from].clone());
        }
    }
    if req["stream"].as_bool() == Some(true) {
        out.insert("stream_options".into(), json!({"include_usage": true}));
    }
    let tools: Vec<Value> = req["tools"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|t| tool_to_chat(t, &mut ctx))
        .collect();
    if !tools.is_empty() {
        out.insert("tools".into(), Value::Array(tools));
        match &req["tool_choice"] {
            Value::String(s) if matches!(s.as_str(), "auto" | "required" | "none") => {
                out.insert("tool_choice".into(), json!(s));
            }
            Value::Object(o) if o.get("name").is_some_and(Value::is_string) => {
                out.insert(
                    "tool_choice".into(),
                    json!({"type": "function", "function": {"name": o["name"]}}),
                );
            }
            _ => {}
        }
    } else {
        out.remove("parallel_tool_calls");
    }
    (Value::Object(out), ctx)
}

fn new_id(prefix: &str) -> String {
    format!("{prefix}_{}", uuid::Uuid::new_v4().simple())
}

/// Builds the Responses output item for a completed chat tool call.
fn tool_item(call_id: &str, name: &str, arguments: &str, ctx: &ChatContext) -> Value {
    let id = new_id("fc");
    if ctx.custom_tools.contains(name) {
        let input = serde_json::from_str::<Value>(arguments)
            .ok()
            .and_then(|v| v["input"].as_str().map(str::to_string))
            .unwrap_or_else(|| arguments.to_string());
        return json!({
            "type": "custom_tool_call", "id": id, "call_id": call_id,
            "name": name, "input": input, "status": "completed",
        });
    }
    if ctx.local_shell && name == LOCAL_SHELL {
        let args: Value = serde_json::from_str(arguments).unwrap_or_else(|_| json!({}));
        return json!({
            "type": "local_shell_call", "id": id, "call_id": call_id, "status": "completed",
            "action": {
                "type": "exec",
                "command": args["command"],
                "working_directory": args["workdir"],
                "timeout_ms": args["timeout_ms"],
                "env": {},
            },
        });
    }
    json!({
        "type": "function_call", "id": id, "call_id": call_id,
        "name": name, "arguments": arguments, "status": "completed",
    })
}

fn message_item(id: &str, text: &str) -> Value {
    json!({
        "type": "message", "id": id, "role": "assistant", "status": "completed",
        "content": [{"type": "output_text", "text": text, "annotations": []}],
    })
}

fn reasoning_item(id: &str, text: &str) -> Value {
    json!({
        "type": "reasoning", "id": id,
        "summary": [{"type": "summary_text", "text": text}],
    })
}

#[derive(Default, Clone, Copy)]
struct TokenUsage {
    input: u64,
    output: u64,
    cached: u64,
    reasoning: u64,
}

impl TokenUsage {
    fn read(&mut self, usage: &Value) {
        if !usage.is_object() {
            return;
        }
        self.input = usage["prompt_tokens"].as_u64().unwrap_or(self.input);
        self.output = usage["completion_tokens"].as_u64().unwrap_or(self.output);
        self.cached = usage["prompt_tokens_details"]["cached_tokens"]
            .as_u64()
            .unwrap_or(self.cached);
        self.reasoning = usage["completion_tokens_details"]["reasoning_tokens"]
            .as_u64()
            .unwrap_or(self.reasoning);
    }

    fn to_json(self) -> Value {
        json!({
            "input_tokens": self.input,
            "input_tokens_details": {"cached_tokens": self.cached},
            "output_tokens": self.output,
            "output_tokens_details": {"reasoning_tokens": self.reasoning},
            "total_tokens": self.input + self.output,
        })
    }
}

fn response_object(
    id: &str,
    model: &str,
    status: &str,
    output: Vec<Value>,
    usage: Option<TokenUsage>,
) -> Value {
    let created = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or_default();
    json!({
        "id": id, "object": "response", "created_at": created, "status": status,
        "model": model, "output": output,
        "usage": usage.map(TokenUsage::to_json),
    })
}

fn reasoning_delta(delta: &Value) -> Option<&str> {
    ["reasoning_content", "reasoning", "reasoning_text"]
        .iter()
        .find_map(|k| delta[*k].as_str())
        .filter(|s| !s.is_empty())
}

/// Translates a non-streaming Chat Completions response.
pub fn response_from_chat(resp: &Value, model: &str, ctx: &ChatContext) -> Value {
    let msg = &resp["choices"][0]["message"];
    let mut output = Vec::new();
    if let Some(r) = reasoning_delta(msg) {
        output.push(reasoning_item(&new_id("rs"), r));
    }
    if let Some(text) = msg["content"].as_str()
        && !text.is_empty()
    {
        output.push(message_item(&new_id("msg"), text));
    }
    for call in msg["tool_calls"].as_array().into_iter().flatten() {
        let call_id = call["id"]
            .as_str()
            .map(str::to_string)
            .unwrap_or_else(|| new_id("call"));
        output.push(tool_item(
            &call_id,
            call["function"]["name"].as_str().unwrap_or_default(),
            call["function"]["arguments"].as_str().unwrap_or("{}"),
            ctx,
        ));
    }
    let mut usage = TokenUsage::default();
    usage.read(&resp["usage"]);
    response_object(&new_id("resp"), model, "completed", output, Some(usage))
}

struct ToolAcc {
    chat_index: u64,
    output_index: usize,
    call_id: String,
    name: String,
    arguments: String,
}

struct OpenItem {
    output_index: usize,
    id: String,
    text: String,
}

struct StreamState {
    id: String,
    model: String,
    ctx: ChatContext,
    seq: u64,
    next_output: usize,
    reasoning: Option<OpenItem>,
    text: Option<OpenItem>,
    tools: Vec<ToolAcc>,
    /// Finished items, by output index.
    done: Vec<(usize, Value)>,
    usage: TokenUsage,
}

impl StreamState {
    fn emit(&mut self, out: &mut Vec<Bytes>, kind: &str, mut data: Value) {
        data["type"] = json!(kind);
        data["sequence_number"] = json!(self.seq);
        self.seq += 1;
        out.push(Bytes::from(format!("event: {kind}\ndata: {data}\n\n")));
    }

    fn start(&mut self, out: &mut Vec<Bytes>) {
        let response = response_object(&self.id, &self.model, "in_progress", Vec::new(), None);
        self.emit(out, "response.created", json!({"response": response}));
    }

    fn close_reasoning(&mut self, out: &mut Vec<Bytes>) {
        let Some(r) = self.reasoning.take() else {
            return;
        };
        let item = reasoning_item(&r.id, &r.text);
        self.emit(
            out,
            "response.reasoning_summary_text.done",
            json!({
                "item_id": r.id, "output_index": r.output_index, "summary_index": 0, "text": r.text,
            }),
        );
        self.emit(
            out,
            "response.output_item.done",
            json!({"output_index": r.output_index, "item": item}),
        );
        self.done.push((r.output_index, item));
    }

    fn close_text(&mut self, out: &mut Vec<Bytes>) {
        let Some(t) = self.text.take() else { return };
        let item = message_item(&t.id, &t.text);
        self.emit(
            out,
            "response.output_text.done",
            json!({
                "item_id": t.id, "output_index": t.output_index, "content_index": 0, "text": t.text,
            }),
        );
        self.emit(
            out,
            "response.content_part.done",
            json!({
                "item_id": t.id, "output_index": t.output_index, "content_index": 0,
                "part": {"type": "output_text", "text": t.text, "annotations": []},
            }),
        );
        self.emit(
            out,
            "response.output_item.done",
            json!({"output_index": t.output_index, "item": item}),
        );
        self.done.push((t.output_index, item));
    }

    fn handle_chunk(&mut self, chunk: &Value, out: &mut Vec<Bytes>) -> Result<(), String> {
        if let Some(err) = chunk.get("error").filter(|e| !e.is_null()) {
            return Err(err["message"]
                .as_str()
                .map(str::to_string)
                .unwrap_or_else(|| err.to_string()));
        }
        self.usage.read(&chunk["usage"]);
        let Some(choice) = chunk["choices"].get(0) else {
            return Ok(());
        };
        let delta = &choice["delta"];
        if let Some(r) = reasoning_delta(delta) {
            if self.reasoning.is_none() {
                let item = OpenItem {
                    output_index: self.next_output,
                    id: new_id("rs"),
                    text: String::new(),
                };
                self.next_output += 1;
                self.emit(
                    out,
                    "response.output_item.added",
                    json!({
                        "output_index": item.output_index,
                        "item": {"type": "reasoning", "id": item.id, "summary": []},
                    }),
                );
                self.emit(
                    out,
                    "response.reasoning_summary_part.added",
                    json!({
                        "item_id": item.id, "output_index": item.output_index, "summary_index": 0,
                        "part": {"type": "summary_text", "text": ""},
                    }),
                );
                self.reasoning = Some(item);
            }
            let r_item = self.reasoning.as_mut().unwrap();
            r_item.text.push_str(r);
            let (id, ix) = (r_item.id.clone(), r_item.output_index);
            self.emit(
                out,
                "response.reasoning_summary_text.delta",
                json!({
                    "item_id": id, "output_index": ix, "summary_index": 0, "delta": r,
                }),
            );
        }
        if let Some(text) = delta["content"].as_str()
            && !text.is_empty()
        {
            self.close_reasoning(out);
            if self.text.is_none() {
                let item = OpenItem {
                    output_index: self.next_output,
                    id: new_id("msg"),
                    text: String::new(),
                };
                self.next_output += 1;
                self.emit(out, "response.output_item.added", json!({
                    "output_index": item.output_index,
                    "item": {"type": "message", "id": item.id, "role": "assistant", "status": "in_progress", "content": []},
                }));
                self.emit(
                    out,
                    "response.content_part.added",
                    json!({
                        "item_id": item.id, "output_index": item.output_index, "content_index": 0,
                        "part": {"type": "output_text", "text": "", "annotations": []},
                    }),
                );
                self.text = Some(item);
            }
            let t = self.text.as_mut().unwrap();
            t.text.push_str(text);
            let (id, ix) = (t.id.clone(), t.output_index);
            self.emit(
                out,
                "response.output_text.delta",
                json!({
                    "item_id": id, "output_index": ix, "content_index": 0, "delta": text,
                }),
            );
        }
        for call in delta["tool_calls"].as_array().into_iter().flatten() {
            self.close_reasoning(out);
            let chat_index = call["index"].as_u64().unwrap_or(0);
            let pos = match self.tools.iter().position(|t| t.chat_index == chat_index) {
                Some(p) => p,
                None => {
                    let acc = ToolAcc {
                        chat_index,
                        output_index: self.next_output,
                        call_id: call["id"]
                            .as_str()
                            .map(str::to_string)
                            .unwrap_or_else(|| new_id("call")),
                        name: call["function"]["name"]
                            .as_str()
                            .unwrap_or_default()
                            .to_string(),
                        arguments: String::new(),
                    };
                    self.next_output += 1;
                    self.tools.push(acc);
                    self.tools.len() - 1
                }
            };
            let acc = &mut self.tools[pos];
            if acc.name.is_empty()
                && let Some(n) = call["function"]["name"].as_str()
            {
                acc.name = n.to_string();
            }
            if let Some(args) = call["function"]["arguments"].as_str() {
                acc.arguments.push_str(args);
            }
        }
        Ok(())
    }

    fn finish(&mut self, out: &mut Vec<Bytes>) {
        self.close_reasoning(out);
        self.close_text(out);
        for t in std::mem::take(&mut self.tools) {
            let args = if t.arguments.trim().is_empty() {
                "{}"
            } else {
                &t.arguments
            };
            let item = tool_item(&t.call_id, &t.name, args, &self.ctx);
            self.emit(
                out,
                "response.output_item.added",
                json!({"output_index": t.output_index, "item": item}),
            );
            self.emit(
                out,
                "response.output_item.done",
                json!({"output_index": t.output_index, "item": item}),
            );
            self.done.push((t.output_index, item));
        }
        self.done.sort_by_key(|(ix, _)| *ix);
        let output = self.done.iter().map(|(_, v)| v.clone()).collect();
        let response =
            response_object(&self.id, &self.model, "completed", output, Some(self.usage));
        self.emit(out, "response.completed", json!({"response": response}));
    }

    fn fail(&mut self, message: &str, out: &mut Vec<Bytes>) {
        let mut response = response_object(&self.id, &self.model, "failed", Vec::new(), None);
        response["error"] = json!({"code": "server_error", "message": message});
        self.emit(out, "response.failed", json!({"response": response}));
    }
}

/// Converts a Chat Completions SSE byte stream into Responses SSE events.
pub fn stream_chat_to_responses<S, E>(
    input: S,
    model: String,
    ctx: ChatContext,
) -> impl Stream<Item = Bytes>
where
    S: Stream<Item = Result<Bytes, E>> + Send + 'static,
    E: std::fmt::Display,
{
    async_stream::stream! {
        let mut state = StreamState {
            id: new_id("resp"), model, ctx, seq: 0, next_output: 0,
            reasoning: None, text: None, tools: Vec::new(), done: Vec::new(),
            usage: TokenUsage::default(),
        };
        let mut out = Vec::new();
        state.start(&mut out);
        for b in out.drain(..) { yield b; }
        let mut buf = String::new();
        futures::pin_mut!(input);
        while let Some(chunk) = input.next().await {
            let chunk = match chunk {
                Ok(c) => c,
                Err(e) => {
                    state.fail(&e.to_string(), &mut out);
                    for b in out.drain(..) { yield b; }
                    return;
                }
            };
            buf.push_str(&String::from_utf8_lossy(&chunk));
            while let Some(pos) = buf.find('\n') {
                let line = buf[..pos].trim_end_matches('\r').to_string();
                buf.drain(..=pos);
                let Some(data) = line.strip_prefix("data:").map(str::trim) else { continue };
                if data == "[DONE]" {
                    state.finish(&mut out);
                    for b in out.drain(..) { yield b; }
                    return;
                }
                if let Ok(v) = serde_json::from_str::<Value>(data)
                    && let Err(message) = state.handle_chunk(&v, &mut out)
                {
                    state.fail(&message, &mut out);
                    for b in out.drain(..) { yield b; }
                    return;
                }
                for b in out.drain(..) { yield b; }
            }
        }
        state.finish(&mut out);
        for b in out.drain(..) { yield b; }
    }
}

#[cfg(test)]
mod tests {

    #[test]
    fn preserves_effort_when_translating_to_chat() {
        for level in ["none", "minimal", "low", "medium", "high", "xhigh", "max"] {
            let (chat, _) = request_to_chat(
                &json!({"model":"model", "input":"hello", "reasoning":{"effort":level}}),
            );
            assert_eq!(chat["reasoning_effort"], level);
        }
        assert!(
            request_to_chat(&json!({"model":"model", "input":"hello"}))
                .0
                .get("reasoning_effort")
                .is_none()
        );
    }

    use super::*;

    #[test]
    fn translates_request() {
        let req = json!({
            "model": "m", "stream": true, "instructions": "be brief",
            "tools": [
                {"type": "function", "name": "shell", "description": "run", "parameters": {"type": "object"}},
                {"type": "custom", "name": "apply_patch", "description": "patch",
                 "format": {"type": "grammar", "syntax": "lark", "definition": "start: x"}},
                {"type": "web_search"}
            ],
            "input": [
                {"type": "message", "role": "developer", "content": [{"type": "input_text", "text": "env"}]},
                {"type": "message", "role": "user", "content": [{"type": "input_text", "text": "hi"}]},
                {"type": "reasoning", "id": "rs1", "summary": []},
                {"type": "function_call", "call_id": "c1", "name": "shell", "arguments": "{\"cmd\":\"ls\"}"},
                {"type": "custom_tool_call", "call_id": "c2", "name": "apply_patch", "input": "*** Begin"},
                {"type": "function_call_output", "call_id": "c1", "output": "a.txt"},
                {"type": "custom_tool_call_output", "call_id": "c2", "output": "ok"},
                {"type": "message", "role": "assistant", "content": [{"type": "output_text", "text": "done"}]}
            ]
        });
        let (out, ctx) = request_to_chat(&req);
        let msgs = out["messages"].as_array().unwrap();
        assert_eq!(msgs[0], json!({"role": "system", "content": "be brief"}));
        assert_eq!(msgs[1], json!({"role": "system", "content": "env"}));
        assert_eq!(msgs[2], json!({"role": "user", "content": "hi"}));
        assert_eq!(msgs[3]["tool_calls"].as_array().unwrap().len(), 2);
        assert_eq!(
            msgs[3]["tool_calls"][1]["function"]["arguments"],
            "{\"input\":\"*** Begin\"}"
        );
        assert_eq!(
            msgs[4],
            json!({"role": "tool", "tool_call_id": "c1", "content": "a.txt"})
        );
        assert_eq!(msgs[6], json!({"role": "assistant", "content": "done"}));
        assert_eq!(out["tools"].as_array().unwrap().len(), 2);
        assert!(
            out["tools"][1]["function"]["description"]
                .as_str()
                .unwrap()
                .contains("start: x")
        );
        assert!(ctx.custom_tools.contains("apply_patch"));
        assert_eq!(out["stream_options"]["include_usage"], true);
    }

    fn events(bytes: &[Bytes]) -> Vec<Value> {
        bytes
            .iter()
            .filter_map(|b| {
                let s = String::from_utf8_lossy(b).to_string();
                let data = s
                    .lines()
                    .find_map(|l| l.strip_prefix("data: "))?
                    .to_string();
                serde_json::from_str(&data).ok()
            })
            .collect()
    }

    #[tokio::test]
    async fn translates_stream() {
        let chunks = [
            r#"data: {"choices":[{"delta":{"reasoning":"think"}}]}"#,
            r#"data: {"choices":[{"delta":{"content":"Hel"}}]}"#,
            r#"data: {"choices":[{"delta":{"content":"lo"}}]}"#,
            r#"data: {"choices":[{"delta":{"tool_calls":[{"index":0,"id":"t1","function":{"name":"apply_patch","arguments":"{\"in"}}]}}]}"#,
            r#"data: {"choices":[{"delta":{"tool_calls":[{"index":0,"function":{"arguments":"put\":\"P\"}"}}]},"finish_reason":"tool_calls"}]}"#,
            r#"data: {"choices":[],"usage":{"prompt_tokens":5,"completion_tokens":7}}"#,
            "data: [DONE]",
        ];
        let input = futures::stream::iter(
            chunks.map(|c| Ok::<_, std::io::Error>(Bytes::from(format!("{c}\n\n")))),
        );
        let mut ctx = ChatContext::default();
        ctx.custom_tools.insert("apply_patch".into());
        let out: Vec<Bytes> = stream_chat_to_responses(input, "m".into(), ctx)
            .collect()
            .await;
        let evs = events(&out);
        assert_eq!(evs[0]["type"], "response.created");
        let deltas: String = evs
            .iter()
            .filter(|e| e["type"] == "response.output_text.delta")
            .map(|e| e["delta"].as_str().unwrap())
            .collect();
        assert_eq!(deltas, "Hello");
        let last = evs.last().unwrap();
        assert_eq!(last["type"], "response.completed");
        let output = last["response"]["output"].as_array().unwrap();
        assert_eq!(output[0]["type"], "reasoning");
        assert_eq!(output[1]["content"][0]["text"], "Hello");
        assert_eq!(output[2]["type"], "custom_tool_call");
        assert_eq!(output[2]["input"], "P");
        assert_eq!(output[2]["call_id"], "t1");
        assert_eq!(last["response"]["usage"]["output_tokens"], 7);
        let seqs: Vec<u64> = evs
            .iter()
            .map(|e| e["sequence_number"].as_u64().unwrap())
            .collect();
        assert!(seqs.windows(2).all(|w| w[1] == w[0] + 1));
    }

    #[tokio::test]
    async fn stream_errors_fail_the_response() {
        let input = futures::stream::iter([Ok::<_, std::io::Error>(Bytes::from(
            "data: {\"error\":{\"message\":\"rate limited\"}}\n\n",
        ))]);
        let out: Vec<Bytes> = stream_chat_to_responses(input, "m".into(), ChatContext::default())
            .collect()
            .await;
        let evs = events(&out);
        assert_eq!(evs.last().unwrap()["type"], "response.failed");
        assert_eq!(
            evs.last().unwrap()["response"]["error"]["message"],
            "rate limited"
        );
    }
}
