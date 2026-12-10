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
        dir: tempfile::tempdir().unwrap(),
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
    assert!(!tools.contains(&"ExitPlanMode"));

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
