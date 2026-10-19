#[test]
fn relay_tolerates_bad_or_missing_content_type() {
    assert_eq!(relay_content_type(None), "application/json");
    assert_eq!(relay_content_type(Some(b"bad\nvalue")), "application/json");
    assert_eq!(
        relay_content_type(Some(b"text/event-stream")),
        "text/event-stream"
    );
    let response = stream_response(
        StatusCode::OK,
        relay_content_type(Some(b"\x7f")),
        Body::empty(),
    );
    assert_eq!(response.headers()[header::CONTENT_TYPE], "application/json");
    assert_eq!(response.headers()[header::CACHE_CONTROL], "no-cache");
}

#[test]
fn explicit_effort_survives_learned_and_new_repairs() {
    for message in [
        "output_config: Extra inputs are not permitted",
        "output_config.effort: Extra inputs are not permitted",
        "model does not support reasoning effort",
    ] {
        let original = json!({"output_config":{"effort":"high"}, "safeguards":{}});
        let mut req = original.clone();
        assert!(!repair_with_effort(&mut req, message, true));
        assert_eq!(req, original);
        assert!(repair_with_effort(
            &mut req,
            "safeguards: Extra inputs are not permitted",
            true
        ));
        assert_eq!(req["output_config"]["effort"], "high");
        assert!(repair_with_effort(&mut req, message, false));
        assert!(req["output_config"]["effort"].is_null());
    }
    for (original, message) in [
        (
            json!({"reasoning":{"effort":"high"}}),
            "Unsupported parameter: 'reasoning'",
        ),
        (
            json!({"reasoning":{"effort":"high"}}),
            "reasoning.effort: Extra inputs are not permitted",
        ),
        (
            json!({"reasoning_effort":"high"}),
            "Unsupported parameter: 'reasoning_effort'",
        ),
    ] {
        let mut req = original.clone();
        assert!(!repair_openai_with_effort(&mut req, message, true));
        assert_eq!(req, original);
        assert!(repair_openai_with_effort(&mut req, message, false));
    }
}

use super::*;

fn model(id: &str) -> UpstreamModel {
    UpstreamModel {
        vendor: "Anthropic".into(),
        ..UpstreamModel::new(id, &[])
    }
}

#[test]
fn repairs_openai_requests() {
    let mut req = json!({"model": "m", "parallel_tool_calls": true, "stream_options": {"include_usage": true}});
    assert!(repair_openai_request(
        &mut req,
        "Unsupported parameter: 'parallel_tool_calls'"
    ));
    assert!(req.get("parallel_tool_calls").is_none());
    assert!(repair_openai_request(
        &mut req,
        "stream_options.include_usage: Extra inputs are not permitted"
    ));
    assert!(req["stream_options"].get("include_usage").is_none());
    assert!(!repair_openai_request(&mut req, "model 'm' not found"));
    assert!(!repair_openai_request(&mut req, "rate limited"));
}

#[test]
fn resolves_anthropic_ids_to_copilot_ids() {
    let models = vec![
        model("claude-sonnet-4.5"),
        model("claude-haiku-4.5"),
        model("claude-opus-4.1"),
    ];
    assert_eq!(resolve_claude_model("claude-sonnet-4.5", &models), None);
    assert_eq!(
        resolve_claude_model("claude-sonnet-4-5-20250929", &models).as_deref(),
        Some("claude-sonnet-4.5")
    );
    assert_eq!(
        resolve_claude_model("claude-3-5-haiku-20241022", &models).as_deref(),
        Some("claude-haiku-4.5")
    );
    assert_eq!(
        resolve_claude_model("claude-opus-4-1", &models).as_deref(),
        Some("claude-opus-4.1")
    );
}

#[test]
fn initiator_detects_tool_results() {
    let user = json!({"messages": [{"role": "user", "content": "hi"}]});
    assert_eq!(initiator(&user), "user");
    let tool = json!({"messages": [{"role": "user", "content": [{"type": "tool_result", "tool_use_id": "x"}]}]});
    assert_eq!(initiator(&tool), "agent");
}

#[test]
fn sanitizes_and_repairs_requests() {
    let mut req =
        json!({"model": "m", "safeguards": {}, "thinking": {"type": "disabled"}, "max_tokens": 1});
    sanitize_messages_request(&mut req);
    assert_eq!(req, json!({"model": "m", "max_tokens": 1}));

    let mut req = json!({"foo": 1, "messages": [{"content": [{"cache_hint": 1, "text": "x"}]}]});
    assert!(repair_messages_request(
        &mut req,
        "foo: Extra inputs are not permitted"
    ));
    assert!(repair_messages_request(
        &mut req,
        "messages.0.content.0.cache_hint: Extra inputs are not permitted"
    ));
    assert_eq!(req, json!({"messages": [{"content": [{"text": "x"}]}]}));
    assert!(!repair_messages_request(
        &mut req,
        "bar: Extra inputs are not permitted"
    ));

    let mut req = json!({"thinking": {"type": "enabled", "budget_tokens": 10}});
    let msg = "\"thinking.type.enabled\" is not supported for this model. Use \"thinking.type.adaptive\" and \"output_config.effort\" to control thinking behavior.";
    assert!(repair_messages_request(&mut req, msg));
    assert_eq!(req["thinking"], json!({"type": "adaptive"}));
    assert!(!repair_messages_request(&mut req, msg));

    let mut req = json!({"thinking": {"type": "disabled"}});
    assert!(repair_messages_request(
        &mut req,
        "To turn thinking off on this model, send \"thinking\": {\"type\": \"between_tools\"} instead of {\"type\": \"disabled\"}."
    ));
    assert_eq!(req["thinking"], json!({"type": "between_tools"}));
    assert!(!repair_messages_request(
        &mut req,
        "max_tokens: must be positive"
    ));

    let mut req = json!({"output_config": {"effort": "high"}});
    let msg = "output_config.effort \"high\" was provided, but model claude-haiku-4.5 does not support reasoning effort";
    assert!(repair_messages_request(&mut req, msg));
    assert_eq!(req, json!({}));
    assert!(!repair_messages_request(&mut req, msg));

    let mut req = json!({"context_management": {"edits": [{"type": "clear_thinking_20251015"}]}});
    let msg = "`clear_thinking_20251015` strategy requires `thinking` to be enabled or adaptive";
    assert!(repair_messages_request(&mut req, msg));
    assert_eq!(req, json!({}));
    assert!(!repair_messages_request(&mut req, msg));

    let mut req = json!({"thinking": {"type": "adaptive"}});
    assert!(repair_messages_request(
        &mut req,
        "adaptive thinking is not supported on this model"
    ));
    assert_eq!(req, json!({}));

    let mut req = json!({"system": "base", "messages": [
        {"role": "system", "content": "extra"},
        {"role": "user", "content": "hi"}
    ]});
    assert!(repair_messages_request(
        &mut req,
        "role 'system' is not supported on this model"
    ));
    assert_eq!(
        req,
        json!({
            "system": [{"type": "text", "text": "base"}, {"type": "text", "text": "extra"}],
            "messages": [{"role": "user", "content": "hi"}]
        })
    );
    assert!(!repair_messages_request(
        &mut req,
        "role 'system' is not supported on this model"
    ));
}

/// A real loopback upstream records what the gateway actually forwards.
struct FakeUpstream {
    base: String,
    requests: Arc<Mutex<Vec<Value>>>,
    received: Arc<tokio::sync::Notify>,
    release: Arc<tokio::sync::Notify>,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for FakeUpstream {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl Upstream for FakeUpstream {
    fn credentials(&self) -> futures::future::BoxFuture<'_, Result<UpstreamCredentials>> {
        Box::pin(async {
            Ok(UpstreamCredentials {
                api_base: self.base.clone(),
                headers: vec![],
            })
        })
    }
    fn models(&self) -> futures::future::BoxFuture<'_, Result<Vec<UpstreamModel>>> {
        Box::pin(async { Ok(vec![UpstreamModel::new("same-model", &[MESSAGES_PATH])]) })
    }
}

impl FakeUpstream {
    async fn start(reject_temperature: bool, hold_rejection: bool) -> Arc<Self> {
        let requests = Arc::new(Mutex::new(Vec::new()));
        let received = Arc::new(tokio::sync::Notify::new());
        let release = Arc::new(tokio::sync::Notify::new());
        let app = Router::new().route(MESSAGES_PATH, post({
            let requests = requests.clone();
            let received = received.clone();
            let release = release.clone();
            move |Json(body): Json<Value>| {
                let requests = requests.clone();
                let received = received.clone();
                let release = release.clone();
                async move {
                    requests.lock().unwrap().push(body.clone());
                    if reject_temperature && body.get("temperature").is_some() {
                        received.notify_one();
                        if hold_rejection { release.notified().await; }
                        return (StatusCode::BAD_REQUEST, Json(json!({
                            "type":"error", "error":{"message":"temperature: Extra inputs are not permitted"}
                        })));
                    }
                    (StatusCode::OK, Json(json!({"type":"message", "content":[]})))
                }
            }
        }))
        .layer(DefaultBodyLimit::disable());
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let task = tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        Arc::new(Self {
            base,
            requests,
            received,
            release,
            task,
        })
    }
}

async fn send_temperature(base: &str, secret: &str) {
    let response = reqwest::Client::new()
        .post(format!("{base}/v1/messages"))
        .header("x-api-key", secret)
        .json(&json!({"model":"same-model", "messages":[], "temperature":0.7, "max_tokens":16}))
        .timeout(std::time::Duration::from_secs(5))
        .send()
        .await
        .unwrap();
    assert_eq!(
        response.status(),
        StatusCode::OK,
        "{}",
        response.text().await.unwrap()
    );
}

#[tokio::test]
async fn learned_repairs_are_isolated_between_providers() {
    let gateway = start().await.unwrap();
    let restrictive = FakeUpstream::start(true, false).await;
    let permissive = FakeUpstream::start(false, false).await;
    gateway.set_upstream("restrictive", restrictive.clone());
    gateway.set_upstream("permissive", permissive.clone());
    send_temperature(&gateway.anthropic_base("restrictive"), &gateway.secret).await;
    send_temperature(&gateway.anthropic_base("restrictive"), &gateway.secret).await;
    assert_eq!(
        restrictive.requests.lock().unwrap().len(),
        3,
        "reuse repair within registration"
    );
    send_temperature(&gateway.anthropic_base("permissive"), &gateway.secret).await;
    assert_eq!(permissive.requests.lock().unwrap()[0]["temperature"], 0.7);
}

#[tokio::test]
async fn replacing_and_removing_upstreams_discard_repairs() {
    let gateway = start().await.unwrap();
    for remove_first in [false, true] {
        let restrictive = FakeUpstream::start(true, false).await;
        gateway.set_upstream("provider", restrictive);
        send_temperature(&gateway.anthropic_base("provider"), &gateway.secret).await;
        if remove_first {
            gateway.remove_upstream("provider");
        }
        let permissive = FakeUpstream::start(false, false).await;
        gateway.set_upstream("provider", permissive.clone());
        send_temperature(&gateway.anthropic_base("provider"), &gateway.secret).await;
        assert_eq!(permissive.requests.lock().unwrap()[0]["temperature"], 0.7);
    }
}

#[tokio::test]
async fn in_flight_old_registration_cannot_poison_replacement() {
    let gateway = start().await.unwrap();
    let old = FakeUpstream::start(true, true).await;
    gateway.set_upstream("provider", old.clone());
    let base = gateway.anthropic_base("provider");
    let secret = gateway.secret.clone();
    let pending = tokio::spawn(async move { send_temperature(&base, &secret).await });
    tokio::time::timeout(std::time::Duration::from_secs(5), old.received.notified())
        .await
        .unwrap();
    let replacement = FakeUpstream::start(false, false).await;
    gateway.set_upstream("provider", replacement.clone());
    old.release.notify_one();
    pending.await.unwrap();
    send_temperature(&gateway.anthropic_base("provider"), &gateway.secret).await;
    assert_eq!(replacement.requests.lock().unwrap()[0]["temperature"], 0.7);
}

#[tokio::test]
async fn large_requests_reach_the_upstream() {
    // Well past axum's 2 MB default, as a long conversation gets.
    let gateway = start().await.unwrap();
    let upstream = FakeUpstream::start(false, false).await;
    gateway.set_upstream("provider", upstream.clone());
    let text = "x".repeat(5 * 1024 * 1024);
    let response = reqwest::Client::new()
        .post(format!(
            "{}/v1/messages",
            gateway.anthropic_base("provider")
        ))
        .header("x-api-key", &gateway.secret)
        .json(&json!({
            "model": "same-model",
            "max_tokens": 16,
            "messages": [{"role": "user", "content": text}],
        }))
        .timeout(std::time::Duration::from_secs(10))
        .send()
        .await
        .unwrap();
    assert_eq!(
        response.status(),
        StatusCode::OK,
        "{}",
        response.text().await.unwrap()
    );
    let requests = upstream.requests.lock().unwrap();
    assert_eq!(requests.len(), 1);
    assert_eq!(
        requests[0]["messages"][0]["content"].as_str().map(str::len),
        Some(text.len())
    );
}

#[test]
fn explicit_effort_binds_only_the_session_model() {
    let mut headers = HeaderMap::new();
    assert!(!explicit_effort(
        &headers,
        "claude-opus-5.5",
        "claude-opus-5.5"
    ));
    headers.insert("x-wisp-explicit-effort", HeaderValue::from_static("true"));
    assert!(explicit_effort(
        &headers,
        "claude-opus-5.5",
        "claude-opus-5.5"
    ));
    headers.insert(
        "x-wisp-small-model",
        HeaderValue::from_static("claude-haiku-4.5"),
    );
    assert!(explicit_effort(
        &headers,
        "claude-opus-5.5",
        "claude-opus-5.5"
    ));
    assert!(!explicit_effort(
        &headers,
        "claude-haiku-4.5",
        "claude-haiku-4.5"
    ));
    // Matched before or after mapping to a Copilot id.
    assert!(!explicit_effort(
        &headers,
        "claude-haiku-4-5-20251001",
        "claude-haiku-4.5"
    ));
}

#[test]
fn drops_web_search_tools_copilot_rejects() {
    let mut req = json!({"tools": [
        {"type": "function", "name": "shell"},
        {"type": "web_search", "external_web_access": true},
        {"type": "web_search_preview"},
    ]});
    assert!(repair_openai_request(
        &mut req,
        "The use of the web search tool is not supported."
    ));
    assert_eq!(req["tools"], json!([{"type": "function", "name": "shell"}]));
    assert!(!repair_openai_request(
        &mut req,
        "The use of the web search tool is not supported."
    ));
    // Not an effort change, so an explicit effort doesn't block it.
    let mut req = json!({"reasoning": {"effort": "high"}, "tools": [{"type": "web_search"}]});
    assert!(repair_openai_with_effort(
        &mut req,
        "The use of the web search tool is not supported.",
        true
    ));
}
