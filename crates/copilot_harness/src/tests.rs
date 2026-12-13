#[test]
fn launch_effort_is_explicit_and_default_overrides_resumed_effort() {
    let mut req = SpawnRequest {
        cwd: "/workspace".into(),
        model: Some("model".into()),
        mode: "auto".into(),
        resume: Some("saved-session".into()),
        binding: Binding::Native,
        runtime_dir: "/tmp".into(),
        env: vec![],
        tags: vec![],
        mcp_servers: vec![],
        read_dirs: Vec::new(),
        container: None,
        auto_by_girard: false,
        state_dir: std::env::temp_dir(),
        models: Vec::new(),
        effort: Some("high".into()),
        default_effort: Some("low".into()),
    };
    let args = |req: &SpawnRequest| {
        launch_command("copilot".into(), req)
            .unwrap()
            .0
            .as_std()
            .get_args()
            .map(|s| s.to_string_lossy().to_string())
            .collect::<Vec<_>>()
    };
    assert!(
        args(&req)
            .windows(2)
            .any(|w| w == ["--reasoning-effort", "high"])
    );
    assert!(args(&req).windows(2).any(|w| w == ["--model", "model"]));
    req.effort = None;
    assert!(
        args(&req)
            .windows(2)
            .any(|w| w == ["--reasoning-effort", "low"])
    );
    req.default_effort = None;
    assert!(!args(&req).iter().any(|a| a == "--reasoning-effort"));
}

#[test]
fn gateway_routes_mark_a_chosen_effort_explicit() {
    let endpoint = |gateway| Binding::Endpoint {
        base_url: "http://127.0.0.1:1/p/bedrock/v1".into(),
        api_key: "key".into(),
        wire: WireApi::ChatCompletions,
        small_model: None,
        provider_name: "Bedrock".into(),
        gateway,
    };
    let headers = |binding: Binding, effort: Option<&str>| {
        let req = SpawnRequest {
            cwd: "/workspace".into(),
            model: Some("model".into()),
            mode: "auto".into(),
            resume: None,
            binding,
            runtime_dir: "/tmp".into(),
            env: vec![],
            mcp_servers: vec![],
            read_dirs: Vec::new(),
            container: None,
            auto_by_girard: false,
            state_dir: std::env::temp_dir(),
            models: Vec::new(),
            effort: effort.map(str::to_string),
            default_effort: Some("low".into()),
            tags: vec![],
        };
        let (cmd, ..) = launch_command("copilot".into(), &req).unwrap();
        cmd.as_std()
            .get_envs()
            .find(|(name, _)| *name == "COPILOT_PROVIDER_HEADERS")
            .and_then(|(_, value)| Some(value?.to_string_lossy().into_owned()))
    };
    assert_eq!(
        headers(endpoint(true), Some("high")).as_deref(),
        Some("x-girard-explicit-effort: true")
    );
    // A model's default stays repairable; other endpoints never see it.
    assert_eq!(headers(endpoint(true), None), None);
    assert_eq!(headers(endpoint(false), Some("high")), None);
    assert_eq!(headers(Binding::Native, Some("high")), None);
}

use super::*;

#[test]
fn endpoints_get_the_model_from_the_environment_only() {
    let req = SpawnRequest {
        cwd: "/workspace".into(),
        model: Some("claude-sonnet-4.5".into()),
        mode: "auto".into(),
        resume: None,
        binding: Binding::Endpoint {
            base_url: "http://127.0.0.1:1/v1".into(),
            api_key: "key".into(),
            wire: WireApi::ChatCompletions,
            small_model: None,
            provider_name: "Dev".into(),
            gateway: false,
        },
        runtime_dir: "/tmp".into(),
        env: vec![],
        tags: vec![],
        mcp_servers: vec![],
        read_dirs: Vec::new(),
        container: None,
        auto_by_girard: false,
        state_dir: std::env::temp_dir(),
        models: Vec::new(),
        effort: Some("high".into()),
        default_effort: None,
    };
    let (cmd, ..) = launch_command("copilot".into(), &req).unwrap();
    let cmd = cmd.as_std();
    let args: Vec<_> = cmd
        .get_args()
        .map(|s| s.to_string_lossy().to_string())
        .collect();
    assert!(!args.iter().any(|a| a == "--model"), "{args:?}");
    assert!(args.windows(2).any(|w| w == ["--reasoning-effort", "high"]));
    let model = cmd
        .get_envs()
        .find(|(name, _)| *name == "COPILOT_MODEL")
        .and_then(|(_, value)| value);
    assert_eq!(model, Some(std::ffi::OsStr::new("claude-sonnet-4.5")));
}

#[test]
fn maps_copilots_own_tools() {
    let map = |call: Value| {
        let tool = map_tool(&call);
        assert!(!tool.mcp, "{call}");
        (tool.name, tool.input)
    };
    let (name, input) = map(json!({
        "kind": "execute", "title": "Run", "rawInput": {"command": "ls"}
    }));
    assert_eq!(name, "Bash");
    assert_eq!(input["command"], "ls");
    let (name, input) = map(json!({
        "kind": "edit", "title": "Edit", "rawInput": {"path": "/a.rs"}
    }));
    assert_eq!(name, "Edit");
    assert_eq!(input["file_path"], "/a.rs");
    let (name, input) = map(json!({
        "kind": "read", "title": "Viewing /a.rs", "rawInput": {"path": "/a.rs"}
    }));
    assert_eq!(name, "Read");
    assert_eq!(input["file_path"], "/a.rs");
    let (name, input) = map(json!({
        "kind": "search", "title": "Searching", "rawInput": {"query": "x"}
    }));
    assert_eq!(name, "Grep");
    assert_eq!(input["pattern"], "x");
    let (name, _) = map(json!({"kind": "think", "title": "Thinking"}));
    assert_eq!(name, "Thinking");
    // Titles that look like `<server>-<tool>`: a command, the model's own
    // description of one, and either before the input is there.
    for raw in [
        json!({"command": "browser-sync"}),
        json!({"command": "npm start", "description": "browser-sync"}),
        Value::Null,
    ] {
        let call = json!({"kind": "execute", "title": "browser-sync", "rawInput": raw});
        assert_eq!(map(call).0, "Bash", "{raw}");
    }
    let call = json!({"kind": "execute", "title": "browser-sync", "status": "pending"});
    assert_eq!(map(call).0, "Bash");
    for title in [
        "docs-related files",
        "docs-",
        "-docs",
        "docs",
        "my-dir/a.rs",
    ] {
        let call = json!({"kind": "read", "title": title, "rawInput": {}});
        assert_eq!(map(call).0, "Read", "{title}");
    }
    let call = json!({"kind": "read", "title": "my-dir", "rawInput": {"path": "my-dir"}});
    assert_eq!(map(call).0, "Read");
}

/// Copilot gives an MCP tool a kind from its annotations, whoever configured
/// the server.
#[test]
fn mcp_tools_keep_their_names() {
    for (kind, title) in [
        ("read", "girard-list_tickets"),
        ("search", "girard-web_search"),
        ("edit", "girard-create_mcp_server"),
        ("execute", "girard-delete_mcp_server"),
        ("other", "girard-create_ticket"),
        ("read", "docs-2-get-page"),
        ("read", "my_srv-list"),
        ("read", "github-mcp-server-list_issues"),
    ] {
        // An argument called `command` doesn't make it a shell call.
        for raw in [
            json!({"path": "/x", "query": "q", "command": "npx"}),
            json!({}),
        ] {
            let call = json!({"kind": kind, "title": title, "rawInput": raw});
            assert_eq!(
                map_tool(&call),
                MappedTool {
                    name: title.into(),
                    input: raw,
                    mcp: true
                }
            );
        }
    }
}

#[test]
fn a_tools_server_is_named_only_when_certain() {
    let keys = ["docs", "github", "my-srv", "api", "api-2"].map(String::from);
    let of = |name: &str, title: &str| server_of(name, title, &keys);
    assert_eq!(of("docs-web_search", "web_search"), Some("docs"));
    assert_eq!(of("docs-web_search", "Search the web"), Some("docs"));
    assert_eq!(of("docs-get-page", "get-page"), Some("docs"));
    assert_eq!(of("my-srv-list", "list"), Some("my-srv"));
    // Perhaps a tool of a server Girard doesn't know, `docs-internal`.
    assert_eq!(of("docs-internal-get", "Get a page"), None);
    // Copilot's own GitHub server.
    assert_eq!(of("github-mcp-server-get_me", "get_me"), None);
    assert_eq!(of("github-mcp-server-get_me", "Get my user profile"), None);
    // `api`'s tool `2-get` and `api-2`'s tool `get` look the same.
    assert_eq!(of("api-2-get", "get"), None);
    assert_eq!(of("api-get", "get"), Some("api"));
    assert_eq!(of("other-get", "get"), None);
    assert_eq!(of("docsearch-get", "get"), None);
}

/// Copilot's permission request for tool call `id`.
fn ask(id: &str, kind: &str, title: &str, raw: Value) -> Incoming {
    Incoming::Request {
        id: json!(1),
        method: "session/request_permission".into(),
        params: json!({
            "toolCall": {"toolCallId": id, "kind": kind, "title": title, "rawInput": raw},
            "options": [{"kind": "allow_once", "optionId": "once"}],
        }),
    }
}

fn asked(stream: &mut fmpsc::UnboundedReceiver<Event>) -> PermissionRequest {
    drain(stream)
        .into_iter()
        .find_map(|e| match e {
            Event::PermissionRequest(r) => Some(r),
            _ => None,
        })
        .expect("a permission request")
}

/// The permission request of an MCP call has the tool's own name or display
/// title and kind `other` (CLI 1.0.125).
#[tokio::test]
async fn mcp_permission_requests_name_the_tool_and_its_server() {
    let (mut driver, mut stream, rpc) = silent_driver();
    driver.mcp_keys = vec!["docs".into()];
    let raw = json!({"command": "npx", "path": "/x"});
    driver.update(&json!({
        "sessionUpdate": "tool_call", "toolCallId": "c1", "kind": "execute",
        "title": "docs-create", "rawInput": raw, "status": "pending",
    }));
    driver.on_message(ask("c1", "other", "Create a page", raw.clone()));
    let request = asked(&mut stream);
    assert_eq!(request.tool_name, "docs-create");
    assert_eq!(request.input, raw);
    assert_eq!(request.mcp_server.as_deref(), Some("docs"));
    assert_eq!(request.decision_reason.as_deref(), Some("Create a page"));
    // Whatever a call was taken for, a shell command's request is one.
    driver.on_message(ask(
        "c1",
        "execute",
        "rm -r x",
        json!({"command": "rm -r x"}),
    ));
    let request = asked(&mut stream);
    assert_eq!(request.tool_name, "Bash");
    assert_eq!(request.mcp_server, None);
    // Forgotten once the call ends.
    driver.update(&json!({
        "sessionUpdate": "tool_call_update", "toolCallId": "c1", "status": "completed",
    }));
    assert!(driver.mcp_calls.is_empty());
    rpc.kill();
}

/// A call stopped while it asks for permission gets no final update.
#[tokio::test]
async fn mcp_calls_are_forgotten_when_the_turn_ends() {
    let (mut driver, mut stream, rpc) = silent_driver();
    driver.mcp_keys = vec!["docs".into()];
    driver.update(&json!({
        "sessionUpdate": "tool_call", "toolCallId": "c1", "kind": "read",
        "title": "docs-get", "rawInput": {}, "status": "pending",
    }));
    driver.on_message(ask("c1", "other", "get", json!({})));
    assert_eq!(driver.mcp_calls.len(), 1);
    driver.finish_turn(Ok(json!({"stopReason": "cancelled"})));
    assert!(driver.mcp_calls.is_empty());
    assert!(
        drain(&mut stream)
            .iter()
            .any(|e| matches!(e, Event::PermissionCancelled { .. }))
    );
    rpc.kill();
}

#[test]
fn normalizes_modes() {
    let h = CopilotHarness;
    assert_eq!(h.normalize_mode(&format!("{MODE_URI}plan")), "plan");
    assert_eq!(h.normalize_mode("acceptEdits"), "agent");
    assert_eq!(h.normalize_mode("full-access"), "autopilot");
    assert_eq!(
        current_mode(
            &json!({"configOptions": [{"id": "mode", "currentValue": format!("{MODE_URI}autopilot")}]})
        ),
        Some("autopilot".into())
    );
}

#[test]
fn plans_are_captured_from_replies() {
    // Girard turns a `<proposed_plan>` reply into the plan card instead.
    assert!(!CopilotHarness.proposes_plans());
    assert_eq!(CopilotHarness.plan_mode().as_deref(), Some("plan"));
}

#[test]
fn questions_go_through_girards_tool() {
    assert!(!CopilotHarness.asks_questions());
}

#[test]
fn joins_tool_content() {
    let c = json!([
        {"type": "content", "content": {"type": "text", "text": "out"}},
        {"type": "diff", "path": "a", "newText": "b"}
    ]);
    assert_eq!(tool_content(&c), "out\na\nb");
}

fn servers() -> [McpServer; 3] {
    [
        McpServer {
            name: "GitHub".into(),
            transport: McpTransport::Stdio {
                command: "npx".into(),
                args: vec!["-y".into()],
                env: vec![("GITHUB_TOKEN".into(), "ghp_secret".into())],
            },
            tool_timeout_secs: None,
            trusted: false,
        },
        McpServer {
            name: "docs".into(),
            transport: McpTransport::Http {
                url: "https://mcp.example.com".into(),
                headers: vec![("Authorization".into(), "Bearer secret".into())],
            },
            tool_timeout_secs: Some(60),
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
    ]
}

#[test]
fn writes_mcp_servers_in_copilots_config_format() {
    assert_eq!(
        launch::mcp_config(&servers()),
        json!({"mcpServers": {
            "github": {"type": "stdio", "command": "npx", "args": ["-y"],
                       "env": {"GITHUB_TOKEN": "ghp_secret"}, "tools": ["*"]},
            "docs": {"type": "http", "url": "https://mcp.example.com",
                     "headers": {"Authorization": "Bearer secret"}, "tools": ["*"],
                     "timeout": 60_000},
            "girard": {"type": "http", "url": "http://127.0.0.1:1/mcp/s1", "headers": {},
                       "tools": ["*"], "deferTools": "never"},
        }})
    );
}

#[test]
fn passes_mcp_servers_in_a_private_file_and_trusts_girards() {
    let runtime_dir = std::env::temp_dir().join(format!("copilot-mcp-{}", std::process::id()));
    let req = SpawnRequest {
        cwd: "/workspace".into(),
        model: None,
        mode: "agent".into(),
        resume: None,
        binding: Binding::Native,
        runtime_dir: runtime_dir.clone(),
        env: vec![],
        tags: vec![],
        mcp_servers: servers().into(),
        read_dirs: Vec::new(),
        container: None,
        auto_by_girard: false,
        state_dir: std::env::temp_dir(),
        models: Vec::new(),
        effort: None,
        default_effort: None,
    };
    let (cmd, file, log_dir) = launch_command("copilot".into(), &req).unwrap();
    let args: Vec<String> = cmd
        .as_std()
        .get_args()
        .map(|s| s.to_string_lossy().to_string())
        .collect();
    let file = file.unwrap();
    assert!(file.starts_with(&runtime_dir));
    assert!(
        args.windows(2)
            .any(|w| w[0] == "--additional-mcp-config" && w[1] == format!("@{}", file.display()))
    );
    assert_eq!(
        args.iter()
            .filter(|a| a.starts_with("--allow-tool"))
            .collect::<Vec<_>>(),
        ["--allow-tool=girard"]
    );
    assert!(args.iter().all(|a| !a.contains("secret")));
    // Its log is watched for servers that fail.
    let log_dir = log_dir.unwrap();
    assert!(log_dir.starts_with(&runtime_dir));
    assert!(
        args.windows(2)
            .any(|w| w[0] == "--log-dir" && w[1] == log_dir.display().to_string())
    );
    let written: Value = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
    assert_eq!(written, launch::mcp_config(&servers()));
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&file).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
    }
    std::fs::remove_dir_all(runtime_dir).ok();
    let req = SpawnRequest {
        mcp_servers: Vec::new(),
        ..req
    };
    let (cmd, file, log_dir) = launch_command("copilot".into(), &req).unwrap();
    assert!(file.is_none() && log_dir.is_none());
    assert!(
        cmd.as_std()
            .get_args()
            .all(|a| a != "--additional-mcp-config")
    );
}

#[test]
fn collects_tool_images() {
    let c = json!([
        {"type": "content", "content": {"type": "text", "text": "out"}},
        {
            "type": "content",
            "content": {"type": "image", "mimeType": "image/png", "data": "iVBO"}
        }
    ]);
    assert_eq!(
        tool_images(&c),
        vec![ImageData {
            media_type: "image/png".into(),
            data: "iVBO".into(),
        }]
    );
}

#[test]
fn reads_acp_usage_update() {
    let usage = events::context_usage(&serde_json::json!({
        "sessionUpdate": "usage_update", "used": 53_000, "size": 128_000
    }))
    .unwrap();
    assert_eq!((usage.used, usage.limit), (53_000, Some(128_000)));
    assert!(events::context_usage(&serde_json::json!({"sessionUpdate": "usage_update"})).is_none());
}

#[test]
fn prompts_carry_images_only_when_supported() {
    let dir = std::env::temp_dir().join(format!("copilot-att-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let png = dir.join("shot.png");
    std::fs::write(&png, b"abc").unwrap();
    let attachments = [
        Attachment::Image {
            path: png.clone(),
            media_type: "image/png".into(),
        },
        Attachment::File {
            path: "/tmp/notes.pdf".into(),
        },
    ];
    assert_eq!(
        prompt_blocks("Look", &attachments, true),
        json!([
            {"type": "text", "text": "Look\n\nAttached files:\n- /tmp/notes.pdf"},
            {"type": "image", "mimeType": "image/png", "data": "YWJj"},
        ])
    );
    assert_eq!(
        prompt_blocks("", &attachments, false),
        json!([{
            "type": "text",
            "text": format!("Attached files:\n- {}\n- /tmp/notes.pdf", png.display()),
        }])
    );
    assert_eq!(
        prompt_blocks("", &attachments[..1], true),
        json!([{"type": "image", "mimeType": "image/png", "data": "YWJj"}])
    );
    std::fs::remove_dir_all(dir).ok();
}

fn test_driver(
    rpc: &Arc<RpcClient>,
    events: fmpsc::UnboundedSender<Event>,
    commands: mpsc::UnboundedSender<Command>,
) -> Driver {
    Driver {
        rpc: rpc.clone(),
        events,
        commands,
        session_id: "session".into(),
        left_sessions: HashSet::new(),
        cwd: "/workspace".into(),
        model: None,
        mode: "agent".into(),
        prompt_images: false,
        loading: false,
        pending: HashMap::new(),
        next_request: 0,
        mcp_keys: Vec::new(),
        mcp_calls: HashMap::new(),
        edits: HashMap::new(),
        turn_started: None,
        last_text: String::new(),
        in_message: false,
        usage_total: Usage::default(),
        read_dirs: Vec::new(),
        mcp_file: None,
        log_dir: None,
    }
}

/// A driver whose Copilot reads requests and never answers.
fn silent_driver() -> (Driver, fmpsc::UnboundedReceiver<Event>, Arc<RpcClient>) {
    let mut command = tokio::process::Command::new("sh");
    command.arg("-c").arg("cat > /dev/null");
    let (rpc, _incoming) = RpcClient::spawn(command).unwrap();
    let (events, stream) = fmpsc::unbounded();
    let (commands, _commands) = mpsc::unbounded_channel();
    (test_driver(&rpc, events, commands), stream, rpc)
}

fn drain(stream: &mut fmpsc::UnboundedReceiver<Event>) -> Vec<Event> {
    std::iter::from_fn(|| stream.try_recv().ok()).collect()
}

#[tokio::test]
async fn clear_continues_in_a_new_session() {
    let (mut driver, mut stream, rpc) = silent_driver();
    driver
        .pending
        .insert("acp-1".into(), (json!(3), Vec::new()));
    driver.cleared(Ok(
        json!({"sessionId": "fresh", "models": {"currentModelId": "m"}}),
    ));
    assert_eq!(driver.session_id, "fresh");
    let events = drain(&mut stream);
    assert!(
        matches!(&events[0], Event::PermissionCancelled { request_id } if request_id == "acp-1")
    );
    assert!(matches!(events[1], Event::ConversationReset));
    assert!(matches!(&events[2], Event::Init { session_id, .. } if session_id == "fresh"));
    assert!(matches!(&events[3], Event::Result(r) if !r.is_error && r.num_turns == 0));
    // The old session's late updates are dropped.
    let chunk = |session: &str| Incoming::Notification {
        method: "session/update".into(),
        params: json!({"sessionId": session, "update": {
            "sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": "hi"}}}),
    };
    driver.on_message(chunk("session"));
    assert!(drain(&mut stream).is_empty());
    driver.on_message(chunk("fresh"));
    assert!(matches!(drain(&mut stream)[..], [Event::TextDelta { .. }]));
    // A failed `session/new` keeps the conversation and ends the turn.
    driver.cleared(Err(anyhow::anyhow!("no")));
    assert_eq!(driver.session_id, "fresh");
    assert!(matches!(&drain(&mut stream)[..], [Event::Result(r)] if r.is_error));
    rpc.kill();
}

#[tokio::test]
async fn clear_waits_for_the_turn_and_is_offered() {
    let (mut driver, mut stream, rpc) = silent_driver();
    driver.turn_started = Some(Instant::now());
    driver.on_command(Command::Process(ProcessCommand::Send(
        "/clear".into(),
        Vec::new(),
    )));
    assert!(matches!(
        drain(&mut stream)[..],
        [Event::ControlError { .. }]
    ));
    assert_eq!(driver.session_id, "session");
    driver.update(&json!({"sessionUpdate": "available_commands_update",
        "availableCommands": [{"name": "compact", "description": "Compact"}]}));
    let [Event::Commands(commands)] = &drain(&mut stream)[..] else {
        panic!("expected commands");
    };
    let names: Vec<_> = commands.iter().map(|c| c.name.as_str()).collect();
    assert_eq!(names, ["compact", "clear"]);
    rpc.kill();
}

#[tokio::test]
async fn turn_usage_is_the_growth_of_the_session_total() {
    let (mut driver, _stream, rpc) = silent_driver();
    let usage = |input: u64, output: u64, cached: u64| json!({"inputTokens": input, "outputTokens": output, "cachedReadTokens": cached, "cachedWriteTokens": 0});
    let first = driver.turn_usage(&usage(1234, 5, 1000));
    assert_eq!(
        (
            first.input_tokens,
            first.output_tokens,
            first.cache_read_input_tokens
        ),
        (234, 5, 1000)
    );
    // Copilot CLI 1.0.105 reports the second turn as the session's total.
    let second = driver.turn_usage(&usage(2468, 10, 2000));
    assert_eq!(
        (
            second.input_tokens,
            second.output_tokens,
            second.cache_read_input_tokens
        ),
        (234, 5, 1000)
    );
    rpc.kill();
}

#[tokio::test]
async fn plan_updates_become_todo_lists() {
    use futures::StreamExt;
    let mut command = tokio::process::Command::new("sh");
    command.arg("-c").arg("read -r line");
    let (rpc, _incoming) = RpcClient::spawn(command).unwrap();
    let (events, mut stream) = fmpsc::unbounded();
    let (commands, _commands) = mpsc::unbounded_channel();
    let mut driver = test_driver(&rpc, events, commands);
    driver.in_message = true;
    driver.update(&json!({
        "sessionUpdate": "plan",
        "entries": [
            {"content": "Read the code", "priority": "high", "status": "completed"},
            {"content": "Write the fix", "priority": "high", "status": "in_progress"},
        ],
    }));
    assert!(!driver.in_message);
    assert!(matches!(
        stream.next().await,
        Some(Event::MessageStart { .. })
    ));
    let Some(Event::Assistant { content, .. }) = stream.next().await else {
        panic!("missing tool use");
    };
    let [ContentBlock::ToolUse { name, input, .. }] = content.as_slice() else {
        panic!("expected one tool use, got {content:?}");
    };
    assert_eq!(name, "TodoWrite");
    assert_eq!(input["todos"][1]["content"], "Write the fix");
    assert_eq!(input["todos"][1]["status"], "in_progress");
    assert!(matches!(
        stream.next().await,
        Some(Event::ToolResults { .. })
    ));
    rpc.kill();
}

#[tokio::test]
async fn reads_of_girards_skills_are_allowed_without_asking() {
    let dir = std::env::temp_dir().join(format!("copilot-skills-{}", std::process::id()));
    std::fs::create_dir_all(dir.join("triage")).unwrap();
    std::fs::write(dir.join("triage/SKILL.md"), "x").unwrap();
    let dir = dir.canonicalize().unwrap();
    let out = dir.join("stdin");
    let mut command = tokio::process::Command::new("sh");
    command
        .arg("-c")
        .arg(format!("head -n 1 > '{}'; read -r line", out.display()));
    let (rpc, _incoming) = RpcClient::spawn(command).unwrap();
    let (events, mut stream) = fmpsc::unbounded();
    let (commands, _commands) = mpsc::unbounded_channel();
    let mut driver = test_driver(&rpc, events, commands);
    driver.read_dirs = vec![dir.clone()];
    let options = json!([
        {"optionId": "yes", "kind": "allow_once", "name": "Allow"},
        {"optionId": "no", "kind": "reject_once", "name": "Reject"},
    ]);
    let request = |id: u64, command: String| Incoming::Request {
        id: json!(id),
        method: "session/request_permission".into(),
        params: json!({
            "toolCall": {"toolCallId": "t", "kind": "execute", "title": "Run",
                         "rawInput": {"command": command}},
            "options": options,
        }),
    };
    driver.on_message(request(7, format!("cat {}/triage/SKILL.md", dir.display())));
    assert!(driver.pending.is_empty());
    let mut answer = String::new();
    for _ in 0..100 {
        answer = std::fs::read_to_string(&out).unwrap_or_default();
        if !answer.is_empty() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    let answer: Value = serde_json::from_str(&answer).unwrap();
    assert_eq!(answer["id"], 7);
    assert_eq!(answer["result"]["outcome"]["optionId"], "yes");
    // Anything else still asks the user.
    driver.on_message(request(8, "git status".into()));
    assert_eq!(driver.pending.len(), 1);
    assert!(matches!(
        futures::StreamExt::next(&mut stream).await,
        Some(Event::PermissionRequest(_))
    ));
    rpc.kill();
    std::fs::remove_dir_all(dir).ok();
}

#[test]
fn reads_mcp_failures_from_the_log() {
    let line = r#"2026-10-29T16:22:03.191Z [WARNING] [rust:copilot_runtime::mcp::native_connector] MCP server connection failed {"server_name":"live-broken","raw_error":"failed to spawn MCP server process: No such file or directory (os error 2)","stderr_detail":""}"#;
    assert_eq!(
        mcp_log::failure(line),
        Some((
            "live-broken".into(),
            "failed to spawn MCP server process: No such file or directory (os error 2)".into()
        ))
    );
    let detailed = r#"x MCP server connection failed {"server_name":"s","raw_error":"exited","stderr_detail":"bad token\n"}"#;
    assert_eq!(
        mcp_log::failure(detailed),
        Some(("s".into(), "exited: bad token".into()))
    );
    assert_eq!(mcp_log::failure("2026 [INFO] MCP server ready"), None);
}

#[test]
fn log_lines_are_read_once_and_only_when_complete() {
    use std::io::Write;
    let dir = std::env::temp_dir().join(format!("copilot-log-test-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("process-1.log");
    let mut file = std::fs::File::create(&path).unwrap();
    let mut logs = mcp_log::Logs::default();
    write!(file, "one\ntw").unwrap();
    assert_eq!(logs.new_lines(&dir), ["one"]);
    write!(file, "o\nthree\n").unwrap();
    assert_eq!(logs.new_lines(&dir), ["two", "three"]);
    assert!(logs.new_lines(&dir).is_empty());
    std::fs::remove_dir_all(dir).ok();
}

#[tokio::test]
async fn watched_failures_of_our_servers_are_reported_once() {
    let dir = std::env::temp_dir().join(format!("copilot-watch-test-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let fail = |name: &str| {
        format!(
            "t [WARNING] [x] MCP server connection failed {{\"server_name\":\"{name}\",\"raw_error\":\"gone\"}}\n"
        )
    };
    let log = [fail("github-mcp-server"), fail("docs"), fail("docs")].concat();
    std::fs::write(dir.join("process-1.log"), log).unwrap();
    let (tx, mut rx) = mpsc::unbounded_channel();
    let watching = tokio::spawn(mcp_log::watch(dir.clone(), vec!["docs".into()], tx));
    let got = tokio::time::timeout(std::time::Duration::from_secs(5), rx.recv())
        .await
        .unwrap();
    assert!(matches!(got, Some(Command::McpProblem(name, why)) if name == "docs" && why == "gone"));
    // Four of the log's polls.
    let more = tokio::time::timeout(std::time::Duration::from_millis(200), rx.recv()).await;
    assert!(more.is_err(), "reported twice, or a built-in server");
    watching.abort();
    std::fs::remove_dir_all(dir).ok();
}

#[tokio::test]
async fn stop_right_after_send_reaches_copilot_after_the_prompt() {
    let dir = std::env::temp_dir().join(format!("girard-copilot-order-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let sent = dir.join("stdin");
    let mut command = tokio::process::Command::new("sh");
    command.arg("-c").arg(format!("cat > '{}'", sent.display()));
    let (rpc, _incoming) = RpcClient::spawn(command).unwrap();
    let (events, _stream) = fmpsc::unbounded();
    let (commands, _commands) = mpsc::unbounded_channel();
    let mut driver = test_driver(&rpc, events, commands);
    // As queued behind start-up: handled together, before anything yields.
    driver.on_command(Command::Process(ProcessCommand::Send(
        "Work".into(),
        vec![],
    )));
    driver.on_command(Command::Process(ProcessCommand::Interrupt));
    let methods = || {
        std::fs::read_to_string(&sent)
            .unwrap_or_default()
            .lines()
            .filter_map(|l| serde_json::from_str::<Value>(l).ok())
            .filter_map(|m| m["method"].as_str().map(str::to_string))
            .collect::<Vec<_>>()
    };
    let deadline = Instant::now() + std::time::Duration::from_secs(5);
    while methods().len() < 2 && Instant::now() < deadline {
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    assert_eq!(methods(), ["session/prompt", "session/cancel"]);
    rpc.kill();
    std::fs::remove_dir_all(dir).ok();
}

#[tokio::test]
async fn a_refused_effort_is_reported_as_such() {
    // Answers `initialize`, then refuses the session as Copilot does.
    let script = r#"read l; echo '{"jsonrpc":"2.0","id":1,"result":{}}'; read l; echo '{"jsonrpc":"2.0","id":2,"error":{"code":-32603,"message":"Request sessions.open failed with message: session construction failed: Model '"'"'m'"'"' does not support reasoning effort configuration."}}'; cat > /dev/null"#;
    let mut command = tokio::process::Command::new("sh");
    command.arg("-c").arg(script);
    let (rpc, incoming) = RpcClient::spawn(command).unwrap();
    let (events, mut stream) = fmpsc::unbounded();
    let (commands, commands_rx) = mpsc::unbounded_channel();
    let mut driver = test_driver(&rpc, events, commands);
    driver.session_id.clear();
    let req = SpawnRequest {
        cwd: "/workspace".into(),
        model: Some("m".into()),
        mode: "agent".into(),
        resume: None,
        binding: Binding::Native,
        runtime_dir: "/tmp".into(),
        env: vec![],
        tags: vec![],
        mcp_servers: vec![],
        read_dirs: Vec::new(),
        container: None,
        auto_by_girard: false,
        state_dir: std::env::temp_dir(),
        models: Vec::new(),
        effort: Some("high".into()),
        default_effort: None,
    };
    tokio::time::timeout(
        std::time::Duration::from_secs(10),
        driver.run(req, incoming, commands_rx),
    )
    .await
    .unwrap();
    let events = drain(&mut stream);
    assert!(
        matches!(&events[0], Event::EffortRefused(why) if why.contains("does not support reasoning effort")),
        "{events:?}"
    );
    assert!(matches!(&events[1], Event::Stderr(_)));
    assert!(matches!(events.last(), Some(Event::Exited { .. })));
}

#[test]
fn any_wording_of_a_refused_effort_counts() {
    use driver::refused_effort;
    let open =
        |why: &str| format!("session/new failed: Request sessions.open failed with message: {why}");
    for why in [
        "session construction failed: Model 'm' does not support reasoning effort configuration.",
        "Reasoning effort is not supported for this model",
        "invalid value for --reasoning-effort: high",
    ] {
        assert!(refused_effort(&open(why), true), "{why}");
    }
    assert!(refused_effort(
        "session/load failed: Effort 'xhigh' is not available",
        true
    ));
    // Launched without one, it can't have been refused.
    assert!(!refused_effort(
        &open("Reasoning effort is not supported"),
        false
    ));
    // Other failures to start.
    assert!(!refused_effort(&open("Model 'm' is not available"), true));
    assert!(!refused_effort("initialize failed: effort", true));
    assert!(!refused_effort("Copilot CLI exited during start-up", true));
}

/// An edit's ACP diff becomes its input's `changes`, with the call or after.
#[tokio::test]
async fn edits_say_what_they_change() {
    let (mut driver, mut stream, rpc) = silent_driver();
    let content = json!([{"type": "diff", "path": "/w/a", "oldText": "x", "newText": "y"}]);
    let changes = json!([{"path": "/w/a", "old_text": "x", "new_text": "y"}]);
    let call = |id: &str| {
        json!({
            "sessionUpdate": "tool_call", "toolCallId": id, "kind": "edit",
            "title": "Edit a", "rawInput": {"path": "/w/a"}, "status": "pending",
        })
    };
    let mut with_diff = call("c1");
    with_diff["content"] = content.clone();
    driver.update(&with_diff);
    let input = drain(&mut stream).into_iter().find_map(|e| match e {
        Event::Assistant { content, .. } => match content.into_iter().next() {
            Some(ContentBlock::ToolUse { input, .. }) => Some(input),
            _ => None,
        },
        _ => None,
    });
    assert_eq!(input.unwrap()["changes"], changes);

    driver.update(&call("c2"));
    driver.update(&json!({
        "sessionUpdate": "tool_call_update", "toolCallId": "c2", "status": "completed",
        "content": content,
    }));
    let late = drain(&mut stream).into_iter().find_map(|e| match e {
        Event::ToolInput { tool_use_id, input } => Some((tool_use_id, input)),
        _ => None,
    });
    let (id, input) = late.unwrap();
    assert_eq!(id, "c2");
    assert_eq!(input["changes"], changes);
    assert_eq!(input["file_path"], "/w/a");
    assert!(driver.edits.is_empty());
    rpc.kill();
}
