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
