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

mod request;
pub use request::request_to_chat;
mod stream;
pub use stream::stream_chat_to_responses;
#[cfg(test)]
mod tests;
