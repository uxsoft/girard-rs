use futures::StreamExt as _;

use super::*;

/// Answers every request with the call it carried, as JSON.
fn echo() -> PeerSender {
    let (tx, mut rx) = mpsc::unbounded::<PeerRequest>();
    crate::runtime::rt().spawn(async move {
        while let Some(req) = rx.next().await {
            if req.scope == Scope::Assistants {
                let call = match req.call {
                    PeerCall::List => json!("list"),
                    PeerCall::Send { to, message } => json!({ "to": to, "message": message }),
                    _ => json!("other"),
                };
                let value = json!({ "caller": req.caller, "scope": "assistants", "call": call });
                req.reply.send(Ok(value)).ok();
                continue;
            }
            let value = match req.call {
                PeerCall::List => json!({ "caller": req.caller, "call": "list" }),
                PeerCall::Send { to, message } => {
                    json!({ "caller": req.caller, "to": to, "message": message })
                }
                PeerCall::ListTickets { stages } => {
                    let stages: Vec<_> = stages.into_iter().map(Stage::id).collect();
                    json!({ "caller": req.caller, "stages": stages })
                }
                PeerCall::CreateTicket { title, description } => {
                    json!({ "caller": req.caller, "title": title, "description": description })
                }
                PeerCall::EditTicket {
                    id,
                    title,
                    description,
                } => json!({ "id": id, "title": title, "description": description }),
                PeerCall::OpenMarkdown { path } => json!({ "caller": req.caller, "path": path }),
                PeerCall::ListSkills => json!({ "caller": req.caller, "call": "list_skills" }),
                PeerCall::SaveSkill {
                    name,
                    description,
                    body,
                } => json!({ "name": name, "description": description, "body": body }),
                PeerCall::ScheduleWakeup {
                    at,
                    in_minutes,
                    message,
                } => json!({ "at": at, "in_minutes": in_minutes, "message": message }),
                PeerCall::ListWakeups => json!("list_wakeups"),
                PeerCall::CancelWakeup { id } => json!({ "cancel": id }),
                PeerCall::Mcp(call) => json!({ "caller": req.caller, "mcp": format!("{call:?}") }),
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
    let server = PeerServer::start(echo(), none()).unwrap();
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

    let all_off = disabling(&["intercom", "tickets", "canvas", "skills", "wakeups", "mcp"]);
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
    assert_eq!(tool_names(&project_list).len(), 17);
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

    let project_off = disabling(&["intercom", "tickets", "canvas", "skills", "wakeups", "mcp"]);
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
    let server = PeerServer::start(echo(), none()).unwrap();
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
    let missing = rpc(json!({ "name": "notes", "description": "d" })).await;
    assert_eq!(
        missing["result"]["content"][0]["text"],
        "`body` is required."
    );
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
        &disabling(&["assistant_intercom", "canvas", "skills", "browser"]),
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

async fn call_tool(name: &str, args: Value, scope: Scope, tx: &PeerSender) -> Value {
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
                .all(|t| tool_names(&list).contains(t))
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

    for (name, args, error) in [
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
    let (tx, mut rx) = mpsc::unbounded::<PeerRequest>();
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
        PeerCall::Mcp(McpCall::Delete {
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
    let server = PeerServer::start(echo(), none()).unwrap();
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
    let server = PeerServer::start(echo(), none()).unwrap();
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

/// The real chrome-devtools-mcp through this server, on a real browser
/// with one page of the user's and one of the agent's; skipped without a
/// browser or Node.js. The first run downloads chrome-devtools-mcp.
#[::core::prelude::v1::test]
#[ignore]
fn chrome_devtools_mcp_drives_only_the_sessions_pages() {
    use crate::canvas::browser::{Owner, host::BrowserHost, locate};
    use std::io::{BufRead as _, Write as _};

    let (Some(binary), Some(npx)) = (locate::find(), crate::canvas::browser::npx()) else {
        eprintln!("no browser or npx");
        return;
    };
    let profile = tempfile::tempdir().unwrap();
    let host = Arc::new(BrowserHost::launch(&binary, profile.path(), 1.).unwrap());
    futures::executor::block_on(host.init()).unwrap();
    futures::executor::block_on(
        host.create_target("data:text/html,<title>User page</title>", Owner::User),
    )
    .unwrap();
    futures::executor::block_on(host.create_target(
        "data:text/html,<title>Agent page</title><button onclick=\"document.title='clicked'\">Press</button>",
        Owner::Session("s1".into()),
    ))
    .unwrap();

    let server = PeerServer::start(echo(), none()).unwrap();
    let (tx, mut rx) = mpsc::unbounded::<BrowserConnect>();
    server.set_browser(tx);
    let shared = host.clone();
    crate::runtime::rt().spawn(async move {
        while let Some(connect) = rx.next().await {
            assert_eq!(connect.caller, "s1");
            connect.reply.send(Ok(shared.clone())).ok();
        }
    });
    let McpTransport::Stdio { command, args, env } =
        server.browser_mcp_server("s1", &npx).transport
    else {
        panic!()
    };
    let mut child = std::process::Command::new(command)
        .args(args)
        .envs(env)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::inherit())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    let (lines_tx, lines) = std::sync::mpsc::channel::<String>();
    let stdout = child.stdout.take().unwrap();
    std::thread::spawn(move || {
        for line in std::io::BufReader::new(stdout)
            .lines()
            .map_while(Result::ok)
        {
            lines_tx.send(line).ok();
        }
    });
    let mut next = 0;
    let mut rpc = |method: &str, params: Value| -> Value {
        if method.starts_with("notifications/") {
            writeln!(stdin, "{}", json!({ "jsonrpc": "2.0", "method": method })).unwrap();
            return Value::Null;
        }
        next += 1;
        let id = next;
        writeln!(
            stdin,
            "{}",
            json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params })
        )
        .unwrap();
        loop {
            let line = lines
                .recv_timeout(std::time::Duration::from_secs(180))
                .expect("chrome-devtools-mcp answers");
            let Ok(message) = serde_json::from_str::<Value>(&line) else {
                continue;
            };
            if message["id"] == json!(id) {
                return message;
            }
        }
    };
    let tool = |rpc: &mut dyn FnMut(&str, Value) -> Value, name: &str, args: Value| -> String {
        let reply = rpc("tools/call", json!({ "name": name, "arguments": args }));
        assert!(reply["result"]["isError"] != json!(true), "{name}: {reply}");
        reply["result"]["content"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|c| c["text"].as_str())
            .collect::<Vec<_>>()
            .join("\n")
    };
    rpc(
        "initialize",
        json!({ "protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": { "name": "wisp-test", "version": "0" } }),
    );
    rpc("notifications/initialized", Value::Null);

    let pages = tool(&mut rpc, "list_pages", json!({}));
    assert!(pages.contains("Agent page"), "{pages}");
    assert!(!pages.contains("User page"), "{pages}");
    eprintln!("{pages}");
    let page_id: u64 = pages
        .lines()
        .find(|l| l.contains("Agent page"))
        .and_then(|l| l.trim().split(':').next())
        .and_then(|n| n.trim().parse().ok())
        .unwrap_or_else(|| panic!("a page id in {pages}"));

    let snapshot = tool(&mut rpc, "take_snapshot", json!({ "pageId": page_id }));
    let uid = snapshot
        .lines()
        .find(|l| l.contains("button \"Press\""))
        .and_then(|l| l.split_whitespace().find_map(|w| w.strip_prefix("uid=")))
        .unwrap_or_else(|| panic!("a button in {snapshot}"))
        .to_string();
    tool(&mut rpc, "click", json!({ "uid": uid, "pageId": page_id }));
    let title = tool(
        &mut rpc,
        "evaluate_script",
        json!({ "function": "() => document.title", "pageId": page_id }),
    );
    assert!(title.contains("clicked"), "{title}");

    tool(
        &mut rpc,
        "new_page",
        json!({ "url": "data:text/html,<title>Second</title>" }),
    );
    assert_eq!(host.owners().of_session("s1").len(), 2);
    let pages = tool(&mut rpc, "list_pages", json!({}));
    assert!(!pages.contains("User page"), "{pages}");

    drop(rpc);
    child.kill().ok();
    child.wait().ok();
    host.shutdown(std::time::Duration::from_secs(5));
}

#[::core::prelude::v1::test]
fn browser_instructions_follow_the_browser_tools() {
    assert!(instructions(&[], true).contains("`browser` MCP tools"));
    assert!(!instructions(&["open_markdown"], false).contains("browser"));
    let off = BTreeSet::from([BROWSER_GROUP.to_string()]);
    assert!(!browser_tools_on(&off));
}
