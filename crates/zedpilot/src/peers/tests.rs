use futures::StreamExt as _;

use super::*;

/// Answers every request with the call it carried, as JSON.
fn echo() -> PeerSender {
    let (tx, mut rx) = mpsc::unbounded::<PeerRequest>();
    crate::runtime::rt().spawn(async move {
        while let Some(req) = rx.next().await {
            let value = match req.call {
                PeerCall::List => json!({ "caller": req.caller, "call": "list" }),
                PeerCall::Send { to, message } => {
                    json!({ "caller": req.caller, "to": to, "message": message })
                }
            };
            req.reply.send(Ok(value)).ok();
        }
    });
    tx
}

fn call(id: u64, method: &str, params: Value) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params })
}

#[tokio::test]
async fn answers_mcp_lifecycle_and_tool_listing() {
    let tx = echo();
    let init = handle_rpc(
        call(1, "initialize", json!({ "protocolVersion": "2025-03-26" })),
        "s1",
        &tx,
    )
    .await
    .unwrap();
    assert_eq!(init["id"], 1);
    assert_eq!(init["result"]["protocolVersion"], "2025-03-26");
    assert_eq!(init["result"]["serverInfo"]["name"], SERVER_NAME);
    let unknown = handle_rpc(
        call(2, "initialize", json!({ "protocolVersion": "1999-01-01" })),
        "s1",
        &tx,
    )
    .await
    .unwrap();
    assert_eq!(unknown["result"]["protocolVersion"], PROTOCOL_VERSIONS[0]);

    let notification = json!({ "jsonrpc": "2.0", "method": "notifications/initialized" });
    assert!(handle_rpc(notification, "s1", &tx).await.is_none());

    let list = handle_rpc(call(3, "tools/list", json!({})), "s1", &tx)
        .await
        .unwrap();
    let names: Vec<_> = list["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["list_sessions", "send_message"]);

    let missing = handle_rpc(call(4, "resources/list", json!({})), "s1", &tx)
        .await
        .unwrap();
    assert_eq!(missing["error"]["code"], -32601);
}

#[tokio::test]
async fn forwards_tool_calls_with_the_caller() {
    let tx = echo();
    let list = handle_rpc(
        call(1, "tools/call", json!({ "name": "list_sessions" })),
        "me",
        &tx,
    )
    .await
    .unwrap();
    let text = list["result"]["content"][0]["text"].as_str().unwrap();
    assert_eq!(
        serde_json::from_str::<Value>(text).unwrap(),
        json!({ "caller": "me", "call": "list" })
    );

    let send = handle_rpc(
        call(
            2,
            "tools/call",
            json!({ "name": "send_message", "arguments": { "to": "all", "message": " hi " } }),
        ),
        "me",
        &tx,
    )
    .await
    .unwrap();
    let text = send["result"]["content"][0]["text"].as_str().unwrap();
    assert_eq!(
        serde_json::from_str::<Value>(text).unwrap(),
        json!({ "caller": "me", "to": ["all"], "message": "hi" })
    );

    for args in [
        json!({ "to": [], "message": "hi" }),
        json!({ "to": ["x"], "message": "  " }),
        json!({ "to": ["x"], "message": "x".repeat(MAX_MESSAGE_CHARS + 1) }),
    ] {
        let bad = handle_rpc(
            call(
                3,
                "tools/call",
                json!({ "name": "send_message", "arguments": args }),
            ),
            "me",
            &tx,
        )
        .await
        .unwrap();
        assert_eq!(bad["result"]["isError"], true);
    }
}

#[tokio::test]
async fn server_requires_the_secret() {
    let server = PeerServer::start(echo()).unwrap();
    let McpTransport::Http { url, headers } = server.mcp_server("s1").transport else {
        panic!()
    };
    assert!(url.ends_with("/mcp/s1"));
    let client = reqwest::Client::new();
    let body = call(1, "tools/call", json!({ "name": "list_sessions" }));

    let denied = client.post(&url).json(&body).send().await.unwrap();
    assert_eq!(denied.status(), 401);
    let wrong = client
        .post(&url)
        .header("Authorization", "Bearer nope")
        .json(&body)
        .send()
        .await
        .unwrap();
    assert_eq!(wrong.status(), 401);

    let (name, value) = &headers[0];
    let ok = client
        .post(&url)
        .header(name, value)
        .json(&body)
        .send()
        .await
        .unwrap();
    assert_eq!(ok.status(), 200);
    let reply: Value = ok.json().await.unwrap();
    let text = reply["result"]["content"][0]["text"].as_str().unwrap();
    assert_eq!(serde_json::from_str::<Value>(text).unwrap()["caller"], "s1");

    let notified = client
        .post(&url)
        .header(name, value)
        .json(&json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }))
        .send()
        .await
        .unwrap();
    assert_eq!(notified.status(), 202);
}

#[test]
fn strips_only_the_wisp_header() {
    let text = format!("{}\nRebase now.\nThanks", message_header("A", Some("1")));
    assert_eq!(message_body(&text), "Rebase now.\nThanks");
    assert_eq!(message_body("Plain\ntext"), "Plain\ntext");
    assert_eq!(excerpt("abcdef", 3), "abc…");
    assert_eq!(excerpt(" ab ", 3), "ab");
}
