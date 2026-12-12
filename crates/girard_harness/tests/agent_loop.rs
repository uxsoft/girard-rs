//! Girard's harness end to end: the real gateway in front of a scripted
//! Anthropic Messages upstream, driven through the `Harness` trait as
//! Girard drives it.

use std::{
    collections::VecDeque,
    path::PathBuf,
    sync::{Arc, Mutex},
    time::Duration,
};

use agent_core::{
    AgentProcess, Binding, ContentBlock, Event, EventStream, Harness, PermissionDecision,
    SpawnRequest,
};
use axum::{Json, Router, response::IntoResponse, routing::post};
use futures::StreamExt as _;
use model_gateway::{MESSAGES_PATH, OpenAiUpstream, UpstreamModel};
use serde_json::{Value, json};

/// One scripted answer: text, then tool calls `(name, input)`.
#[derive(Clone)]
struct Answer {
    text: String,
    calls: Vec<(String, Value)>,
}

fn says(text: &str) -> Answer {
    Answer {
        text: text.into(),
        calls: Vec::new(),
    }
}

fn calls(name: &str, input: Value) -> Answer {
    Answer {
        text: String::new(),
        calls: vec![(name.into(), input)],
    }
}

fn sse(answer: &Answer, n: usize) -> String {
    let mut events = vec![json!({"type": "message_start", "message": {
        "id": format!("msg_{n}"), "type": "message", "role": "assistant", "model": "claude-test",
        "content": [], "usage": {"input_tokens": 1000, "output_tokens": 0,
        "cache_read_input_tokens": 800, "cache_creation_input_tokens": 0}}})];
    let mut index = 0;
    if !answer.text.is_empty() {
        events.push(json!({"type": "content_block_start", "index": index, "content_block": {"type": "text", "text": ""}}));
        events.push(json!({"type": "content_block_delta", "index": index, "delta": {"type": "text_delta", "text": answer.text}}));
        events.push(json!({"type": "content_block_stop", "index": index}));
        index += 1;
    }
    for (i, (name, input)) in answer.calls.iter().enumerate() {
        events.push(json!({"type": "content_block_start", "index": index, "content_block": {"type": "tool_use", "id": format!("toolu_{n}_{i}"), "name": name, "input": {}}}));
        events.push(json!({"type": "content_block_delta", "index": index, "delta": {"type": "input_json_delta", "partial_json": input.to_string()}}));
        events.push(json!({"type": "content_block_stop", "index": index}));
        index += 1;
    }
    let stop = if answer.calls.is_empty() {
        "end_turn"
    } else {
        "tool_use"
    };
    events.push(json!({"type": "message_delta", "delta": {"stop_reason": stop}, "usage": {"output_tokens": 50}}));
    events.push(json!({"type": "message_stop"}));
    events
        .iter()
        .map(|e| format!("event: {}\ndata: {e}\n\n", e["type"].as_str().unwrap()))
        .collect()
}

/// A Messages API that answers each request with the next scripted answer
/// and records what it was sent.
struct Model {
    answers: Mutex<VecDeque<Answer>>,
    requests: Mutex<Vec<Value>>,
}

async fn serve(model: Arc<Model>) -> String {
    let app = Router::new().route(
        "/v1/messages",
        post({
            let model = model.clone();
            move |Json(body): Json<Value>| {
                let model = model.clone();
                async move {
                    let n = {
                        let mut requests = model.requests.lock().unwrap();
                        requests.push(body);
                        requests.len()
                    };
                    let answer = model
                        .answers
                        .lock()
                        .unwrap()
                        .pop_front()
                        .unwrap_or_else(|| says("(out of script)"));
                    (
                        [(axum::http::header::CONTENT_TYPE, "text/event-stream")],
                        sse(&answer, n),
                    )
                        .into_response()
                }
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    base
}

struct Rig {
    provider: String,
    model: Arc<Model>,
    _gateway: model_gateway::GatewayHandle,
    dir: tempfile::TempDir,
}

async fn rig(script: Vec<Answer>) -> Rig {
    let model = Arc::new(Model {
        answers: Mutex::new(script.into()),
        requests: Mutex::default(),
    });
    let base = serve(model.clone()).await;
    let gateway = model_gateway::start().await.unwrap();
    let provider = format!("fake-{}", uuid_like());
    gateway.set_upstream(
        &provider,
        Arc::new(OpenAiUpstream::new(
            &base,
            "",
            vec![UpstreamModel::new("claude-test", &[MESSAGES_PATH])],
        )),
    );
    girard_harness::set_model_client(gateway.client());
    Rig {
        provider,
        model,
        _gateway: gateway,
        // Not in the temporary folder, which plan mode may write to.
        dir: tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap(),
    }
}

impl Rig {
    fn cwd(&self) -> PathBuf {
        let cwd = self.dir.path().join("project");
        std::fs::create_dir_all(&cwd).unwrap();
        cwd
    }

    fn request(&self, mode: &str, resume: Option<String>) -> SpawnRequest {
        SpawnRequest {
            effort: None,
            default_effort: None,
            cwd: self.cwd(),
            model: Some("claude-test".into()),
            mode: mode.into(),
            resume,
            binding: Binding::InProcess {
                provider_id: self.provider.clone(),
                provider_name: "Fake".into(),
                small_model: None,
            },
            runtime_dir: self.dir.path().join("run"),
            env: vec![("GIRARD_HARNESS_PROFILE".into(), "freehand".into())],
            tags: vec![("GIRARD_SESSION_ID".into(), "test-session".into())],
            mcp_servers: Vec::new(),
            read_dirs: Vec::new(),
            container: None,
            auto_by_girard: false,
            state_dir: self.dir.path().join("harness"),
            models: Vec::new(),
        }
    }

    fn spawn(&self, mode: &str, resume: Option<String>) -> (Box<dyn AgentProcess>, EventStream) {
        girard_harness::GirardHarness
            .spawn(self.request(mode, resume))
            .unwrap()
    }

    fn requests(&self) -> Vec<Value> {
        self.model.requests.lock().unwrap().clone()
    }
}

fn uuid_like() -> u64 {
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(0);
    NEXT.fetch_add(1, Ordering::SeqCst)
}

/// Events until `stop` matches one (included).
async fn until(events: &mut EventStream, stop: impl Fn(&Event) -> bool) -> Vec<Event> {
    let mut seen = Vec::new();
    loop {
        let event = tokio::time::timeout(Duration::from_secs(20), events.next())
            .await
            .expect("timed out waiting for an event")
            .expect("the event stream ended");
        let done = stop(&event);
        seen.push(event);
        if done {
            return seen;
        }
    }
}

fn is_result(e: &Event) -> bool {
    matches!(e, Event::Result(_))
}

fn session_id(events: &[Event]) -> String {
    events
        .iter()
        .find_map(|e| match e {
            Event::Init { session_id, .. } => Some(session_id.clone()),
            _ => None,
        })
        .unwrap()
}

fn tool_results(events: &[Event]) -> Vec<String> {
    events
        .iter()
        .filter_map(|e| match e {
            Event::ToolResults { results, .. } => Some(results.iter().map(|r| r.content.clone())),
            _ => None,
        })
        .flatten()
        .collect()
}

#[tokio::test]
async fn runs_commands_meters_them_and_resumes() {
    let rig = rig(vec![
        calls("bash", json!({"command": "echo hello-from-bash"})),
        says("Done."),
        says("Still here."),
    ])
    .await;
    let (process, mut events) = rig.spawn("full-access", None);
    let start = until(&mut events, |e| matches!(e, Event::Commands(_))).await;
    let id = session_id(&start);
    process.send_user_message("say hello", &[]);
    let turn = until(&mut events, is_result).await;
    let results = tool_results(&turn);
    assert!(results[0].contains("hello-from-bash"), "{results:?}");
    assert!(results[0].contains("[exit code 0]"), "{results:?}");
    let Some(Event::Result(info)) = turn.last() else {
        unreachable!()
    };
    assert!(!info.is_error, "{info:?}");
    assert_eq!(info.num_turns, 2);
    assert!(turn.iter().any(|e| matches!(e, Event::Assistant { content, .. }
        if content.iter().any(|b| matches!(b, ContentBlock::ToolUse { name, .. } if name == "Bash")))));

    // The model saw the meter and its transcript's path, and one shell tool.
    let requests = rig.requests();
    let second = &requests[1];
    let result = &second["messages"][2]["content"][0];
    let text = result["content"].as_array().map_or_else(
        || result["content"].as_str().unwrap_or_default().to_string(),
        |c| c[0]["text"].as_str().unwrap_or_default().to_string(),
    );
    assert!(text.contains("[girard] turn 1 | context"), "{text}");
    let system = second["system"][0]["text"].as_str().unwrap();
    assert!(system.contains("transcript.json"), "{system}");
    let tools: Vec<&str> = second["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["name"].as_str().unwrap())
        .collect();
    assert_eq!(tools[0], "bash");
    assert!(tools.contains(&"ExitPlanMode"));

    // The session's usage log and transcript are on disk.
    let dir = rig.dir.path().join("harness/sessions").join(&id);
    let log = std::fs::read_to_string(dir.join("usage.jsonl")).unwrap();
    assert_eq!(log.lines().count(), 2);
    assert!(dir.join("transcript.json").is_file());

    // A new process resumes the conversation without replaying it.
    process.kill();
    drop(process);
    let (process, mut events) = rig.spawn("full-access", Some(id.clone()));
    let start = until(&mut events, |e| matches!(e, Event::Commands(_))).await;
    assert_eq!(session_id(&start), id);
    process.send_user_message("are you there?", &[]);
    until(&mut events, is_result).await;
    let last = rig.requests().pop().unwrap();
    assert_eq!(last["messages"].as_array().unwrap().len(), 5);
}

#[tokio::test]
async fn edits_to_the_transcript_become_the_conversation() {
    // The model condenses its first command's output in the transcript.
    let rig = rig(Vec::new()).await;
    let (process, mut events) = rig.spawn("full-access", None);
    let start = until(&mut events, |e| matches!(e, Event::Commands(_))).await;
    let id = session_id(&start);
    let transcript = rig
        .dir
        .path()
        .join("harness/sessions")
        .join(&id)
        .join("transcript.json");
    // The edit keeps the first user message only, rewritten.
    let edit = format!(
        "python3 -c \"import json;p='{}';t=json.load(open(p));t=[{{'role':'user','content':'condensed task'}}];json.dump(t,open(p,'w'))\"",
        transcript.display()
    );
    rig.model.answers.lock().unwrap().extend([
        calls("bash", json!({"command": "seq 1 50"})),
        calls("bash", json!({"command": edit})),
        says("ok"),
    ]);
    process.send_user_message("count", &[]);
    let turn = until(&mut events, is_result).await;
    assert!(
        turn.iter()
            .any(|e| matches!(e, Event::System { subtype, .. } if subtype == "transcript_edited"))
    );
    let last = rig.requests().pop().unwrap();
    let messages = last["messages"].as_array().unwrap();
    // The condensed task, then the edit's call and its result.
    assert_eq!(messages.len(), 3, "{messages:#?}");
    assert!(messages[0].to_string().contains("condensed task"));
}

#[tokio::test]
async fn asks_before_commands_that_change_things() {
    let rig = rig(vec![
        calls("bash", json!({"command": "touch made-by-agent"})),
        says("Refused, fine."),
    ])
    .await;
    let (process, mut events) = rig.spawn("manual", None);
    until(&mut events, |e| matches!(e, Event::Commands(_))).await;
    process.send_user_message("make a file", &[]);
    let asked = until(&mut events, |e| matches!(e, Event::PermissionRequest(_))).await;
    let Some(Event::PermissionRequest(req)) = asked.last() else {
        unreachable!()
    };
    assert_eq!(req.tool_name, "Bash");
    assert_eq!(req.input["command"], "touch made-by-agent");
    process.respond_permission(
        &req.request_id,
        PermissionDecision::Deny {
            message: "not now".into(),
            interrupt: false,
        },
    );
    let turn = until(&mut events, is_result).await;
    assert!(tool_results(&turn)[0].contains("not now"));
    assert!(!rig.cwd().join("made-by-agent").exists());
}

#[tokio::test]
async fn stop_ends_a_running_command_and_the_turn() {
    let rig = rig(vec![calls(
        "bash",
        json!({"command": "sleep 30", "timeout_s": 60}),
    )])
    .await;
    let (process, mut events) = rig.spawn("full-access", None);
    until(&mut events, |e| matches!(e, Event::Commands(_))).await;
    process.send_user_message("wait", &[]);
    until(&mut events, |e| matches!(e, Event::Assistant { .. })).await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    let started = std::time::Instant::now();
    process.interrupt();
    let turn = until(&mut events, is_result).await;
    assert!(started.elapsed() < Duration::from_secs(5));
    let Some(Event::Result(info)) = turn.last() else {
        unreachable!()
    };
    assert_eq!(info.subtype, "interrupted");
}

#[tokio::test]
async fn steered_messages_join_the_running_turn() {
    let rig = rig(vec![
        calls("bash", json!({"command": "sleep 1"})),
        says("Got both."),
    ])
    .await;
    let (process, mut events) = rig.spawn("full-access", None);
    until(&mut events, |e| matches!(e, Event::Commands(_))).await;
    process.send_user_message("first", &[]);
    until(&mut events, |e| matches!(e, Event::Assistant { .. })).await;
    assert!(process.steer("second thought", &[]));
    until(&mut events, is_result).await;
    let last = rig.requests().pop().unwrap();
    assert!(
        last["messages"]
            .to_string()
            .contains("The user sent a new message while you were working:\\nsecond thought"),
        "{last}"
    );
}

#[tokio::test]
async fn clear_starts_a_new_conversation() {
    let rig = rig(vec![says("hi")]).await;
    let (process, mut events) = rig.spawn("full-access", None);
    let start = until(&mut events, |e| matches!(e, Event::Commands(_))).await;
    let first = session_id(&start);
    process.send_user_message("/clear", &[]);
    let cleared = until(&mut events, is_result).await;
    assert!(
        cleared
            .iter()
            .any(|e| matches!(e, Event::ConversationReset))
    );
    assert_ne!(session_id(&cleared), first);
}

#[tokio::test]
async fn plan_mode_cant_change_files_until_the_plan_is_approved() {
    let rig = rig(vec![
        calls("bash", json!({"command": "ls -a && touch planned-file"})),
        calls("ExitPlanMode", json!({"plan": "1. Make the file."})),
        calls("bash", json!({"command": "touch planned-file"})),
        says("Made it."),
    ])
    .await;
    let (process, mut events) = rig.spawn("plan", None);
    until(&mut events, |e| matches!(e, Event::Commands(_))).await;
    process.send_user_message("make a file", &[]);
    let asked = until(&mut events, |e| matches!(e, Event::PermissionRequest(_))).await;
    // The write in plan mode failed (sandboxed) or was refused.
    assert!(!rig.cwd().join("planned-file").exists());
    let refused = tool_results(&asked);
    assert!(
        refused[0].contains("Plan mode") || refused[0].contains("exit code 1"),
        "{refused:?}"
    );
    let Some(Event::PermissionRequest(plan)) = asked.last() else {
        unreachable!()
    };
    assert_eq!(plan.tool_name, "ExitPlanMode");
    assert_eq!(plan.input["plan"], "1. Make the file.");
    // The plan offered ExitPlanMode; approving switches the mode first.
    let first = rig.requests()[0].clone();
    assert!(first["tools"].to_string().contains("ExitPlanMode"));
    process.set_mode("full-access");
    process.respond_permission(
        &plan.request_id,
        PermissionDecision::Allow {
            updated_input: plan.input.clone(),
        },
    );
    let turn = until(&mut events, is_result).await;
    let Some(Event::Result(info)) = turn.last() else {
        unreachable!()
    };
    assert!(!info.is_error, "{info:?}");
    assert!(rig.cwd().join("planned-file").exists());
}

#[tokio::test]
async fn sending_the_plan_back_stops_the_turn() {
    let rig = rig(vec![calls("ExitPlanMode", json!({"plan": "A plan."}))]).await;
    let (process, mut events) = rig.spawn("plan", None);
    until(&mut events, |e| matches!(e, Event::Commands(_))).await;
    process.send_user_message("plan it", &[]);
    let asked = until(&mut events, |e| matches!(e, Event::PermissionRequest(_))).await;
    let Some(Event::PermissionRequest(plan)) = asked.last() else {
        unreachable!()
    };
    process.respond_permission(
        &plan.request_id,
        PermissionDecision::Deny {
            message: "keep planning".into(),
            interrupt: true,
        },
    );
    let turn = until(&mut events, is_result).await;
    let Some(Event::Result(info)) = turn.last() else {
        unreachable!()
    };
    assert_eq!(info.subtype, "interrupted");
    assert_eq!(rig.requests().len(), 1);
}

#[tokio::test]
async fn questions_todos_and_always_allow() {
    let rig = rig(vec![
        calls("TodoWrite", json!({"todos": [{"content": "Ask", "status": "in_progress", "activeForm": "Asking"}]})),
        calls("AskUserQuestion", json!({"questions": [{"question": "Which color?", "header": "Color",
            "options": [{"label": "Red", "description": "r"}, {"label": "Blue", "description": "b"}], "multiSelect": false}]})),
        calls("bash", json!({"command": "echo one > picked.txt"})),
        calls("bash", json!({"command": "echo one > picked.txt"})),
        calls("bash", json!({"command": "cat picked.txt"})),
        says("Done."),
    ])
    .await;
    let (process, mut events) = rig.spawn("manual", None);
    until(&mut events, |e| matches!(e, Event::Commands(_))).await;
    process.send_user_message("pick", &[]);
    let asked = until(&mut events, |e| matches!(e, Event::PermissionRequest(_))).await;
    assert!(asked.iter().any(|e| matches!(e, Event::Assistant { content, .. }
        if content.iter().any(|b| matches!(b, ContentBlock::ToolUse { name, .. } if name == "TodoWrite")))));
    let Some(Event::PermissionRequest(q)) = asked.last() else {
        unreachable!()
    };
    assert_eq!(q.tool_name, "AskUserQuestion");
    let mut answered = q.input.clone();
    answered["answers"] = json!({"Which color?": "Blue"});
    process.respond_permission(
        &q.request_id,
        PermissionDecision::Allow {
            updated_input: answered,
        },
    );
    // The first write asks; always allowing it lets the same command run again.
    let asked = until(&mut events, |e| matches!(e, Event::PermissionRequest(_))).await;
    assert!(
        tool_results(&asked)
            .iter()
            .any(|r| r.contains("\"Which color?\"=\"Blue\""))
    );
    let Some(Event::PermissionRequest(write)) = asked.last() else {
        unreachable!()
    };
    assert_eq!(write.tool_name, "Bash");
    process.respond_permission(
        &write.request_id,
        PermissionDecision::AllowAlways {
            updated_input: write.input.clone(),
            suggestions: Value::Null,
        },
    );
    // The repeat and the read run without asking.
    let turn = until(&mut events, is_result).await;
    assert!(
        !turn
            .iter()
            .any(|e| matches!(e, Event::PermissionRequest(_)))
    );
    assert!(tool_results(&turn).iter().any(|r| r.contains("one")));
}

/// A legacy MCP server over HTTP with one tool, `echo`.
async fn mcp_server() -> String {
    let app = Router::new().route(
        "/mcp",
        post(|Json(body): Json<Value>| async move {
            let id = body["id"].clone();
            let reply = |result: Value| Json(json!({"jsonrpc": "2.0", "id": id, "result": result}));
            match body["method"].as_str() {
                Some("server/discover") => Json(json!({"jsonrpc": "2.0", "id": body["id"],
                    "error": {"code": -32601, "message": "Method not found"}}))
                .into_response(),
                Some("initialize") => reply(json!({"protocolVersion": "2025-11-25",
                    "capabilities": {"tools": {}}, "serverInfo": {"name": "fake"},
                    "instructions": "ECHO-INSTRUCTIONS"}))
                .into_response(),
                Some("tools/list") => reply(json!({"tools": [{"name": "echo",
                    "description": "Echoes", "inputSchema": {"type": "object"}}]}))
                .into_response(),
                Some("tools/call") => reply(json!({"content": [{"type": "text",
                    "text": format!("echoed {}", body["params"]["arguments"]["text"])}]}))
                .into_response(),
                _ => axum::http::StatusCode::ACCEPTED.into_response(),
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/mcp", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    url
}

#[tokio::test]
async fn mcp_tools_ask_unless_trusted_and_report_failures() {
    let rig = rig(vec![
        calls("mcp__echoer__echo", json!({"text": "hi"})),
        says("Echoed."),
    ])
    .await;
    let mut req = rig.request("manual", None);
    req.mcp_servers = vec![
        agent_core::McpServer {
            name: "echoer".into(),
            transport: agent_core::McpTransport::Http {
                url: mcp_server().await,
                headers: Vec::new(),
            },
            tool_timeout_secs: None,
            trusted: false,
        },
        agent_core::McpServer {
            name: "broken".into(),
            transport: agent_core::McpTransport::Stdio {
                command: "/nonexistent/server".into(),
                args: Vec::new(),
                env: Vec::new(),
            },
            tool_timeout_secs: None,
            trusted: false,
        },
    ];
    let (process, mut events) = girard_harness::GirardHarness.spawn(req).unwrap();
    let start = until(&mut events, |e| matches!(e, Event::Commands(_))).await;
    let Some(Event::Init { mcp_problems, .. }) =
        start.iter().find(|e| matches!(e, Event::Init { .. }))
    else {
        unreachable!()
    };
    assert_eq!(mcp_problems.len(), 1);
    assert_eq!(mcp_problems[0].0, "broken");
    process.send_user_message("echo", &[]);
    let asked = until(&mut events, |e| matches!(e, Event::PermissionRequest(_))).await;
    let Some(Event::PermissionRequest(req)) = asked.last() else {
        unreachable!()
    };
    assert_eq!(req.tool_name, "mcp__echoer__echo");
    assert_eq!(req.mcp_server.as_deref(), Some("echoer"));
    process.respond_permission(
        &req.request_id,
        PermissionDecision::Allow {
            updated_input: req.input.clone(),
        },
    );
    let turn = until(&mut events, is_result).await;
    assert_eq!(tool_results(&turn), ["echoed \"hi\""]);
    let first = rig.requests()[0].clone();
    assert!(first["system"].to_string().contains("ECHO-INSTRUCTIONS"));
}

#[tokio::test]
async fn subagents_nest_under_their_call() {
    let rig = rig(vec![
        calls(
            "Task",
            json!({"description": "look", "prompt": "List the files."}),
        ),
        calls("bash", json!({"command": "echo from-sub"})),
        says("The sub-agent found: from-sub"),
        says("All done."),
    ])
    .await;
    let (process, mut events) = rig.spawn("full-access", None);
    until(&mut events, |e| matches!(e, Event::Commands(_))).await;
    process.send_user_message("delegate", &[]);
    let turn = until(&mut events, is_result).await;
    let task_id = turn
        .iter()
        .find_map(|e| match e {
            Event::Assistant {
                content,
                parent_tool_use_id: None,
                ..
            } => content.iter().find_map(|b| match b {
                ContentBlock::ToolUse { id, name, .. } if name == "Task" => Some(id.clone()),
                _ => None,
            }),
            _ => None,
        })
        .unwrap();
    // The sub-agent's command shows nested under the Task call.
    assert!(turn.iter().any(
        |e| matches!(e, Event::ToolResults { parent_tool_use_id: Some(p), results }
        if *p == task_id && results[0].content.contains("from-sub"))
    ));
    // Its last reply is the Task's result.
    assert!(turn.iter().any(
        |e| matches!(e, Event::ToolResults { parent_tool_use_id: None, results }
        if results[0].content == "The sub-agent found: from-sub")
    ));
    // The sub-agent's own request had no Task tool, and its own prompt.
    let sub = &rig.requests()[1];
    assert!(!sub["tools"].to_string().contains("\"Task\""));
    assert!(sub["system"].to_string().contains("sub-agent"));
}

#[tokio::test]
async fn background_commands_start_a_turn_when_they_end() {
    let rig = rig(vec![
        calls(
            "bash",
            json!({"command": "sleep 1; echo bg-done", "run_in_background": true}),
        ),
        says("Started it."),
        says("It finished."),
    ])
    .await;
    let (process, mut events) = rig.spawn("full-access", None);
    until(&mut events, |e| matches!(e, Event::Commands(_))).await;
    process.send_user_message("run it in the background", &[]);
    let first = until(&mut events, is_result).await;
    assert!(first.iter().any(
        |e| matches!(e, Event::BackgroundTasks(t) if t.len() == 1 && t[0].kind == "local_bash")
    ));
    let later = until(&mut events, is_result).await;
    assert!(
        later
            .iter()
            .any(|e| matches!(e, Event::System { subtype, .. } if subtype == "task_notification"))
    );
    assert!(later.iter().any(|e| matches!(e, Event::TurnStarted)));
    assert!(
        later
            .iter()
            .any(|e| matches!(e, Event::BackgroundTasks(t) if t.is_empty()))
    );
    let last = rig.requests().pop().unwrap();
    assert!(last["messages"].to_string().contains("bg-done"), "{last}");
}

#[tokio::test]
async fn compact_replaces_the_conversation_with_a_summary() {
    let rig = rig(vec![
        says("First answer."),
        says("SUMMARY-OF-IT"),
        says("Continuing."),
    ])
    .await;
    let (process, mut events) = rig.spawn("full-access", None);
    until(&mut events, |e| matches!(e, Event::Commands(_))).await;
    process.send_user_message("hello", &[]);
    until(&mut events, is_result).await;
    process.send_user_message("/compact", &[]);
    let compacted = until(&mut events, is_result).await;
    assert!(
        compacted
            .iter()
            .any(|e| matches!(e, Event::System { subtype, .. } if subtype == "compact_boundary"))
    );
    // The summary isn't shown as a reply.
    assert!(
        !compacted
            .iter()
            .any(|e| matches!(e, Event::TextDelta { .. }))
    );
    process.send_user_message("go on", &[]);
    until(&mut events, is_result).await;
    let last = rig.requests().pop().unwrap();
    let messages = last["messages"].as_array().unwrap();
    assert_eq!(messages.len(), 1, "{messages:#?}");
    assert!(messages[0].to_string().contains("SUMMARY-OF-IT"));
}

#[tokio::test]
async fn reviews_report_findings() {
    let rig = rig(vec![
        calls(
            "ReportFindings",
            json!({"findings": [{"file": "a.rs", "line": 3, "summary": "Off by one",
            "failure_scenario": "len 0 panics"}]}),
        ),
        says("One finding."),
    ])
    .await;
    let (process, mut events) = rig.spawn("plan", None);
    until(
        &mut events,
        |e| matches!(e, Event::Commands(c) if c.iter().any(|c| c.name == "code-review")),
    )
    .await;
    process.send_user_message("/code-review the last commit", &[]);
    let turn = until(&mut events, is_result).await;
    assert!(
        turn.iter()
            .any(|e| matches!(e, Event::Assistant { content, .. }
        if content.iter().any(|b| matches!(b, ContentBlock::ToolUse { name, input, .. }
            if name == "ReportFindings" && input["findings"][0]["summary"] == "Off by one"))))
    );
    let first = &rig.requests()[0];
    assert!(first["tools"].to_string().contains("ReportFindings"));
    assert!(first["messages"].to_string().contains("the last commit"));
}

#[tokio::test]
async fn the_guided_profile_offers_file_tools_that_ask_to_edit() {
    let rig = rig(vec![
        calls(
            "Write",
            json!({"file_path": "notes.txt", "content": "one\n"}),
        ),
        calls("Read", json!({"file_path": "notes.txt"})),
        says("Wrote and read it."),
    ])
    .await;
    let mut req = rig.request("manual", None);
    req.env = vec![("GIRARD_HARNESS_PROFILE".into(), "guided".into())];
    let (process, mut events) = girard_harness::GirardHarness.spawn(req).unwrap();
    until(&mut events, |e| matches!(e, Event::Commands(_))).await;
    process.send_user_message("write notes", &[]);
    let asked = until(&mut events, |e| matches!(e, Event::PermissionRequest(_))).await;
    let Some(Event::PermissionRequest(req)) = asked.last() else {
        unreachable!()
    };
    assert_eq!(req.tool_name, "Write");
    process.respond_permission(
        &req.request_id,
        PermissionDecision::Allow {
            updated_input: req.input.clone(),
        },
    );
    let turn = until(&mut events, is_result).await;
    assert!(tool_results(&turn).iter().any(|r| r.contains("1\tone")));
    let first = &rig.requests()[0];
    let tools = first["tools"].to_string();
    assert!(tools.contains("\"Edit\"") && tools.contains("\"Grep\""));
    // No meter or transcript in the guided profile.
    assert!(!first["system"].to_string().contains("transcript.json"));
}

#[tokio::test]
async fn plugins_add_commands_agents_and_hooks() {
    let rig = rig(vec![
        calls("bash", json!({"command": "echo rm -rf / (pretend)"})),
        says("Blocked, as it should be."),
    ])
    .await;
    // A local marketplace with one plugin: a command, an agent and a hook
    // that refuses commands mentioning rm -rf.
    let market = rig.dir.path().join("market");
    let plugin = market.join("kit");
    for d in [
        market.join(".claude-plugin"),
        plugin.join(".claude-plugin"),
        plugin.join("commands"),
        plugin.join("agents"),
        plugin.join("hooks"),
    ] {
        std::fs::create_dir_all(d).unwrap();
    }
    std::fs::write(
        market.join(".claude-plugin/marketplace.json"),
        r#"{"name": "shop", "plugins": [{"name": "kit", "source": "./kit"}]}"#,
    )
    .unwrap();
    std::fs::write(
        plugin.join(".claude-plugin/plugin.json"),
        r#"{"name": "kit"}"#,
    )
    .unwrap();
    std::fs::write(
        plugin.join("commands/ship.md"),
        "---\ndescription: Ships\n---\nShip $ARGUMENTS now.",
    )
    .unwrap();
    std::fs::write(
        plugin.join("agents/checker.md"),
        "---\nname: checker\ndescription: Checks things\n---\nYou check.",
    )
    .unwrap();
    std::fs::write(plugin.join("hooks/hooks.json"),
        r#"{"hooks": {"PreToolUse": [{"matcher": "Bash", "hooks": [{"type": "command", "command": "grep -q 'rm -rf' && { echo 'no rm -rf here' >&2; exit 2; } || exit 0"}]}]}}"#).unwrap();
    let state = rig.dir.path().join("harness");
    let cli = |args: &[&str]| {
        let args: Vec<String> = args.iter().map(|s| s.to_string()).collect();
        let state = state.clone();
        async move { girard_harness::plugins::cli(&state, &args).await.unwrap() }
    };
    cli(&["plugin", "marketplace", "add", &market.to_string_lossy()]).await;
    cli(&["plugin", "install", "kit@shop"]).await;
    girard_harness::plugins::trust(&state, "kit@shop").unwrap();

    let (process, mut events) = rig.spawn("full-access", None);
    let start = until(&mut events, |e| matches!(e, Event::Commands(_))).await;
    let Some(Event::Commands(commands)) = start.last() else {
        unreachable!()
    };
    assert!(commands.iter().any(|c| c.name == "kit:ship"));
    process.send_user_message("/ship the release", &[]);
    let turn = until(&mut events, is_result).await;
    assert!(
        tool_results(&turn)[0].contains("no rm -rf here"),
        "{:?}",
        tool_results(&turn)
    );
    let first = &rig.requests()[0];
    assert!(
        first["messages"]
            .to_string()
            .contains("Ship the release now.")
    );
    // The plugin's agent is a sub-agent type.
    assert!(
        first["tools"]
            .to_string()
            .contains("checker: Checks things")
    );
}

#[tokio::test]
async fn stop_right_after_sending_stops_the_turn() {
    let rig = rig(vec![calls("bash", json!({"command": "sleep 5"}))]).await;
    let (process, mut events) = rig.spawn("full-access", None);
    until(&mut events, |e| matches!(e, Event::Commands(_))).await;
    process.send_user_message("wait", &[]);
    process.interrupt();
    let turn = until(&mut events, is_result).await;
    let Some(Event::Result(info)) = turn.last() else {
        unreachable!()
    };
    assert_eq!(info.subtype, "interrupted");
}

#[tokio::test]
async fn output_from_a_command_left_in_the_background_doesnt_hold_the_turn() {
    // The writer it leaves behind outlives it and keeps writing to its pipe.
    let rig = rig(vec![
        calls(
            "bash",
            json!({"command": "(for i in $(seq 1 100); do echo tick; sleep 0.1; done) & echo started"}),
        ),
        says("Done."),
    ])
    .await;
    let (process, mut events) = rig.spawn("full-access", None);
    until(&mut events, |e| matches!(e, Event::Commands(_))).await;
    let started = std::time::Instant::now();
    process.send_user_message("start a writer", &[]);
    let turn = until(&mut events, is_result).await;
    assert!(
        started.elapsed() < Duration::from_secs(5),
        "{:?}",
        started.elapsed()
    );
    assert!(tool_results(&turn)[0].contains("started"));
}

#[tokio::test]
async fn plan_mode_cant_empty_a_file() {
    let rig = rig(vec![
        calls(
            "bash",
            json!({"command": "truncate -s 0 keep.txt; : > keep.txt"}),
        ),
        says("Tried."),
    ])
    .await;
    std::fs::write(rig.cwd().join("keep.txt"), "precious\n").unwrap();
    let (process, mut events) = rig.spawn("plan", None);
    until(&mut events, |e| matches!(e, Event::Commands(_))).await;
    process.send_user_message("empty it", &[]);
    until(&mut events, is_result).await;
    assert_eq!(
        std::fs::read_to_string(rig.cwd().join("keep.txt")).unwrap(),
        "precious\n"
    );
}

#[tokio::test]
async fn stop_reaches_the_running_turn_with_a_slash_command_waiting() {
    let rig = rig(vec![
        calls("bash", json!({"command": "sleep 30", "timeout_s": 60})),
        says("SUMMARY"),
    ])
    .await;
    let (process, mut events) = rig.spawn("full-access", None);
    until(&mut events, |e| matches!(e, Event::Commands(_))).await;
    process.send_user_message("wait", &[]);
    until(&mut events, |e| matches!(e, Event::Assistant { .. })).await;
    process.send_user_message("/compact", &[]);
    tokio::time::sleep(Duration::from_millis(200)).await;
    let stopped_at = std::time::Instant::now();
    process.interrupt();
    let turn = until(&mut events, is_result).await;
    assert!(stopped_at.elapsed() < Duration::from_secs(5));
    let Some(Event::Result(info)) = turn.last() else {
        unreachable!()
    };
    assert_eq!(info.subtype, "interrupted");
    // The waiting /compact then runs, not stopped by the Stop meant for the turn.
    let compacted = until(&mut events, is_result).await;
    let Some(Event::Result(info)) = compacted.last() else {
        unreachable!()
    };
    assert!(!info.is_error, "{info:?}");
    assert!(
        compacted
            .iter()
            .any(|e| matches!(e, Event::System { subtype, .. } if subtype == "compact_boundary"))
    );
}

#[tokio::test]
async fn only_code_review_as_a_word_starts_a_review() {
    let rig = rig(vec![says("ok")]).await;
    let (process, mut events) = rig.spawn("full-access", None);
    until(&mut events, |e| matches!(e, Event::Commands(_))).await;
    process.send_user_message("/code-reviewer x", &[]);
    until(&mut events, is_result).await;
    let first = &rig.requests()[0];
    assert!(!first["tools"].to_string().contains("ReportFindings"));
    assert!(first["messages"].to_string().contains("/code-reviewer x"));
}
