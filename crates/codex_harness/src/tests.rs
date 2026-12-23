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

/// A folder of the test's own, removed when it ends.
pub(super) struct TestDir(pub PathBuf);

impl TestDir {
    pub fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("girard-codex-{name}-{}", std::process::id()));
        std::fs::remove_dir_all(&dir).ok();
        Self(dir)
    }
}

impl Drop for TestDir {
    fn drop(&mut self) {
        std::fs::remove_dir_all(&self.0).ok();
    }
}

pub(super) fn test_driver(
    script: &str,
) -> (Driver, EventStream, mpsc::UnboundedReceiver<Incoming>) {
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
        stopping: false,
        mode: "plan".into(),
        auto_by_girard: false,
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
        review: None,
        implement_plan: false,
        read_dirs: Vec::new(),
        subagents: HashMap::new(),
        commands: HashMap::new(),
    };
    (driver, stream, incoming)
}

pub(super) async fn captured_request(incoming: &mut mpsc::UnboundedReceiver<Incoming>) -> Value {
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
            r#"mcp_servers.github.command="/bin/sh""#,
            r#"mcp_servers.github.args=["-c","export GITHUB_TOKEN=\"$GIRARD_MCP_0_GITHUB_TOKEN\"; unset GIRARD_MCP_0_GITHUB_TOKEN; exec \"$@\"","sh","npx","-y","@x/github"]"#,
            r#"mcp_servers.github.env_vars=["GIRARD_MCP_0_GITHUB_TOKEN"]"#,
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
            (
                "GIRARD_MCP_0_GITHUB_TOKEN".to_string(),
                "ghp_secret".to_string()
            ),
            (
                "GIRARD_MCP_1_AUTHORIZATION".to_string(),
                "Bearer tok_secret".to_string()
            ),
        ]
    );
}

#[test]
fn mcp_servers_sharing_a_variable_keep_their_own_values() {
    use agent_core::{McpServer, McpTransport};
    let stdio = |name: &str, env: Vec<(String, String)>| McpServer {
        name: name.into(),
        transport: McpTransport::Stdio {
            command: "env".into(),
            args: vec![],
            env,
        },
        tool_timeout_secs: None,
        trusted: false,
    };
    let servers = [
        stdio("one", vec![("API_KEY".into(), "key one".into())]),
        stdio(
            "two",
            vec![
                ("API_KEY".into(), "key-two".into()),
                ("REGION".into(), "eu".into()),
            ],
        ),
        stdio("plain", vec![]),
        stdio("odd", vec![("my-key".into(), "odd_secret".into())]),
    ];
    let (config, env) = super::mcp_overrides(&servers);
    assert_eq!(
        env,
        [
            ("GIRARD_MCP_0_API_KEY".to_string(), "key one".to_string()),
            ("GIRARD_MCP_1_API_KEY".to_string(), "key-two".to_string()),
            ("GIRARD_MCP_1_REGION".to_string(), "eu".to_string()),
            // A name `sh` can't set is forwarded as it is.
            ("my-key".to_string(), "odd_secret".to_string()),
        ]
    );
    assert!(
        config
            .iter()
            .all(|c| !c.contains("key one") && !c.contains("key-two"))
    );
    assert!(config.iter().all(|c| !c.contains("odd_secret")));
    assert!(config.contains(&r#"mcp_servers.one.env_vars=["GIRARD_MCP_0_API_KEY"]"#.to_string()));
    assert!(config.contains(
        &r#"mcp_servers.two.env_vars=["GIRARD_MCP_1_API_KEY","GIRARD_MCP_1_REGION"]"#.to_string()
    ));
    assert!(config.contains(&r#"mcp_servers.plain.command="env""#.to_string()));
    assert!(config.contains(&r#"mcp_servers.plain.args=[]"#.to_string()));
    assert!(config.contains(&r#"mcp_servers.odd.command="env""#.to_string()));
    assert!(config.contains(&r#"mcp_servers.odd.env_vars=["my-key"]"#.to_string()));

    // Each wrapped server sees its own value under the variable's own name,
    // given only the variables Codex forwards to it.
    for (key, expected) in [("one", "API_KEY=key one"), ("two", "API_KEY=key-two")] {
        let value = |field: &str| {
            let prefix = format!("mcp_servers.{key}.{field}=");
            let value = config.iter().find_map(|c| c.strip_prefix(&prefix)).unwrap();
            serde_json::from_str::<Vec<String>>(value).unwrap()
        };
        let forwarded = value("env_vars");
        let out = std::process::Command::new("/bin/sh")
            .args(value("args"))
            .env_clear()
            .envs(env.iter().filter(|(n, _)| forwarded.contains(n)).cloned())
            .output()
            .unwrap();
        let out = String::from_utf8(out.stdout).unwrap();
        assert!(out.lines().any(|l| l == expected), "{key}: {out}");
        assert!(!out.contains("GIRARD_MCP_"), "{key}: {out}");
    }
}

use super::*;

#[test]
fn normalizes_modes() {
    let h = CodexHarness;
    assert_eq!(h.normalize_mode("full-access"), "full-access");
    assert_eq!(h.normalize_mode("plan"), "plan");
    assert_eq!(h.normalize_mode("manual"), "auto");
    // Other harnesses' modes by kind; unknown ones are the first mode.
    assert_eq!(h.normalize_mode("autopilot"), "full-access");
    assert_eq!(h.normalize_mode("acceptEdits"), "auto");
    assert_eq!(h.normalize_mode("bypass_permissions"), "auto");
    assert_eq!(h.default_mode(), "auto");
}

/// With Girard's reviewer, auto mode's approvals go to Girard (as the
/// user) rather than Codex's `auto_review`; other modes are unchanged.
#[test]
fn girards_reviewer_answers_auto_mode() {
    assert_eq!(reviewer(mode("auto"), false), "auto_review");
    assert_eq!(reviewer(mode("auto"), true), "user");
    for id in ["plan", "read-only", "full-access"] {
        assert_eq!(reviewer(mode(id), true), "user", "{id}");
    }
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
    assert_eq!(input["changes"], item["changes"]);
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
    let early = tokio::time::timeout(std::time::Duration::from_millis(100), incoming.recv()).await;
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
    let next = tokio::time::timeout(std::time::Duration::from_millis(100), incoming.recv()).await;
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

#[tokio::test]
async fn reads_of_the_skills_are_approved_without_asking() {
    let script = r#"
        read -r line
        printf '{"method":"captured","params":%s}\n' "$line"
        sleep 5
    "#;
    let root = std::env::temp_dir()
        .join(format!("codex-read-dirs-{}", std::process::id()))
        .join("skills");
    std::fs::create_dir_all(root.join("notes")).unwrap();
    std::fs::write(root.join("notes/SKILL.md"), "x").unwrap();
    let (mut driver, mut events, mut incoming) = test_driver(script);
    driver.read_dirs = agent_core::read_only::canonical_dirs(std::slice::from_ref(&root));
    let skill = driver.read_dirs[0]
        .join("notes/SKILL.md")
        .display()
        .to_string();
    let approval = |command: String| json!({"threadId": "t", "turnId": "u", "itemId": "i", "command": command, "cwd": "/workspace/project"});
    // Each of these asks the user.
    let mut network = approval(format!("cat {skill}"));
    network["networkApprovalContext"] = json!({"host": "example.com"});
    let mut stdin = approval(format!("cat {skill}"));
    stdin["kind"] = json!("stdin");
    for (n, params) in [
        approval("/bin/bash -lc 'cat /etc/passwd'".into()),
        approval(format!("/bin/bash -lc 'cat {skill} > /tmp/out'")),
        approval(format!("/bin/bash -lc 'rm {skill}'")),
        approval(format!("/usr/bin/python3 -c 'open(\"{skill}\")'")),
        network,
        stdin,
    ]
    .into_iter()
    .enumerate()
    {
        driver.request(json!(n), "item/commandExecution/requestApproval", params);
        let Some(Some(Event::PermissionRequest(req))) = events.next().now_or_never() else {
            panic!("request {n} wasn't asked");
        };
        assert_eq!(req.tool_name, "Bash");
    }
    driver.request(
        json!(99),
        "item/commandExecution/requestApproval",
        approval(format!("/bin/bash -lc 'cat {skill} | head -50'")),
    );
    assert!(events.next().now_or_never().is_none());
    let answer = captured_request(&mut incoming).await;
    assert_eq!(answer["id"], 99);
    assert_eq!(answer["result"]["decision"], "accept");
    driver.rpc.kill();
    std::fs::remove_dir_all(root.parent().unwrap()).ok();
}

#[tokio::test]
async fn without_read_dirs_reads_ask() {
    let (mut driver, mut events, _incoming) = test_driver("sleep 5");
    driver.request(
        json!(1),
        "item/commandExecution/requestApproval",
        json!({"itemId": "i", "command": "/bin/bash -lc 'cat /tmp/x'"}),
    );
    assert!(matches!(
        events.next().now_or_never(),
        Some(Some(Event::PermissionRequest(_)))
    ));
    driver.rpc.kill();
}

#[test]
fn shell_script_unwraps_the_login_shell() {
    use super::permissions::shell_script;
    assert_eq!(
        shell_script("/bin/bash -lc 'cat a | head'").as_deref(),
        Some("cat a | head")
    );
    assert_eq!(shell_script("zsh -c 'ls x'").as_deref(), Some("ls x"));
    assert_eq!(shell_script("cat /x").as_deref(), Some("cat /x"));
    assert_eq!(
        shell_script("/bin/bash -lc 'cat a' extra").as_deref(),
        Some("/bin/bash -lc 'cat a' extra")
    );
    assert_eq!(
        shell_script("python3 -c 'x'").as_deref(),
        Some("python3 -c 'x'")
    );
    assert_eq!(shell_script("cat 'unclosed"), None);
}

/// Notifications as Codex 0.165 sent them for a spawned subagent that ran a
/// command, trimmed.
#[tokio::test]
async fn subagent_calls_nest_under_their_spawn() {
    let (mut driver, mut events, _incoming) = test_driver("read -r line");
    let (parent, child) = ("old-thread", "child-thread");
    let item = |method: &str, thread: &str, item: Value| {
        driver_notification(method, json!({"threadId": thread, "item": item}))
    };
    let spawn = |status: &str, receivers: Value| {
        json!({"type": "collabAgentToolCall", "id": "call_1", "tool": "spawnAgent",
            "status": status, "senderThreadId": parent, "receiverThreadIds": receivers,
            "prompt": "CHILD-TASK: run echo child-ran\nthen reply", "model": "",
            "agentsStates": {}})
    };
    let command = |status: &str| {
        json!({"type": "commandExecution", "id": "call_3", "command": "echo child-ran",
            "cwd": "/w", "status": status, "aggregatedOutput": "child-ran\n", "exitCode": 0})
    };
    let turn_completed = |thread: &str| {
        driver_notification(
            "turn/completed",
            json!({"threadId": thread, "turn": {"id": "t", "status": "completed"}}),
        )
    };
    for (method, params) in [
        item("item/started", parent, spawn("inProgress", json!([]))),
        item("item/completed", parent, spawn("completed", json!([child]))),
        // Before it was spawned, a thread's notifications aren't ours.
        item("item/started", "stranger", command("inProgress")),
        item("item/started", child, command("inProgress")),
        item("item/completed", child, command("completed")),
        item(
            "item/completed",
            child,
            json!({"type": "agentMessage", "id": "m1", "text": "child done"}),
        ),
        turn_completed(child),
        turn_completed(child),
    ] {
        driver.notification(&method, &params);
    }
    let mut seen = Vec::new();
    while let Some(Some(event)) = events.next().now_or_never() {
        seen.push(event);
    }
    let [
        Event::Assistant {
            parent_tool_use_id: None,
            content: spawned,
            ..
        },
        Event::Assistant {
            parent_tool_use_id: Some(in_bash),
            content: bash,
            ..
        },
        Event::ToolResults {
            parent_tool_use_id: Some(in_result),
            ..
        },
        Event::Assistant {
            parent_tool_use_id: Some(in_reply),
            ..
        },
        Event::ToolResults {
            parent_tool_use_id: None,
            results,
        },
    ] = seen.as_slice()
    else {
        panic!("unexpected events: {seen:#?}");
    };
    let [ContentBlock::ToolUse { name, input, .. }] = spawned.as_slice() else {
        panic!("expected the spawn: {spawned:?}");
    };
    assert_eq!(name, "Agent");
    assert_eq!(input["description"], "CHILD-TASK: run echo child-ran");
    assert!(matches!(&bash[..], [ContentBlock::ToolUse { name, .. }] if name == "Bash"));
    assert!(
        [in_bash, in_result, in_reply]
            .iter()
            .all(|p| *p == "call_1")
    );
    // The subagent's first turn ends the call, once, with its reply; the
    // parent's turn goes on.
    assert_eq!(results[0].tool_use_id, "call_1");
    assert_eq!(results[0].content, "child done");
    assert!(!results[0].is_error);
    assert_eq!(driver.last_text, None);
    driver.rpc.kill();
}

fn driver_notification(method: &str, params: Value) -> (String, Value) {
    (method.to_string(), params)
}

#[tokio::test]
async fn review_command_starts_codex_review() {
    let (mut driver, _events, mut incoming) = test_driver(&answering(2, "{}"));
    driver
        .send(
            "/review Check the ticket.\nIt adds sums.".into(),
            Vec::new(),
        )
        .await;
    let req = captured_request(&mut incoming).await;
    assert_eq!(req["method"], "review/start");
    assert_eq!(req["params"]["threadId"], "old-thread");
    assert_eq!(
        req["params"]["target"],
        json!({"type": "custom", "instructions": "Check the ticket.\nIt adds sums."})
    );
    driver.send("/review".into(), Vec::new()).await;
    let req = captured_request(&mut incoming).await;
    assert_eq!(
        req["params"]["target"],
        json!({"type": "uncommittedChanges"})
    );
    assert_eq!(driver::review_target("/reviewer"), None);
    assert_eq!(driver::review_target("Please /review"), None);
    driver.rpc.kill();
}

#[tokio::test]
async fn review_findings_become_the_reply() {
    let review = "Bug.\n\nReview comment:\n\n- [P1] Off by one — /w/a.rs:3-3\n  Skips one.";
    let completed = json!({"threadId": "old-thread", "turn": {"id": "t", "status": "completed"}});
    // Codex repeats the review as a message: it is the reply once.
    let (mut driver, mut events, _incoming) = test_driver("read -r line");
    for item in [
        json!({"type": "exitedReviewMode", "id": "r", "review": review}),
        json!({"type": "agentMessage", "id": "m", "text": review}),
    ] {
        driver.notification(
            "item/completed",
            &json!({"threadId": "old-thread", "item": item}),
        );
    }
    driver.notification("turn/completed", &completed);
    let Some(Event::Assistant { content, .. }) = events.next().await else {
        panic!("missing reply");
    };
    assert_eq!(content, [ContentBlock::Text(review.into())]);
    let Some(Event::Result(result)) = events.next().await else {
        panic!("missing result");
    };
    assert_eq!(result.result.as_deref(), Some(review));
    driver.rpc.kill();
    // Without the message, the review item is the reply.
    let (mut driver, mut events, _incoming) = test_driver("read -r line");
    driver.notification(
        "item/completed",
        &json!({"threadId": "old-thread", "item": {"type": "exitedReviewMode", "id": "r", "review": review}}),
    );
    driver.notification("turn/completed", &completed);
    let Some(Event::Assistant { content, .. }) = events.next().await else {
        panic!("missing reply");
    };
    assert_eq!(content, [ContentBlock::Text(review.into())]);
    let Some(Event::Result(result)) = events.next().await else {
        panic!("missing result");
    };
    assert_eq!(result.result.as_deref(), Some(review));
    driver.rpc.kill();
}

#[tokio::test]
async fn a_thread_from_another_provider_continues_in_a_fork() {
    // Codex 0.167 refuses to resume a thread under another provider (a
    // switch between ChatGPT and an endpoint restarts and resumes).
    let script = r#"
        read -r line
        printf '{"method":"captured","params":%s}\n' "$line"
        echo '{"id":1,"error":{"code":-32600,"message":"This chat uses girard, but your current provider is openai.","data":{"type":"modelProviderMismatch","modelProvider":"girard","currentModelProvider":"openai"}}}'
        read -r line
        printf '{"method":"captured","params":%s}\n' "$line"
        echo '{"id":2,"result":{"thread":{"id":"forked-thread"},"model":"selected-model"}}'
    "#;
    let (mut driver, mut events, mut incoming) = test_driver(script);
    driver
        .start_thread(Some("old-thread"), false)
        .await
        .unwrap();
    let resume = captured_request(&mut incoming).await;
    assert_eq!(resume["method"], "thread/resume");
    // The same provider `thread/start` names (see the /clear test).
    assert_eq!(resume["params"]["modelProvider"], "custom-provider");
    let fork = captured_request(&mut incoming).await;
    assert_eq!(fork["method"], "thread/fork");
    assert_eq!(fork["params"], resume["params"]);
    assert_eq!(fork["params"]["threadId"], "old-thread");
    assert_eq!(fork["params"]["modelProvider"], "custom-provider");
    assert_eq!(driver.thread_id, "forked-thread");
    match events.next().await.unwrap() {
        Event::Init { session_id, .. } => assert_eq!(session_id, "forked-thread"),
        other => panic!("expected init, got {other:?}"),
    }
    driver.rpc.kill();
}

#[tokio::test]
async fn other_resume_failures_dont_fork() {
    let script = r#"
        read -r line
        echo '{"id":1,"error":{"code":-32600,"message":"no rollout found for thread id old-thread"}}'
        read -r line
        printf '{"method":"captured","params":%s}\n' "$line"
    "#;
    let (mut driver, _events, mut incoming) = test_driver(script);
    let err = driver
        .start_thread(Some("old-thread"), false)
        .await
        .unwrap_err();
    assert_eq!(
        format!("{err:#}"),
        "thread/resume failed: no rollout found for thread id old-thread"
    );
    // Nothing else was sent: the next request is this probe.
    driver.rpc.request_detached("probe", json!({}));
    assert_eq!(captured_request(&mut incoming).await["method"], "probe");
    driver.rpc.kill();
}

#[test]
fn a_users_own_model_provider_is_reported_when_girard_overrides_it() {
    // `config/read` with `includeLayers` from CLI 0.167, trimmed.
    let config = |user: Value| {
        json!({"layers": [
            {"name": {"type": "sessionFlags"}, "config": {"model_provider": "openai"}},
            {"name": {"type": "user", "file": "/home/u/.codex/config.toml", "profile": null},
             "config": user},
            {"name": {"type": "system", "file": "/etc/codex/config.toml"},
             "config": {"model_provider": "openai"}},
        ]})
    };
    assert_eq!(
        driver::overridden_provider(&config(json!({"model_provider": "azure"})), "openai"),
        Some(("azure".into(), "/home/u/.codex/config.toml".into()))
    );
    assert_eq!(
        driver::overridden_provider(&config(json!({"model_provider": "openai"})), "openai"),
        None
    );
    // The first layer below Girard's flags that sets one decides.
    assert_eq!(
        driver::overridden_provider(&config(json!({"model": "gpt-5"})), "openai"),
        None
    );
    assert_eq!(driver::overridden_provider(&json!({}), "openai"), None);
}

#[tokio::test]
async fn file_changes_are_declined_in_plan_mode_without_a_card() {
    let script = r#"
        read -r line
        printf '{"method":"captured","params":%s}\n' "$line"
        sleep 5
    "#;
    let request = |driver: &mut Driver| {
        driver.request(
            json!(41),
            "item/fileChange/requestApproval",
            json!({"threadId": "old-thread", "itemId": "patch"}),
        );
    };
    let (mut driver, mut events, mut incoming) = test_driver(script);
    request(&mut driver);
    let answer = captured_request(&mut incoming).await;
    assert_eq!(answer["id"], 41);
    assert_eq!(answer["result"]["decision"], "decline");
    assert!(events.next().now_or_never().is_none());

    // Outside it, the user decides.
    driver.mode = "read-only".into();
    request(&mut driver);
    assert!(matches!(
        events.next().now_or_never(),
        Some(Some(Event::PermissionRequest(r))) if r.tool_name == "Edit"
    ));
    driver.rpc.kill();
}
