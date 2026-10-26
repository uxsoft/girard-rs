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
        mcp_servers: vec![],
        container: None,
        effort: Some("high".into()),
        default_effort: Some("low".into()),
    };
    let args = |req: &SpawnRequest| {
        launch_command("copilot".into(), req)
            .unwrap()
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

use super::*;

#[test]
fn maps_tools() {
    let (name, input) = map_tool(&json!({
        "kind": "execute", "title": "Run", "rawInput": {"command": "ls"}
    }));
    assert_eq!(name, "Bash");
    assert_eq!(input["command"], "ls");
    let (name, input) = map_tool(&json!({
        "kind": "edit", "title": "Edit", "rawInput": {"path": "/a.rs"}
    }));
    assert_eq!(name, "Edit");
    assert_eq!(input["file_path"], "/a.rs");
    let (name, _) = map_tool(&json!({"kind": "think", "title": "Thinking"}));
    assert_eq!(name, "Thinking");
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
fn joins_tool_content() {
    let c = json!([
        {"type": "content", "content": {"type": "text", "text": "out"}},
        {"type": "diff", "path": "a", "newText": "b"}
    ]);
    assert_eq!(tool_content(&c), "out\na\nb");
}

#[test]
fn passes_mcp_servers_over_acp() {
    let servers = [
        McpServer {
            name: "GitHub".into(),
            transport: McpTransport::Stdio {
                command: "npx".into(),
                args: vec!["-y".into()],
                env: vec![("GITHUB_TOKEN".into(), "ghp_x".into())],
            },
            tool_timeout_secs: None,
            trusted: false,
        },
        McpServer {
            name: "docs".into(),
            transport: McpTransport::Http {
                url: "https://mcp.example.com".into(),
                headers: vec![("Authorization".into(), "Bearer t".into())],
            },
            tool_timeout_secs: None,
            trusted: false,
        },
    ];
    assert_eq!(
        acp_mcp_servers(&servers, true),
        (
            vec![
                json!({"name": "github", "command": "npx", "args": ["-y"],
                       "env": [{"name": "GITHUB_TOKEN", "value": "ghp_x"}]}),
                json!({"type": "http", "name": "docs", "url": "https://mcp.example.com",
                       "headers": [{"name": "Authorization", "value": "Bearer t"}]}),
            ],
            vec![]
        )
    );
    let (kept, dropped) = acp_mcp_servers(&servers, false);
    assert_eq!(kept.len(), 1);
    assert_eq!(dropped, ["docs"]);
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

#[tokio::test]
async fn plan_updates_become_todo_lists() {
    use futures::StreamExt;
    let mut command = tokio::process::Command::new("sh");
    command.arg("-c").arg("read -r line");
    let (rpc, _incoming) = RpcClient::spawn(command).unwrap();
    let (events, mut stream) = fmpsc::unbounded();
    let (commands, _commands) = mpsc::unbounded_channel();
    let mut driver = Driver {
        rpc: rpc.clone(),
        events,
        commands,
        session_id: "session".into(),
        mode: "agent".into(),
        prompt_images: false,
        loading: false,
        pending: HashMap::new(),
        next_request: 0,
        tools: HashMap::new(),
        turn_started: None,
        last_text: String::new(),
        in_message: true,
    };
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
