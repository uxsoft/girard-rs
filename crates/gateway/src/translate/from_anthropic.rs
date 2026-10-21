//! OpenAI Chat Completions → Anthropic Messages: the mirror of [`super`].
//!
//! The gateway translates Anthropic requests into OpenAI ones for upstreams
//! that only speak Chat Completions. Bedrock is the opposite case — an
//! upstream that only speaks Anthropic — so Codex and Copilot CLI, which talk
//! OpenAI wire formats, need the translation the other way round. Codex
//! reaches this through the existing Responses → Chat step, so both OpenAI
//! harnesses share one path.

use agent_core::models::claude_version;
use bytes::Bytes;
use futures::{Stream, StreamExt};
use serde_json::{Map, Value, json};

/// What a Claude model takes, by generation, where the translation has to
/// choose for a client that doesn't know: OpenAI clients send neither
/// `max_tokens` nor thinking settings Anthropic would accept.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Generation {
    version: Option<(u32, u32)>,
}

impl Generation {
    fn of(model: &str) -> Self {
        Self {
            version: claude_version(model),
        }
    }

    /// Before Claude 3.7 there was no extended thinking.
    fn legacy(self) -> bool {
        self.version.is_some_and(|v| v < (3, 7))
    }

    /// From Claude 4.6 on, thinking is adaptive and steered by
    /// `output_config.effort`; a thinking budget and sampling parameters are
    /// rejected, and so is forced tool use. An id with no version is taken
    /// to be current.
    fn adaptive(self) -> bool {
        self.version.is_none_or(|v| v >= (4, 6))
    }

    /// Anthropic requires `max_tokens`; OpenAI clients may leave it out, and
    /// the largest every model of the generation takes is the safe choice.
    fn default_max_tokens(self) -> u64 {
        match self.version {
            Some(v) if v < (3, 5) => 4096,
            Some(v) if v < (3, 7) => 8192,
            _ => 32_000,
        }
    }

    /// Bedrock caches prompts from Claude 3.5 Haiku and 3.7 Sonnet on, and
    /// rejects `cache_control` on the models before.
    fn caches(self, model: &str) -> bool {
        match self.version {
            Some(v) if v < (3, 5) => false,
            Some(v) if v < (3, 7) => model.contains("haiku"),
            _ => true,
        }
    }
}

/// The thinking budget for an OpenAI `reasoning_effort`, on the models that
/// take a budget rather than an effort.
fn thinking_budget(effort: &str) -> Option<u64> {
    match effort {
        "low" => Some(4096),
        "medium" => Some(10_000),
        "high" => Some(16_000),
        "xhigh" | "max" => Some(24_000),
        _ => None,
    }
}

/// The `output_config.effort` for an OpenAI `reasoning_effort`, on the
/// adaptive models: thinking can't be turned off on all of them, so the
/// lowest effort stands in for none. `xhigh` arrived with Claude 4.7.
fn adaptive_effort(effort: &str, generation: Generation) -> Option<&'static str> {
    match effort {
        "none" | "minimal" | "low" => Some("low"),
        "medium" => Some("medium"),
        "high" => Some("high"),
        "xhigh" if generation.version.is_none_or(|v| v >= (4, 7)) => Some("xhigh"),
        "xhigh" => Some("high"),
        "max" => Some("max"),
        _ => None,
    }
}

/// Whether `messages` ends where a new turn starts — on what the user said,
/// not on tool results. Chat Completions can't carry the signed thinking
/// blocks a tool loop has to send back, so a thinking budget is only asked
/// for at the start of a turn.
fn starts_turn(messages: &[Value]) -> bool {
    messages.last().is_some_and(|last| {
        last["role"] == "user"
            && !last["content"]
                .as_array()
                .into_iter()
                .flatten()
                .any(|b| b["type"] == "tool_result")
    })
}

/// Marks the end of `message` as a prompt-cache breakpoint.
fn cache_breakpoint(message: &mut Value) {
    if let Some(last) = message["content"].as_array_mut().and_then(|c| c.last_mut()) {
        last["cache_control"] = json!({"type": "ephemeral"});
    }
}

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

    let model = req["model"].as_str().unwrap_or_default();
    let generation = Generation::of(model);
    let caches = generation.caches(model);
    // An agent resends its whole conversation every turn: cache up to the
    // end of this request, and up to the user's previous message so the
    // next request finds this one's prefix.
    if caches {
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

    let mut out = Map::new();
    out.insert("model".into(), req["model"].clone());
    out.insert("messages".into(), Value::Array(messages));
    let system = system.join("\n");
    if !system.is_empty() {
        let mut block = json!({"type": "text", "text": system});
        if caches {
            block["cache_control"] = json!({"type": "ephemeral"});
        }
        out.insert("system".into(), json!([block]));
    }
    let mut max_tokens = ["max_tokens", "max_completion_tokens"]
        .iter()
        .find_map(|k| req[*k].as_u64())
        .unwrap_or(generation.default_max_tokens());
    if !req["stream"].is_null() {
        out.insert("stream".into(), req["stream"].clone());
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
    let mut tool_choice = match &req["tool_choice"] {
        Value::String(s) => match s.as_str() {
            "required" => Some(json!({"type": "any"})),
            "none" => Some(json!({"type": "none"})),
            "auto" => Some(json!({"type": "auto"})),
            _ => None,
        },
        Value::Object(o) => o["function"]["name"]
            .as_str()
            .map(|name| json!({"type": "tool", "name": name})),
        _ => None,
    };
    let forced = tool_choice
        .as_ref()
        .is_some_and(|c| c["type"] == "any" || c["type"] == "tool");
    // The adaptive models reject forced tool use; the tools stay offered.
    if forced && generation.adaptive() {
        tool_choice = Some(json!({"type": "auto"}));
    }
    if req["parallel_tool_calls"] == false && out.contains_key("tools") {
        let choice = tool_choice.get_or_insert_with(|| json!({"type": "auto"}));
        if choice["type"] != "none" {
            choice["disable_parallel_tool_use"] = Value::Bool(true);
        }
    }
    if let Some(choice) = tool_choice {
        out.insert("tool_choice".into(), choice);
    }

    let effort = req["reasoning_effort"].as_str();
    // Sampling parameters don't mix with thinking, and the adaptive models
    // reject them (or both together) whether or not they think.
    let mut sampling = !generation.adaptive();
    if generation.adaptive() {
        if let Some(effort) = effort.and_then(|e| adaptive_effort(e, generation)) {
            out.insert("thinking".into(), json!({"type": "adaptive"}));
            out.insert("output_config".into(), json!({"effort": effort}));
        }
    } else if !generation.legacy()
        && new_turn
        && !forced
        && let Some(budget) = effort.and_then(thinking_budget)
    {
        out.insert(
            "thinking".into(),
            json!({"type": "enabled", "budget_tokens": budget}),
        );
        max_tokens = max_tokens.max(budget + 4096);
        sampling = false;
    }
    out.insert("max_tokens".into(), json!(max_tokens));
    if sampling {
        // Never both: newer models refuse `temperature` with `top_p`.
        if !req["temperature"].is_null() {
            out.insert("temperature".into(), req["temperature"].clone());
        } else if !req["top_p"].is_null() {
            out.insert("top_p".into(), req["top_p"].clone());
        }
    }
    Value::Object(out)
}

fn finish_reason(stop: Option<&str>) -> &'static str {
    match stop {
        Some("tool_use") => "tool_calls",
        Some("max_tokens") => "length",
        Some("refusal") => "content_filter",
        _ => "stop",
    }
}

/// OpenAI usage for Anthropic's: Anthropic counts cached input apart from
/// `input_tokens`, OpenAI counts it in `prompt_tokens` and says how much
/// of that was a cache hit.
fn usage(anthropic: &Value) -> Value {
    let count = |key: &str| anthropic[key].as_u64().unwrap_or(0);
    let cached = count("cache_read_input_tokens");
    let input = count("input_tokens") + cached + count("cache_creation_input_tokens");
    let output = count("output_tokens");
    json!({
        "prompt_tokens": input,
        "completion_tokens": output,
        "total_tokens": input + output,
        "prompt_tokens_details": {"cached_tokens": cached},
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
    cache_read_input_tokens: u64,
    cache_creation_input_tokens: u64,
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
                let usage = &msg["usage"];
                self.input_tokens = usage["input_tokens"].as_u64().unwrap_or(self.input_tokens);
                self.cache_read_input_tokens = usage["cache_read_input_tokens"]
                    .as_u64()
                    .unwrap_or(self.cache_read_input_tokens);
                self.cache_creation_input_tokens = usage["cache_creation_input_tokens"]
                    .as_u64()
                    .unwrap_or(self.cache_creation_input_tokens);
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
                        let Some((_, tool_index)) = self
                            .tools
                            .iter()
                            .find(|(block, _)| *block == index)
                            .copied()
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
                "cache_read_input_tokens": self.cache_read_input_tokens,
                "cache_creation_input_tokens": self.cache_creation_input_tokens,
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
            "model": "us.anthropic.claude-sonnet-4-5-20250929-v1:0",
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
        assert_eq!(out["system"][0]["text"], "be brief");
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
        assert_eq!(out["max_tokens"], 32_000);
        let blocks = out["messages"][0]["content"].as_array().unwrap();
        assert_eq!(blocks[1]["source"]["media_type"], "image/png");
        assert_eq!(blocks[1]["source"]["data"], "AAAA");
    }

    fn chat(model: &str, extra: Value) -> Value {
        let mut req = json!({
            "model": model,
            "messages": [
                {"role": "system", "content": "be brief"},
                {"role": "user", "content": "hi"},
                {"role": "assistant", "content": "hello"},
                {"role": "user", "content": "list files"},
            ],
            "tools": [{"type": "function", "function": {"name": "Bash"}}],
        });
        for (k, v) in extra.as_object().unwrap() {
            req[k] = v.clone();
        }
        request_from_openai(&req)
    }

    #[test]
    fn steers_adaptive_models_by_effort() {
        let out = chat(
            "us.anthropic.claude-opus-5-5",
            json!({"reasoning_effort": "high", "temperature": 0.2, "top_p": 0.9,
                   "tool_choice": "required"}),
        );
        assert_eq!(out["thinking"]["type"], "adaptive");
        assert_eq!(out["output_config"]["effort"], "high");
        assert!(out.get("temperature").is_none() && out.get("top_p").is_none());
        // Forced tool use is rejected by these models.
        assert_eq!(out["tool_choice"]["type"], "auto");
        assert_eq!(
            chat(
                "anthropic.claude-sonnet-4-6",
                json!({"reasoning_effort": "xhigh"})
            )["output_config"]["effort"],
            "high"
        );
        assert!(
            chat("us.anthropic.claude-opus-5-5", json!({}))
                .get("thinking")
                .is_none()
        );
    }

    #[test]
    fn budgets_thinking_only_where_a_turn_starts() {
        let model = "us.anthropic.claude-sonnet-4-5-20250929-v1:0";
        let out = chat(
            model,
            json!({"reasoning_effort": "medium", "temperature": 0.2}),
        );
        assert_eq!(out["thinking"]["budget_tokens"], 10_000);
        assert!(out["max_tokens"].as_u64().unwrap() > 10_000);
        assert!(out.get("temperature").is_none());

        // Mid tool loop: the signed thinking blocks can't be sent back.
        let out = request_from_openai(&json!({
            "model": model,
            "reasoning_effort": "medium",
            "temperature": 0.2,
            "top_p": 0.9,
            "messages": [
                {"role": "user", "content": "hi"},
                {"role": "assistant", "tool_calls": [{"id": "t1", "type": "function",
                    "function": {"name": "Bash", "arguments": "{}"}}]},
                {"role": "tool", "tool_call_id": "t1", "content": "done"},
            ],
        }));
        assert!(out.get("thinking").is_none());
        assert_eq!(out["temperature"], 0.2);
        assert!(out.get("top_p").is_none());

        let out = chat(
            model,
            json!({"reasoning_effort": "high", "tool_choice": "required"}),
        );
        assert!(
            out.get("thinking").is_none(),
            "forced tool use rules thinking out"
        );
    }

    #[test]
    fn leaves_legacy_models_as_they_were() {
        let out = chat(
            "anthropic.claude-3-haiku-20240307-v1:0",
            json!({"reasoning_effort": "high"}),
        );
        assert!(out.get("thinking").is_none());
        assert_eq!(out["max_tokens"], 4096);
        assert!(!out.to_string().contains("cache_control"));
    }

    #[test]
    fn marks_cache_breakpoints() {
        let out = chat("us.anthropic.claude-opus-5-5", json!({}));
        assert_eq!(out["system"][0]["cache_control"]["type"], "ephemeral");
        let msgs = out["messages"].as_array().unwrap();
        assert_eq!(msgs[2]["content"][0]["cache_control"]["type"], "ephemeral");
        assert_eq!(msgs[0]["content"][0]["cache_control"]["type"], "ephemeral");
        assert!(msgs[1]["content"][0].get("cache_control").is_none());
    }

    #[test]
    fn maps_parallel_tool_calls_and_refusals() {
        let out = chat(
            "us.anthropic.claude-opus-5-5",
            json!({"parallel_tool_calls": false}),
        );
        assert_eq!(out["tool_choice"]["type"], "auto");
        assert_eq!(out["tool_choice"]["disable_parallel_tool_use"], true);
        assert_eq!(finish_reason(Some("refusal")), "content_filter");
    }

    #[test]
    fn counts_cached_input_as_prompt_tokens() {
        let out = usage(&json!({
            "input_tokens": 10, "cache_read_input_tokens": 100,
            "cache_creation_input_tokens": 5, "output_tokens": 7,
        }));
        assert_eq!(out["prompt_tokens"], 115);
        assert_eq!(out["prompt_tokens_details"]["cached_tokens"], 100);
        assert_eq!(out["total_tokens"], 122);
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
