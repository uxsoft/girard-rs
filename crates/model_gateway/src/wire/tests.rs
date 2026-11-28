use agent_core::WireApi::{self, ChatCompletions as Chat, Messages, Responses};
use bytes::Bytes;
use futures::StreamExt;
use serde_json::{Value, json};

use super::*;
use crate::ir::{Part, Role, Stop, ToolChoice};

const WIRES: [WireApi; 3] = [Messages, Responses, Chat];

/// `req` in `from`'s format, translated to `to`'s.
fn translate(from: WireApi, to: WireApi, req: &Value) -> (Value, ClientContext) {
    let (request, ctx) = codec(from).decode_request(req).unwrap();
    (codec(to).encode_request(&request), ctx)
}

fn body(frames: impl IntoIterator<Item = String>) -> ByteStream {
    futures::stream::iter(
        frames
            .into_iter()
            .map(|f| Ok(Bytes::from(f)))
            .collect::<Vec<_>>(),
    )
    .boxed()
}

/// A Chat Completions body of `chunks`.
fn chat_body(chunks: &[&str]) -> ByteStream {
    body(chunks.iter().map(|c| format!("data: {c}\n\n")))
}

/// An Anthropic or Responses body of `events`, named by their `type`.
fn named_body(events: &[Value]) -> ByteStream {
    body(
        events
            .iter()
            .map(|e| format!("event: {}\ndata: {e}\n\n", e["type"].as_str().unwrap())),
    )
}

/// A stream from an upstream speaking `from`, as a client of `to` gets it.
async fn relay(from: WireApi, to: WireApi, input: ByteStream, ctx: ClientContext) -> String {
    let out: Vec<Bytes> = codec(to)
        .encode_stream(codec(from).decode_stream(input), ctx)
        .collect()
        .await;
    String::from_utf8(out.concat()).unwrap()
}

/// The JSON payloads of an SSE body.
fn payloads(text: &str) -> Vec<Value> {
    text.lines()
        .filter_map(|l| l.strip_prefix("data: "))
        .filter_map(|d| serde_json::from_str(d).ok())
        .collect()
}

fn ctx(model: &str) -> ClientContext {
    ClientContext {
        model: model.into(),
        ..Default::default()
    }
}

// Messages → Chat Completions.

#[test]
fn preserves_effort_when_translating_messages() {
    let original = json!({"model":"model", "messages":[], "output_config":{"effort":"max"}});
    assert_eq!(
        translate(Messages, Chat, &original).0["reasoning_effort"],
        "max"
    );
    let (out, _) = translate(Messages, Chat, &json!({"model":"model", "messages":[]}));
    assert!(out.get("reasoning_effort").is_none());
}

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
    let (out, _) = translate(Messages, Chat, &req);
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

// Chat Completions → Messages, for Claude upstreams.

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
    let (out, _) = translate(Chat, Messages, &req);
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
    let (out, _) = translate(
        Chat,
        Messages,
        &json!({
            "model": "m",
            "messages": [{"role": "user", "content": [
                {"type": "text", "text": "look"},
                {"type": "image_url", "image_url": {"url": "data:image/png;base64,AAAA"}},
            ]}],
        }),
    );
    assert_eq!(out["max_tokens"], 32_000);
    let blocks = out["messages"][0]["content"].as_array().unwrap();
    assert_eq!(blocks[1]["source"]["media_type"], "image/png");
    assert_eq!(blocks[1]["source"]["data"], "AAAA");
}

fn chat_to_messages(model: &str, extra: Value) -> Value {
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
    translate(Chat, Messages, &req).0
}

#[test]
fn steers_adaptive_models_by_effort() {
    let out = chat_to_messages(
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
        chat_to_messages(
            "anthropic.claude-sonnet-4-6",
            json!({"reasoning_effort": "xhigh"})
        )["output_config"]["effort"],
        "high"
    );
    assert!(
        chat_to_messages("us.anthropic.claude-opus-5-5", json!({}))
            .get("thinking")
            .is_none()
    );
}

#[test]
fn budgets_thinking_only_where_a_turn_starts() {
    let model = "us.anthropic.claude-sonnet-4-5-20250929-v1:0";
    let out = chat_to_messages(
        model,
        json!({"reasoning_effort": "medium", "temperature": 0.2}),
    );
    assert_eq!(out["thinking"]["budget_tokens"], 10_000);
    assert!(out["max_tokens"].as_u64().unwrap() > 10_000);
    assert!(out.get("temperature").is_none());

    // Mid tool loop: Chat can't carry the signed thinking blocks back.
    let (out, _) = translate(
        Chat,
        Messages,
        &json!({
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
        }),
    );
    assert!(out.get("thinking").is_none());
    assert_eq!(out["temperature"], 0.2);
    assert!(out.get("top_p").is_none());

    let out = chat_to_messages(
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
    let out = chat_to_messages(
        "anthropic.claude-3-haiku-20240307-v1:0",
        json!({"reasoning_effort": "high"}),
    );
    assert!(out.get("thinking").is_none());
    assert_eq!(out["max_tokens"], 4096);
    assert!(!out.to_string().contains("cache_control"));
}

#[test]
fn marks_cache_breakpoints() {
    let out = chat_to_messages("us.anthropic.claude-opus-5-5", json!({}));
    assert_eq!(out["system"][0]["cache_control"]["type"], "ephemeral");
    let msgs = out["messages"].as_array().unwrap();
    assert_eq!(msgs[2]["content"][0]["cache_control"]["type"], "ephemeral");
    assert_eq!(msgs[0]["content"][0]["cache_control"]["type"], "ephemeral");
    assert!(msgs[1]["content"][0].get("cache_control").is_none());
}

#[test]
fn maps_parallel_tool_calls() {
    let out = chat_to_messages(
        "us.anthropic.claude-opus-5-5",
        json!({"parallel_tool_calls": false}),
    );
    assert_eq!(out["tool_choice"]["type"], "auto");
    assert_eq!(out["tool_choice"]["disable_parallel_tool_use"], true);
}

#[test]
fn counts_cached_input_as_prompt_tokens() {
    let resp = codec(Messages)
        .decode_response(&json!({
            "content": [], "stop_reason": "refusal",
            "usage": {"input_tokens": 10, "cache_read_input_tokens": 100,
                      "cache_creation_input_tokens": 5, "output_tokens": 7},
        }))
        .unwrap();
    let out = codec(Chat).encode_response(&resp, &ctx("m"));
    assert_eq!(out["usage"]["prompt_tokens"], 115);
    assert_eq!(out["usage"]["prompt_tokens_details"]["cached_tokens"], 100);
    assert_eq!(out["usage"]["total_tokens"], 122);
    assert_eq!(out["choices"][0]["finish_reason"], "content_filter");
    // And back: Anthropic counts cached input apart.
    let back = codec(Messages).encode_response(&resp, &ctx("m"));
    assert_eq!(back["usage"]["input_tokens"], 10);
    assert_eq!(back["usage"]["cache_read_input_tokens"], 100);
}

#[test]
fn translates_a_non_streaming_response() {
    let resp = codec(Messages)
        .decode_response(&json!({
            "id": "msg_1",
            "content": [
                {"type": "text", "text": "hello"},
                {"type": "tool_use", "id": "t1", "name": "Bash", "input": {"c": 1}},
            ],
            "stop_reason": "tool_use",
            "usage": {"input_tokens": 5, "output_tokens": 7},
        }))
        .unwrap();
    let out = codec(Chat).encode_response(&resp, &ctx("m"));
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
async fn translates_an_anthropic_stream_to_chat() {
    let input = named_body(&[
        json!({"type": "message_start", "message": {"id": "msg_1", "usage": {"input_tokens": 5}}}),
        json!({"type": "content_block_start", "index": 0,
               "content_block": {"type": "text", "text": ""}}),
        json!({"type": "content_block_delta", "index": 0,
               "delta": {"type": "text_delta", "text": "Hel"}}),
        json!({"type": "content_block_stop", "index": 0}),
        json!({"type": "content_block_start", "index": 1,
               "content_block": {"type": "tool_use", "id": "t1", "name": "Bash"}}),
        json!({"type": "content_block_delta", "index": 1,
               "delta": {"type": "input_json_delta", "partial_json": "{\"c\":1}"}}),
        json!({"type": "content_block_stop", "index": 1}),
        json!({"type": "message_delta", "delta": {"stop_reason": "tool_use"},
               "usage": {"output_tokens": 7}}),
        json!({"type": "message_stop"}),
    ]);
    let text = relay(Messages, Chat, input, ctx("m")).await;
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
    let input = futures::stream::iter([Err::<Bytes, _>("boom".to_string())]).boxed();
    let text = relay(Messages, Chat, input, ctx("m")).await;
    assert!(text.contains("boom"));
    assert!(text.trim_end().ends_with("data: [DONE]"));
}

// Responses → Chat Completions.

#[test]
fn preserves_effort_when_translating_to_chat() {
    for level in ["none", "minimal", "low", "medium", "high", "xhigh", "max"] {
        let (chat, _) = translate(
            Responses,
            Chat,
            &json!({"model":"model", "input":"hello", "reasoning":{"effort":level}}),
        );
        assert_eq!(chat["reasoning_effort"], level);
    }
    let (out, _) = translate(Responses, Chat, &json!({"model":"model", "input":"hello"}));
    assert!(out.get("reasoning_effort").is_none());
}

fn codex_request() -> Value {
    json!({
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
    })
}

#[test]
fn translates_a_codex_request_to_chat() {
    let (out, ctx) = translate(Responses, Chat, &codex_request());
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

#[tokio::test]
async fn translates_a_chat_stream_to_responses() {
    let input = chat_body(&[
        r#"{"choices":[{"delta":{"reasoning":"think"}}]}"#,
        r#"{"choices":[{"delta":{"content":"Hel"}}]}"#,
        r#"{"choices":[{"delta":{"content":"lo"}}]}"#,
        r#"{"choices":[{"delta":{"tool_calls":[{"index":0,"id":"t1","function":{"name":"apply_patch","arguments":"{\"in"}}]}}]}"#,
        r#"{"choices":[{"delta":{"tool_calls":[{"index":0,"function":{"arguments":"put\":\"P\"}"}}]},"finish_reason":"tool_calls"}]}"#,
        r#"{"choices":[],"usage":{"prompt_tokens":5,"completion_tokens":7}}"#,
        "[DONE]",
    ]);
    let mut ctx = ctx("m");
    ctx.custom_tools.insert("apply_patch".into());
    let evs = payloads(&relay(Chat, Responses, input, ctx).await);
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
    let input = chat_body(&[r#"{"error":{"message":"rate limited"}}"#]);
    let evs = payloads(&relay(Chat, Responses, input, ctx("m")).await);
    assert_eq!(evs.last().unwrap()["type"], "response.failed");
    assert_eq!(
        evs.last().unwrap()["response"]["error"]["message"],
        "rate limited"
    );
}

#[tokio::test]
async fn translated_streams_preserve_split_utf8() {
    let split = || {
        let wire = "data: {\"choices\":[{\"delta\":{\"content\":\"hello 🙂\"},\"finish_reason\":null}]}\r\n\r\ndata: [DONE]\r\n\r\n";
        // Split inside a four-byte codepoint, as arbitrary HTTP chunks can do.
        let at = wire.find('🙂').unwrap() + 2;
        futures::stream::iter(vec![
            Ok(Bytes::copy_from_slice(&wire.as_bytes()[..at])),
            Ok(Bytes::copy_from_slice(&wire.as_bytes()[at..])),
        ])
        .boxed()
    };
    for to in [Messages, Responses] {
        assert!(
            relay(Chat, to, split(), ctx("m"))
                .await
                .contains("hello 🙂")
        );
    }
}

// Every client format against every upstream format.

/// A conversation in each format, saying the same: text, an image, a call,
/// its result and the model's reasoning.
fn conversation(wire: WireApi) -> Value {
    match wire {
        Messages => json!({
            "model": "m", "max_tokens": 64, "system": "be brief",
            "tools": [{"name": "Read", "description": "read", "input_schema": {"type": "object"}}],
            "messages": [
                {"role": "user", "content": [
                    {"type": "text", "text": "look"},
                    {"type": "image", "source": {"type": "base64", "media_type": "image/png", "data": "AAAA"}},
                ]},
                {"role": "assistant", "content": [
                    {"type": "thinking", "thinking": "hmm", "signature": "sig"},
                    {"type": "text", "text": "reading"},
                    {"type": "tool_use", "id": "t1", "name": "Read", "input": {"p": 1}},
                ]},
                {"role": "user", "content": [{"type": "tool_result", "tool_use_id": "t1", "content": "data"}]},
            ],
        }),
        Responses => json!({
            "model": "m", "max_output_tokens": 64, "instructions": "be brief",
            "tools": [{"type": "function", "name": "Read", "description": "read", "parameters": {"type": "object"}}],
            "input": [
                {"type": "message", "role": "user", "content": [
                    {"type": "input_text", "text": "look"},
                    {"type": "input_image", "image_url": "data:image/png;base64,AAAA"},
                ]},
                {"type": "reasoning", "id": "rs1", "summary": [{"type": "summary_text", "text": "hmm"}],
                 "encrypted_content": "enc"},
                {"type": "message", "role": "assistant", "content": [{"type": "output_text", "text": "reading"}]},
                {"type": "function_call", "call_id": "t1", "name": "Read", "arguments": "{\"p\":1}"},
                {"type": "function_call_output", "call_id": "t1", "output": "data"},
            ],
        }),
        Chat => json!({
            "model": "m", "max_tokens": 64,
            "tools": [{"type": "function", "function": {"name": "Read", "description": "read", "parameters": {"type": "object"}}}],
            "messages": [
                {"role": "system", "content": "be brief"},
                {"role": "user", "content": [
                    {"type": "text", "text": "look"},
                    {"type": "image_url", "image_url": {"url": "data:image/png;base64,AAAA"}},
                ]},
                {"role": "assistant", "content": "reading", "tool_calls": [
                    {"id": "t1", "type": "function", "function": {"name": "Read", "arguments": "{\"p\":1}"}},
                ]},
                {"role": "tool", "tool_call_id": "t1", "content": "data"},
            ],
        }),
    }
}

/// What every format has to agree on, with reasoning left out: not every
/// format can carry it into every other.
fn essence(req: &ir::Request) -> Value {
    let parts = |parts: &[Part]| -> Vec<Value> {
        parts
            .iter()
            .filter_map(|p| match p {
                Part::Text { text, .. } => Some(json!({"text": text})),
                Part::Image(image) => Some(json!({"image": image.url()})),
                Part::ToolCall(call) => Some(json!({
                    "call": call.id, "name": call.name, "input": call_input(&call.kind),
                })),
                Part::ToolResult {
                    call_id, content, ..
                } => Some(json!({"result": call_id, "text": joined_text(content, "")})),
                Part::Reasoning { .. } => None,
            })
            .collect()
    };
    json!({
        "system": joined_text(&req.system, "\n"),
        "messages": req.messages.iter().map(|m| json!({
            "role": format!("{:?}", m.role), "parts": parts(&m.parts),
        })).collect::<Vec<_>>(),
        "tools": req.tools.iter().map(|t| &t.name).collect::<Vec<_>>(),
        "max_tokens": req.max_tokens,
    })
}

#[test]
fn every_format_reaches_every_other_intact() {
    for from in WIRES {
        let (original, _) = codec(from).decode_request(&conversation(from)).unwrap();
        assert_eq!(original.messages.len(), 3, "{from:?}");
        assert_eq!(original.messages[1].role, Role::Assistant, "{from:?}");
        for to in WIRES {
            let encoded = codec(to).encode_request(&original);
            let (back, _) = codec(to).decode_request(&encoded).unwrap();
            assert_eq!(
                essence(&back),
                essence(&original),
                "{from:?} → {to:?}: {encoded:#}"
            );
        }
    }
}

/// An answer in each format: reasoning, text and a call, cut off at the call.
fn answer(wire: WireApi) -> Vec<Value> {
    match wire {
        Messages => vec![
            json!({"type": "message_start", "message": {"id": "msg_1", "model": "m",
                   "usage": {"input_tokens": 4, "cache_read_input_tokens": 6}}}),
            json!({"type": "content_block_start", "index": 0, "content_block": {"type": "thinking", "thinking": ""}}),
            json!({"type": "content_block_delta", "index": 0, "delta": {"type": "thinking_delta", "thinking": "hmm"}}),
            json!({"type": "content_block_delta", "index": 0, "delta": {"type": "signature_delta", "signature": "sig"}}),
            json!({"type": "content_block_stop", "index": 0}),
            json!({"type": "content_block_start", "index": 1, "content_block": {"type": "text", "text": ""}}),
            json!({"type": "content_block_delta", "index": 1, "delta": {"type": "text_delta", "text": "read"}}),
            json!({"type": "content_block_delta", "index": 1, "delta": {"type": "text_delta", "text": "ing"}}),
            json!({"type": "content_block_stop", "index": 1}),
            json!({"type": "content_block_start", "index": 2, "content_block": {"type": "tool_use", "id": "t1", "name": "Read", "input": {}}}),
            json!({"type": "content_block_delta", "index": 2, "delta": {"type": "input_json_delta", "partial_json": "{\"p\":"}}),
            json!({"type": "content_block_delta", "index": 2, "delta": {"type": "input_json_delta", "partial_json": "1}"}}),
            json!({"type": "content_block_stop", "index": 2}),
            json!({"type": "message_delta", "delta": {"stop_reason": "tool_use"}, "usage": {"output_tokens": 3}}),
            json!({"type": "message_stop"}),
        ],
        Responses => vec![
            json!({"type": "response.created", "response": {"id": "resp_1", "model": "m"}}),
            json!({"type": "response.output_item.added", "output_index": 0,
                   "item": {"type": "reasoning", "id": "rs_1", "summary": []}}),
            json!({"type": "response.reasoning_summary_text.delta", "output_index": 0, "delta": "hmm"}),
            json!({"type": "response.output_item.done", "output_index": 0,
                   "item": {"type": "reasoning", "id": "rs_1", "encrypted_content": "enc",
                            "summary": [{"type": "summary_text", "text": "hmm"}]}}),
            json!({"type": "response.output_item.added", "output_index": 1,
                   "item": {"type": "message", "role": "assistant", "content": []}}),
            json!({"type": "response.output_text.delta", "output_index": 1, "delta": "read"}),
            json!({"type": "response.output_text.delta", "output_index": 1, "delta": "ing"}),
            json!({"type": "response.output_item.done", "output_index": 1,
                   "item": {"type": "message", "role": "assistant",
                            "content": [{"type": "output_text", "text": "reading"}]}}),
            json!({"type": "response.output_item.added", "output_index": 2,
                   "item": {"type": "function_call", "call_id": "t1", "name": "Read", "arguments": ""}}),
            json!({"type": "response.function_call_arguments.delta", "output_index": 2, "delta": "{\"p\":"}),
            json!({"type": "response.function_call_arguments.delta", "output_index": 2, "delta": "1}"}),
            json!({"type": "response.output_item.done", "output_index": 2,
                   "item": {"type": "function_call", "call_id": "t1", "name": "Read", "arguments": "{\"p\":1}"}}),
            json!({"type": "response.completed", "response": {"id": "resp_1", "model": "m", "status": "completed",
                   "usage": {"input_tokens": 10, "input_tokens_details": {"cached_tokens": 6}, "output_tokens": 3}}}),
        ],
        Chat => vec![
            json!({"id": "c1", "model": "m", "choices": [{"delta": {"reasoning_content": "hmm"}}]}),
            json!({"id": "c1", "choices": [{"delta": {"content": "read"}}]}),
            json!({"id": "c1", "choices": [{"delta": {"content": "ing"}}]}),
            json!({"id": "c1", "choices": [{"delta": {"tool_calls": [
                {"index": 0, "id": "t1", "function": {"name": "Read", "arguments": "{\"p\":"}}]}}]}),
            json!({"id": "c1", "choices": [{"delta": {"tool_calls": [
                {"index": 0, "function": {"arguments": "1}"}}]}, "finish_reason": "tool_calls"}]}),
            json!({"id": "c1", "choices": [], "usage": {"prompt_tokens": 10, "completion_tokens": 3,
                   "prompt_tokens_details": {"cached_tokens": 6}}}),
        ],
    }
}

fn answer_body(wire: WireApi) -> ByteStream {
    let events = answer(wire);
    match wire {
        Chat => body(
            events
                .iter()
                .map(|e| format!("data: {e}\n\n"))
                .chain(["data: [DONE]\n\n".to_string()]),
        ),
        _ => named_body(&events),
    }
}

/// The event names (or, for Chat, the chunk shapes) a client of `wire`
/// must see, in order, for [`answer`].
fn check_order(wire: WireApi, text: &str) {
    match wire {
        Messages => {
            let names: Vec<&str> = text
                .lines()
                .filter_map(|l| l.strip_prefix("event: "))
                .collect();
            assert_eq!(names.first(), Some(&"message_start"), "{text}");
            assert_eq!(names.last(), Some(&"message_stop"), "{text}");
            assert_eq!(names[names.len() - 2], "message_delta", "{text}");
            let starts = names
                .iter()
                .filter(|n| **n == "content_block_start")
                .count();
            let stops = names.iter().filter(|n| **n == "content_block_stop").count();
            assert_eq!(starts, stops, "{text}");
        }
        Responses => {
            let evs = payloads(text);
            assert_eq!(evs[0]["type"], "response.created", "{text}");
            assert_eq!(evs.last().unwrap()["type"], "response.completed", "{text}");
            let added = evs
                .iter()
                .filter(|e| e["type"] == "response.output_item.added")
                .count();
            let done = evs
                .iter()
                .filter(|e| e["type"] == "response.output_item.done")
                .count();
            assert_eq!(added, done, "{text}");
        }
        Chat => {
            assert!(text.trim_end().ends_with("data: [DONE]"), "{text}");
            let chunks = payloads(text);
            assert_eq!(chunks[0]["choices"][0]["delta"]["role"], "assistant");
            assert!(
                chunks
                    .iter()
                    .any(|c| c["choices"][0]["finish_reason"] == "tool_calls")
            );
        }
    }
}

#[tokio::test]
async fn every_answer_reaches_every_client_intact() {
    for from in WIRES {
        for to in WIRES {
            let text = relay(from, to, answer_body(from), ctx("m")).await;
            check_order(to, &text);
            // What the client got reads back as the same answer.
            let resp = collect(codec(to).decode_stream(body([text.clone()])))
                .await
                .unwrap();
            let texts: Vec<&str> = resp.parts.iter().filter_map(Part::as_text).collect();
            assert_eq!(texts, ["reading"], "{from:?} → {to:?}: {text}");
            let call = resp
                .parts
                .iter()
                .find_map(|p| match p {
                    Part::ToolCall(call) => Some(call),
                    _ => None,
                })
                .unwrap_or_else(|| panic!("{from:?} → {to:?}: no call in {text}"));
            assert_eq!((call.id.as_str(), call.name.as_str()), ("t1", "Read"));
            assert_eq!(call_input(&call.kind), json!({"p": 1}));
            assert_eq!(resp.stop, Stop::ToolUse, "{from:?} → {to:?}");
            assert_eq!(resp.usage.output, 3, "{from:?} → {to:?}");
            assert_eq!(resp.usage.input, 10, "{from:?} → {to:?}");
        }
    }
}

#[tokio::test]
async fn whole_answers_survive_every_pairing() {
    for from in WIRES {
        let streamed = collect(codec(from).decode_stream(answer_body(from)))
            .await
            .unwrap();
        for to in WIRES {
            let encoded = codec(to).encode_response(&streamed, &ctx("m"));
            let back = codec(to).decode_response(&encoded).unwrap();
            let texts: Vec<&str> = back.parts.iter().filter_map(Part::as_text).collect();
            assert_eq!(texts, ["reading"], "{from:?} → {to:?}: {encoded:#}");
            assert_eq!(back.stop, Stop::ToolUse, "{from:?} → {to:?}");
            assert_eq!(back.usage.input, 10, "{from:?} → {to:?}");
            // A complete answer streams as the same answer.
            let restreamed = collect(events_of(back.clone())).await.unwrap();
            assert_eq!(restreamed.parts, back.parts);
        }
    }
}

// Reasoning crossing vendors.

fn reasoning_of(resp: &ir::Response) -> Option<&Part> {
    resp.parts
        .iter()
        .find(|p| matches!(p, Part::Reasoning { .. }))
}

#[tokio::test]
async fn anthropic_signatures_survive_a_responses_client() {
    // Claude's signed thinking reaches Codex as an encrypted reasoning item...
    let text = relay(Messages, Responses, answer_body(Messages), ctx("m")).await;
    let completed = payloads(&text).pop().unwrap();
    let item = &completed["response"]["output"][0];
    assert_eq!(item["type"], "reasoning");
    assert_eq!(item["encrypted_content"], "girard:anthropic:sig");
    // ...which Codex sends back with its next request, and which reaches
    // Claude as the thinking block it was, so the tool loop keeps thinking.
    let next = json!({
        "model": "claude-sonnet-4-5", "reasoning": {"effort": "medium"},
        "input": [
            {"type": "message", "role": "user", "content": "hi"},
            item,
            {"type": "function_call", "call_id": "t1", "name": "Read", "arguments": "{}"},
            {"type": "function_call_output", "call_id": "t1", "output": "data"},
        ],
    });
    let (out, _) = translate(Responses, Messages, &next);
    let assistant = &out["messages"][1]["content"];
    assert_eq!(
        assistant[0],
        json!({"type": "thinking", "thinking": "hmm", "signature": "sig"})
    );
    assert_eq!(out["thinking"]["budget_tokens"], 10_000);
}

#[tokio::test]
async fn openai_reasoning_survives_a_messages_client() {
    // OpenAI's encrypted reasoning reaches Claude Code as a thinking block...
    let text = relay(Responses, Messages, answer_body(Responses), ctx("m")).await;
    let resp = collect(codec(Messages).decode_stream(body([text])))
        .await
        .unwrap();
    assert_eq!(
        reasoning_of(&resp),
        Some(&Part::Reasoning {
            text: "hmm".into(),
            carrier: Some(Carrier::OpenAiEncrypted {
                id: "rs_1".into(),
                content: "enc".into()
            }),
        })
    );
    // ...whose signature brings it back to OpenAI as the item it was.
    let request = ir::Request {
        model: "gpt-5".into(),
        messages: vec![
            ir::Message::new(Role::User, vec![Part::text("hi")]),
            ir::Message::new(Role::Assistant, resp.parts.clone()),
        ],
        ..Default::default()
    };
    let claude_code = codec(Messages).encode_response(
        &ir::Response {
            parts: resp.parts,
            ..Default::default()
        },
        &ctx("m"),
    );
    let (decoded, _) = codec(Messages)
        .decode_request(&json!({
            "model": "gpt-5",
            "messages": [
                {"role": "user", "content": "hi"},
                {"role": "assistant", "content": claude_code["content"]},
            ],
        }))
        .unwrap();
    assert_eq!(decoded.messages, request.messages);
    let out = codec(Responses).encode_request(&decoded);
    assert_eq!(
        out["input"][1],
        json!({"type": "reasoning", "id": "rs_1", "encrypted_content": "enc",
               "summary": [{"type": "summary_text", "text": "hmm"}]})
    );
}

#[test]
fn reasoning_a_vendor_cannot_verify_stays_behind() {
    let (anthropic, _) = codec(Messages)
        .decode_request(&conversation(Messages))
        .unwrap();
    // Claude's signature means nothing to OpenAI.
    let out = codec(Responses).encode_request(&anthropic);
    assert!(!out.to_string().contains("\"sig\""));
    let (openai, _) = codec(Responses)
        .decode_request(&conversation(Responses))
        .unwrap();
    // Nor OpenAI's encrypted reasoning to Claude, and with no thinking asked
    // for no thinking block is sent.
    let mut req = openai.clone();
    req.model = "claude-sonnet-4-5".into();
    let out = codec(Messages).encode_request(&req);
    assert!(!out.to_string().contains("\"enc\""));
    assert!(!out.to_string().contains("thinking"));
}

// Requests for Responses upstreams.

#[test]
fn encodes_requests_for_responses_upstreams() {
    let (out, _) = translate(
        Messages,
        Responses,
        &json!({
            "model": "gpt-5-codex", "max_tokens": 100, "stream": true,
            "system": [{"type": "text", "text": "sys"}],
            "output_config": {"effort": "high"},
            "tools": [{"name": "Read", "description": "d", "input_schema": {"type": "object"}}],
            "tool_choice": {"type": "tool", "name": "Read"},
            "messages": [
                {"role": "user", "content": "hi"},
                {"role": "assistant", "content": [
                    {"type": "tool_use", "id": "t1", "name": "Read", "input": {"p": 1}}
                ]},
                {"role": "user", "content": [
                    {"type": "tool_result", "tool_use_id": "t1", "content": "boom", "is_error": true},
                    {"type": "text", "text": "and?"},
                ]},
            ],
        }),
    );
    assert_eq!(out["instructions"], "sys");
    assert_eq!(out["max_output_tokens"], 100);
    assert_eq!(out["stream"], true);
    assert_eq!(out["store"], false);
    assert_eq!(
        out["reasoning"],
        json!({"effort": "high", "summary": "auto"})
    );
    assert_eq!(out["tools"][0]["type"], "function");
    assert_eq!(out["tools"][0]["parameters"]["type"], "object");
    assert_eq!(
        out["tool_choice"],
        json!({"type": "function", "name": "Read"})
    );
    let input = out["input"].as_array().unwrap();
    assert_eq!(
        input[0]["content"][0],
        json!({"type": "input_text", "text": "hi"})
    );
    assert_eq!(
        input[1],
        json!({"type": "function_call", "call_id": "t1", "name": "Read", "arguments": "{\"p\":1}"})
    );
    assert_eq!(
        input[2],
        json!({"type": "function_call_output", "call_id": "t1", "output": "Error: boom"})
    );
    assert_eq!(input[3]["role"], "user");
}

#[test]
fn keeps_codex_tools_for_responses_upstreams() {
    // A Codex request reaching a Responses upstream through another format
    // still offers its custom and local-shell tools as they were.
    let (request, _) = codec(Responses).decode_request(&codex_request()).unwrap();
    let out = codec(Responses).encode_request(&request);
    let tools = out["tools"].as_array().unwrap();
    assert_eq!(tools[1]["type"], "custom");
    assert_eq!(tools[1]["format"]["definition"], "start: x");
    assert_eq!(tools[2], json!({"type": "web_search"}));
    let input = out["input"].as_array().unwrap();
    assert!(input.iter().any(|i| i["type"] == "custom_tool_call_output"));
}

#[tokio::test]
async fn maps_function_calls_back_to_codex_tools() {
    // Claude calls the function a custom tool and the local shell became...
    let input = named_body(&[
        json!({"type": "message_start", "message": {"id": "msg_1"}}),
        json!({"type": "content_block_start", "index": 0, "content_block": {"type": "tool_use", "id": "t1", "name": "apply_patch"}}),
        json!({"type": "content_block_delta", "index": 0, "delta": {"type": "input_json_delta", "partial_json": "{\"input\":\"P\"}"}}),
        json!({"type": "content_block_stop", "index": 0}),
        json!({"type": "content_block_start", "index": 1, "content_block": {"type": "tool_use", "id": "t2", "name": "local_shell"}}),
        json!({"type": "content_block_delta", "index": 1, "delta": {"type": "input_json_delta", "partial_json": "{\"command\":[\"ls\"]}"}}),
        json!({"type": "content_block_stop", "index": 1}),
        json!({"type": "message_delta", "delta": {"stop_reason": "tool_use"}}),
        json!({"type": "message_stop"}),
    ]);
    let mut ctx = ctx("m");
    ctx.custom_tools.insert("apply_patch".into());
    ctx.local_shell = true;
    let completed = payloads(&relay(Messages, Responses, input, ctx).await)
        .pop()
        .unwrap();
    // ...and Codex sees the tools it offered.
    let output = &completed["response"]["output"];
    assert_eq!(output[0]["type"], "custom_tool_call");
    assert_eq!(output[0]["input"], "P");
    assert_eq!(output[1]["type"], "local_shell_call");
    assert_eq!(output[1]["action"]["command"], json!(["ls"]));
}

/// A Codex request with namespace tools (an MCP server's and the
/// multi-agent ones), and an earlier call of a namespaced function.
fn codex_namespace_request() -> Value {
    json!({
        "model": "m", "stream": true,
        "tools": [
            {"type": "function", "name": "shell", "description": "run", "parameters": {"type": "object"}},
            {"type": "namespace", "name": "mcp__girard", "description": "Girard's tools",
             "tools": [
                {"type": "function", "name": "list_tickets", "description": "List tickets",
                 "parameters": {"type": "object", "properties": {"column": {"type": "string"}}}},
                {"type": "custom", "name": "freeform", "description": "not a function"}
             ]},
            {"type": "namespace", "name": "multi_agent_v1",
             "tools": [
                {"type": "function", "name": "spawn_agent", "description": "Spawn",
                 "parameters": {"type": "object"}, "defer_loading": true},
                {"type": "function", "name": "wait_agent", "description": "Wait",
                 "parameters": {"type": "object"}}
             ]}
        ],
        "input": [
            {"type": "message", "role": "user", "content": [{"type": "input_text", "text": "hi"}]},
            {"type": "function_call", "call_id": "c1", "namespace": "mcp__girard",
             "name": "list_tickets", "arguments": "{}"},
            {"type": "function_call_output", "call_id": "c1", "output": "[]"}
        ]
    })
}

#[test]
fn flattens_namespace_tools() {
    let (request, ctx) = codec(Responses)
        .decode_request(&codex_namespace_request())
        .unwrap();
    let names: Vec<&str> = request.tools.iter().map(|t| t.name.as_str()).collect();
    assert_eq!(
        names,
        [
            "shell",
            "mcp__girard__list_tickets",
            "multi_agent_v1__spawn_agent",
            "multi_agent_v1__wait_agent"
        ]
    );
    let list = &request.tools[1];
    assert_eq!(list.description, "List tickets");
    assert_eq!(list.schema["properties"]["column"]["type"], "string");
    assert!(matches!(list.kind, ir::ToolKind::Function));
    assert_eq!(
        ctx.namespaced["multi_agent_v1__spawn_agent"],
        ("multi_agent_v1".to_string(), "spawn_agent".to_string())
    );
    assert_eq!(ctx.namespaced.len(), 3);
}

#[test]
fn shortens_long_namespaced_names() {
    let none = HashSet::new();
    let namespace = "mcp__a_rather_long_server_name_for_testing";
    let name = |tool| namespaced_name(namespace, tool, &none).unwrap();
    let a = name("an_equally_long_tool_name_number_one");
    let b = name("an_equally_long_tool_name_number_two");
    assert!(a.len() <= 64 && b.len() <= 64);
    assert!(a.starts_with("mcp__a_rather_long_server_name"));
    assert_ne!(a, b);
    assert_eq!(a, name("an_equally_long_tool_name_number_one"));
    assert_eq!(namespaced_name("mcp__x", "y", &none).unwrap(), "mcp__x__y");
}

#[test]
fn namespaced_names_only_use_allowed_characters() {
    let name = namespaced_name("mcp__my.server", "files.read/ü x", &HashSet::new()).unwrap();
    assert_eq!(name, "mcp__my_server__files_read___x");
    assert!(
        name.chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
    );
}

#[test]
fn namespaced_names_never_collide() {
    let req = json!({
        "model": "m",
        "tools": [
            {"type": "namespace", "name": "mcp__girard", "tools": [
                {"type": "function", "name": "list_tickets", "parameters": {"type": "object"}}
            ]},
            // A top-level function with the name the one above would get...
            {"type": "function", "name": "mcp__girard__list_tickets", "parameters": {"type": "object"}},
            // ...and two namespaced functions that flatten alike.
            {"type": "namespace", "name": "a__b", "tools": [
                {"type": "function", "name": "c", "parameters": {"type": "object"}}
            ]},
            {"type": "namespace", "name": "a", "tools": [
                {"type": "function", "name": "b__c", "parameters": {"type": "object"}}
            ]},
        ],
        "input": [
            {"type": "function_call", "call_id": "c1", "namespace": "mcp__girard",
             "name": "list_tickets", "arguments": "{}"},
            {"type": "function_call_output", "call_id": "c1", "output": "[]"},
        ],
        "tool_choice": {"type": "function", "namespace": "a", "name": "b__c"},
    });
    let (request, ctx) = codec(Responses).decode_request(&req).unwrap();
    let names: Vec<&str> = request.tools.iter().map(|t| t.name.as_str()).collect();
    let unique: HashSet<&str> = names.iter().copied().collect();
    assert_eq!(names.len(), 4);
    assert_eq!(unique.len(), 4, "{names:?}");
    // The top-level function keeps its name; the namespaced one moves.
    assert_eq!(names[1], "mcp__girard__list_tickets");
    assert!(!ctx.namespaced.contains_key("mcp__girard__list_tickets"));
    let girard = ctx.flat_name("mcp__girard", "list_tickets");
    assert_ne!(girard, "mcp__girard__list_tickets");
    assert_eq!(names[0], girard);
    assert_eq!(names[2], "a__b__c");
    assert_ne!(names[3], "a__b__c");
    // The replayed call and the forced choice name the moved functions.
    let Part::ToolCall(call) = &request.messages[0].parts[0] else {
        panic!("{:?}", request.messages[0]);
    };
    assert_eq!(call.name, girard);
    assert_eq!(
        request.tool_choice,
        Some(ToolChoice::Tool(names[3].to_string()))
    );
}

#[test]
fn forces_a_namespaced_function() {
    let mut req = codex_namespace_request();
    req["tool_choice"] =
        json!({"type": "function", "namespace": "multi_agent_v1", "name": "spawn_agent"});
    let (out, _) = translate(Responses, Chat, &req);
    assert_eq!(
        out["tool_choice"]["function"]["name"],
        "multi_agent_v1__spawn_agent"
    );
}

#[test]
fn keeps_namespace_descriptions() {
    let (request, _) = codec(Responses)
        .decode_request(&codex_namespace_request())
        .unwrap();
    let system = joined_text(&request.system, "\n\n");
    assert!(system.contains("## mcp__girard"), "{system}");
    assert!(system.contains("`mcp__girard__list_tickets`"), "{system}");
    assert!(system.contains("Girard's tools"), "{system}");
    // A namespace without a description adds nothing.
    assert!(!system.contains("multi_agent_v1"), "{system}");
}

#[test]
fn translates_a_codex_request_with_namespace_tools_to_messages() {
    let (out, _) = translate(Responses, Messages, &codex_namespace_request());
    let tools: Vec<&str> = out["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["name"].as_str().unwrap())
        .collect();
    assert_eq!(
        tools,
        [
            "shell",
            "mcp__girard__list_tickets",
            "multi_agent_v1__spawn_agent",
            "multi_agent_v1__wait_agent"
        ]
    );
    let msgs = out["messages"].as_array().unwrap();
    let call = &msgs[1]["content"][0];
    assert_eq!(call["type"], "tool_use");
    assert_eq!(call["name"], "mcp__girard__list_tickets");
    let result = &msgs[2]["content"][0];
    assert_eq!(result["type"], "tool_result");
    assert_eq!(result["tool_use_id"], call["id"]);
}

#[tokio::test]
async fn maps_namespaced_calls_back_to_codex() {
    let (_, ctx) = codec(Responses)
        .decode_request(&codex_namespace_request())
        .unwrap();
    let input = named_body(&[
        json!({"type": "message_start", "message": {"id": "msg_1"}}),
        json!({"type": "content_block_start", "index": 0, "content_block": {"type": "tool_use", "id": "t1", "name": "multi_agent_v1__spawn_agent"}}),
        json!({"type": "content_block_delta", "index": 0, "delta": {"type": "input_json_delta", "partial_json": "{\"message\":\"go\"}"}}),
        json!({"type": "content_block_stop", "index": 0}),
        json!({"type": "content_block_start", "index": 1, "content_block": {"type": "tool_use", "id": "t2", "name": "shell"}}),
        json!({"type": "content_block_delta", "index": 1, "delta": {"type": "input_json_delta", "partial_json": "{}"}}),
        json!({"type": "content_block_stop", "index": 1}),
        json!({"type": "message_delta", "delta": {"stop_reason": "tool_use"}}),
        json!({"type": "message_stop"}),
    ]);
    let evs = payloads(&relay(Messages, Responses, input, ctx.clone()).await);
    let done = evs
        .iter()
        .find(|e| e["type"] == "response.output_item.done")
        .unwrap();
    let spawn = json!({"type": "function_call", "call_id": "t1", "namespace": "multi_agent_v1",
                       "name": "spawn_agent", "arguments": "{\"message\":\"go\"}"});
    let matches = |item: &Value| {
        spawn
            .as_object()
            .unwrap()
            .iter()
            .all(|(k, v)| &item[k] == v)
    };
    assert!(matches(&done["item"]), "{}", done["item"]);
    let output = &evs.last().unwrap()["response"]["output"];
    assert!(matches(&output[0]), "{}", output[0]);
    assert_eq!(output[1]["name"], "shell");
    assert!(output[1].get("namespace").is_none());

    // A complete answer too.
    let resp = ir::Response {
        parts: vec![Part::ToolCall(ir::ToolCall {
            id: "t1".into(),
            name: "multi_agent_v1__spawn_agent".into(),
            kind: ir::CallKind::Function {
                arguments: "{\"message\":\"go\"}".into(),
            },
        })],
        ..Default::default()
    };
    let out = codec(Responses).encode_response(&resp, &ctx);
    assert!(matches(&out["output"][0]), "{}", out["output"][0]);
}

#[tokio::test]
async fn custom_calls_from_responses_upstreams_reach_other_clients_as_json() {
    let input = named_body(&[
        json!({"type": "response.created", "response": {"id": "r"}}),
        json!({"type": "response.output_item.added", "output_index": 0,
               "item": {"type": "custom_tool_call", "call_id": "c1", "name": "apply_patch", "input": ""}}),
        json!({"type": "response.custom_tool_call_input.delta", "output_index": 0, "delta": "*** Begin"}),
        json!({"type": "response.output_item.done", "output_index": 0,
               "item": {"type": "custom_tool_call", "call_id": "c1", "name": "apply_patch", "input": "*** Begin"}}),
        json!({"type": "response.completed", "response": {"id": "r", "status": "completed"}}),
    ]);
    let text = relay(Responses, Messages, input, ctx("m")).await;
    let resp = collect(codec(Messages).decode_stream(body([text])))
        .await
        .unwrap();
    let Part::ToolCall(call) = &resp.parts[0] else {
        panic!("{resp:?}")
    };
    assert_eq!(call_input(&call.kind), json!({"input": "*** Begin"}));
}

#[test]
fn reads_cut_off_responses() {
    let resp = codec(Responses)
        .decode_response(&json!({
            "status": "incomplete", "incomplete_details": {"reason": "max_output_tokens"},
            "output": [{"type": "message", "content": [{"type": "output_text", "text": "par"}]}],
        }))
        .unwrap();
    assert_eq!(resp.stop, Stop::MaxTokens);
    let out = codec(Messages).encode_response(&resp, &ctx("m"));
    assert_eq!(out["stop_reason"], "max_tokens");
}

#[test]
fn reasoning_carriers_round_trip_with_girard_marks() {
    use crate::ir::Carrier;
    let carrier = Carrier::AnthropicSignature("sig".into());
    assert_eq!(carrier_to_encrypted(&carrier), "girard:anthropic:sig");
    assert_eq!(
        carrier_from_encrypted("r1", &carrier_to_encrypted(&carrier)),
        Some(carrier)
    );
}

/// The events `input` decodes to on `wire`.
async fn decoded(wire: WireApi, input: ByteStream) -> Vec<Event> {
    codec(wire).decode_stream(input).collect().await
}

fn ends_truncated(events: &[Event]) -> bool {
    matches!(events.last(), Some(Event::Error { status: 502, .. }))
        && !events.iter().any(|e| matches!(e, Event::Stop(_)))
}

#[tokio::test]
async fn messages_stream_without_message_stop_is_an_error() {
    let events = decoded(
        Messages,
        named_body(&[
            json!({"type": "message_start", "message": {"id": "msg_1", "model": "m", "usage": {}}}),
            json!({"type": "content_block_start", "index": 0, "content_block": {"type": "text", "text": ""}}),
            json!({"type": "content_block_delta", "index": 0, "delta": {"type": "text_delta", "text": "Hal"}}),
        ]),
    )
    .await;
    assert!(ends_truncated(&events), "{events:?}");
}

#[tokio::test]
async fn responses_stream_without_completion_is_an_error() {
    let events = decoded(
        Responses,
        named_body(&[
            json!({"type": "response.created", "response": {"id": "resp_1", "model": "m"}}),
            json!({"type": "response.output_item.added", "output_index": 0,
                   "item": {"type": "message", "id": "m1", "role": "assistant", "content": []}}),
            json!({"type": "response.output_text.delta", "output_index": 0, "delta": "Hal"}),
        ]),
    )
    .await;
    assert!(ends_truncated(&events), "{events:?}");
}

#[tokio::test]
async fn chat_stream_without_done_is_an_error_unless_it_finished() {
    let chunk = |finish: Value| {
        json!({"id": "c1", "model": "m",
               "choices": [{"index": 0, "delta": {"content": "Hal"}, "finish_reason": finish}]})
        .to_string()
    };
    let cut = decoded(Chat, chat_body(&[&chunk(Value::Null)])).await;
    assert!(ends_truncated(&cut), "{cut:?}");

    // Some compatible servers never send `[DONE]` after `finish_reason`.
    let finished = decoded(Chat, chat_body(&[&chunk(json!("stop"))])).await;
    assert!(
        matches!(finished.last(), Some(Event::Stop(Stop::EndTurn))),
        "{finished:?}"
    );
}
