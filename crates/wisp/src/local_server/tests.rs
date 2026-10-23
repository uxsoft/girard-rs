use futures::StreamExt as _;

use super::*;

/// Answers every request with the call it carried, as JSON.
fn echo() -> ToolSender {
    let (tx, mut rx) = mpsc::unbounded::<ToolRequest>();
    crate::runtime::rt().spawn(async move {
        while let Some(req) = rx.next().await {
            if req.scope == Scope::Assistants {
                let call = match req.call {
                    ToolCall::List => json!("list"),
                    ToolCall::Send { to, message } => json!({ "to": to, "message": message }),
                    _ => json!("other"),
                };
                let value = json!({ "caller": req.caller, "scope": "assistants", "call": call });
                req.reply.send(Ok(value)).ok();
                continue;
            }
            let value = match req.call {
                ToolCall::List => json!({ "caller": req.caller, "call": "list" }),
                ToolCall::Send { to, message } => {
                    json!({ "caller": req.caller, "to": to, "message": message })
                }
                ToolCall::ListTickets { stages } => {
                    let stages: Vec<_> = stages.into_iter().map(Stage::id).collect();
                    json!({ "caller": req.caller, "stages": stages })
                }
                ToolCall::CreateTicket { title, description } => {
                    json!({ "caller": req.caller, "title": title, "description": description })
                }
                ToolCall::EditTicket {
                    id,
                    title,
                    description,
                } => json!({ "id": id, "title": title, "description": description }),
                ToolCall::OpenMarkdown { path } => json!({ "caller": req.caller, "path": path }),
                ToolCall::ListSkills => json!({ "caller": req.caller, "call": "list_skills" }),
                ToolCall::SaveSkill {
                    name,
                    description,
                    body,
                    files,
                } => json!({ "name": name, "description": description, "body": body, "files": files }),
                ToolCall::ScheduleWakeup {
                    at,
                    in_minutes,
                    message,
                } => json!({ "at": at, "in_minutes": in_minutes, "message": message }),
                ToolCall::ListWakeups => json!("list_wakeups"),
                ToolCall::CancelWakeup { id } => json!({ "cancel": id }),
                ToolCall::WebSearch { query, max_results } => {
                    json!({ "query": query, "max_results": max_results })
                }
                ToolCall::Mcp(call) => json!({ "caller": req.caller, "mcp": format!("{call:?}") }),
            };
            req.reply.send(Ok(value)).ok();
        }
    });
    tx
}

fn none() -> DisabledTools {
    DisabledTools::default()
}

fn disabling(ids: &[&str]) -> DisabledTools {
    Arc::new(RwLock::new(ids.iter().map(|id| id.to_string()).collect()))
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
        Scope::Project,
        &tx,
        &none(),
    )
    .await
    .unwrap();
    assert_eq!(init["id"], 1);
    assert_eq!(init["result"]["protocolVersion"], "2025-03-26");
    assert_eq!(init["result"]["serverInfo"]["name"], SERVER_NAME);
    let unknown = handle_rpc(
        call(2, "initialize", json!({ "protocolVersion": "1999-01-01" })),
        "s1",
        Scope::Project,
        &tx,
        &none(),
    )
    .await
    .unwrap();
    assert_eq!(unknown["result"]["protocolVersion"], PROTOCOL_VERSIONS[0]);

    let notification = json!({ "jsonrpc": "2.0", "method": "notifications/initialized" });
    assert!(
        handle_rpc(notification, "s1", Scope::Project, &tx, &none())
            .await
            .is_none()
    );

    let list = handle_rpc(
        call(3, "tools/list", json!({})),
        "s1",
        Scope::Project,
        &tx,
        &none(),
    )
    .await
    .unwrap();
    let names: Vec<_> = list["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["name"].as_str().unwrap())
        .collect();
    assert_eq!(
        names,
        [
            "list_sessions",
            "send_message",
            "list_tickets",
            "create_ticket",
            "edit_ticket",
            "open_markdown",
            "web_search",
            "list_skills",
            "save_skill",
            "schedule_wakeup",
            "list_wakeups",
            "cancel_wakeup",
            "list_mcp_servers",
            "create_mcp_server",
            "update_mcp_server",
            "delete_mcp_server",
            "request_mcp_secrets",
            "request_mcp_sign_in",
            "test_mcp_server",
        ]
    );

    let missing = handle_rpc(
        call(4, "resources/list", json!({})),
        "s1",
        Scope::Project,
        &tx,
        &none(),
    )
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
        Scope::Project,
        &tx,
        &none(),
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
        Scope::Project,
        &tx,
        &none(),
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
            Scope::Project,
            &tx,
            &none(),
        )
        .await
        .unwrap();
        assert_eq!(bad["result"]["isError"], true);
    }
}

#[tokio::test]
async fn server_requires_the_secret() {
    let server = LocalServer::start(echo(), none()).unwrap();
    let McpTransport::Http { url, headers } = server.mcp_server("s1", Scope::Project).transport
    else {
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

#[tokio::test]
async fn leaves_out_disabled_tool_groups() {
    let tx = echo();
    let messaging_off = disabling(&["send_message"]);
    let rpc = |message| handle_rpc(message, "me", Scope::Project, &tx, &messaging_off);
    let list = rpc(call(1, "tools/list", json!({}))).await.unwrap();
    let names: Vec<_> = list["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["name"].as_str().unwrap())
        .collect();
    assert_eq!(
        names,
        [
            "list_sessions",
            "list_tickets",
            "create_ticket",
            "edit_ticket",
            "open_markdown",
            "web_search",
            "list_skills",
            "save_skill",
            "schedule_wakeup",
            "list_wakeups",
            "cancel_wakeup",
            "list_mcp_servers",
            "create_mcp_server",
            "update_mcp_server",
            "delete_mcp_server",
            "request_mcp_secrets",
            "request_mcp_sign_in",
            "test_mcp_server",
        ]
    );

    let init = rpc(call(2, "initialize", json!({}))).await.unwrap();
    let text = init["result"]["instructions"].as_str().unwrap();
    assert!(text.contains("list_sessions") && !text.contains("send_message"));

    let send = rpc(call(
        3,
        "tools/call",
        json!({ "name": "send_message", "arguments": { "to": "all", "message": "hi" } }),
    ))
    .await
    .unwrap();
    assert_eq!(send["result"]["isError"], true);
    assert_eq!(
        send["result"]["content"][0]["text"],
        "This tool is turned off in Wisp settings."
    );
    let listed = rpc(call(4, "tools/call", json!({ "name": "list_sessions" })))
        .await
        .unwrap();
    assert!(listed["result"].get("isError").is_none());

    let all_off = disabling(&[
        "intercom", "tickets", "canvas", "search", "skills", "wakeups", "mcp",
    ]);
    let list = handle_rpc(
        call(5, "tools/list", json!({})),
        "me",
        Scope::Project,
        &tx,
        &all_off,
    )
    .await
    .unwrap();
    assert_eq!(list["result"]["tools"], json!([]));
}

#[tokio::test]
async fn ticket_tools_turn_off_apart_from_intercom() {
    let tx = echo();
    let tickets_off = disabling(&["tickets"]);
    let init = handle_rpc(
        call(1, "initialize", json!({})),
        "me",
        Scope::Project,
        &tx,
        &tickets_off,
    )
    .await
    .unwrap();
    let text = init["result"]["instructions"].as_str().unwrap();
    assert!(text.contains("send_message") && !text.contains("ticket"));
    let create = handle_rpc(
        call(
            2,
            "tools/call",
            json!({ "name": "create_ticket", "arguments": { "title": "a", "description": "b" } }),
        ),
        "me",
        Scope::Project,
        &tx,
        &tickets_off,
    )
    .await
    .unwrap();
    assert_eq!(create["result"]["isError"], true);

    let intercom_off = disabling(&[
        "intercom",
        "create_ticket",
        "canvas",
        "search",
        "skills",
        "wakeups",
        "mcp",
        "browser",
    ]);
    let init = handle_rpc(
        call(3, "initialize", json!({})),
        "me",
        Scope::Project,
        &tx,
        &intercom_off,
    )
    .await
    .unwrap();
    assert_eq!(
        init["result"]["instructions"],
        "Use list_tickets to see this project's Kanban board and edit_ticket to change tickets \
still in To Do. Only the user moves tickets between columns."
    );
}

#[tokio::test]
async fn forwards_and_checks_ticket_calls() {
    let tx = echo();
    let tool = |name: &str, args: Value| {
        let tx = tx.clone();
        let message = call(1, "tools/call", json!({ "name": name, "arguments": args }));
        async move {
            handle_rpc(message, "me", Scope::Project, &tx, &none())
                .await
                .unwrap()
        }
    };
    let text = |reply: &Value| {
        serde_json::from_str::<Value>(reply["result"]["content"][0]["text"].as_str().unwrap())
            .unwrap()
    };

    let all = tool("list_tickets", json!({})).await;
    assert_eq!(text(&all), json!({ "caller": "me", "stages": [] }));
    let some = tool("list_tickets", json!({ "stages": ["todo", "in_progress"] })).await;
    assert_eq!(text(&some)["stages"], json!(["todo", "in_progress"]));

    let created = tool(
        "create_ticket",
        json!({ "title": " Fix it ", "description": " Do the fix. " }),
    )
    .await;
    assert_eq!(
        text(&created),
        json!({ "caller": "me", "title": "Fix it", "description": "Do the fix." })
    );

    let edited = tool("edit_ticket", json!({ "id": "t1", "title": "New" })).await;
    assert_eq!(
        text(&edited),
        json!({ "id": "t1", "title": "New", "description": null })
    );

    for (name, args) in [
        ("list_tickets", json!({ "stages": ["doing"] })),
        ("list_tickets", json!({ "stages": "todo" })),
        (
            "create_ticket",
            json!({ "title": "  ", "description": "d" }),
        ),
        ("create_ticket", json!({ "title": "t" })),
        (
            "create_ticket",
            json!({ "title": "x".repeat(MAX_TITLE_CHARS + 1), "description": "d" }),
        ),
        (
            "create_ticket",
            json!({ "title": "t", "description": "x".repeat(MAX_DESCRIPTION_CHARS + 1) }),
        ),
        ("edit_ticket", json!({ "id": "t1" })),
        ("edit_ticket", json!({ "title": "t" })),
        ("edit_ticket", json!({ "id": "t1", "description": 5 })),
    ] {
        let bad = tool(name, args.clone()).await;
        assert_eq!(bad["result"]["isError"], true, "{name} {args}");
    }
}

fn tool_names(list: &Value) -> Vec<&str> {
    list["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["name"].as_str().unwrap())
        .collect()
}

#[tokio::test]
async fn assistants_get_only_their_own_tools() {
    let tx = echo();
    let rpc = |message, disabled: DisabledTools| {
        let tx = tx.clone();
        async move {
            handle_rpc(message, "a1", Scope::Assistants, &tx, &disabled)
                .await
                .unwrap()
        }
    };
    let list = rpc(call(1, "tools/list", json!({})), none()).await;
    assert_eq!(
        tool_names(&list),
        [
            "list_assistants",
            "send_assistant_message",
            "open_markdown",
            "web_search",
            "list_skills",
            "save_skill",
            "schedule_wakeup",
            "list_wakeups",
            "cancel_wakeup",
            "list_mcp_servers",
            "create_mcp_server",
            "update_mcp_server",
            "delete_mcp_server",
            "request_mcp_secrets",
            "request_mcp_sign_in",
            "test_mcp_server",
        ]
    );
    let init = rpc(call(2, "initialize", json!({})), none()).await;
    let text = init["result"]["instructions"].as_str().unwrap();
    assert!(text.contains("persistent assistants") && text.contains("send_assistant_message"));
    assert!(text.contains("open_markdown"));
    assert!(!text.contains("ticket") && !text.contains("list_sessions"));

    let listed = rpc(
        call(3, "tools/call", json!({ "name": "list_assistants" })),
        none(),
    )
    .await;
    let text = listed["result"]["content"][0]["text"].as_str().unwrap();
    assert_eq!(
        serde_json::from_str::<Value>(text).unwrap(),
        json!({ "caller": "a1", "scope": "assistants", "call": "list" })
    );
    let sent = rpc(
        call(
            4,
            "tools/call",
            json!({ "name": "send_assistant_message", "arguments": { "to": ["a2"], "message": "hi" } }),
        ),
        none(),
    )
    .await;
    let text = sent["result"]["content"][0]["text"].as_str().unwrap();
    assert_eq!(
        serde_json::from_str::<Value>(text).unwrap()["call"],
        json!({ "to": ["a2"], "message": "hi" })
    );

    // Project tools are unknown to assistants, and the other way round.
    for name in ["send_message", "list_tickets"] {
        let refused = rpc(call(5, "tools/call", json!({ "name": name })), none()).await;
        assert_eq!(refused["result"]["isError"], true, "{name}");
        assert_eq!(
            refused["result"]["content"][0]["text"],
            format!("Unknown tool: {name}")
        );
    }
    let refused = handle_rpc(
        call(6, "tools/call", json!({ "name": "list_assistants" })),
        "s1",
        Scope::Project,
        &tx,
        &none(),
    )
    .await
    .unwrap();
    assert_eq!(refused["result"]["isError"], true);
}

#[tokio::test]
async fn assistant_intercom_turns_off_apart_from_project_tools() {
    let tx = echo();
    let assistants_off = disabling(&["assistant_intercom"]);
    let assistant_list = handle_rpc(
        call(1, "tools/list", json!({})),
        "a1",
        Scope::Assistants,
        &tx,
        &assistants_off,
    )
    .await
    .unwrap();
    // The canvas, skills and wake-up calls are groups of their own.
    assert_eq!(
        tool_names(&assistant_list),
        [
            "open_markdown",
            "web_search",
            "list_skills",
            "save_skill",
            "schedule_wakeup",
            "list_wakeups",
            "cancel_wakeup",
            "list_mcp_servers",
            "create_mcp_server",
            "update_mcp_server",
            "delete_mcp_server",
            "request_mcp_secrets",
            "request_mcp_sign_in",
            "test_mcp_server",
        ]
    );
    let project_list = handle_rpc(
        call(2, "tools/list", json!({})),
        "s1",
        Scope::Project,
        &tx,
        &assistants_off,
    )
    .await
    .unwrap();
    assert_eq!(tool_names(&project_list).len(), 19);
    let refused = handle_rpc(
        call(3, "tools/call", json!({ "name": "list_assistants" })),
        "a1",
        Scope::Assistants,
        &tx,
        &assistants_off,
    )
    .await
    .unwrap();
    assert_eq!(
        refused["result"]["content"][0]["text"],
        "This tool is turned off in Wisp settings."
    );

    let project_off = disabling(&[
        "intercom", "tickets", "canvas", "search", "skills", "wakeups", "mcp",
    ]);
    assert_eq!(
        enabled_tools(&project_off.read().unwrap(), Scope::Project),
        Vec::<&str>::new()
    );
    assert_eq!(
        enabled_tools(&project_off.read().unwrap(), Scope::Assistants),
        ["list_assistants", "send_assistant_message"]
    );
}

#[tokio::test]
async fn assistants_reach_the_server_at_their_own_path() {
    let server = LocalServer::start(echo(), none()).unwrap();
    let McpTransport::Http { url, headers } = server.mcp_server("a1", Scope::Assistants).transport
    else {
        panic!()
    };
    assert!(url.ends_with("/mcp/assistant/a1"));
    let (name, value) = &headers[0];
    let reply: Value = reqwest::Client::new()
        .post(&url)
        .header(name, value)
        .json(&call(1, "tools/call", json!({ "name": "list_assistants" })))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let text = reply["result"]["content"][0]["text"].as_str().unwrap();
    assert_eq!(
        serde_json::from_str::<Value>(text).unwrap()["scope"],
        "assistants"
    );
}

#[tokio::test]
async fn forwards_and_checks_web_search() {
    let tx = echo();
    let rpc = |args: Value, scope: Scope, disabled: DisabledTools| {
        let tx = tx.clone();
        let message = call(
            1,
            "tools/call",
            json!({ "name": "web_search", "arguments": args }),
        );
        async move {
            handle_rpc(message, "me", scope, &tx, &disabled)
                .await
                .unwrap()
        }
    };
    let text = |v: &Value| {
        v["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .to_string()
    };
    let searched = rpc(json!({ "query": " rust axum " }), Scope::Project, none()).await;
    assert_eq!(
        text(&searched),
        serde_json::to_string_pretty(&json!({ "query": "rust axum", "max_results": 10 })).unwrap()
    );
    let many = rpc(
        json!({ "query": "q", "max_results": 500 }),
        Scope::Assistants,
        none(),
    )
    .await;
    assert!(text(&many).contains("assistants"), "{many}");
    let few = rpc(
        json!({ "query": "q", "max_results": 0 }),
        Scope::Project,
        none(),
    )
    .await;
    assert!(text(&few).contains("\"max_results\": 1"), "{few}");
    for args in [
        json!({}),
        json!({ "query": "  " }),
        json!({ "query": "q", "max_results": "ten" }),
    ] {
        let bad = rpc(args.clone(), Scope::Project, none()).await;
        assert_eq!(bad["result"]["isError"], true, "{args}");
    }
    let off = rpc(
        json!({ "query": "q" }),
        Scope::Project,
        disabling(&["search"]),
    )
    .await;
    assert_eq!(text(&off), "This tool is turned off in Wisp settings.");
    let init = handle_rpc(
        call(2, "initialize", json!({})),
        "me",
        Scope::Project,
        &tx,
        &none(),
    )
    .await
    .unwrap();
    assert!(
        init["result"]["instructions"]
            .as_str()
            .unwrap()
            .contains("Use web_search")
    );
}

#[tokio::test]
async fn forwards_and_checks_open_markdown() {
    let tx = echo();
    let rpc = |args: Value, disabled: DisabledTools| {
        let tx = tx.clone();
        let message = call(
            1,
            "tools/call",
            json!({ "name": "open_markdown", "arguments": args }),
        );
        async move {
            handle_rpc(message, "me", Scope::Project, &tx, &disabled)
                .await
                .unwrap()
        }
    };
    let opened = rpc(json!({ "path": " docs/report.md " }), none()).await;
    assert_eq!(
        opened["result"]["content"][0]["text"],
        serde_json::to_string_pretty(&json!({ "caller": "me", "path": "docs/report.md" })).unwrap()
    );
    for args in [
        json!({}),
        json!({ "path": "  " }),
        json!({ "path": 5 }),
        json!({ "path": "x".repeat(MAX_PATH_CHARS + 1) }),
    ] {
        let bad = rpc(args.clone(), none()).await;
        assert_eq!(bad["result"]["isError"], true, "{args}");
    }

    let off = rpc(json!({ "path": "a.md" }), disabling(&["canvas"])).await;
    assert_eq!(
        off["result"]["content"][0]["text"],
        "This tool is turned off in Wisp settings."
    );
    let init = handle_rpc(
        call(2, "initialize", json!({})),
        "me",
        Scope::Project,
        &tx,
        &none(),
    )
    .await
    .unwrap();
    assert!(
        init["result"]["instructions"]
            .as_str()
            .unwrap()
            .contains("open_markdown")
    );

    // Assistants have a canvas too.
    let from_assistant = handle_rpc(
        call(
            3,
            "tools/call",
            json!({ "name": "open_markdown", "arguments": { "path": "a.md" } }),
        ),
        "a1",
        Scope::Assistants,
        &tx,
        &none(),
    )
    .await
    .unwrap();
    assert!(from_assistant["result"].get("isError").is_none());
}

#[tokio::test]
async fn forwards_and_checks_skill_calls() {
    let tx = echo();
    for scope in [Scope::Project, Scope::Assistants] {
        let list = handle_rpc(call(1, "tools/list", json!({})), "me", scope, &tx, &none())
            .await
            .unwrap();
        let names = tool_names(&list);
        assert!(
            names.windows(2).any(|w| w == ["list_skills", "save_skill"]),
            "{names:?}"
        );
        let init = handle_rpc(call(2, "initialize", json!({})), "me", scope, &tx, &none())
            .await
            .unwrap();
        assert!(
            init["result"]["instructions"]
                .as_str()
                .unwrap()
                .contains("save_skill")
        );
    }
    let rpc = |args: Value| {
        let tx = tx.clone();
        async move {
            handle_rpc(
                call(
                    3,
                    "tools/call",
                    json!({ "name": "save_skill", "arguments": args }),
                ),
                "me",
                Scope::Project,
                &tx,
                &none(),
            )
            .await
            .unwrap()
        }
    };
    let saved =
        rpc(json!({ "name": "notes", "description": "Write notes", "body": "Do it" })).await;
    let text = saved["result"]["content"][0]["text"].as_str().unwrap();
    assert!(
        text.contains("\"name\": \"notes\"") && text.contains("Do it"),
        "{text}"
    );
    let bad = rpc(json!({ "name": "../x", "description": "d", "body": "b" })).await;
    assert_eq!(bad["result"]["isError"], true);
    let missing = rpc(json!({ "name": "notes" })).await;
    assert_eq!(
        missing["result"]["content"][0]["text"],
        "Give `description` and `body`, `files`, or both."
    );
    let files = rpc(json!({ "name": "notes", "files": { "a.sh": "echo", "old.md": null } })).await;
    let text = files["result"]["content"][0]["text"].as_str().unwrap();
    assert!(
        text.contains("\"a.sh\": \"echo\"") && text.contains("\"old.md\": null"),
        "{text}"
    );
    let bad_files = rpc(json!({ "name": "notes", "files": { "a.sh": 1 } })).await;
    assert_eq!(bad_files["result"]["isError"], true);
    let off = handle_rpc(
        call(4, "tools/list", json!({})),
        "me",
        Scope::Project,
        &tx,
        &disabling(&["skills"]),
    )
    .await
    .unwrap();
    assert!(!tool_names(&off).contains(&"save_skill"));
}

#[test]
fn strips_only_the_wisp_header() {
    let text = format!(
        "{}\nRebase now.\nThanks",
        message_header(Sender::Session { name: "A", id: "1" })
    );
    assert_eq!(message_body(&text), "Rebase now.\nThanks");
    assert_eq!(message_body("Plain\ntext"), "Plain\ntext");
    let from_assistant = message_header(Sender::Assistant {
        name: "Archivist",
        id: "a1",
    });
    assert!(
        from_assistant.contains("assistant \"Archivist\"")
            && from_assistant.contains("send_assistant_message")
    );
    assert_eq!(message_body(&format!("{from_assistant}\nHello")), "Hello");
    assert_eq!(message_header(Sender::Wisp), "[Wisp message from Wisp]");
    let wakeup = format!("{}\nCheck HR.", message_header(Sender::Wakeup));
    assert_eq!(message_body(&wakeup), "Check HR.");
    let run = message_header(Sender::Automation { name: "Triage" });
    assert_eq!(
        run,
        "[Wisp message from your scheduled automation \"Triage\"]"
    );
    assert_eq!(message_body(&format!("{run}\nDo it.")), "Do it.");
    assert_eq!(excerpt("abcdef", 3), "abc…");
    assert_eq!(excerpt(" ab ", 3), "ab");
}

#[tokio::test]
async fn forwards_and_checks_wakeup_calls() {
    let tx = echo();
    let tool = |name: &str, args: Value, scope: Scope, disabled: DisabledTools| {
        let tx = tx.clone();
        let message = call(1, "tools/call", json!({ "name": name, "arguments": args }));
        async move {
            handle_rpc(message, "me", scope, &tx, &disabled)
                .await
                .unwrap()
        }
    };
    let text = |reply: &Value| {
        serde_json::from_str::<Value>(reply["result"]["content"][0]["text"].as_str().unwrap())
            .unwrap()
    };

    let at = tool(
        "schedule_wakeup",
        json!({ "at": " 2026-10-10T09:00 ", "message": " Check HR. " }),
        Scope::Project,
        none(),
    )
    .await;
    assert_eq!(
        text(&at),
        json!({ "at": "2026-10-10T09:00", "in_minutes": null, "message": "Check HR." })
    );
    let later = tool(
        "schedule_wakeup",
        json!({ "in_minutes": 90, "message": "Later" }),
        Scope::Project,
        none(),
    )
    .await;
    assert_eq!(text(&later)["in_minutes"], 90);
    let listed = tool("list_wakeups", json!({}), Scope::Project, none()).await;
    assert_eq!(text(&listed), json!("list_wakeups"));
    let cancelled = tool(
        "cancel_wakeup",
        json!({ "id": "w1" }),
        Scope::Project,
        none(),
    )
    .await;
    assert_eq!(text(&cancelled), json!({ "cancel": "w1" }));

    // Assistants have them too.
    let from_assistant = tool(
        "schedule_wakeup",
        json!({ "in_minutes": 5, "message": "Hi" }),
        Scope::Assistants,
        none(),
    )
    .await;
    assert!(from_assistant["result"].get("isError").is_none());

    for args in [
        json!({ "message": "No time" }),
        json!({ "at": "2026-10-10T09:00", "in_minutes": 5, "message": "Both" }),
        json!({ "in_minutes": 0, "message": "Now" }),
        json!({ "in_minutes": -5, "message": "Past" }),
        json!({ "in_minutes": "5", "message": "Text" }),
        json!({ "in_minutes": 5 }),
        json!({ "in_minutes": 5, "message": "  " }),
        json!({ "in_minutes": 5, "message": "x".repeat(MAX_MESSAGE_CHARS + 1) }),
    ] {
        let bad = tool("schedule_wakeup", args.clone(), Scope::Project, none()).await;
        assert_eq!(bad["result"]["isError"], true, "{args}");
    }
    let no_id = tool("cancel_wakeup", json!({}), Scope::Project, none()).await;
    assert_eq!(no_id["result"]["isError"], true);

    let off = tool(
        "list_wakeups",
        json!({}),
        Scope::Assistants,
        disabling(&["wakeups"]),
    )
    .await;
    assert_eq!(
        off["result"]["content"][0]["text"],
        "This tool is turned off in Wisp settings."
    );
    let init = handle_rpc(
        call(2, "initialize", json!({})),
        "me",
        Scope::Assistants,
        &tx,
        &disabling(&[
            "assistant_intercom",
            "canvas",
            "search",
            "skills",
            "browser",
        ]),
    )
    .await
    .unwrap();
    let instructions = init["result"]["instructions"].as_str().unwrap();
    assert!(
        instructions.starts_with("Use schedule_wakeup to have Wisp message you again")
            && instructions.contains("list_wakeups")
            && instructions.contains("cancel_wakeup")
            && instructions.contains("in the user's time zone"),
        "{instructions}"
    );
}

async fn call_tool(name: &str, args: Value, scope: Scope, tx: &ToolSender) -> Value {
    handle_rpc(
        call(1, "tools/call", json!({ "name": name, "arguments": args })),
        "me",
        scope,
        tx,
        &none(),
    )
    .await
    .unwrap()["result"]
        .clone()
}

#[tokio::test]
async fn mcp_tools_reach_both_scopes_and_turn_off_together() {
    let tx = echo();
    for scope in [Scope::Project, Scope::Assistants] {
        let list = handle_rpc(call(1, "tools/list", json!({})), "me", scope, &tx, &none())
            .await
            .unwrap();
        assert!(
            mcp_tools::TOOLS
                .iter()
                .all(|t| tool_names(&list).contains(&t.name))
        );
        let init = handle_rpc(call(2, "initialize", json!({})), "me", scope, &tx, &none())
            .await
            .unwrap();
        let text = init["result"]["instructions"].as_str().unwrap();
        assert!(text.contains("request_mcp_secrets") && text.contains("never see the values"));

        let off = disabling(&["mcp"]);
        let list = handle_rpc(call(3, "tools/list", json!({})), "me", scope, &tx, &off)
            .await
            .unwrap();
        assert!(!tool_names(&list).iter().any(|t| t.contains("mcp")));
        let refused = handle_rpc(
            call(4, "tools/call", json!({ "name": "list_mcp_servers" })),
            "me",
            scope,
            &tx,
            &off,
        )
        .await
        .unwrap();
        assert_eq!(
            refused["result"]["content"][0]["text"],
            "This tool is turned off in Wisp settings."
        );
    }
    let schema = handle_rpc(
        call(5, "tools/list", json!({})),
        "me",
        Scope::Project,
        &tx,
        &none(),
    )
    .await
    .unwrap();
    let create = schema["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["name"] == "create_mcp_server")
        .unwrap();
    assert_eq!(create["inputSchema"]["required"], json!(["name", "kind"]));
    assert!(create["inputSchema"]["properties"]["secret_names"].is_object());
}

#[tokio::test]
async fn parses_and_checks_mcp_calls() {
    let tx = echo();
    let forwarded = |result: &Value| {
        let text = result["content"][0]["text"].as_str().unwrap();
        serde_json::from_str::<Value>(text).unwrap()["mcp"]
            .as_str()
            .unwrap()
            .to_string()
    };
    let created = call_tool(
        "create_mcp_server",
        json!({ "name": " GitHub ", "kind": "stdio", "command": "npx",
                "args": ["-y", "github"], "secret_names": ["GITHUB_TOKEN", "GITHUB_TOKEN"] }),
        Scope::Project,
        &tx,
    )
    .await;
    assert_eq!(
        forwarded(&created),
        format!(
            "{:?}",
            McpCall::Create {
                id: None,
                change: McpChange {
                    name: Some("GitHub".into()),
                    kind: Some(crate::mcp::McpKind::Stdio),
                    command: Some("npx".into()),
                    args: Some(vec!["-y".into(), "github".into()]),
                    secret_names: Some(vec!["GITHUB_TOKEN".into()]),
                    ..Default::default()
                },
            }
        )
    );
    let secrets = call_tool(
        "request_mcp_secrets",
        json!({ "id": "github" }),
        Scope::Assistants,
        &tx,
    )
    .await;
    assert!(secrets.get("isError").is_none(), "{secrets}");
    let jira = call_tool(
        "create_mcp_server",
        json!({ "name": "Jira", "kind": "http", "url": "https://mcp.atlassian.com/v1/mcp",
                "oauth": true }),
        Scope::Project,
        &tx,
    )
    .await;
    assert_eq!(
        forwarded(&jira),
        format!(
            "{:?}",
            McpCall::Create {
                id: None,
                change: McpChange {
                    name: Some("Jira".into()),
                    kind: Some(crate::mcp::McpKind::Http),
                    url: Some("https://mcp.atlassian.com/v1/mcp".into()),
                    oauth: Some(true),
                    ..Default::default()
                },
            }
        )
    );
    let sign_in = call_tool(
        "request_mcp_sign_in",
        json!({ "id": "jira", "reason": "To read tickets." }),
        Scope::Project,
        &tx,
    )
    .await;
    assert_eq!(
        forwarded(&sign_in),
        format!(
            "{:?}",
            McpCall::RequestSignIn {
                id: "jira".into(),
                reason: Some("To read tickets.".into()),
            }
        )
    );

    for (name, args, error) in [
        ("request_mcp_sign_in", json!({}), "`id`"),
        (
            "update_mcp_server",
            json!({ "id": "x", "oauth": "yes" }),
            "true or false",
        ),
        (
            "create_mcp_server",
            json!({ "name": "x" }),
            "`kind` is required",
        ),
        (
            "create_mcp_server",
            json!({ "name": "x", "kind": "stdio" }),
            "needs a `command`",
        ),
        (
            "create_mcp_server",
            json!({ "name": "x", "kind": "http", "url": "ftp://x" }),
            "must start with https://",
        ),
        (
            "create_mcp_server",
            json!({ "name": "x", "kind": "sse", "url": "https://x" }),
            "`kind` must be",
        ),
        (
            "create_mcp_server",
            json!({ "name": "x", "kind": "stdio", "command": "x",
                    "secret_names": ["GITHUB_TOKEN=ghp_123"] }),
            "holds names, not values",
        ),
        (
            "create_mcp_server",
            json!({ "name": "x", "kind": "stdio", "command": "x", "args": [1] }),
            "list of text",
        ),
        (
            "create_mcp_server",
            json!({ "id": "git hub", "name": "x", "kind": "stdio", "command": "x" }),
            "`id` may only hold",
        ),
        (
            "update_mcp_server",
            json!({ "id": "x", "reason": "tidy" }),
            "at least one field",
        ),
        ("update_mcp_server", json!({ "enabled": false }), "`id`"),
        (
            "update_mcp_server",
            json!({ "id": "x", "enabled": "no" }),
            "true or false",
        ),
        ("delete_mcp_server", json!({}), "`id`"),
        (
            "request_mcp_secrets",
            json!({ "id": "x", "names": "TOKEN" }),
            "list of names",
        ),
        ("test_mcp_server", json!({ "id": "" }), "cannot be empty"),
    ] {
        let result = call_tool(name, args.clone(), Scope::Project, &tx).await;
        assert_eq!(result["isError"], true, "{name} {args}");
        let text = result["content"][0]["text"].as_str().unwrap();
        assert!(text.contains(error), "{name} {args}: {text}");
    }
}

#[tokio::test]
async fn approval_calls_wait_for_the_answer() {
    let (tx, mut rx) = mpsc::unbounded::<ToolRequest>();
    let pending = tokio::spawn(async move {
        call_tool(
            "delete_mcp_server",
            json!({ "id": "github" }),
            Scope::Project,
            &tx,
        )
        .await
    });
    let request = rx.next().await.unwrap();
    assert_eq!(
        request.call,
        ToolCall::Mcp(McpCall::Delete {
            id: "github".into(),
            reason: None
        })
    );
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    assert!(!pending.is_finished());
    request
        .reply
        .send(Ok(json!({ "status": "approved" })))
        .unwrap();
    let result = pending.await.unwrap();
    assert!(
        result["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("approved")
    );
}

#[::core::prelude::v1::test]
fn browser_tools_reach_their_sessions_endpoint_with_its_own_token() {
    let server = LocalServer::start(echo(), none()).unwrap();
    let npx = std::path::Path::new("/usr/bin/npx");
    let first = server.browser_mcp_server("s1", npx);
    let McpTransport::Stdio { command, args, env } = &first.transport else {
        panic!("stdio server");
    };
    assert_eq!(first.name, BROWSER_SERVER_NAME);
    assert_eq!(command, "/usr/bin/npx");
    assert_eq!(args[1], CHROME_DEVTOOLS_MCP);
    let endpoint = &args[args.iter().position(|a| a == "--wsEndpoint").unwrap() + 1];
    assert_eq!(
        endpoint,
        &format!("{}/cdp/s1", server.base_url.replace("http://", "ws://"))
    );
    assert!(args.contains(&"--no-usage-statistics".to_string()));
    assert!(
        env.iter()
            .any(|(k, _)| k == "CHROME_DEVTOOLS_MCP_NO_UPDATE_CHECKS")
    );
    let headers = |server: &McpServer| {
        let McpTransport::Stdio { args, .. } = &server.transport else {
            panic!()
        };
        args[args.iter().position(|a| a == "--wsHeaders").unwrap() + 1].clone()
    };
    // The same session keeps its token; another gets its own.
    assert_eq!(
        headers(&first),
        headers(&server.browser_mcp_server("s1", npx))
    );
    assert_ne!(
        headers(&first),
        headers(&server.browser_mcp_server("s2", npx))
    );
    let token: Value = serde_json::from_str(&headers(&first)).unwrap();
    assert!(
        token["Authorization"]
            .as_str()
            .unwrap()
            .starts_with("Bearer zp-cdp-")
    );
}

#[tokio::test]
async fn browser_connections_need_their_sessions_token() {
    use tokio_tungstenite::tungstenite::client::IntoClientRequest as _;
    let server = LocalServer::start(echo(), none()).unwrap();
    let npx = std::path::Path::new("npx");
    let McpTransport::Stdio { args, .. } = server.browser_mcp_server("s1", npx).transport else {
        panic!()
    };
    server.browser_mcp_server("s2", npx);
    let endpoint = format!("{}/cdp/s2", server.base_url.replace("http://", "ws://"));
    let header: Value =
        serde_json::from_str(&args[args.iter().position(|a| a == "--wsHeaders").unwrap() + 1])
            .unwrap();
    let mut request = endpoint.into_client_request().unwrap();
    request.headers_mut().insert(
        "Authorization",
        header["Authorization"].as_str().unwrap().parse().unwrap(),
    );
    // s1's token doesn't open s2's connection.
    let refused = tokio_tungstenite::connect_async(request).await.unwrap_err();
    assert!(refused.to_string().contains("401"), "{refused}");
}

#[::core::prelude::v1::test]
fn browser_instructions_follow_the_browser_tools() {
    assert!(instructions(&[], true).contains("`browser` MCP tools"));
    assert!(!instructions(&["open_markdown"], false).contains("browser"));
    let off = BTreeSet::from([BROWSER_GROUP.to_string()]);
    assert!(!browser_tools_on(&off));
}

#[tokio::test]
async fn agents_narrow_a_sessions_tools() {
    let tx = echo();
    let allowed = BTreeSet::from(["list_sessions".to_string(), "tickets".to_string()]);
    let list = handle_session_rpc(
        call(1, "tools/list", json!({})),
        "s1",
        Scope::Project,
        &tx,
        &none(),
        Some(&allowed),
    )
    .await
    .unwrap();
    // A group id in the list allows the group's tools.
    assert_eq!(
        tool_names(&list),
        [
            "list_sessions",
            "list_tickets",
            "create_ticket",
            "edit_ticket"
        ]
    );
    // Settings still apply on top of the agent.
    let list = handle_session_rpc(
        call(2, "tools/list", json!({})),
        "s1",
        Scope::Project,
        &tx,
        &disabling(&["list_tickets"]),
        Some(&allowed),
    )
    .await
    .unwrap();
    assert_eq!(
        tool_names(&list),
        ["list_sessions", "create_ticket", "edit_ticket"]
    );
    let refused = handle_session_rpc(
        call(3, "tools/call", json!({ "name": "send_message" })),
        "s1",
        Scope::Project,
        &tx,
        &none(),
        Some(&allowed),
    )
    .await
    .unwrap();
    assert_eq!(refused["result"]["isError"], true);
    assert_eq!(
        refused["result"]["content"][0]["text"],
        "This session's agent doesn't allow this tool."
    );
    let allowed_call = handle_session_rpc(
        call(4, "tools/call", json!({ "name": "list_sessions" })),
        "s1",
        Scope::Project,
        &tx,
        &none(),
        Some(&allowed),
    )
    .await
    .unwrap();
    assert!(allowed_call["result"]["isError"].is_null());

    assert!(agent_allows(None, BROWSER_GROUP));
    assert!(!agent_allows(Some(&allowed), BROWSER_GROUP));
    let browser = BTreeSet::from([BROWSER_GROUP.to_string()]);
    assert!(agent_allows(Some(&browser), BROWSER_GROUP));
}

#[tokio::test]
async fn the_server_applies_each_sessions_agent() {
    let server = LocalServer::start(echo(), none()).unwrap();
    let list = |session: &'static str| {
        let McpTransport::Http { url, headers } =
            server.mcp_server(session, Scope::Project).transport
        else {
            panic!()
        };
        async move {
            let (name, value) = &headers[0];
            reqwest::Client::new()
                .post(&url)
                .header(name, value)
                .json(&call(1, "tools/list", json!({})))
                .send()
                .await
                .unwrap()
                .json::<Value>()
                .await
                .unwrap()
        }
    };
    let everything = tool_names(&list("free").await).len();
    server.set_session_tools("agent", Some(BTreeSet::from(["list_sessions".to_string()])));
    assert_eq!(tool_names(&list("agent").await), ["list_sessions"]);
    assert_eq!(tool_names(&list("free").await).len(), everything);
    server.set_session_tools("agent", None);
    assert_eq!(tool_names(&list("agent").await).len(), everything);
}
