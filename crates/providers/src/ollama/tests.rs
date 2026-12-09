use std::sync::{Arc, Mutex};

use axum::{
    Json, Router,
    body::Body,
    extract::State,
    http::StatusCode,
    response::{IntoResponse, Response},
    routing::{delete, get, post},
};
use futures::StreamExt as _;
use serde_json::{Value, json};

use super::{client::*, search::*, *};

/// What the fake server was asked to do.
#[derive(Default)]
struct Calls {
    created: Vec<Value>,
    deleted: Vec<String>,
}

type Shared = Arc<Mutex<Calls>>;

/// A fake Ollama: two models (one without tools), a pull that streams three
/// progress lines, and the create and delete calls recorded.
async fn fake_ollama() -> (String, Shared, tokio::task::JoinHandle<()>) {
    let calls: Shared = Arc::default();
    let app = Router::new()
        .route("/api/version", get(|| async { Json(json!({"version": "0.23.1"})) }))
        .route(
            "/api/tags",
            get(|| async {
                Json(json!({"models": [
                    {"name": "qwen3:8b", "size": 5225387677u64, "digest": "d1", "modified_at": "2026-12-01",
                     "details": {"family": "qwen3", "parameter_size": "8.2B", "quantization_level": "Q4_K_M"}},
                    {"name": "gemma3:12b", "size": 8100000000u64, "digest": "d2",
                     "details": {"family": "gemma3", "parameter_size": "12.2B", "quantization_level": "Q4_K_M"}},
                    {"name": "girard/qwen3:8b", "size": 5225387677u64, "digest": "d3", "details": {}},
                ]}))
            }),
        )
        .route(
            "/api/show",
            post(|Json(body): Json<Value>| async move {
                match body["model"].as_str() {
                    Some("qwen3:8b") => Json(json!({
                        "capabilities": ["completion", "tools", "thinking"],
                        "model_info": {"general.architecture": "qwen3", "qwen3.context_length": 40960,
                            "qwen3.block_count": 36, "qwen3.attention.head_count": 32,
                            "qwen3.attention.head_count_kv": 8, "qwen3.embedding_length": 4096,
                            "qwen3.attention.key_length": 128, "qwen3.attention.value_length": 128},
                    }))
                    .into_response(),
                    Some("gemma3:12b") => Json(json!({
                        "capabilities": ["completion", "vision"],
                        "model_info": {"general.architecture": "gemma3", "gemma3.context_length": 131072},
                    }))
                    .into_response(),
                    _ => (StatusCode::NOT_FOUND, Json(json!({"error": "model not found"}))).into_response(),
                }
            }),
        )
        .route(
            "/api/pull",
            post(|Json(body): Json<Value>| async move {
                if body["model"] == "missing:1b" {
                    let line = "{\"status\":\"pulling manifest\"}\n{\"error\":\"pull model manifest: file does not exist\"}\n";
                    return Response::new(Body::from(line));
                }
                let lines = [
                    json!({"status": "pulling manifest"}),
                    json!({"status": "pulling a1", "digest": "a1", "total": 1000, "completed": 400}),
                    json!({"status": "pulling a2", "digest": "a2", "total": 100, "completed": 100}),
                    json!({"status": "pulling a1", "digest": "a1", "total": 1000, "completed": 1000}),
                    json!({"status": "success"}),
                ];
                let body: String = lines.iter().map(|l| format!("{l}\n")).collect();
                Response::new(Body::from(body))
            }),
        )
        .route(
            "/api/delete",
            delete(|State(calls): State<Shared>, Json(body): Json<Value>| async move {
                let name = body["model"].as_str().unwrap_or_default().to_string();
                if name.starts_with("girard/") && name != "girard/qwen3:8b" {
                    return (StatusCode::NOT_FOUND, Json(json!({"error": "not found"}))).into_response();
                }
                calls.lock().unwrap().deleted.push(name);
                StatusCode::OK.into_response()
            }),
        )
        .route(
            "/api/create",
            post(|State(calls): State<Shared>, Json(body): Json<Value>| async move {
                calls.lock().unwrap().created.push(body);
                Json(json!({"status": "success"}))
            }),
        )
        .with_state(calls.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let task = tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    (base, calls, task)
}

#[test]
fn resolves_hosts_like_ollama() {
    assert_eq!(resolve_host_with(None, None), DEFAULT_HOST);
    assert_eq!(
        resolve_host_with(None, Some("0.0.0.0")),
        "http://localhost:11434"
    );
    assert_eq!(
        resolve_host_with(None, Some("gpu-box:8080")),
        "http://gpu-box:8080"
    );
    assert_eq!(
        resolve_host_with(Some("https://ollama.example/"), Some("x")),
        "https://ollama.example:11434"
    );
    assert_eq!(
        resolve_host_with(Some("  "), Some("127.0.0.1:1")),
        "http://127.0.0.1:1"
    );
    assert!(is_local("http://localhost:11434"));
    assert!(is_local("http://127.0.0.1:1"));
    assert!(!is_local("http://gpu-box:11434"));
    assert_eq!(display_host("http://localhost:11434/"), "localhost:11434");
}

#[test]
fn names_context_copies() {
    assert_eq!(context_variant("qwen3:8b"), "girard/qwen3:8b");
    assert_eq!(context_variant("llama3"), "girard/llama3:latest");
    assert_eq!(
        context_variant("hf.co/user/model:Q4_K_M"),
        "girard/hf.co-user-model:Q4_K_M"
    );
}

#[tokio::test]
async fn lists_models_with_details_and_hides_context_copies() {
    let (base, _, _task) = fake_ollama().await;
    let client = OllamaClient::new(&base);
    assert_eq!(
        client.probe().await,
        OllamaStatus::Running {
            version: "0.23.1".into()
        }
    );
    let tags = client.tags().await.unwrap();
    let names: Vec<&str> = tags.iter().map(|m| m.name.as_str()).collect();
    assert_eq!(names, ["gemma3:12b", "qwen3:8b"]);
    assert_eq!(tags[1].parameter_size, "8.2B");
    assert_eq!(tags[1].quantization, "Q4_K_M");
    let details = client.show("qwen3:8b").await.unwrap();
    assert!(details.tools());
    assert_eq!(details.context_length, Some(40960));
    // 36 layers × 8 key/value heads × (128 + 128) × 2 bytes.
    assert_eq!(details.kv_bytes_per_token, Some(147_456));
    let gemma = client.show("gemma3:12b").await.unwrap();
    assert!(!gemma.tools());
    assert_eq!(gemma.kv_bytes_per_token, None);
}

/// A long window's key/value cache is sized against memory beside the
/// weights; the model's own maximum is the most it gets.
#[test]
fn sizes_context_windows_to_memory() {
    const GB: u64 = 1_000_000_000;
    let details = |max: u64, per_token: Option<u64>| ModelDetails {
        capabilities: vec!["tools".into()],
        context_length: Some(max),
        kv_bytes_per_token: per_token,
    };
    // llama3.1:8b (32 layers, 8 KV heads of 128): 128 KiB a token.
    let llama = details(131_072, Some(131_072));
    assert_eq!(context_window(&llama, 5 * GB, 64 * GB), 131_072);
    let on_16 = context_window(&llama, 5 * GB, 16 * GB);
    assert!((50_000..70_000).contains(&on_16), "{on_16}");
    assert_eq!(on_16 % 1024, 0);
    // gpt-oss:20b barely fits 16 GB: the floor, not 128K.
    let gpt_oss = details(131_072, Some(49_152));
    assert_eq!(context_window(&gpt_oss, 14 * GB, 16 * GB), 16_384);
    // A small model never gets more than it was trained for.
    assert_eq!(context_window(&details(8192, Some(1)), GB, 64 * GB), 8192);
    // Unknown shape or memory: a harness-sized window.
    assert_eq!(context_window(&details(262_144, None), GB, 64 * GB), 32_768);
    assert_eq!(context_window(&llama, GB, 0), 32_768);
}

#[tokio::test]
async fn offers_only_tool_capable_models_to_agents() {
    let (base, _, _task) = fake_ollama().await;
    let provider = OllamaProvider::new(&base);
    let conn = provider.connect().await.unwrap().unwrap();
    let ids: Vec<&str> = conn.models.iter().map(|m| m.id.as_str()).collect();
    assert_eq!(ids, ["qwen3:8b"]);
    // No reasoning effort for a model that only switches thinking on/off.
    assert!(conn.models[0].effort.as_ref().unwrap().levels.is_empty());
    assert_eq!(conn.detail.as_deref(), Some("v0.23.1"));
    assert!(conn.upstream.is_some() && conn.direct.is_none());
}

#[tokio::test]
async fn prepares_the_full_context_window_and_maps_requests_to_it() {
    let (base, calls, _task) = fake_ollama().await;
    let provider = OllamaProvider::new(&base);
    let conn = provider.connect().await.unwrap().unwrap();
    let upstream = conn.upstream.unwrap();
    assert_eq!(upstream.map_model("qwen3:8b", &[]), None);

    // Requests arriving together make the copy once.
    let (a, b) = futures::join!(
        upstream.prepare("qwen3:8b").unwrap(),
        upstream.prepare("qwen3:8b").unwrap()
    );
    a.unwrap();
    b.unwrap();
    // Once is enough for this upstream.
    assert!(upstream.prepare("qwen3:8b").is_none());
    let created = calls.lock().unwrap().created.clone();
    let num_ctx = context_window(
        &ModelDetails {
            capabilities: vec![],
            context_length: Some(40960),
            kv_bytes_per_token: Some(147_456),
        },
        5_225_387_677,
        total_memory(),
    );
    assert_eq!(
        created,
        [json!({"model": "girard/qwen3:8b", "from": "qwen3:8b",
                "parameters": {"num_ctx": num_ctx}, "stream": false})]
    );
    assert_eq!(
        upstream.map_model("qwen3:8b", &[]).as_deref(),
        Some("girard/qwen3:8b")
    );

    let err = upstream.prepare("gemma3:12b").unwrap().await.unwrap_err();
    assert!(err.to_string().contains("can't call tools"), "{err}");
    let err = upstream.prepare("nope:1b").unwrap().await.unwrap_err();
    assert!(err.to_string().contains("isn't installed"), "{err}");
}

#[tokio::test]
async fn pulls_with_progress_over_all_layers() {
    let (base, _, _task) = fake_ollama().await;
    let client = OllamaClient::new(&base);
    let progress: Vec<PullProgress> = client.pull("qwen3:8b").map(|p| p.unwrap()).collect().await;
    let fractions: Vec<(u64, u64)> = progress.iter().map(|p| (p.completed, p.total)).collect();
    assert_eq!(
        fractions,
        [(0, 0), (400, 1000), (500, 1100), (1100, 1100), (1100, 1100)]
    );
    assert_eq!(progress.last().unwrap().status, "success");
    assert_eq!(progress[1].fraction(), Some(0.4));

    let items: Vec<_> = client.pull("missing:1b").collect().await;
    let err = items.last().unwrap().as_ref().unwrap_err();
    assert!(err.to_string().contains("file does not exist"), "{err}");
}

#[tokio::test]
async fn delete_removes_the_context_copy_too() {
    let (base, calls, _task) = fake_ollama().await;
    let client = OllamaClient::new(&base);
    client.delete("qwen3:8b").await.unwrap();
    // A model without a copy is deleted all the same.
    client.delete("gemma3:12b").await.unwrap();
    assert_eq!(
        calls.lock().unwrap().deleted,
        ["qwen3:8b", "girard/qwen3:8b", "gemma3:12b"]
    );
}

#[tokio::test]
async fn reports_a_stopped_server() {
    // Nothing listens on a port that was just freed.
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    drop(listener);
    let status = OllamaClient::new(&base).probe().await;
    let OllamaStatus::NotRunning { .. } = status else {
        panic!("{status:?}");
    };
    let problem = status.problem(&base).unwrap();
    assert!(problem.contains("Ollama isn"), "{problem}");
    let provider = OllamaProvider::new(&base);
    let err = provider.connect().await.err().unwrap();
    assert!(err.to_string().contains("Ollama isn"), "{err}");
    // Told apart from a failure by its type, not its words.
    let unavailable = err.downcast_ref::<Unavailable>().unwrap();
    assert!(matches!(
        unavailable.status,
        OllamaStatus::NotRunning { .. }
    ));
    // An upstream from when it ran says it stopped.
    let (base, _, task) = fake_ollama().await;
    let upstream = OllamaProvider::new(&base)
        .connect()
        .await
        .unwrap()
        .unwrap()
        .upstream
        .unwrap();
    task.abort();
    let _ = task.await;
    let err = upstream.prepare("qwen3:8b").unwrap().await.unwrap_err();
    // Not running, or (on a computer without it) not installed.
    assert!(err.to_string().starts_with("Ollama isn't"), "{err}");

    let remote = OllamaStatus::Unreachable("connection refused".into());
    assert!(
        remote
            .problem("http://gpu-box:11434")
            .unwrap()
            .contains("gpu-box:11434")
    );
}

#[test]
fn parses_ollama_com_search_results() {
    let models = parse_search(include_str!("search_fixture.html")).unwrap();
    let names: Vec<&str> = models.iter().map(|m| m.name.as_str()).collect();
    assert_eq!(names, ["qwen3.8", "qwen4", "qwen3.8-flash-next"]);
    assert_eq!(models[0].capabilities, ["vision", "tools", "thinking"]);
    assert_eq!(models[0].tags[0].tag, "27b");
    assert!(models[0].description.starts_with("Qwen3.8 delivers"));
    // Listed without sizes: its default tag.
    assert_eq!(models[1].tags[0].tag, "latest");
    // No results is an answer; a page without a list isn't.
    assert!(
        parse_search(r#"<div data-result-count="0"></div>"#)
            .unwrap()
            .is_empty()
    );
    assert!(parse_search("<html><body>Maintenance</body></html>").is_err());
}

#[test]
fn sizes_tags_and_falls_back_to_the_bundled_list() {
    let manifest = json!({"layers": [{"size": 5000}, {"size": 120}], "config": {"size": 9}});
    assert_eq!(manifest_size(&manifest).unwrap(), 5120);
    let all = catalog();
    assert!(all.len() >= 10);
    assert!(all.iter().all(|m| m.has("tools") && !m.tags.is_empty()));
    assert!(all.iter().flat_map(|m| &m.tags).all(|t| t.size.is_some()));
    let coder: Vec<String> = search_catalog("coder")
        .into_iter()
        .map(|m| m.name)
        .collect();
    assert_eq!(coder, ["qwen3-coder", "qwen2.5-coder"]);
    assert_eq!(search_catalog("").len(), all.len());
}

#[test]
fn reads_exact_names_to_pull() {
    assert_eq!(
        exact_name(" qwen3:8b "),
        Some(("qwen3".into(), "8b".into()))
    );
    assert_eq!(
        exact_name("user/model:q4"),
        Some(("user/model".into(), "q4".into()))
    );
    assert_eq!(exact_name("qwen3"), None);
    assert_eq!(exact_name("qwen 3:8b"), None);
}
