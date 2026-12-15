use std::sync::{Arc, Mutex};

use axum::{Json, Router, response::IntoResponse, routing::post};

use super::*;

/// A legacy streamable-HTTP server with one tool, `echo`, whose call first
/// asks the client a question on the response stream.
async fn server(seen: Arc<Mutex<Vec<Value>>>) -> String {
    let app = Router::new().route(
        "/mcp",
        post(move |Json(body): Json<Value>| {
            let seen = seen.clone();
            async move {
                seen.lock().unwrap().push(body.clone());
                let id = body["id"].clone();
                let reply = |result: Value| json!({"jsonrpc": "2.0", "id": id, "result": result});
                match body["method"].as_str() {
                    Some("server/discover") => (
                        axum::http::StatusCode::OK,
                        Json(json!({"jsonrpc": "2.0", "id": id,
                            "error": {"code": -32601, "message": "Method not found"}})),
                    )
                        .into_response(),
                    Some("initialize") => (
                        [("mcp-session-id", "s1")],
                        Json(reply(json!({"protocolVersion": "2025-11-25", "capabilities": {"tools": {}},
                            "serverInfo": {"name": "fake"}, "instructions": "Use echo to echo."}))),
                    )
                        .into_response(),
                    Some("tools/list") => Json(reply(json!({"tools": [
                        {"name": "echo", "description": "Echoes", "inputSchema": {"type": "object"}}
                    ]})))
                    .into_response(),
                    Some("tools/call") => {
                        let ask = json!({"jsonrpc": "2.0", "id": 99, "method": "elicitation/create",
                            "params": {"message": "Sure?", "requestedSchema": {"type": "object"}}});
                        let done = reply(json!({"content": [
                            {"type": "text", "text": format!("echo: {}", body["params"]["arguments"]["text"])},
                            {"type": "image", "data": "aGk=", "mimeType": "image/png"}
                        ]}));
                        (
                            [(axum::http::header::CONTENT_TYPE, "text/event-stream")],
                            format!("data: {ask}\n\ndata: {done}\n\n"),
                        )
                            .into_response()
                    }
                    // Notifications and the client's answers.
                    _ => axum::http::StatusCode::ACCEPTED.into_response(),
                }
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/mcp", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    url
}

#[tokio::test]
async fn calls_tools_and_answers_the_servers_questions() {
    let seen = Arc::new(Mutex::new(Vec::new()));
    let url = server(seen.clone()).await;
    let asked = Arc::new(Mutex::new(Vec::new()));
    let handler: Handler = {
        let asked = asked.clone();
        Arc::new(move |method, params| {
            asked.lock().unwrap().push((method, params));
            Box::pin(async { Ok(json!({"action": "accept", "content": {}})) })
        })
    };
    let server = McpServer {
        name: "fake".into(),
        transport: McpTransport::Http {
            url,
            headers: vec![("authorization".into(), "Bearer t".into())],
        },
        tool_timeout_secs: None,
        trusted: false,
    };
    let client = Client::connect(&server, &[], None, handler).await.unwrap();
    assert_eq!(client.instructions.as_deref(), Some("Use echo to echo."));
    let tools = client.list_tools().await.unwrap();
    assert_eq!(tools[0]["name"], "echo");
    let result = client
        .call_tool("echo", json!({"text": "hi"}), Duration::from_secs(5))
        .await
        .unwrap();
    let (text, images) = result_content(&result);
    assert_eq!(text, "echo: \"hi\"");
    assert_eq!(images, [("image/png".to_string(), "aGk=".to_string())]);
    assert_eq!(asked.lock().unwrap()[0].0, "elicitation/create");
    let seen = seen.lock().unwrap();
    // The answer to the server's question went back as a response.
    assert!(
        seen.iter()
            .any(|m| m["id"] == 99 && m["result"]["action"] == "accept")
    );
    assert!(
        seen.iter()
            .any(|m| m["method"] == "notifications/initialized")
    );
}

#[tokio::test]
async fn reports_a_stdio_server_that_cant_start() {
    let server = McpServer {
        name: "missing".into(),
        transport: McpTransport::Stdio {
            command: "/nonexistent/mcp-server".into(),
            args: Vec::new(),
            env: Vec::new(),
        },
        tool_timeout_secs: None,
        trusted: false,
    };
    let err = Client::connect(&server, &[], None, refuse_all())
        .await
        .err()
        .unwrap();
    assert!(format!("{err:#}").contains("Couldn't start"), "{err:#}");
}

/// A server at `/mcp` that answers every request with `status` and `body`.
async fn answering(status: u16, body: Value) -> McpServer {
    let app = Router::new().route(
        "/mcp",
        post(move |Json(msg): Json<Value>| {
            let mut body = body.clone();
            body["id"] = msg["id"].clone();
            async move {
                (
                    axum::http::StatusCode::from_u16(status).unwrap(),
                    Json(body),
                )
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/mcp", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    McpServer {
        name: "test".into(),
        transport: McpTransport::Http {
            url,
            headers: Vec::new(),
        },
        tool_timeout_secs: None,
        trusted: false,
    }
}

#[tokio::test]
async fn a_sign_in_is_asked_for_at_discovery() {
    let server = answering(401, json!({})).await;
    let err = Client::connect(&server, &[], None, refuse_all())
        .await
        .err()
        .unwrap();
    assert!(err.is::<NeedsAuth>(), "{err:#}");
    assert_eq!(
        format!("{err:#}"),
        "The server needs a sign-in (HTTP 401 Unauthorized)"
    );
}

#[tokio::test]
async fn a_newer_revision_is_reported_at_discovery() {
    let server = answering(
        400,
        json!({"jsonrpc": "2.0", "error": {
            "code": -32022, "message": "Unsupported protocol version",
            "data": {"supported": ["2027-03-30"], "requested": "2026-07-28"}
        }}),
    )
    .await;
    let err = Client::connect(&server, &[], None, refuse_all())
        .await
        .err()
        .unwrap();
    assert_eq!(
        format!("{err:#}"),
        "It speaks MCP 2027-03-30, which Girard doesn't yet"
    );
}

#[cfg(unix)]
#[tokio::test]
async fn says_why_a_stdio_server_exited() {
    let server = McpServer {
        name: "boom".into(),
        transport: McpTransport::Stdio {
            command: "sh".into(),
            args: vec!["-c".into(), "echo boom >&2; exit 1".into()],
            env: Vec::new(),
        },
        tool_timeout_secs: None,
        trusted: false,
    };
    let err = Client::connect(&server, &[], None, refuse_all())
        .await
        .err()
        .unwrap();
    assert_eq!(format!("{err:#}"), "Exited (1): boom");
}

/// A server of the handshake era whose answer to `server/discover` is
/// `discover`, and that answers `initialize` as it should.
async fn legacy_with_discover(discover: fn() -> axum::response::Response) -> McpServer {
    let app = Router::new().route(
        "/mcp",
        post(move |Json(msg): Json<Value>| async move {
            match msg["method"].as_str() {
                Some("server/discover") => discover(),
                Some("initialize") => Json(json!({"jsonrpc": "2.0", "id": msg["id"], "result": {
                    "protocolVersion": "2025-11-25", "capabilities": {}, "serverInfo": {"name": "old"}
                }}))
                .into_response(),
                _ => axum::http::StatusCode::ACCEPTED.into_response(),
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/mcp", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    McpServer {
        name: "old".into(),
        transport: McpTransport::Http {
            url,
            headers: Vec::new(),
        },
        tool_timeout_secs: None,
        trusted: false,
    }
}

/// An older server that answers `server/discover` with no JSON-RPC at all
/// still gets the handshake.
#[tokio::test]
async fn a_discover_answer_without_json_rpc_falls_back_to_the_handshake() {
    let answers: [fn() -> axum::response::Response; 3] = [
        || axum::http::StatusCode::ACCEPTED.into_response(),
        || (axum::http::StatusCode::OK, "not json").into_response(),
        || {
            (
                [(axum::http::header::CONTENT_TYPE, "text/event-stream")],
                "",
            )
                .into_response()
        },
    ];
    for discover in answers {
        let server = legacy_with_discover(discover).await;
        let client = Client::connect(&server, &[], None, refuse_all())
            .await
            .unwrap();
        assert!(!client.modern);
        assert_eq!(client.server_info["name"], "old");
    }
}

/// A server nothing reaches is reported as such, without the handshake.
#[tokio::test]
async fn an_unreachable_server_is_reported_at_discovery() {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/mcp", listener.local_addr().unwrap());
    drop(listener);
    let server = McpServer {
        name: "gone".into(),
        transport: McpTransport::Http {
            url,
            headers: Vec::new(),
        },
        tool_timeout_secs: None,
        trusted: false,
    };
    let err = Client::connect(&server, &[], None, refuse_all())
        .await
        .err()
        .unwrap();
    assert!(
        format!("{err:#}").starts_with("Couldn't connect: "),
        "{err:#}"
    );
}

/// A stdio request that fails short of a JSON-RPC error keeps what the RPC
/// layer said about it.
#[test]
fn a_transport_error_keeps_its_context() {
    let err = anyhow!("Broken pipe").context("sending tools/call");
    assert_eq!(
        format!("{:#}", errors::from_rpc(err)),
        "sending tools/call: Broken pipe"
    );
}
