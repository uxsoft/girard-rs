#[tokio::test]
async fn effort_is_sent_in_plan_and_execution_and_default_clears_override() {
    let script = r#"
        for id in 1 2 3; do
            read -r line
            printf '{"method":"captured","params":%s}\n' "$line"
            printf '{"id":%s,"result":{}}\n' "$id"
        done
    "#;
    let (mut driver, _events, mut incoming) = test_driver(script);
    driver
        .on_command(Command::Effort(Some("high".into()), Some("medium".into())))
        .await;
    for mode in ["plan", "auto"] {
        driver.mode = mode.into();
        driver.send("Continue".into(), Vec::new()).await;
        let req = captured_request(&mut incoming).await;
        assert_eq!(req["params"]["effort"], "high");
        assert_eq!(
            req["params"]["collaborationMode"]["settings"]["reasoning_effort"],
            "high"
        );
    }
    driver
        .on_command(Command::Effort(None, Some("medium".into())))
        .await;
    driver.send("Use default".into(), Vec::new()).await;
    let req = captured_request(&mut incoming).await;
    assert_eq!(req["params"]["effort"], "medium");
    assert_eq!(
        req["params"]["collaborationMode"]["settings"]["reasoning_effort"],
        "medium"
    );
    driver.rpc.kill();
}

use futures::{FutureExt, StreamExt};

fn test_driver(script: &str) -> (Driver, EventStream, mpsc::UnboundedReceiver<Incoming>) {
    let mut command = tokio::process::Command::new("sh");
    command.arg("-c").arg(script);
    let (rpc, incoming) = RpcClient::spawn(command).unwrap();
    let (events, stream) = fmpsc::unbounded();
    let driver = Driver {
        rpc,
        events,
        thread_id: "old-thread".into(),
        cwd: PathBuf::from("/workspace/project"),
        model_provider: Some("custom-provider".into()),
        turn_id: None,
        interrupt_pending: false,
        mode: "plan".into(),
        model: Some("selected-model".into()),
        effort: None,
        default_effort: Some("medium".into()),
        pending: HashMap::new(),
        next_request: 0,
        files: HashMap::new(),
        usage: Usage::default(),
        usage_total: None,
        last_text: None,
        last_error: None,
        proposed_plan: None,
        implement_plan: false,
    };
    (driver, stream, incoming)
}

async fn captured_request(incoming: &mut mpsc::UnboundedReceiver<Incoming>) -> Value {
    match incoming.recv().await.unwrap() {
        Incoming::Notification { method, params } => {
            assert_eq!(method, "captured");
            params
        }
        other => panic!("expected captured request, got {other:?}"),
    }
}

#[tokio::test]
async fn plan_approval_exposes_the_exact_generated_prompt_once() {
    let script = r#"
        read -r line
        printf '{"method":"captured","params":%s}\n' "$line"
        echo '{"id":1,"result":{}}'
    "#;
    let (mut driver, mut events, mut incoming) = test_driver(script);
    driver.pending.insert("plan".into(), Pending::Plan);
    driver.on_command(approve_plan()).await;
    assert!(events.next().now_or_never().is_none());
    driver.on_command(Command::Mode("auto".into())).await;
    assert_implementation_started(&mut events, &mut incoming).await;
    driver.on_command(Command::Mode("auto".into())).await;
    assert!(!driver.implement_plan);
    assert!(events.next().now_or_never().is_none());
    driver.rpc.kill();
}

#[tokio::test]
async fn plan_approval_after_mode_switch_starts_the_implementation() {
    // The app's order: `respond_plan` leaves plan mode before answering.
    let script = r#"
        read -r line
        printf '{"method":"captured","params":%s}\n' "$line"
        echo '{"id":1,"result":{}}'
    "#;
    let (mut driver, mut events, mut incoming) = test_driver(script);
    driver.pending.insert("plan".into(), Pending::Plan);
    driver.on_command(Command::Mode("auto".into())).await;
    assert!(events.next().now_or_never().is_none());
    driver.on_command(approve_plan()).await;
    assert_implementation_started(&mut events, &mut incoming).await;
    assert!(!driver.implement_plan);
    driver.on_command(Command::Mode("auto".into())).await;
    assert!(events.next().now_or_never().is_none());
    driver.rpc.kill();
}

fn approve_plan() -> Command {
    Command::Permission(
        "plan".into(),
        PermissionDecision::Allow {
            updated_input: json!({}),
        },
    )
}

async fn assert_implementation_started(
    events: &mut EventStream,
    incoming: &mut mpsc::UnboundedReceiver<Incoming>,
) {
    // Emitted before the turn starts, so it is already there.
    let Some(Some(Event::ImplementationRequest { text })) = events.next().now_or_never() else {
        panic!("missing implementation prompt event");
    };
    let request = captured_request(incoming).await;
    assert_eq!(text, IMPLEMENT_PLAN);
    assert_eq!(request["method"], "turn/start");
    assert_eq!(request["params"]["input"][0]["text"], text);
    assert_eq!(request["params"]["collaborationMode"]["mode"], "default");
}

#[tokio::test]
async fn clear_starts_a_fresh_thread_and_followups_use_it() {
    // Capture the actual wire requests, without a model or Codex install.
    let script = r#"
        read -r line
        printf '{"method":"captured","params":%s}\n' "$line"
        echo '{"id":1,"result":{"thread":{"id":"fresh-thread"},"model":"selected-model"}}'
        read -r line
        printf '{"method":"captured","params":%s}\n' "$line"
        echo '{"id":2,"result":{}}'
    "#;
    let (mut driver, mut events, mut incoming) = test_driver(script);
    driver.pending.insert("plan-approval".into(), Pending::Plan);
    driver.proposed_plan = Some("old plan".into());
    driver.implement_plan = true;
    driver
        .files
        .insert("old-file".into(), json!({"diff": "old"}));
    driver.last_text = Some("old response".into());
    driver.usage.input_tokens = 123;

    driver.send(" /clear\n".into(), Vec::new()).await;
    let request = captured_request(&mut incoming).await;
    assert_eq!(request["method"], "thread/start");
    assert_eq!(request["params"]["cwd"], "/workspace/project");
    assert_eq!(request["params"]["modelProvider"], "custom-provider");
    assert_eq!(request["params"]["model"], "selected-model");
    assert_eq!(request["params"]["sandbox"], "read-only");
    assert!(request["params"].get("threadId").is_none());
    assert!(matches!(
        events.next().await,
        Some(Event::ConversationReset)
    ));
    match events.next().await.unwrap() {
        Event::Init {
            session_id,
            permission_mode,
            ..
        } => {
            assert_eq!(session_id, "fresh-thread");
            assert_eq!(permission_mode, "plan");
        }
        other => panic!("expected init, got {other:?}"),
    }
    match events.next().await.unwrap() {
        Event::Result(info) => {
            assert!(!info.is_error);
            assert_eq!(info.num_turns, 0);
        }
        other => panic!("expected result, got {other:?}"),
    }
    assert!(driver.pending.is_empty());
    assert!(driver.files.is_empty());
    assert!(driver.proposed_plan.is_none());
    assert!(!driver.implement_plan);
    assert!(driver.last_text.is_none());
    assert_eq!(driver.usage.input_tokens, 0);

    driver.notification(
        "turn/started",
        &json!({"threadId": "old-thread", "turn": {"id": "old-turn"}}),
    );
    assert!(driver.turn_id.is_none());
    driver.send("new question".into(), Vec::new()).await;
    let followup = captured_request(&mut incoming).await;
    assert_eq!(followup["method"], "turn/start");
    assert_eq!(followup["params"]["threadId"], "fresh-thread");
    assert_eq!(followup["params"]["input"][0]["text"], "new question");
    driver.rpc.kill();
}

#[tokio::test]
async fn failed_clear_preserves_the_existing_thread() {
    let script =
        r#"read -r line; echo '{"id":1,"error":{"code":-1,"message":"cannot start thread"}}'"#;
    let (mut driver, mut events, _) = test_driver(script);
    driver.last_text = Some("keep this response".into());
    driver.send("/clear".into(), Vec::new()).await;
    assert_eq!(driver.thread_id, "old-thread");
    assert_eq!(driver.last_text.as_deref(), Some("keep this response"));
    match events.next().await.unwrap() {
        Event::Result(info) => {
            assert!(info.is_error);
            assert!(info.result.unwrap().contains("cannot start thread"));
        }
        other => panic!("expected error without resetting the transcript, got {other:?}"),
    }
    driver.rpc.kill();
}

#[test]
fn mcp_overrides_keep_secrets_off_the_command_line() {
    use agent_core::{McpServer, McpTransport};
    let servers = [
        McpServer {
            name: "GitHub".into(),
            transport: McpTransport::Stdio {
                command: "npx".into(),
                args: vec!["-y".into(), "@x/github".into()],
                env: vec![("GITHUB_TOKEN".into(), "ghp_secret".into())],
            },
            tool_timeout_secs: None,
            trusted: false,
        },
        McpServer {
            name: "docs".into(),
            transport: McpTransport::Http {
                url: "https://mcp.example.com".into(),
                headers: vec![("Authorization".into(), "Bearer tok_secret".into())],
            },
            tool_timeout_secs: Some(3600),
            trusted: false,
        },
        McpServer {
            name: "girard".into(),
            transport: McpTransport::Http {
                url: "http://127.0.0.1:1/mcp/s1".into(),
                headers: vec![],
            },
            tool_timeout_secs: None,
            trusted: true,
        },
    ];
    let (config, env) = super::mcp_overrides(&servers);
    assert_eq!(
        config,
        [
            r#"mcp_servers.github.command="npx""#,
            r#"mcp_servers.github.args=["-y","@x/github"]"#,
            r#"mcp_servers.github.env_vars=["GITHUB_TOKEN"]"#,
            r#"mcp_servers.docs.url="https://mcp.example.com""#,
            r#"mcp_servers.docs.env_http_headers={ "Authorization" = "GIRARD_MCP_1_AUTHORIZATION" }"#,
            "mcp_servers.docs.tool_timeout_sec=3600",
            r#"mcp_servers.girard.url="http://127.0.0.1:1/mcp/s1""#,
            r#"mcp_servers.girard.default_tools_approval_mode="approve""#,
        ]
    );
    assert!(config.iter().all(|c| !c.contains("secret")));
    assert_eq!(
        env,
        [
            ("GITHUB_TOKEN".to_string(), "ghp_secret".to_string()),
            (
                "GIRARD_MCP_1_AUTHORIZATION".to_string(),
                "Bearer tok_secret".to_string()
            ),
        ]
    );
}

use super::*;

#[test]
fn normalizes_modes() {
    let h = CodexHarness;
    assert_eq!(h.normalize_mode("full-access"), "full-access");
    assert_eq!(h.normalize_mode("plan"), "plan");
    assert_eq!(h.normalize_mode("manual"), "auto");
    assert_eq!(h.default_mode(), "auto");
}

#[test]
fn summarizes_file_changes() {
    let item = json!({"changes": [
        {"path": "a.rs", "kind": {"type": "update"}, "diff": "-a\n+b"},
        {"path": "b.rs", "kind": {"type": "add"}, "diff": "+c"}
    ]});
    let input = file_change_input(&item);
    assert_eq!(input["file_path"], "a.rs, b.rs");
    assert_eq!(input["diff"], "-a\n+b\n+c");
}

#[tokio::test]
async fn reports_output_tokens_per_usage_update() {
    let (mut driver, mut events, _) = test_driver("sleep 5");
    let update = |driver: &mut Driver, total: u64, last: u64| {
        driver.notification(
            "thread/tokenUsage/updated",
            &json!({"threadId": "old-thread", "tokenUsage": {
                "total": {"outputTokens": total},
                "last": {"inputTokens": 10, "outputTokens": last},
            }}),
        );
    };
    let mut output = || {
        std::iter::from_fn(|| events.next().now_or_never().flatten())
            .filter_map(|e| match e {
                Event::OutputTokens { tokens, .. } => Some(tokens),
                _ => None,
            })
            .collect::<Vec<_>>()
    };
    update(&mut driver, 100, 100);
    update(&mut driver, 250, 150);
    assert_eq!(output(), [100, 150]);
    // A new turn knows only the latest response at first.
    driver.usage_total = None;
    update(&mut driver, 400, 150);
    update(&mut driver, 400, 0);
    assert_eq!(output(), [150]);
    driver.rpc.kill();
}

#[tokio::test]
async fn turn_usage_sums_every_response() {
    let (mut driver, _events, _) = test_driver("sleep 5");
    let update = |driver: &mut Driver, total: (u64, u64, u64), last: (u64, u64, u64)| {
        let usage = |(input, cached, output): (u64, u64, u64)| json!({"inputTokens": input, "cachedInputTokens": cached, "outputTokens": output});
        driver.notification(
            "thread/tokenUsage/updated",
            &json!({"threadId": "old-thread", "tokenUsage": {
                "total": usage(total),
                "last": usage(last),
            }}),
        );
    };
    // Earlier turns of the thread are not this turn's.
    update(&mut driver, (5_000, 4_000, 500), (1_000, 800, 100));
    update(&mut driver, (7_000, 5_500, 700), (2_000, 1_500, 200));
    assert_eq!(
        driver.usage,
        Usage {
            input_tokens: 200 + 500,
            output_tokens: 300,
            cache_read_input_tokens: 2_300,
            cache_creation_input_tokens: 0,
        }
    );
    driver.rpc.kill();
}

#[test]
fn reads_context_window_from_token_usage() {
    let usage = events::context_usage(&json!({
        "total": {"totalTokens": 90_000},
        "last": {"inputTokens": 40_000, "cachedInputTokens": 30_000, "outputTokens": 2_000, "totalTokens": 42_000},
        "modelContextWindow": 272_000
    }))
    .unwrap();
    assert_eq!((usage.used, usage.limit), (42_000, Some(272_000)));
    assert!(usage.categories.is_empty());
    let usage =
        events::context_usage(&json!({"last": {"inputTokens": 10, "outputTokens": 5}})).unwrap();
    assert_eq!((usage.used, usage.limit), (15, None));
}

#[test]
fn turn_input_lists_files_and_local_images() {
    let attachments = [
        Attachment::Image {
            path: "/tmp/shot.png".into(),
            media_type: "image/png".into(),
        },
        Attachment::File {
            path: "/tmp/notes.pdf".into(),
        },
    ];
    assert_eq!(
        user_input("Look", &attachments),
        json!([
            {"type": "text", "text": "Look\n\nAttached files:\n- /tmp/notes.pdf", "text_elements": []},
            {"type": "localImage", "path": "/tmp/shot.png"},
        ])
    );
    assert_eq!(
        user_input("", &attachments[..1]),
        json!([{"type": "localImage", "path": "/tmp/shot.png"}])
    );
}

#[tokio::test]
async fn turn_plan_updates_become_todo_lists() {
    let (mut driver, mut events, _incoming) = test_driver("read -r line");
    driver.notification(
        "turn/plan/updated",
        &json!({
            "threadId": "old-thread",
            "turnId": "turn-1",
            "explanation": null,
            "plan": [
                {"step": "Read the code", "status": "completed"},
                {"step": "Write the fix", "status": "inProgress"},
                {"step": "Run the tests", "status": "pending"},
            ],
        }),
    );
    let Some(Event::Assistant { content, .. }) = events.next().await else {
        panic!("missing tool use");
    };
    let [ContentBlock::ToolUse { id, name, input }] = content.as_slice() else {
        panic!("expected one tool use, got {content:?}");
    };
    assert_eq!(name, "TodoWrite");
    let statuses: Vec<_> = input["todos"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| {
            (
                t["content"].as_str().unwrap(),
                t["status"].as_str().unwrap(),
            )
        })
        .collect();
    assert_eq!(
        statuses,
        [
            ("Read the code", "completed"),
            ("Write the fix", "in_progress"),
            ("Run the tests", "pending"),
        ]
    );
    let Some(Event::ToolResults { results, .. }) = events.next().await else {
        panic!("missing tool result");
    };
    assert_eq!(&results[0].tool_use_id, id);
    assert!(!results[0].is_error);
    driver.rpc.kill();
}

/// Answers `n` requests, capturing each, the first with `first`.
fn answering(n: u32, first: &str) -> String {
    let mut script = String::new();
    for id in 1..=n {
        let result = if id == 1 { first } else { "{}" };
        script.push_str(&format!(
            "read -r line\nprintf '{{\"method\":\"captured\",\"params\":%s}}\\n' \"$line\"\n\
             echo '{{\"id\":{id},\"result\":{result}}}'\n"
        ));
    }
    script.push_str("sleep 5\n");
    script
}

#[tokio::test]
async fn stop_before_the_turn_id_is_known_interrupts_once_it_is() {
    let (mut driver, _events, mut incoming) = test_driver(&answering(2, "{}"));
    driver.send("Go".into(), Vec::new()).await;
    assert_eq!(
        captured_request(&mut incoming).await["method"],
        "turn/start"
    );
    driver.on_command(Command::Interrupt).await;
    driver.notification(
        "turn/started",
        &json!({"threadId": "old-thread", "turn": {"id": "turn-1"}}),
    );
    let req = captured_request(&mut incoming).await;
    assert_eq!(req["method"], "turn/interrupt");
    assert_eq!(req["params"]["turnId"], "turn-1");
    assert!(!driver.interrupt_pending);
    driver.rpc.kill();
}

#[tokio::test]
async fn stop_waits_for_turn_started_though_turn_start_names_the_turn() {
    // Codex ignores an interrupt that comes before `turn/started`.
    let (mut driver, _events, mut incoming) =
        test_driver(&answering(2, r#"{"turn":{"id":"turn-9"}}"#));
    driver.send("Go".into(), Vec::new()).await;
    captured_request(&mut incoming).await;
    driver.on_command(Command::Interrupt).await;
    let early = tokio::time::timeout(std::time::Duration::from_millis(300), incoming.recv()).await;
    assert!(early.is_err(), "interrupted too early: {early:?}");
    driver.notification(
        "turn/started",
        &json!({"threadId": "old-thread", "turn": {"id": "turn-9"}}),
    );
    let req = captured_request(&mut incoming).await;
    assert_eq!(req["method"], "turn/interrupt");
    assert_eq!(req["params"]["turnId"], "turn-9");
    driver.rpc.kill();
}

#[tokio::test]
async fn stop_while_idle_leaves_the_next_turn_alone() {
    let (mut driver, _events, mut incoming) = test_driver(&answering(2, "{}"));
    driver.on_command(Command::Interrupt).await;
    driver.send("Go".into(), Vec::new()).await;
    captured_request(&mut incoming).await;
    driver.notification(
        "turn/started",
        &json!({"threadId": "old-thread", "turn": {"id": "turn-1"}}),
    );
    let next = tokio::time::timeout(std::time::Duration::from_millis(300), incoming.recv()).await;
    assert!(next.is_err(), "unexpected request: {next:?}");
    driver.rpc.kill();
}

#[tokio::test]
async fn failed_mcp_servers_are_reported() {
    let (mut driver, mut events, _) = test_driver("sleep 5");
    let status = |status: &str, error: Value| json!({"threadId": null, "name": "docs", "status": status, "error": error});
    driver.notification(
        "mcpServer/startupStatus/updated",
        &status("starting", Value::Null),
    );
    driver.notification(
        "mcpServer/startupStatus/updated",
        &status("ready", Value::Null),
    );
    assert!(events.next().now_or_never().is_none());
    driver.notification(
        "mcpServer/startupStatus/updated",
        &status("failed", json!("No such file or directory (os error 2)")),
    );
    let Some(Some(Event::McpProblems(problems))) = events.next().now_or_never() else {
        panic!("no MCP problem reported");
    };
    assert_eq!(
        problems,
        [(
            "docs".to_string(),
            "No such file or directory (os error 2)".to_string()
        )]
    );
    driver.rpc.kill();
}

#[tokio::test]
async fn mcp_tool_approval_becomes_a_permission_card() {
    // Echoes each line Girard writes back as a notification.
    let script = r#"
        while read -r line; do
            printf '{"method":"captured","params":%s}\n' "$line"
        done
    "#;
    let (mut driver, mut events, mut incoming) = test_driver(script);
    let params = |kind: &str| {
        json!({
            "serverName": "jira",
            "threadId": "t",
            "mode": "form",
            "message": "Allow the jira MCP server to run tool \"search\"?",
            "requestedSchema": {"type": "object", "properties": {}},
            "_meta": {
                "codex_approval_kind": kind,
                "tool_name": "search",
                "tool_params": {"query": "bugs"},
            },
        })
    };
    driver.request(
        json!(7),
        "mcpServer/elicitation/request",
        params("mcp_tool_call"),
    );
    let Some(Event::PermissionRequest(req)) = events.next().await else {
        panic!("expected a permission request")
    };
    assert_eq!(req.tool_name, "mcp__jira__search");
    assert_eq!(req.input, json!({"query": "bugs"}));
    assert_eq!(req.mcp_server.as_deref(), Some("jira"));
    driver
        .on_command(Command::Permission(
            req.request_id,
            PermissionDecision::AllowAlways {
                updated_input: json!({}),
                suggestions: req.permission_suggestions,
            },
        ))
        .await;
    let reply = captured_request(&mut incoming).await;
    assert_eq!(reply["id"], 7);
    assert_eq!(
        reply["result"],
        json!({"action": "accept", "content": {}, "_meta": {"persist": "session"}})
    );

    driver.request(
        json!(8),
        "mcpServer/elicitation/request",
        params("mcp_tool_call"),
    );
    let Some(Event::PermissionRequest(req)) = events.next().await else {
        panic!("expected a permission request")
    };
    driver
        .on_command(Command::Permission(
            req.request_id,
            PermissionDecision::Deny {
                message: String::new(),
                interrupt: false,
            },
        ))
        .await;
    assert_eq!(
        captured_request(&mut incoming).await["result"],
        json!({"action": "decline"})
    );

    // Other elicitations are still declined without asking.
    driver.request(json!(9), "mcpServer/elicitation/request", params("other"));
    assert_eq!(
        captured_request(&mut incoming).await["result"],
        json!({"action": "decline"})
    );
    assert!(events.next().now_or_never().is_none());
    driver.rpc.kill();
}
