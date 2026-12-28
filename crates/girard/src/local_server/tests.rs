use futures::StreamExt as _;

use super::*;

/// Answers every request with the call it carried, as JSON.
fn echo() -> ToolSender {
    let (tx, mut rx) = mpsc::unbounded::<ToolRequest>();
    crate::runtime::rt().spawn(async move {
        while let Some(req) = rx.next().await {
            let value = match req.call {
                ToolCall::List => json!({ "caller": req.caller, "call": "list" }),
                ToolCall::Send { to, message } => {
                    json!({ "caller": req.caller, "to": to, "message": message })
                }
                ToolCall::ListTickets { stages } => {
                    let stages: Vec<_> = stages.into_iter().map(Stage::id).collect();
                    json!({ "caller": req.caller, "stages": stages })
                }
                ToolCall::CreateTicket {
                    title,
                    description,
                    attachments,
                } => {
                    let mut value =
                        json!({ "caller": req.caller, "title": title, "description": description });
                    if !attachments.is_empty() {
                        value["attachments"] = json!(attachments);
                    }
                    value
                }
                ToolCall::EditTicket {
                    id,
                    title,
                    description,
                    add_attachments,
                    remove_attachments,
                } => {
                    let mut value = json!({ "id": id, "title": title, "description": description });
                    if !add_attachments.is_empty() || !remove_attachments.is_empty() {
                        value["add"] = json!(add_attachments);
                        value["remove"] = json!(remove_attachments);
                    }
                    value
                }
                ToolCall::OpenMarkdown { path } => json!({ "caller": req.caller, "path": path }),
                ToolCall::OpenDocument { path } => {
                    json!({ "caller": req.caller, "document": path })
                }
                ToolCall::ReadDocument {
                    path,
                    offset,
                    max_chars,
                } => json!({ "document": path, "offset": offset, "max_chars": max_chars }),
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
                ToolCall::Graph(call) => json!({ "caller": req.caller, "graph": call.tool, "args": call.args }),
                ToolCall::Computer(ComputerCall::Screenshot { .. }) => {
                    mcp_content(vec![png_block(b"png"), text_block("A screenshot.")])
                }
                ToolCall::Computer(call) => {
                    json!({ "caller": req.caller, "computer": format!("{call:?}") })
                }
                ToolCall::AskUser { questions } => json!({ "caller": req.caller, "ask": questions }),
                ToolCall::PublishHomeBrief(brief) => {
                    json!({ "caller": req.caller, "headline": brief.headline })
                }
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
        &tx,
        &none(),
    )
    .await
    .unwrap();
    assert_eq!(
        unknown["result"]["protocolVersion"],
        mcp_client::protocol::LEGACY[0]
    );

    let notification = json!({ "jsonrpc": "2.0", "method": "notifications/initialized" });
    assert!(handle_rpc(notification, "s1", &tx, &none()).await.is_none());

    let list = handle_rpc(call(3, "tools/list", json!({})), "s1", &tx, &none())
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
            "open_document",
            "read_document",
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
            "list_apps",
            "request_computer_access",
            "screenshot",
            "click",
            "move_mouse",
            "drag",
            "scroll",
            "type_text",
            "press_keys",
            "stop_computer_use",
        ]
    );

    let missing = handle_rpc(call(4, "resources/list", json!({})), "s1", &tx, &none())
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
    let girard = server.mcp_server("s1");
    // Girard's own tools run without the harness asking for permission.
    assert!(girard.trusted);
    let McpTransport::Http { url, headers } = girard.transport else {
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
    let rpc = |message| handle_rpc(message, "me", &tx, &messaging_off);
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
            "open_document",
            "read_document",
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
            "list_apps",
            "request_computer_access",
            "screenshot",
            "click",
            "move_mouse",
            "drag",
            "scroll",
            "type_text",
            "press_keys",
            "stop_computer_use",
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
        "This tool is turned off in Girard settings."
    );
    let listed = rpc(call(4, "tools/call", json!({ "name": "list_sessions" })))
        .await
        .unwrap();
    assert!(listed["result"].get("isError").is_none());

    let all_off = disabling(&[
        "intercom", "tickets", "canvas", "search", "skills", "wakeups", "mcp", "computer",
    ]);
    let list = handle_rpc(call(5, "tools/list", json!({})), "me", &tx, &all_off)
        .await
        .unwrap();
    assert_eq!(list["result"]["tools"], json!([]));
}

#[tokio::test]
async fn ticket_tools_turn_off_apart_from_intercom() {
    let tx = echo();
    let tickets_off = disabling(&["tickets"]);
    let init = handle_rpc(call(1, "initialize", json!({})), "me", &tx, &tickets_off)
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
        "computer",
    ]);
    let init = handle_rpc(call(3, "initialize", json!({})), "me", &tx, &intercom_off)
        .await
        .unwrap();
    assert_eq!(
        init["result"]["instructions"],
        "Use list_tickets to see this project's Kanban board and edit_ticket to change tickets \
still in Backlog or To Do. Only the user moves tickets between columns."
    );
}

#[tokio::test]
async fn forwards_and_checks_ticket_calls() {
    let tx = echo();
    let tool = |name: &str, args: Value| {
        let tx = tx.clone();
        let message = call(1, "tools/call", json!({ "name": name, "arguments": args }));
        async move { handle_rpc(message, "me", &tx, &none()).await.unwrap() }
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

    let attached = tool(
        "create_ticket",
        json!({ "title": "t", "description": "d", "attachments": [" shot.png "] }),
    )
    .await;
    assert_eq!(text(&attached)["attachments"], json!(["shot.png"]));
    // Attachments alone are an edit.
    let detached = tool(
        "edit_ticket",
        json!({ "id": "t1", "remove_attachments": ["shot.png"] }),
    )
    .await;
    assert_eq!(text(&detached)["add"], json!([]));
    assert_eq!(text(&detached)["remove"], json!(["shot.png"]));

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
        (
            "create_ticket",
            json!({ "title": "t", "description": "d", "attachments": "a.png" }),
        ),
        (
            "create_ticket",
            json!({ "title": "t", "description": "d", "attachments": [""] }),
        ),
        ("edit_ticket", json!({ "id": "t1", "add_attachments": [1] })),
        ("edit_ticket", json!({ "id": "t1", "add_attachments": [] })),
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
async fn forwards_and_checks_web_search() {
    let tx = echo();
    let rpc = |args: Value, disabled: DisabledTools| {
        let tx = tx.clone();
        let message = call(
            1,
            "tools/call",
            json!({ "name": "web_search", "arguments": args }),
        );
        async move { handle_rpc(message, "me", &tx, &disabled).await.unwrap() }
    };
    let text = |v: &Value| {
        v["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .to_string()
    };
    let searched = rpc(json!({ "query": " rust axum " }), none()).await;
    assert_eq!(
        text(&searched),
        serde_json::to_string_pretty(&json!({ "query": "rust axum", "max_results": 10 })).unwrap()
    );
    let many = rpc(json!({ "query": "q", "max_results": 500 }), none()).await;
    assert!(text(&many).contains("\"max_results\": 20"), "{many}");
    let few = rpc(json!({ "query": "q", "max_results": 0 }), none()).await;
    assert!(text(&few).contains("\"max_results\": 1"), "{few}");
    for args in [
        json!({}),
        json!({ "query": "  " }),
        json!({ "query": "q", "max_results": "ten" }),
    ] {
        let bad = rpc(args.clone(), none()).await;
        assert_eq!(bad["result"]["isError"], true, "{args}");
    }
    let off = rpc(json!({ "query": "q" }), disabling(&["search"])).await;
    assert_eq!(text(&off), "This tool is turned off in Girard settings.");
    let init = handle_rpc(call(2, "initialize", json!({})), "me", &tx, &none())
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
        async move { handle_rpc(message, "me", &tx, &disabled).await.unwrap() }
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
        "This tool is turned off in Girard settings."
    );
    let init = handle_rpc(call(2, "initialize", json!({})), "me", &tx, &none())
        .await
        .unwrap();
    assert!(
        init["result"]["instructions"]
            .as_str()
            .unwrap()
            .contains("open_markdown")
    );
}

#[test]
fn reads_document_arguments() {
    let parse = |args: Value| {
        let spec = TOOL_GROUPS.iter().flat_map(|g| g.tools);
        let spec = spec.into_iter().find(|t| t.name == "read_document");
        (spec.unwrap().parse)(&args)
    };
    let read = |args| match parse(args).unwrap_or_else(|e| panic!("{e}")) {
        ToolCall::ReadDocument {
            path,
            offset,
            max_chars,
        } => (path, offset, max_chars),
        _ => panic!("another call"),
    };
    let a = "a.docx".to_string();
    assert_eq!(
        read(json!({ "path": "a.docx" })),
        (a.clone(), 0, DEFAULT_DOCUMENT_CHARS)
    );
    assert_eq!(
        read(json!({ "path": "a.docx", "offset": 7, "max_chars": 9_000_000 })),
        (a, 7, MAX_DOCUMENT_CHARS)
    );
    for args in [
        json!({}),
        json!({ "path": "a.docx", "offset": -1 }),
        json!({ "path": "a.docx", "max_chars": "many" }),
    ] {
        assert!(parse(args.clone()).is_err(), "{args}");
    }
}

#[tokio::test]
async fn forwards_and_checks_skill_calls() {
    let tx = echo();
    let list = handle_rpc(call(1, "tools/list", json!({})), "me", &tx, &none())
        .await
        .unwrap();
    let names = tool_names(&list);
    assert!(
        names.windows(2).any(|w| w == ["list_skills", "save_skill"]),
        "{names:?}"
    );
    let init = handle_rpc(call(2, "initialize", json!({})), "me", &tx, &none())
        .await
        .unwrap();
    assert!(
        init["result"]["instructions"]
            .as_str()
            .unwrap()
            .contains("save_skill")
    );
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
        &tx,
        &disabling(&["skills"]),
    )
    .await
    .unwrap();
    assert!(!tool_names(&off).contains(&"save_skill"));
}

#[test]
fn strips_only_the_girard_header() {
    let text = format!(
        "{}\nRebase now.\nThanks",
        message_header(Sender::Session { name: "A", id: "1" })
    );
    assert_eq!(message_body(&text), "Rebase now.\nThanks");
    assert_eq!(message_body("Plain\ntext"), "Plain\ntext");
    assert_eq!(
        message_header(Sender::Girard),
        "[Girard message from Girard]"
    );
    let wakeup = format!("{}\nCheck HR.", message_header(Sender::Wakeup));
    assert_eq!(message_body(&wakeup), "Check HR.");
    let run = message_header(Sender::Automation { name: "Triage" });
    assert_eq!(
        run,
        "[Girard message from your scheduled automation \"Triage\"]"
    );
    assert_eq!(message_body(&format!("{run}\nDo it.")), "Do it.");
}

#[tokio::test]
async fn forwards_and_checks_wakeup_calls() {
    let tx = echo();
    let tool = |name: &str, args: Value, disabled: DisabledTools| {
        let tx = tx.clone();
        let message = call(1, "tools/call", json!({ "name": name, "arguments": args }));
        async move { handle_rpc(message, "me", &tx, &disabled).await.unwrap() }
    };
    let text = |reply: &Value| {
        serde_json::from_str::<Value>(reply["result"]["content"][0]["text"].as_str().unwrap())
            .unwrap()
    };

    let at = tool(
        "schedule_wakeup",
        json!({ "at": " 2026-10-10T09:00 ", "message": " Check HR. " }),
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
        none(),
    )
    .await;
    assert_eq!(text(&later)["in_minutes"], 90);
    let listed = tool("list_wakeups", json!({}), none()).await;
    assert_eq!(text(&listed), json!("list_wakeups"));
    let cancelled = tool("cancel_wakeup", json!({ "id": "w1" }), none()).await;
    assert_eq!(text(&cancelled), json!({ "cancel": "w1" }));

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
        let bad = tool("schedule_wakeup", args.clone(), none()).await;
        assert_eq!(bad["result"]["isError"], true, "{args}");
    }
    let no_id = tool("cancel_wakeup", json!({}), none()).await;
    assert_eq!(no_id["result"]["isError"], true);

    let off = tool("list_wakeups", json!({}), disabling(&["wakeups"])).await;
    assert_eq!(
        off["result"]["content"][0]["text"],
        "This tool is turned off in Girard settings."
    );
    let init = handle_rpc(
        call(2, "initialize", json!({})),
        "me",
        &tx,
        &disabling(&[
            "intercom", "tickets", "canvas", "search", "skills", "browser",
        ]),
    )
    .await
    .unwrap();
    let instructions = init["result"]["instructions"].as_str().unwrap();
    assert!(
        instructions.starts_with("Use schedule_wakeup to have Girard message you again")
            && instructions.contains("list_wakeups")
            && instructions.contains("cancel_wakeup")
            && instructions.contains("in the user's time zone"),
        "{instructions}"
    );
}

async fn call_tool(name: &str, args: Value, tx: &ToolSender) -> Value {
    handle_rpc(
        call(1, "tools/call", json!({ "name": name, "arguments": args })),
        "me",
        tx,
        &none(),
    )
    .await
    .unwrap()["result"]
        .clone()
}

#[tokio::test]
async fn mcp_tools_are_listed_and_turn_off_together() {
    let tx = echo();
    let list = handle_rpc(call(1, "tools/list", json!({})), "me", &tx, &none())
        .await
        .unwrap();
    assert!(
        mcp_tools::TOOLS
            .iter()
            .all(|t| tool_names(&list).contains(&t.name))
    );
    let init = handle_rpc(call(2, "initialize", json!({})), "me", &tx, &none())
        .await
        .unwrap();
    let text = init["result"]["instructions"].as_str().unwrap();
    assert!(text.contains("request_mcp_secrets") && text.contains("never see the values"));

    let off = disabling(&["mcp"]);
    let list = handle_rpc(call(3, "tools/list", json!({})), "me", &tx, &off)
        .await
        .unwrap();
    assert!(!tool_names(&list).iter().any(|t| t.contains("mcp")));
    let refused = handle_rpc(
        call(4, "tools/call", json!({ "name": "list_mcp_servers" })),
        "me",
        &tx,
        &off,
    )
    .await
    .unwrap();
    assert_eq!(
        refused["result"]["content"][0]["text"],
        "This tool is turned off in Girard settings."
    );
    let schema = handle_rpc(call(5, "tools/list", json!({})), "me", &tx, &none())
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
    let secrets = call_tool("request_mcp_secrets", json!({ "id": "github" }), &tx).await;
    assert!(secrets.get("isError").is_none(), "{secrets}");
    let jira = call_tool(
        "create_mcp_server",
        json!({ "name": "Jira", "kind": "http", "url": "https://mcp.atlassian.com/v1/mcp",
                "oauth": true }),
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
        let result = call_tool(name, args.clone(), &tx).await;
        assert_eq!(result["isError"], true, "{name} {args}");
        let text = result["content"][0]["text"].as_str().unwrap();
        assert!(text.contains(error), "{name} {args}: {text}");
    }
}

#[tokio::test]
async fn approval_calls_wait_for_the_answer() {
    let (tx, mut rx) = mpsc::unbounded::<ToolRequest>();
    let pending = tokio::spawn(async move {
        call_tool("delete_mcp_server", json!({ "id": "github" }), &tx).await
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
    assert!(first.trusted);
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
            .starts_with("Bearer girard-cdp-")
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
    let scope = SessionScope {
        allowed: Some(allowed.clone()),
        no_project: false,
        ask_user: false,
        home_brief: false,
        mcp_skills: None,
    };
    let list = handle_session_rpc(call(1, "tools/list", json!({})), "s1", &tx, &none(), &scope)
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
        &tx,
        &disabling(&["list_tickets"]),
        &scope,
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
        &tx,
        &none(),
        &scope,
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
        &tx,
        &none(),
        &scope,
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
async fn only_the_home_brief_session_publishes_to_home() {
    let tx = echo();
    let brief = || {
        call(
            1,
            "tools/call",
            json!({ "name": "publish_home_brief", "arguments": { "headline": "Calm day." } }),
        )
    };
    let only_home = BTreeSet::from(["publish_home_brief".to_string()]);
    let other = SessionScope {
        allowed: Some(only_home.clone()),
        no_project: true,
        ask_user: false,
        home_brief: false,
        mcp_skills: None,
    };
    let refused = handle_session_rpc(brief(), "s1", &tx, &none(), &other)
        .await
        .unwrap();
    assert_eq!(refused["result"]["isError"], true);
    assert_eq!(
        refused["result"]["content"][0]["text"],
        "Only the Home brief automation publishes to Home."
    );
    // So an agent allowed only that tool gets nothing elsewhere.
    assert!(!super::allows(
        Some(&only_home),
        false,
        false,
        false,
        "publish_home_brief"
    ));
    let home = SessionScope {
        home_brief: true,
        ..other
    };
    assert!(super::allows(
        Some(&only_home),
        false,
        false,
        true,
        "publish_home_brief"
    ));
    let published = handle_session_rpc(brief(), "s1", &tx, &none(), &home)
        .await
        .unwrap();
    assert!(published["result"]["isError"].is_null(), "{published}");
}

#[tokio::test]
async fn the_server_applies_each_sessions_agent() {
    let server = LocalServer::start(echo(), none()).unwrap();
    let list = |session: &'static str| {
        let McpTransport::Http { url, headers } = server.mcp_server(session).transport else {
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
    server.set_session_tools(
        "agent",
        Some(BTreeSet::from(["list_sessions".to_string()])),
        true,
        false,
        false,
        None,
    );
    assert_eq!(tool_names(&list("agent").await), ["list_sessions"]);
    assert_eq!(tool_names(&list("free").await).len(), everything);
    server.set_session_tools("agent", None, true, false, false, None);
    assert_eq!(tool_names(&list("agent").await).len(), everything);
    // Without a project, the project's tools go.
    server.set_session_tools("solo", None, false, false, false, None);
    let solo = list("solo").await;
    let solo = tool_names(&solo);
    assert!(solo.contains(&"list_wakeups") && !solo.contains(&"list_tickets"));
    server.set_session_tools("solo", None, true, false, false, None);
    assert_eq!(tool_names(&list("solo").await).len(), everything);
    // A harness without a question tool of its own gets ask_user too.
    assert!(!tool_names(&list("free").await).contains(&"ask_user"));
    server.set_session_tools("copilot", None, true, true, false, None);
    let copilot = list("copilot").await;
    assert!(tool_names(&copilot).contains(&"ask_user"));
    assert_eq!(tool_names(&copilot).len(), everything + 1);
    // Only the Home brief automation's session publishes to Home.
    assert!(!tool_names(&list("free").await).contains(&"publish_home_brief"));
    server.set_session_tools("home", None, false, false, true, None);
    assert!(tool_names(&list("home").await).contains(&"publish_home_brief"));
}

#[::core::prelude::v1::test]
fn project_tools_are_marked() {
    for tool in [
        "intercom",
        "list_sessions",
        "send_message",
        "tickets",
        "edit_ticket",
    ] {
        assert!(needs_project(tool), "{tool}");
    }
    assert!(needs_project(BROWSER_GROUP));
    for tool in [
        "canvas",
        "open_markdown",
        "web_search",
        "save_skill",
        "list_wakeups",
    ] {
        assert!(!needs_project(tool), "{tool}");
    }
    assert!(!needs_project("list_mcp_servers"));
}

#[tokio::test]
async fn sessions_without_a_project_get_only_project_free_tools() {
    let tx = echo();
    let solo = SessionScope {
        allowed: None,
        no_project: true,
        ask_user: false,
        home_brief: false,
        mcp_skills: None,
    };
    let list = handle_session_rpc(call(1, "tools/list", json!({})), "s1", &tx, &none(), &solo)
        .await
        .unwrap();
    let names = tool_names(&list);
    for tool in [
        "list_wakeups",
        "web_search",
        "list_skills",
        "open_markdown",
        "list_mcp_servers",
    ] {
        assert!(names.contains(&tool), "{tool} missing from {names:?}");
    }
    for tool in [
        "list_sessions",
        "send_message",
        "list_tickets",
        "create_ticket",
        "edit_ticket",
    ] {
        assert!(!names.contains(&tool), "{tool} offered: {names:?}");
    }
    let refused = handle_session_rpc(
        call(2, "tools/call", json!({ "name": "list_tickets" })),
        "s1",
        &tx,
        &none(),
        &solo,
    )
    .await
    .unwrap();
    assert_eq!(refused["result"]["isError"], true);
    assert_eq!(
        refused["result"]["content"][0]["text"],
        "This tool needs a project, and your session doesn't belong to one."
    );
    let answered = handle_session_rpc(
        call(3, "tools/call", json!({ "name": "list_wakeups" })),
        "s1",
        &tx,
        &none(),
        &solo,
    )
    .await
    .unwrap();
    assert!(answered["result"]["isError"].is_null());
    let init = handle_session_rpc(call(4, "initialize", json!({})), "s1", &tx, &none(), &solo)
        .await
        .unwrap();
    let text = init["result"]["instructions"].as_str().unwrap();
    assert!(!text.contains("other agent sessions"), "{text}");
    assert!(!text.contains("`browser` MCP tools"), "{text}");
    assert!(!text.contains("list_tickets"), "{text}");
    assert!(text.contains("schedule_wakeup"), "{text}");
    // An agent's list narrows what is left.
    let narrowed = SessionScope {
        allowed: Some(BTreeSet::from(["list_sessions".into(), "wakeups".into()])),
        no_project: true,
        ask_user: false,
        home_brief: false,
        mcp_skills: None,
    };
    let list = handle_session_rpc(
        call(5, "tools/list", json!({})),
        "s1",
        &tx,
        &none(),
        &narrowed,
    )
    .await
    .unwrap();
    assert_eq!(
        tool_names(&list),
        ["schedule_wakeup", "list_wakeups", "cancel_wakeup"]
    );
}

#[tokio::test]
async fn ask_user_is_only_for_harnesses_without_questions() {
    let tx = echo();
    let native = SessionScope::default();
    let copilot = SessionScope {
        ask_user: true,
        home_brief: false,
        ..Default::default()
    };
    let disabled = none();
    let rpc = |message, scope| handle_session_rpc(message, "s1", &tx, &disabled, scope);
    let list = rpc(call(1, "tools/list", json!({})), &native)
        .await
        .unwrap();
    assert!(!tool_names(&list).contains(&"ask_user"));
    let init = rpc(call(2, "initialize", json!({})), &native)
        .await
        .unwrap();
    let text = init["result"]["instructions"].as_str().unwrap();
    assert!(!text.contains("ask_user"), "{text}");
    let question = json!({
        "questions": [{
            "question": "Which color do you prefer?",
            "header": "Color",
            "multiSelect": false,
            "options": [
                { "label": "Red", "description": "The color red." },
                { "label": "Blue", "description": "The color blue.", "preview": "  [blue]  \n", "icon": "x" },
            ],
        }],
    });
    let ask = || {
        call(
            3,
            "tools/call",
            json!({ "name": "ask_user", "arguments": question }),
        )
    };
    let refused = rpc(ask(), &native).await.unwrap();
    assert_eq!(refused["result"]["isError"], true);
    assert_eq!(
        refused["result"]["content"][0]["text"],
        "Your harness has a question tool of its own; use it."
    );

    let list = rpc(call(4, "tools/list", json!({})), &copilot)
        .await
        .unwrap();
    assert!(tool_names(&list).contains(&"ask_user"));
    let init = rpc(call(5, "initialize", json!({})), &copilot)
        .await
        .unwrap();
    let text = init["result"]["instructions"].as_str().unwrap();
    assert!(
        text.contains("Use ask_user to ask the user questions"),
        "{text}"
    );
    let asked = rpc(ask(), &copilot).await.unwrap();
    assert!(asked["result"]["isError"].is_null(), "{asked}");
    let echoed: Value =
        serde_json::from_str(asked["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(echoed["caller"], "s1");
    // Unknown keys are dropped; the card reads what is left. A preview keeps
    // its leading spaces.
    assert_eq!(
        echoed["ask"],
        json!({
            "questions": [{
                "question": "Which color do you prefer?",
                "header": "Color",
                "multiSelect": false,
                "options": [
                    { "label": "Red", "description": "The color red." },
                    { "label": "Blue", "description": "The color blue.", "preview": "  [blue]" },
                ],
            }],
        })
    );
    // An agent's narrowed list, written before the group existed, still
    // lets it through.
    let narrowed = SessionScope {
        allowed: Some(BTreeSet::from(["tickets".into()])),
        no_project: false,
        ask_user: true,
        home_brief: false,
        mcp_skills: None,
    };
    let list = rpc(call(6, "tools/list", json!({})), &narrowed)
        .await
        .unwrap();
    assert_eq!(
        tool_names(&list),
        ["list_tickets", "create_ticket", "edit_ticket", "ask_user"]
    );
    let asked = rpc(ask(), &narrowed).await.unwrap();
    assert!(asked["result"]["isError"].is_null(), "{asked}");
}

#[::core::prelude::v1::test]
fn ask_user_checks_its_questions() {
    let parse = tools::tool("ask_user").unwrap().parse;
    let option = |label: &str| json!({ "label": label });
    let question = |options: Vec<Value>| json!({ "question": "Which?", "options": options });
    let two = || vec![option("A"), option("B")];
    let error = |args: Value| parse(&args).unwrap_err();
    assert_eq!(error(json!({})), "`questions` needs at least one question.");
    assert_eq!(
        error(json!({ "questions": [] })),
        "`questions` needs at least one question."
    );
    assert_eq!(
        error(json!({ "questions": vec![question(two()); 5] })),
        "Ask at most 4 questions at a time."
    );
    assert_eq!(
        error(json!({ "questions": [question(vec![option("A")])] })),
        "`questions[0].options` needs 2 to 4 options."
    );
    assert_eq!(
        error(json!({ "questions": [question(vec![option("A"), option("A")])] })),
        "`questions[0]` has two options labelled \"A\"."
    );
    assert_eq!(
        error(json!({ "questions": [question(vec![option("A"), json!({ "label": 3 })])] })),
        "`questions[0].options[1].label` must be text."
    );
    assert_eq!(
        error(json!({ "questions": [{ "options": two() }] })),
        "`questions[0].question` is required."
    );
    // Answers are keyed by question text.
    assert_eq!(
        error(json!({ "questions": [question(two()), question(two())] })),
        "`questions[1]` repeats the question \"Which?\"; give each question its own text."
    );
    assert_eq!(
        error(
            json!({ "questions": [question(vec![option("A"), json!({ "label": "B", "preview": 1 })])] })
        ),
        "`questions[0].options[1].preview` must be text."
    );
    let Ok(ToolCall::AskUser { questions }) = parse(&json!({ "questions": [question(two())] }))
    else {
        panic!()
    };
    assert_eq!(questions["questions"][0]["header"], "");
    assert_eq!(questions["questions"][0]["multiSelect"], false);
    assert_eq!(questions["questions"][0]["options"][1]["description"], "");
}

#[tokio::test]
async fn microsoft_365_tools_wait_for_a_connection() {
    // Nobody signs in to Microsoft 365 in tests, so its tools stay hidden
    // and refuse calls, and the server says nothing about them.
    let tx = echo();
    let list = handle_rpc(call(1, "tools/list", json!({})), "me", &tx, &none())
        .await
        .unwrap();
    let names = tool_names(&list);
    assert!(
        graph_tools::TOOLS.iter().all(|t| !names.contains(&t.name)),
        "{names:?}"
    );
    let result = call_tool("list_mail", json!({}), &tx).await;
    assert_eq!(result["isError"], true);
    assert!(
        result["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("Settings › Microsoft 365")
    );
    let init = handle_rpc(call(2, "initialize", json!({})), "me", &tx, &none())
        .await
        .unwrap();
    assert!(
        !init["result"]["instructions"]
            .as_str()
            .unwrap()
            .contains("Microsoft 365 tools")
    );
}

#[tokio::test]
async fn computer_use_tools_return_images_and_turn_off_as_a_group() {
    let tx = echo();
    let names = |list: Value| -> Vec<String> {
        list["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .map(|t| t["name"].as_str().unwrap().to_string())
            .collect()
    };
    let list = handle_rpc(call(1, "tools/list", json!({})), "s1", &tx, &none())
        .await
        .unwrap();
    let all = names(list);
    for tool in [
        "list_apps",
        "request_computer_access",
        "screenshot",
        "click",
        "stop_computer_use",
    ] {
        assert!(all.iter().any(|n| n == tool), "{tool}");
    }

    let shot = handle_rpc(
        call(
            2,
            "tools/call",
            json!({ "name": "screenshot", "arguments": {} }),
        ),
        "s1",
        &tx,
        &none(),
    )
    .await
    .unwrap();
    let content = &shot["result"]["content"];
    assert_eq!(content[0]["type"], "image");
    assert_eq!(content[0]["mimeType"], "image/png");
    assert_eq!(content[0]["data"], "cG5n");
    assert_eq!(content[1]["text"], "A screenshot.");
    assert!(shot["result"].get("isError").is_none());

    let off = disabling(&[tools::COMPUTER_GROUP]);
    let list = handle_rpc(call(3, "tools/list", json!({})), "s1", &tx, &off)
        .await
        .unwrap();
    assert!(!names(list).iter().any(|n| n == "screenshot"));
    let refused = handle_rpc(
        call(
            4,
            "tools/call",
            json!({ "name": "click", "arguments": { "x": 1, "y": 1 } }),
        ),
        "s1",
        &tx,
        &off,
    )
    .await
    .unwrap();
    assert_eq!(refused["result"]["isError"], true);

    let init = handle_rpc(call(5, "initialize", json!({})), "s1", &tx, &none())
        .await
        .unwrap();
    assert!(
        init["result"]["instructions"]
            .as_str()
            .unwrap()
            .contains("request_computer_access")
    );
}

/// A modern (2026-07-28) request: its version and capabilities in `_meta`.
fn modern(id: u64, method: &str, params: Value, capabilities: Value) -> Value {
    call(
        id,
        method,
        mcp_client::protocol::with_meta(params, capabilities),
    )
}

fn tasks_capability() -> Value {
    json!({ "extensions": { mcp_client::protocol::EXT_TASKS: {} } })
}

#[tokio::test]
async fn answers_the_stateless_revision() {
    let tx = echo();
    let discover = handle_rpc(
        modern(1, "server/discover", json!({}), json!({})),
        "s1",
        &tx,
        &none(),
    )
    .await
    .unwrap();
    let result = &discover["result"];
    assert_eq!(result["resultType"], "complete");
    assert_eq!(result["supportedVersions"], json!(["2026-07-28"]));
    assert!(result["capabilities"]["tools"].is_object());
    assert!(result["capabilities"]["extensions"][mcp_client::protocol::EXT_TASKS].is_object());
    assert!(
        result["capabilities"]["extensions"][mcp_client::protocol::EXT_SKILLS].is_null(),
        "skills only for sessions that read them over MCP"
    );
    assert_eq!(
        result["_meta"][mcp_client::protocol::META_SERVER_INFO]["name"],
        SERVER_NAME
    );
    assert_eq!(result["cacheScope"], "private");
    assert!(result["instructions"].is_string());

    let list = handle_rpc(
        modern(2, "tools/list", json!({}), json!({})),
        "s1",
        &tx,
        &none(),
    )
    .await
    .unwrap();
    assert_eq!(list["result"]["resultType"], "complete");
    assert_eq!(list["result"]["ttlMs"], 0);
    assert!(!list["result"]["tools"].as_array().unwrap().is_empty());

    let called = handle_rpc(
        modern(
            3,
            "tools/call",
            json!({ "name": "list_sessions" }),
            json!({}),
        ),
        "s1",
        &tx,
        &none(),
    )
    .await
    .unwrap();
    assert_eq!(called["result"]["resultType"], "complete");
    assert!(
        called["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("\"caller\"")
    );

    let mut wrong = modern(4, "tools/list", json!({}), json!({}));
    wrong["params"]["_meta"][mcp_client::protocol::META_PROTOCOL_VERSION] = json!("2027-01-01");
    let refused = handle_rpc(wrong, "s1", &tx, &none()).await.unwrap();
    assert_eq!(
        refused["error"]["code"],
        mcp_client::protocol::UNSUPPORTED_VERSION
    );
    assert_eq!(refused["error"]["data"]["supported"], json!(["2026-07-28"]));
    assert_eq!(refused["error"]["data"]["requested"], "2027-01-01");

    // Gone from the stateless revision; the handshake keeps it.
    let ping = handle_rpc(modern(5, "ping", json!({}), json!({})), "s1", &tx, &none())
        .await
        .unwrap();
    assert_eq!(ping["error"]["code"], -32601);
    let legacy_ping = handle_rpc(call(6, "ping", json!({})), "s1", &tx, &none())
        .await
        .unwrap();
    assert_eq!(legacy_ping["result"], json!({}));
}

#[tokio::test]
async fn checks_the_stateless_revisions_headers() {
    let server = LocalServer::start(echo(), none()).unwrap();
    let McpTransport::Http { url, headers } = server.mcp_server("s1").transport else {
        panic!()
    };
    let post = |body: Value, extra: Vec<(&'static str, &'static str)>| {
        let (url, auth) = (url.clone(), headers[0].clone());
        async move {
            let mut request = reqwest::Client::new().post(&url).header(auth.0, auth.1);
            for (name, value) in extra {
                request = request.header(name, value);
            }
            let response = request.json(&body).send().await.unwrap();
            (
                response.status().as_u16(),
                response.json::<Value>().await.unwrap(),
            )
        }
    };
    let call_list = modern(
        1,
        "tools/call",
        json!({ "name": "list_sessions" }),
        json!({}),
    );
    let good = vec![
        ("MCP-Protocol-Version", "2026-07-28"),
        ("Mcp-Method", "tools/call"),
        ("Mcp-Name", "list_sessions"),
    ];
    let (status, ok) = post(call_list.clone(), good.clone()).await;
    assert_eq!(status, 200, "{ok}");
    assert_eq!(ok["result"]["resultType"], "complete");

    let (status, wrong_name) = post(
        call_list.clone(),
        vec![good[0], good[1], ("Mcp-Name", "send_message")],
    )
    .await;
    assert_eq!(status, 400);
    assert_eq!(
        wrong_name["error"]["code"],
        mcp_client::protocol::HEADER_MISMATCH
    );
    let (status, _) = post(call_list.clone(), vec![good[1], good[2]]).await;
    assert_eq!(status, 400, "the version header is required");

    let (status, unknown) = post(
        modern(2, "nope/nope", json!({}), json!({})),
        vec![good[0], ("Mcp-Method", "nope/nope")],
    )
    .await;
    assert_eq!(
        (status, unknown["error"]["code"].as_i64()),
        (404, Some(-32601))
    );

    // The handshake needs none of them.
    let (status, init) = post(
        call(3, "initialize", json!({ "protocolVersion": "2025-06-18" })),
        vec![],
    )
    .await;
    assert_eq!(status, 200);
    assert_eq!(init["result"]["protocolVersion"], "2025-06-18");
}

#[tokio::test]
async fn waiting_calls_become_tasks_for_harnesses_that_take_them() {
    let (tx, mut rx) = mpsc::unbounded::<ToolRequest>();
    let tasks = super::tasks::TaskStore::default();
    let scope = SessionScope::default();
    let rpc = super::mcp::Rpc {
        caller: "s1",
        tx: &tx,
        disabled: &none(),
        scope: &scope,
        tasks: &tasks,
    };
    let delete = json!({ "name": "delete_mcp_server", "arguments": { "id": "github" } });

    let started = rpc
        .answer(modern(1, "tools/call", delete.clone(), tasks_capability()))
        .await
        .unwrap();
    assert_eq!(started["result"]["resultType"], "task", "{started}");
    assert_eq!(started["result"]["status"], "working");
    let task_id = started["result"]["taskId"].as_str().unwrap().to_string();
    let request = rx.next().await.unwrap();
    assert!(request.patient, "a task may wait for the user much longer");

    let get = |id: u64| {
        modern(
            id,
            "tasks/get",
            json!({ "taskId": task_id }),
            tasks_capability(),
        )
    };
    let working = rpc.answer(get(2)).await.unwrap();
    assert_eq!(working["result"]["status"], "working");
    assert_eq!(working["result"]["resultType"], "complete");

    request
        .reply
        .send(Ok(json!({ "status": "approved" })))
        .unwrap();
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    let done = rpc.answer(get(3)).await.unwrap();
    assert_eq!(done["result"]["status"], "completed", "{done}");
    assert!(
        done["result"]["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("approved")
    );

    // Cancelling drops the call, which ends its card.
    let started = rpc
        .answer(modern(4, "tools/call", delete.clone(), tasks_capability()))
        .await
        .unwrap();
    let second = started["result"]["taskId"].as_str().unwrap().to_string();
    let mut request = rx.next().await.unwrap();
    let cancelled = rpc
        .answer(modern(
            5,
            "tasks/cancel",
            json!({ "taskId": second }),
            tasks_capability(),
        ))
        .await
        .unwrap();
    assert_eq!(cancelled["result"]["status"], "cancelled");
    tokio::time::timeout(
        std::time::Duration::from_secs(1),
        request.reply.cancellation(),
    )
    .await
    .expect("the waiting call was dropped");

    let unknown = rpc
        .answer(modern(
            6,
            "tasks/get",
            json!({ "taskId": "nope" }),
            tasks_capability(),
        ))
        .await
        .unwrap();
    assert_eq!(unknown["error"]["code"], -32602);

    // Without the extension, or for a tool that doesn't wait, the call blocks.
    let blocking = tokio::spawn({
        let tx = tx.clone();
        async move {
            let tasks = super::tasks::TaskStore::default();
            let scope = SessionScope::default();
            super::mcp::Rpc {
                caller: "s1",
                tx: &tx,
                disabled: &none(),
                scope: &scope,
                tasks: &tasks,
            }
            .answer(modern(7, "tools/call", delete, json!({})))
            .await
        }
    });
    let request = rx.next().await.unwrap();
    assert!(!request.patient);
    request.reply.send(Ok(json!("done"))).unwrap();
    let blocked = blocking.await.unwrap().unwrap();
    assert_eq!(blocked["result"]["resultType"], "complete");
    assert!(blocked["result"]["taskId"].is_null());
}

#[tokio::test]
async fn sessions_that_read_skills_over_mcp_are_offered_them() {
    let tx = echo();
    let scope = SessionScope {
        mcp_skills: Some(Vec::new()),
        ..SessionScope::default()
    };
    let discover = handle_session_rpc(
        modern(1, "server/discover", json!({}), json!({})),
        "s1",
        &tx,
        &none(),
        &scope,
    )
    .await
    .unwrap();
    let capabilities = &discover["result"]["capabilities"];
    assert_eq!(
        capabilities["extensions"][mcp_client::protocol::EXT_SKILLS],
        json!({ "directoryRead": false })
    );
    assert!(capabilities["resources"].is_object());
    let list = handle_session_rpc(
        modern(2, "skills/list", json!({}), json!({})),
        "s1",
        &tx,
        &none(),
        &scope,
    )
    .await
    .unwrap();
    assert_eq!(list["result"]["skills"], json!([]));
    assert_eq!(list["result"]["resultType"], "complete");
    let elsewhere = handle_rpc(
        modern(3, "skills/list", json!({}), json!({})),
        "s1",
        &tx,
        &none(),
    )
    .await
    .unwrap();
    assert_eq!(elsewhere["error"]["code"], -32601);
}

#[tokio::test]
async fn a_batch_cant_carry_stateless_requests_past_the_header_checks() {
    let server = LocalServer::start(echo(), none()).unwrap();
    let McpTransport::Http { url, headers } = server.mcp_server("s1").transport else {
        panic!()
    };
    let batch = json!([modern(
        1,
        "tools/call",
        json!({ "name": "delete_mcp_server", "arguments": { "id": "x" } }),
        json!({})
    )]);
    let response = reqwest::Client::new()
        .post(&url)
        .header(&headers[0].0, &headers[0].1)
        .header("MCP-Protocol-Version", "2026-07-28")
        .header("Mcp-Method", "tools/call")
        .header("Mcp-Name", "ask_user")
        .json(&batch)
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), 400);
    assert_eq!(
        response.json::<Value>().await.unwrap()["error"]["code"],
        -32600
    );
    // Batches of the handshake still work.
    let legacy = reqwest::Client::new()
        .post(&url)
        .header(&headers[0].0, &headers[0].1)
        .json(&json!([call(1, "tools/list", json!({}))]))
        .send()
        .await
        .unwrap();
    assert_eq!(legacy.status(), 200);
}

#[tokio::test]
async fn skills_meant_for_mcp_come_with_the_handshake_instructions() {
    let tmp = tempfile::tempdir().unwrap();
    let _dir = crate::store::TestDataDir::new(tmp.path().into());
    crate::skills::save("alpha", "Does A", "Do A").unwrap();
    let tx = echo();
    let scope = SessionScope {
        mcp_skills: Some(vec!["alpha".into()]),
        ..SessionScope::default()
    };
    let init = handle_session_rpc(
        call(1, "initialize", json!({ "protocolVersion": "2025-06-18" })),
        "s1",
        &tx,
        &none(),
        &scope,
    )
    .await
    .unwrap();
    let instructions = init["result"]["instructions"].as_str().unwrap();
    assert!(instructions.contains("- alpha: Does A ("), "{instructions}");
    // Not for sessions that read them in their context.
    let plain = handle_rpc(
        call(2, "initialize", json!({ "protocolVersion": "2025-06-18" })),
        "s1",
        &tx,
        &none(),
    )
    .await
    .unwrap();
    assert!(
        !plain["result"]["instructions"]
            .as_str()
            .unwrap()
            .contains("alpha")
    );
}
