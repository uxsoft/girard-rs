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
