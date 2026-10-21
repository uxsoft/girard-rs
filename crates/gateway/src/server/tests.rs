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

/// An upstream that answers requests itself rather than being proxied to,
/// as the Bedrock one does: it speaks Anthropic on the Messages path and
/// translates on the Chat path.
#[derive(Default)]
struct SelfServingUpstream {
    seen: Arc<Mutex<Vec<(String, Value)>>>,
}

/// What a Claude model streams back: a word and a tool call.
fn anthropic_events() -> Vec<Value> {
    vec![
        json!({"type": "message_start", "message": {"id": "msg_1", "usage": {"input_tokens": 3}}}),
        json!({"type": "content_block_start", "index": 0,
               "content_block": {"type": "text", "text": ""}}),
        json!({"type": "content_block_delta", "index": 0,
               "delta": {"type": "text_delta", "text": "ready"}}),
        json!({"type": "content_block_start", "index": 1,
               "content_block": {"type": "tool_use", "id": "t1", "name": "Bash"}}),
        json!({"type": "content_block_delta", "index": 1,
               "delta": {"type": "input_json_delta", "partial_json": "{\"c\":1}"}}),
        json!({"type": "message_delta", "delta": {"stop_reason": "tool_use"},
               "usage": {"output_tokens": 5}}),
        json!({"type": "message_stop"}),
    ]
}

impl Upstream for SelfServingUpstream {
    fn credentials(&self) -> futures::future::BoxFuture<'_, Result<UpstreamCredentials>> {
        Box::pin(async {
            Ok(UpstreamCredentials {
                api_base: String::new(),
                headers: vec![],
            })
        })
    }

    fn models(&self) -> futures::future::BoxFuture<'_, Result<Vec<UpstreamModel>>> {
        Box::pin(async {
            Ok(vec![UpstreamModel::new(
                "bedrock-model",
                &[MESSAGES_PATH, CHAT_PATH],
            )])
        })
    }

    fn send(
        &self,
        path: &str,
        body: &Value,
        _streaming: bool,
    ) -> Option<futures::future::BoxFuture<'_, Result<crate::UpstreamReply>>> {
        self.seen
            .lock()
            .unwrap()
            .push((path.to_string(), body.clone()));
        let events =
            futures::stream::iter(anthropic_events().into_iter().map(Ok::<_, std::io::Error>));
        match path {
            MESSAGES_PATH => Some(Box::pin(async move {
                let sse = events.map(|e| {
                    let e = e.unwrap();
                    Bytes::from(format!(
                        "event: {}\ndata: {e}\n\n",
                        e["type"].as_str().unwrap()
                    ))
                });
                Ok(crate::UpstreamReply::Sse(sse.boxed()))
            })),
            CHAT_PATH => Some(Box::pin(async move {
                Ok(crate::UpstreamReply::Sse(
                    translate::stream_anthropic_to_openai(events, "bedrock-model".into()).boxed(),
                ))
            })),
            _ => None,
        }
    }
}

async fn stream_text(url: String, secret: &str, body: Value) -> String {
    let response = reqwest::Client::new()
        .post(url)
        .header("x-api-key", secret)
        .header(header::AUTHORIZATION, format!("Bearer {secret}"))
        .json(&body)
        .timeout(std::time::Duration::from_secs(5))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    response.text().await.unwrap()
}

/// The route every harness takes to an upstream that isn't an HTTP endpoint:
/// Claude Code on Messages, Copilot CLI on Chat Completions, and Codex on
/// Responses — which arrives as a Chat request and leaves as Responses events.
#[tokio::test]
async fn self_serving_upstreams_answer_all_three_harness_routes() {
    let gateway = start().await.unwrap();
    let upstream = Arc::new(SelfServingUpstream::default());
    gateway.set_upstream("bedrock", upstream.clone());
    let anthropic = gateway.anthropic_base("bedrock");
    let openai = gateway.openai_base("bedrock");
    let prompt = json!({"model": "bedrock-model", "max_tokens": 16, "stream": true,
                        "messages": [{"role": "user", "content": "hi"}]});

    let claude_code = stream_text(
        format!("{anthropic}/v1/messages"),
        &gateway.secret,
        prompt.clone(),
    )
    .await;
    assert!(claude_code.contains("event: content_block_delta"));
    assert!(claude_code.contains(r#""text":"ready""#));
    assert!(claude_code.contains(r#""name":"Bash""#));

    let copilot_cli = stream_text(
        format!("{openai}/chat/completions"),
        &gateway.secret,
        prompt,
    )
    .await;
    assert!(copilot_cli.contains("chat.completion.chunk"));
    assert!(copilot_cli.contains(r#""content":"ready""#));
    assert!(copilot_cli.trim_end().ends_with("data: [DONE]"));

    let codex = stream_text(
        format!("{openai}/responses"),
        &gateway.secret,
        json!({"model": "bedrock-model", "stream": true,
               "input": [{"type": "message", "role": "user", "content": "hi"}]}),
    )
    .await;
    assert!(codex.contains("response.output_text.delta"));
    assert!(codex.contains("ready"));
    assert!(codex.contains("response.completed"));

    // Codex's Responses request reached the upstream as a Chat one, so an
    // Anthropic-only upstream never has to understand Responses.
    let seen = upstream.seen.lock().unwrap();
    let paths: Vec<&str> = seen.iter().map(|(p, _)| p.as_str()).collect();
    assert_eq!(paths, [MESSAGES_PATH, CHAT_PATH, CHAT_PATH]);
    assert!(seen[2].1["messages"][0]["content"].is_string());
}

/// An upstream answering for itself that rejects every request with `status`,
/// as Bedrock does an invalid or throttled one.
struct FailingUpstream {
    status: u16,
}

impl Upstream for FailingUpstream {
    fn credentials(&self) -> futures::future::BoxFuture<'_, Result<UpstreamCredentials>> {
        Box::pin(async {
            Ok(UpstreamCredentials {
                api_base: String::new(),
                headers: vec![],
            })
        })
    }

    fn models(&self) -> futures::future::BoxFuture<'_, Result<Vec<UpstreamModel>>> {
        Box::pin(async {
            Ok(vec![UpstreamModel::new(
                "bedrock-model",
                &[MESSAGES_PATH, CHAT_PATH],
            )])
        })
    }

    fn send(
        &self,
        _path: &str,
        _body: &Value,
        _streaming: bool,
    ) -> Option<futures::future::BoxFuture<'_, Result<crate::UpstreamReply>>> {
        let status = self.status;
        Some(Box::pin(async move {
            Err(anyhow::Error::new(UpstreamError {
                status,
                message: "Input is too long for requested model.".into(),
            })
            .context("Bedrock rejected a request"))
        }))
    }
}

/// A harness retries a 5xx but not a 4xx, so an upstream's own failure has
/// to reach it with the status the upstream meant, on every route.
#[tokio::test]
async fn self_serving_upstream_errors_keep_their_status() {
    let gateway = start().await.unwrap();
    let client = reqwest::Client::new();
    let send = |url: String, body: Value| {
        client
            .post(url)
            .header("x-api-key", &gateway.secret)
            .header(header::AUTHORIZATION, format!("Bearer {}", gateway.secret))
            .json(&body)
            .send()
    };
    let prompt = json!({"model": "bedrock-model", "max_tokens": 16,
                        "messages": [{"role": "user", "content": "hi"}]});
    let responses = json!({"model": "bedrock-model",
                           "input": [{"type": "message", "role": "user", "content": "hi"}]});

    for (status, kind) in [(400, "invalid_request_error"), (429, "rate_limit_error")] {
        gateway.set_upstream("bedrock", Arc::new(FailingUpstream { status }));
        let anthropic = gateway.anthropic_base("bedrock");
        let openai = gateway.openai_base("bedrock");
        for (url, body) in [
            (format!("{anthropic}/v1/messages"), prompt.clone()),
            (format!("{openai}/chat/completions"), prompt.clone()),
            (format!("{openai}/responses"), responses.clone()),
        ] {
            let response = send(url.clone(), body).await.unwrap();
            assert_eq!(response.status().as_u16(), status, "{url}");
            let body: Value = response.json().await.unwrap();
            assert_eq!(body["error"]["type"], kind, "{url}");
            assert!(
                body["error"]["message"]
                    .as_str()
                    .unwrap()
                    .contains("Input is too long"),
                "{url}"
            );
        }
    }
}
