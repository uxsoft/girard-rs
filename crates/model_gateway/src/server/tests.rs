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

    // Ollama, for a model that doesn't think.
    let mut req = json!({"model": "m", "reasoning_effort": "high", "messages": []});
    let ollama = "\"qwen2.5-coder:7b\" does not support thinking";
    assert!(!repair_openai_with_effort(&mut req.clone(), ollama, true));
    assert!(repair_openai_with_effort(&mut req, ollama, false));
    assert!(req.get("reasoning_effort").is_none());
    assert!(!repair_openai_request(&mut req, ollama));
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
fn resolves_aliases_to_the_newest_version() {
    let bedrock = vec![
        model("global.anthropic.claude-sonnet-5-5-v1:0"),
        model("us.anthropic.claude-sonnet-4-5-20250929-v1:0"),
    ];
    assert_eq!(
        resolve_claude_model("sonnet", &bedrock).as_deref(),
        Some("global.anthropic.claude-sonnet-5-5-v1:0")
    );
    let copilot = vec![model("claude-sonnet-4.10"), model("claude-sonnet-4.5")];
    assert_eq!(
        resolve_claude_model("sonnet", &copilot).as_deref(),
        Some("claude-sonnet-4.10")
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
    assert_eq!(
        req,
        json!({"model": "m", "safeguards": {}, "max_tokens": 1})
    );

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
    headers.insert("x-girard-explicit-effort", HeaderValue::from_static("true"));
    assert!(explicit_effort(
        &headers,
        "claude-opus-5.5",
        "claude-opus-5.5"
    ));
    headers.insert(
        "x-girard-small-model",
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
/// as the Bedrock one does: it speaks only Anthropic Messages.
#[derive(Default)]
struct SelfServingUpstream {
    seen: Arc<Mutex<Vec<(String, Value)>>>,
    betas: Mutex<Vec<Vec<String>>>,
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
                "claude-sonnet-4-5",
                &[MESSAGES_PATH],
            )])
        })
    }

    fn send(
        &self,
        path: &str,
        body: &Value,
        _streaming: bool,
        client_betas: crate::ClientBetas<'_>,
    ) -> Option<futures::future::BoxFuture<'_, Result<crate::UpstreamReply>>> {
        self.betas
            .lock()
            .unwrap()
            .push(client_betas.iter().map(str::to_string).collect());
        self.seen
            .lock()
            .unwrap()
            .push((path.to_string(), body.clone()));
        if path != MESSAGES_PATH {
            return None;
        }
        Some(Box::pin(async move {
            let sse = futures::stream::iter(anthropic_events()).map(|e| {
                Bytes::from(format!(
                    "event: {}\ndata: {e}\n\n",
                    e["type"].as_str().unwrap()
                ))
            });
            Ok(crate::UpstreamReply::Sse(sse.boxed()))
        }))
    }

    fn answers_safeguards(&self, _model: &str) -> bool {
        true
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

/// The route every harness takes to an upstream that isn't an HTTP endpoint
/// and speaks only Anthropic: Claude Code's requests pass through, Copilot
/// CLI's and Codex's are translated to Messages and the answers back.
#[tokio::test]
async fn self_serving_upstreams_answer_all_three_harness_routes() {
    let gateway = start().await.unwrap();
    let upstream = Arc::new(SelfServingUpstream::default());
    gateway.set_upstream("bedrock", upstream.clone());
    let anthropic = gateway.anthropic_base("bedrock");
    let openai = gateway.openai_base("bedrock");
    let prompt = json!({"model": "claude-sonnet-4-5", "max_tokens": 16, "stream": true,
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
    assert!(copilot_cli.contains(r#""finish_reason":"tool_calls""#));
    assert!(copilot_cli.trim_end().ends_with("data: [DONE]"));

    let codex = stream_text(
        format!("{openai}/responses"),
        &gateway.secret,
        json!({"model": "claude-sonnet-4-5", "stream": true,
               "input": [{"type": "message", "role": "user", "content": "hi"}]}),
    )
    .await;
    assert!(codex.contains("response.output_text.delta"));
    assert!(codex.contains("ready"));
    assert!(codex.contains(r#""type":"function_call""#));
    assert!(codex.contains("response.completed"));

    // Every request reached the upstream as Anthropic Messages, in one hop.
    let seen = upstream.seen.lock().unwrap();
    let paths: Vec<&str> = seen.iter().map(|(p, _)| p.as_str()).collect();
    assert_eq!(paths, [MESSAGES_PATH, MESSAGES_PATH, MESSAGES_PATH]);
    assert_eq!(seen[2].1["messages"][0]["content"][0]["text"], "hi");
    assert!(seen[2].1["max_tokens"].is_u64());
}

/// The review auto mode asks for and the answer it expects, as Claude Code
/// reads them: the answer sits in the final `message_delta`'s `delta` of a
/// stream and at the top of a whole response.
fn safeguard_request() -> Value {
    json!({
        "model": "claude-sonnet-4-5", "max_tokens": 16,
        "safeguards": [{"type": "dangerous_tool_use",
                        "classifier_context": {"v": 1, "permission_mode": "auto"}}],
        "messages": [{"role": "user", "content": "hi"}],
    })
}

fn safeguard_results() -> Value {
    json!([{"type": "dangerous_tool_use", "status": {"type": "available", "tool_uses": {
        "t1": {"type": "evaluated", "outcome": "not_flagged"},
    }}}])
}

/// A [`WireFake`] whose provider says it reviews tool calls.
struct Reviewing(Arc<WireFake>);

impl Upstream for Reviewing {
    fn credentials(&self) -> futures::future::BoxFuture<'_, Result<UpstreamCredentials>> {
        self.0.credentials()
    }

    fn models(&self) -> futures::future::BoxFuture<'_, Result<Vec<UpstreamModel>>> {
        self.0.models()
    }

    fn answers_safeguards(&self, _model: &str) -> bool {
        true
    }
}

/// Posts `body` as Claude Code does, asking for `beta`.
async fn post_with_beta(
    url: String,
    secret: &str,
    beta: &str,
    body: Value,
) -> (StatusCode, String) {
    let response = reqwest::Client::new()
        .post(url)
        .header("x-api-key", secret)
        .header("anthropic-beta", beta)
        .json(&body)
        .timeout(std::time::Duration::from_secs(5))
        .send()
        .await
        .unwrap();
    let status = StatusCode::from_u16(response.status().as_u16()).unwrap();
    (status, response.text().await.unwrap())
}

/// A Claude Code request reaches an HTTP upstream with its `safeguards`, and
/// the upstream's verdicts reach Claude Code: without either the session pays
/// for its own classifier requests.
#[tokio::test]
async fn passes_safeguards_and_their_results_through() {
    let results = safeguard_results();
    let events = vec![
        json!({"type": "message_start", "message": {"id": "msg_1", "usage": {"input_tokens": 3}}}),
        json!({"type": "message_delta",
               "delta": {"stop_reason": "tool_use", "safeguard_results": results},
               "usage": {"output_tokens": 5}}),
        json!({"type": "message_stop"}),
    ];
    let reply = json!({"id": "msg_1", "type": "message", "content": [],
                       "stop_reason": "end_turn", "safeguard_results": results,
                       "usage": {"input_tokens": 3, "output_tokens": 5}});
    let upstream = WireFake::start(
        MESSAGES_PATH,
        "claude-sonnet-4-5",
        None,
        reply.clone(),
        events,
    )
    .await;
    let gateway = start().await.unwrap();
    gateway.set_upstream("up", Arc::new(Reviewing(upstream.clone())));
    let url = format!("{}/v1/messages", gateway.anthropic_base("up"));
    let beta = "dangerous-tool-use-2026-09-03";

    let (status, text) =
        post_with_beta(url.clone(), &gateway.secret, beta, safeguard_request()).await;
    assert_eq!(status, StatusCode::OK, "{text}");
    assert_eq!(serde_json::from_str::<Value>(&text).unwrap(), reply);
    assert_eq!(
        upstream.requests.lock().unwrap()[0]["safeguards"],
        safeguard_request()["safeguards"]
    );

    let mut streaming = safeguard_request();
    streaming["stream"] = json!(true);
    let (status, text) = post_with_beta(url, &gateway.secret, beta, streaming).await;
    assert_eq!(status, StatusCode::OK, "{text}");
    let delta = text
        .lines()
        .filter_map(|line| line.strip_prefix("data: "))
        .filter_map(|data| serde_json::from_str::<Value>(data).ok())
        .find(|event| event["type"] == "message_delta")
        .unwrap();
    assert_eq!(delta["delta"]["safeguard_results"], results);
}

/// A provider that doesn't review never sees the field, however it would have
/// refused it, even from a client that ignores being told not to ask.
#[tokio::test]
async fn upstreams_that_dont_review_never_get_safeguards() {
    let reply = json!({"id": "msg_1", "type": "message", "content": [],
                       "stop_reason": "end_turn", "usage": {"input_tokens": 1, "output_tokens": 1}});
    let upstream = WireFake::start(
        MESSAGES_PATH,
        "claude-sonnet-4-5",
        Some("safeguards"),
        reply,
        Vec::new(),
    )
    .await;
    let gateway = start().await.unwrap();
    gateway.set_upstream("up", upstream.clone());
    let url = format!("{}/v1/messages", gateway.anthropic_base("up"));

    let (status, text) = post_json(url, &gateway.secret, safeguard_request()).await;
    assert_eq!(status, StatusCode::OK, "{text}");
    let requests = upstream.requests.lock().unwrap();
    assert_eq!(requests.len(), 1, "nothing to refuse, so nothing to retry");
    assert!(requests[0].get("safeguards").is_none());
}

/// A provider that says it reviews but refuses `safeguards` costs one retry
/// per model; once it keeps the refusal the field is left off from then on,
/// and the request succeeds.
#[tokio::test]
async fn repairs_and_learns_an_upstream_refusing_safeguards() {
    let reply = json!({"id": "msg_1", "type": "message", "content": [],
                       "stop_reason": "end_turn", "usage": {"input_tokens": 1, "output_tokens": 1}});
    let upstream = WireFake::start(
        MESSAGES_PATH,
        "claude-sonnet-4-5",
        Some("safeguards"),
        reply,
        Vec::new(),
    )
    .await;
    let gateway = start().await.unwrap();
    gateway.set_upstream(
        "up",
        Arc::new(Refusing(upstream.clone(), Mutex::new(Vec::new()))),
    );
    let url = format!("{}/v1/messages", gateway.anthropic_base("up"));

    for _ in 0..2 {
        let (status, text) = post_json(url.clone(), &gateway.secret, safeguard_request()).await;
        assert_eq!(status, StatusCode::OK, "{text}");
    }
    let requests = upstream.requests.lock().unwrap();
    assert_eq!(requests.len(), 3, "one refusal, then two without the field");
    assert!(requests[0].get("safeguards").is_some());
    assert!(requests[1].get("safeguards").is_none());
    assert!(requests[2].get("safeguards").is_none());
}

/// An upstream answering for itself gets the field and the client's betas,
/// since it has no header to read them from.
#[tokio::test]
async fn self_serving_upstreams_get_safeguards_and_client_betas() {
    let gateway = start().await.unwrap();
    let upstream = Arc::new(SelfServingUpstream::default());
    gateway.set_upstream("bedrock", upstream.clone());
    let url = format!("{}/v1/messages", gateway.anthropic_base("bedrock"));
    let mut request = safeguard_request();
    request["stream"] = json!(true);

    // Several values on a line, and a value on a line of its own.
    let response = reqwest::Client::new()
        .post(url)
        .header("x-api-key", &gateway.secret)
        .header("anthropic-beta", "context-1m-2025-08-07, oauth-2025-04-20")
        .header("anthropic-beta", "dangerous-tool-use-2026-09-03")
        .json(&request)
        .timeout(std::time::Duration::from_secs(5))
        .send()
        .await
        .unwrap();
    assert!(response.status().is_success());
    response.text().await.unwrap();
    assert_eq!(
        upstream.seen.lock().unwrap()[0].1["safeguards"],
        request["safeguards"]
    );
    assert_eq!(
        upstream.betas.lock().unwrap()[0],
        [
            "context-1m-2025-08-07",
            "oauth-2025-04-20",
            "dangerous-tool-use-2026-09-03"
        ]
    );
}

/// An HTTP upstream gets every `anthropic-beta` line a client sent.
#[tokio::test]
async fn forwards_every_anthropic_beta_line() {
    let seen: Arc<Mutex<Vec<String>>> = Arc::default();
    let app = Router::new().route(
        MESSAGES_PATH,
        post({
            let seen = seen.clone();
            move |headers: HeaderMap| async move {
                seen.lock().unwrap().extend(
                    headers
                        .get_all("anthropic-beta")
                        .iter()
                        .map(|v| v.to_str().unwrap().to_string()),
                );
                Json(json!({"id": "msg_1", "type": "message", "content": []}))
            }
        }),
    );
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let gateway = start().await.unwrap();
    gateway.set_upstream(
        "up",
        Arc::new(crate::OpenAiUpstream::new(
            &base,
            "",
            vec![UpstreamModel::new("m", &[MESSAGES_PATH])],
        )),
    );

    let response = reqwest::Client::new()
        .post(format!("{}/v1/messages", gateway.anthropic_base("up")))
        .header("x-api-key", &gateway.secret)
        .header("anthropic-beta", "first-2026-01-01")
        .header("anthropic-beta", "second-2026-01-01")
        .json(&json!({"model": "m", "max_tokens": 1, "messages": []}))
        .timeout(std::time::Duration::from_secs(5))
        .send()
        .await
        .unwrap();
    assert!(response.status().is_success());
    assert_eq!(
        *seen.lock().unwrap(),
        ["first-2026-01-01", "second-2026-01-01"]
    );
    server.abort();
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
        _client_betas: crate::ClientBetas<'_>,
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

/// A loopback upstream serving one model on one wire format: it answers
/// `reply` (or, to a streaming request, `events`) and rejects requests that
/// carry the field `reject`, as upstreams do with fields a model lacks.
/// Without `events` it answers whole even when asked to stream.
struct WireFake {
    base: String,
    path: &'static str,
    model: &'static str,
    requests: Arc<Mutex<Vec<Value>>>,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for WireFake {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl Upstream for WireFake {
    fn credentials(&self) -> futures::future::BoxFuture<'_, Result<UpstreamCredentials>> {
        Box::pin(async {
            Ok(UpstreamCredentials {
                api_base: self.base.clone(),
                headers: vec![],
            })
        })
    }
    fn models(&self) -> futures::future::BoxFuture<'_, Result<Vec<UpstreamModel>>> {
        Box::pin(async { Ok(vec![UpstreamModel::new(self.model, &[self.path])]) })
    }
}

impl WireFake {
    async fn start(
        path: &'static str,
        model: &'static str,
        reject: Option<&'static str>,
        reply: Value,
        events: Vec<Value>,
    ) -> Arc<Self> {
        let requests = Arc::new(Mutex::new(Vec::new()));
        let app = Router::new().route(
            path,
            post({
                let requests = requests.clone();
                move |Json(body): Json<Value>| {
                    let requests = requests.clone();
                    let reply = reply.clone();
                    let events = events.clone();
                    async move {
                        requests.lock().unwrap().push(body.clone());
                        if let Some(field) = reject.filter(|f| body.get(*f).is_some()) {
                            return (
                                StatusCode::BAD_REQUEST,
                                Json(json!({"error": {
                                    "message": format!("{field}: Extra inputs are not permitted")
                                }})),
                            )
                                .into_response();
                        }
                        if body["stream"] != true || events.is_empty() {
                            return Json(reply).into_response();
                        }
                        let sse: String = events
                            .iter()
                            .map(|e| match e["type"].as_str() {
                                Some(kind) => format!("event: {kind}\ndata: {e}\n\n"),
                                None => format!("data: {e}\n\n"),
                            })
                            .collect();
                        ([(header::CONTENT_TYPE, "text/event-stream")], sse).into_response()
                    }
                }
            }),
        );
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let task = tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        Arc::new(Self {
            base,
            path,
            model,
            requests,
            task,
        })
    }
}

async fn post_json(url: String, secret: &str, body: Value) -> (StatusCode, String) {
    let response = reqwest::Client::new()
        .post(url)
        .header("x-api-key", secret)
        .header(header::AUTHORIZATION, format!("Bearer {secret}"))
        .json(&body)
        .timeout(std::time::Duration::from_secs(5))
        .send()
        .await
        .unwrap();
    (response.status(), response.text().await.unwrap())
}

/// Claude Code reaches a model served only on Responses (as Copilot serves
/// its Codex models): its request is translated, and so is the answer.
#[tokio::test]
async fn messages_clients_reach_responses_only_models() {
    let events = vec![
        json!({"type": "response.created", "response": {"id": "resp_1", "model": "gpt-5-codex"}}),
        json!({"type": "response.output_item.added", "output_index": 0,
               "item": {"type": "message", "role": "assistant", "content": []}}),
        json!({"type": "response.output_text.delta", "output_index": 0, "delta": "on it"}),
        json!({"type": "response.output_item.done", "output_index": 0,
               "item": {"type": "message", "content": [{"type": "output_text", "text": "on it"}]}}),
        json!({"type": "response.output_item.done", "output_index": 1,
               "item": {"type": "function_call", "call_id": "c1", "name": "Bash", "arguments": "{\"c\":1}"}}),
        json!({"type": "response.completed", "response": {"status": "completed",
               "usage": {"input_tokens": 9, "output_tokens": 4}}}),
    ];
    let reply = json!({"id": "resp_1", "status": "completed", "output": [
        {"type": "message", "content": [{"type": "output_text", "text": "whole"}]},
    ]});
    let upstream = WireFake::start(RESPONSES_PATH, "gpt-5-codex", None, reply, events).await;
    let gateway = start().await.unwrap();
    gateway.set_upstream("copilot", upstream.clone());
    let url = format!("{}/v1/messages", gateway.anthropic_base("copilot"));
    let prompt = json!({
        "model": "gpt-5-codex", "max_tokens": 64, "stream": true,
        "system": [{"type": "text", "text": "be brief"}],
        "tools": [{"name": "Bash", "input_schema": {"type": "object"}}],
        "messages": [{"role": "user", "content": "hi"}],
    });

    let (status, text) = post_json(url.clone(), &gateway.secret, prompt.clone()).await;
    assert_eq!(status, StatusCode::OK, "{text}");
    assert!(text.starts_with("event: message_start"), "{text}");
    assert!(text.contains(r#""text":"on it""#), "{text}");
    assert!(text.contains(r#""name":"Bash""#), "{text}");
    assert!(text.contains(r#""stop_reason":"tool_use""#), "{text}");
    let sent = upstream.requests.lock().unwrap()[0].clone();
    assert_eq!(sent["instructions"], "be brief");
    assert_eq!(sent["input"][0]["content"][0]["text"], "hi");
    assert_eq!(sent["tools"][0]["name"], "Bash");

    let mut whole = prompt;
    whole["stream"] = json!(false);
    let (status, text) = post_json(url, &gateway.secret, whole).await;
    assert_eq!(status, StatusCode::OK, "{text}");
    let message: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(message["type"], "message");
    assert_eq!(message["content"][0]["text"], "whole");
}

/// Codex reaches a model served only on Messages over HTTP (Claude on
/// Copilot), and the answer comes back as a Responses object.
#[tokio::test]
async fn responses_clients_reach_messages_only_models() {
    let reply = json!({"id": "msg_1", "type": "message", "role": "assistant",
        "content": [{"type": "text", "text": "ok"}], "stop_reason": "end_turn",
        "usage": {"input_tokens": 3, "output_tokens": 1}});
    let upstream = WireFake::start(MESSAGES_PATH, "claude-sonnet-4.5", None, reply, vec![]).await;
    let gateway = start().await.unwrap();
    gateway.set_upstream("copilot", upstream.clone());
    let (status, text) = post_json(
        format!("{}/responses", gateway.openai_base("copilot")),
        &gateway.secret,
        json!({"model": "claude-sonnet-4.5", "instructions": "be brief",
               "input": [{"type": "message", "role": "user", "content": "hi"}]}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{text}");
    let response: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(response["object"], "response");
    assert_eq!(response["model"], "claude-sonnet-4.5");
    assert_eq!(response["output"][0]["content"][0]["text"], "ok");
    let sent = upstream.requests.lock().unwrap()[0].clone();
    assert_eq!(sent["system"][0]["text"], "be brief");
    assert_eq!(sent["messages"][0]["content"][0]["text"], "hi");
    assert!(sent["max_tokens"].is_u64());
}

/// A translated request is repaired like a passed-through one, and the
/// repair is remembered for the model on that wire.
#[tokio::test]
async fn translated_requests_are_repaired() {
    let reply = json!({"type": "message", "content": [{"type": "text", "text": "ok"}],
                       "stop_reason": "end_turn"});
    let model = "claude-3-5-sonnet-20241022";
    let upstream = WireFake::start(MESSAGES_PATH, model, Some("temperature"), reply, vec![]).await;
    let gateway = start().await.unwrap();
    gateway.set_upstream("copilot", upstream.clone());
    let url = format!("{}/chat/completions", gateway.openai_base("copilot"));
    let prompt = json!({"model": model, "temperature": 0.5,
                        "messages": [{"role": "user", "content": "hi"}]});
    for _ in 0..2 {
        let (status, text) = post_json(url.clone(), &gateway.secret, prompt.clone()).await;
        assert_eq!(status, StatusCode::OK, "{text}");
        let completion: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(completion["choices"][0]["message"]["content"], "ok");
    }
    let requests = upstream.requests.lock().unwrap();
    assert_eq!(requests.len(), 3, "rejected once, then repaired up front");
    assert_eq!(requests[0]["temperature"], 0.5);
    assert!(requests[1].get("temperature").is_none());
    assert!(requests[2].get("temperature").is_none());
}

/// An upstream that answers a streaming request whole still streams to the
/// client, in the client's format.
#[tokio::test]
async fn whole_answers_to_streaming_requests_are_streamed() {
    let reply = json!({"type": "message", "content": [{"type": "text", "text": "ok"}],
                       "stop_reason": "end_turn", "usage": {"input_tokens": 2, "output_tokens": 1}});
    let upstream = WireFake::start(MESSAGES_PATH, "claude-sonnet-4.5", None, reply, vec![]).await;
    let gateway = start().await.unwrap();
    gateway.set_upstream("copilot", upstream.clone());
    let text = stream_text(
        format!("{}/chat/completions", gateway.openai_base("copilot")),
        &gateway.secret,
        json!({"model": "claude-sonnet-4.5", "stream": true,
               "messages": [{"role": "user", "content": "hi"}]}),
    )
    .await;
    assert!(text.contains(r#""content":"ok""#), "{text}");
    assert!(text.contains(r#""finish_reason":"stop""#), "{text}");
    assert!(text.trim_end().ends_with("data: [DONE]"), "{text}");
    assert_eq!(upstream.requests.lock().unwrap()[0]["stream"], true);
}

/// Ollama's shape: a local OpenAI-compatible server whose agents run on a
/// copy of each model (`girard/<name>`), which `map_model` names.
struct OllamaLike {
    base: String,
    _task: tokio::task::JoinHandle<()>,
}

impl Upstream for OllamaLike {
    fn credentials(&self) -> futures::future::BoxFuture<'_, Result<UpstreamCredentials>> {
        Box::pin(async {
            Ok(UpstreamCredentials {
                api_base: self.base.clone(),
                headers: vec![],
            })
        })
    }
    fn models(&self) -> futures::future::BoxFuture<'_, Result<Vec<UpstreamModel>>> {
        Box::pin(async { Ok(vec![]) })
    }
    fn map_model(&self, requested: &str, _models: &[UpstreamModel]) -> Option<String> {
        (requested == "qwen3:8b").then(|| "girard/qwen3:8b".into())
    }
}

#[tokio::test]
async fn ollama_models_are_mapped_and_a_model_without_tools_is_explained() {
    let requests = Arc::new(Mutex::new(Vec::<Value>::new()));
    let app = Router::new().route(
        CHAT_PATH,
        post({
            let requests = requests.clone();
            move |Json(body): Json<Value>| {
                let requests = requests.clone();
                async move {
                    requests.lock().unwrap().push(body.clone());
                    if body["model"] == "plain:1b" {
                        return (
                            StatusCode::BAD_REQUEST,
                            Json(json!({"error": {"message": "\"plain:1b\" does not support tools"}})),
                        )
                            .into_response();
                    }
                    Json(json!({"choices": [{"message": {"role": "assistant", "content": "ok"},
                                             "finish_reason": "stop"}]}))
                    .into_response()
                }
            }
        }),
    );
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let task = tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    let gateway = start().await.unwrap();
    gateway.set_upstream("ollama", Arc::new(OllamaLike { base, _task: task }));
    let url = format!("{}/chat/completions", gateway.openai_base("ollama"));
    let prompt = |model: &str| {
        json!({"model": model, "messages": [{"role": "user", "content": "hi"}],
               "tools": [{"type": "function", "function": {"name": "Bash", "parameters": {"type": "object"}}}]})
    };
    let (status, text) = post_json(url.clone(), &gateway.secret, prompt("qwen3:8b")).await;
    assert_eq!(status, StatusCode::OK, "{text}");
    assert_eq!(requests.lock().unwrap()[0]["model"], "girard/qwen3:8b");
    // Translated, the answer names the model as the client did (Claude
    // Code's Messages to Ollama's Chat Completions).
    let (status, text) = post_json(
        format!("{}/v1/messages", gateway.anthropic_base("ollama")),
        &gateway.secret,
        json!({"model": "qwen3:8b", "max_tokens": 64,
               "messages": [{"role": "user", "content": "hi"}]}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{text}");
    let answer: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(answer["model"], "qwen3:8b");
    assert_eq!(requests.lock().unwrap()[1]["model"], "girard/qwen3:8b");

    let (status, text) = post_json(url, &gateway.secret, prompt("plain:1b")).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(text.contains("can't call tools"), "{text}");
    assert_eq!(requests.lock().unwrap().len(), 3, "not retried");
}

/// An in-process harness hands the gateway an IR request and gets the
/// answer's IR events, translated from the upstream's wire, with the
/// initiator worked out from the request.
#[tokio::test]
async fn the_client_streams_ir_from_any_wire() {
    use crate::ir;
    let events = vec![
        json!({"type": "response.created", "response": {"id": "resp_1", "model": "gpt-5-codex"}}),
        json!({"type": "response.output_item.added", "output_index": 0,
               "item": {"type": "message", "role": "assistant", "content": []}}),
        json!({"type": "response.output_text.delta", "output_index": 0, "delta": "on it"}),
        json!({"type": "response.output_item.done", "output_index": 0,
               "item": {"type": "message", "content": [{"type": "output_text", "text": "on it"}]}}),
        json!({"type": "response.output_item.done", "output_index": 1,
               "item": {"type": "function_call", "call_id": "c1", "name": "bash", "arguments": "{\"command\":\"ls\"}"}}),
        json!({"type": "response.completed", "response": {"status": "completed",
               "usage": {"input_tokens": 9, "output_tokens": 4}}}),
    ];
    let upstream = WireFake::start(RESPONSES_PATH, "gpt-5-codex", None, json!({}), events).await;
    let gateway = start().await.unwrap();
    gateway.set_upstream("copilot", upstream.clone());
    let client = gateway.client();
    assert!(client.has_provider("copilot"));
    let req = ir::Request {
        model: "gpt-5-codex".into(),
        system: vec![ir::Part::text("be brief")],
        messages: vec![ir::Message::new(ir::Role::User, vec![ir::Part::text("hi")])],
        tools: vec![ir::Tool {
            name: "bash".into(),
            description: "run".into(),
            schema: json!({"type": "object"}),
            kind: ir::ToolKind::Function,
        }],
        ..Default::default()
    };
    let stream = client
        .stream("copilot", req, crate::CallOpts::default())
        .await
        .unwrap();
    let resp = crate::collect(stream).await.unwrap();
    assert_eq!(resp.stop, ir::Stop::ToolUse);
    assert_eq!(resp.parts[0].as_text(), Some("on it"));
    assert!(matches!(&resp.parts[1], ir::Part::ToolCall(c) if c.name == "bash"));
    assert_eq!(resp.usage.input, 9);
    let sent = upstream.requests.lock().unwrap()[0].clone();
    assert_eq!(sent["instructions"], "be brief");
    assert_eq!(sent["stream"], true);

    let missing = client
        .stream("nope", ir::Request::default(), crate::CallOpts::default())
        .await
        .err()
        .unwrap();
    assert_eq!(missing.status, 404);
}

#[test]
fn the_client_tells_the_agents_requests_from_the_users() {
    use crate::ir::{Message, Part, Request, Role};
    let mut req = Request {
        messages: vec![Message::new(Role::User, vec![Part::text("hi")])],
        ..Default::default()
    };
    assert_eq!(crate::initiator_of(&req), "user");
    req.messages.push(Message::new(
        Role::User,
        vec![Part::ToolResult {
            call_id: "c".into(),
            content: vec![Part::text("ok")],
            is_error: false,
        }],
    ));
    assert_eq!(crate::initiator_of(&req), "agent");
}

/// A [`WireFake`] that records the initiator of each request it is sent.
struct Initiators(Arc<WireFake>, Mutex<Vec<String>>);

impl Upstream for Initiators {
    fn credentials(&self) -> futures::future::BoxFuture<'_, Result<UpstreamCredentials>> {
        self.0.credentials()
    }

    fn models(&self) -> futures::future::BoxFuture<'_, Result<Vec<UpstreamModel>>> {
        self.0.models()
    }

    fn request_headers(&self, initiator: &str) -> Vec<(String, String)> {
        self.1.lock().unwrap().push(initiator.to_string());
        Vec::new()
    }
}

/// Girard's auto mode reviewer ends its request with a user message, yet
/// says it acts for the agent; without the header the messages decide.
#[tokio::test]
async fn a_declared_initiator_wins_over_the_messages() {
    let reply = json!({"id": "c1", "object": "chat.completion", "model": "gpt-5",
        "choices": [{"index": 0, "finish_reason": "stop",
                     "message": {"role": "assistant", "content": "ok"}}]});
    let fake = WireFake::start(CHAT_PATH, "gpt-5", None, reply, Vec::new()).await;
    let upstream = Arc::new(Initiators(fake, Mutex::new(Vec::new())));
    let gateway = start().await.unwrap();
    gateway.set_upstream("up", upstream.clone());
    let url = format!("{}/chat/completions", gateway.openai_base("up"));
    let body = json!({"model": "gpt-5", "messages": [{"role": "user", "content": "review"}]});
    for declared in [Some("agent"), Some("bogus"), None] {
        let mut req = reqwest::Client::new()
            .post(&url)
            .bearer_auth(&gateway.secret)
            .json(&body);
        if let Some(value) = declared {
            req = req.header(agent_core::gateway_headers::INITIATOR, value);
        }
        let status = req.send().await.unwrap().status();
        assert!(status.is_success(), "{declared:?}: {status}");
    }
    assert_eq!(*upstream.1.lock().unwrap(), ["agent", "user", "user"]);
}

/// An upstream that reviews tool calls until it is told it refused
/// `safeguards` for a model, as Bedrock and Anthropic's own keep track.
struct Refusing(Arc<WireFake>, Mutex<Vec<String>>);

impl Upstream for Refusing {
    fn credentials(&self) -> futures::future::BoxFuture<'_, Result<UpstreamCredentials>> {
        self.0.credentials()
    }

    fn models(&self) -> futures::future::BoxFuture<'_, Result<Vec<UpstreamModel>>> {
        self.0.models()
    }

    fn answers_safeguards(&self, model: &str) -> bool {
        !self.1.lock().unwrap().iter().any(|m| m == model)
    }

    fn refused_safeguards(&self, model: &str) {
        self.1.lock().unwrap().push(model.to_string());
    }
}

/// An upstream that turns `safeguards` down doesn't fail the turn: the
/// request goes again without them and their beta, and the upstream learns
/// it refused them for the model, so its sessions get Girard's reviewer.
#[tokio::test]
async fn a_refused_safeguard_is_left_off_and_reported() {
    let reply = json!({"id": "msg_1", "type": "message", "content": [],
                       "stop_reason": "end_turn",
                       "usage": {"input_tokens": 3, "output_tokens": 5}});
    let fake = WireFake::start(
        MESSAGES_PATH,
        "claude-sonnet-4-5",
        Some("safeguards"),
        reply.clone(),
        Vec::new(),
    )
    .await;
    let upstream = Arc::new(Refusing(fake.clone(), Mutex::new(Vec::new())));
    let gateway = start().await.unwrap();
    gateway.set_upstream("up", upstream.clone());
    let url = format!("{}/v1/messages", gateway.anthropic_base("up"));
    let (status, text) = post_with_beta(
        url,
        &gateway.secret,
        "dangerous-tool-use-2026-09-03",
        safeguard_request(),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{text}");
    let sent = fake.requests.lock().unwrap().clone();
    assert_eq!(sent.len(), 2);
    assert!(sent[0].get("safeguards").is_some());
    assert!(sent[1].get("safeguards").is_none());
    assert_eq!(*upstream.1.lock().unwrap(), ["claude-sonnet-4-5"]);
}

#[test]
fn safeguard_betas_go_with_their_field() {
    use super::forward::{refuses_safeguards, without_safeguard_betas};
    let headers = vec![
        ("anthropic-version", HeaderValue::from_static("2023-06-01")),
        (
            "anthropic-beta",
            HeaderValue::from_static("context-1m-2025-08-07, dangerous-tool-use-2026-10-15"),
        ),
        (
            "anthropic-beta",
            HeaderValue::from_static("dangerous-tool-use-2026-09-03"),
        ),
    ];
    let kept: Vec<(&str, String)> = without_safeguard_betas(headers)
        .into_iter()
        .map(|(n, v)| (n, v.to_str().unwrap().to_string()))
        .collect();
    assert_eq!(
        kept,
        [
            ("anthropic-version", "2023-06-01".to_string()),
            ("anthropic-beta", "context-1m-2025-08-07".to_string()),
        ]
    );
    assert!(refuses_safeguards(
        "safeguards: Extra inputs are not permitted"
    ));
    assert!(refuses_safeguards(
        "Unexpected value(s) `dangerous-tool-use-2026-09-03` for the `anthropic-beta` header"
    ));
    assert!(!refuses_safeguards("max_tokens: field required"));
}

/// xAI's error shape: the message is read from it, not the `code` key, so a
/// refused parameter is repaired and the client sees plain words.
#[test]
fn reads_xais_error_shape() {
    let body = r#"{"code":"invalid-argument","error":"Unsupported parameter: 'top_p'"}"#;
    let message = forward::error_message(body);
    assert_eq!(message, "Unsupported parameter: 'top_p'");
    let mut req = json!({"model": "grok-4.7", "code": 1, "top_p": 1});
    assert!(repair_openai_request(&mut req, &message));
    assert_eq!(req, json!({"model": "grok-4.7", "code": 1}));
}

/// An upstream changes what it is sent on every route, passed through or
/// translated.
#[tokio::test]
async fn upstreams_adapt_their_requests() {
    struct Adapting(Arc<WireFake>);
    impl Upstream for Adapting {
        fn credentials(&self) -> futures::future::BoxFuture<'_, Result<UpstreamCredentials>> {
            self.0.credentials()
        }
        fn models(&self) -> futures::future::BoxFuture<'_, Result<Vec<UpstreamModel>>> {
            self.0.models()
        }
        fn adapt_request(&self, path: &str, body: &mut Value) {
            assert_eq!(path, RESPONSES_PATH);
            body["reasoning"]
                .as_object_mut()
                .map(|r| r.remove("summary"));
        }
    }
    let reply = json!({"id": "r", "status": "completed", "output": [
        {"type": "message", "content": [{"type": "output_text", "text": "ok"}]},
    ]});
    let fake = WireFake::start(RESPONSES_PATH, "grok-4.7", None, reply, vec![]).await;
    let gateway = start().await.unwrap();
    gateway.set_upstream("grok", Arc::new(Adapting(fake.clone())));
    for (url, body) in [
        (
            format!("{}/responses", gateway.openai_base("grok")),
            json!({"model": "grok-4.7", "input": "hi",
                   "reasoning": {"effort": "low", "summary": "auto"}}),
        ),
        (
            format!("{}/v1/messages", gateway.anthropic_base("grok")),
            json!({"model": "grok-4.7", "max_tokens": 9, "output_config": {"effort": "low"},
                   "thinking": {"type": "adaptive"},
                   "messages": [{"role": "user", "content": "hi"}]}),
        ),
    ] {
        let (status, text) = post_json(url, &gateway.secret, body).await;
        assert_eq!(status, StatusCode::OK, "{text}");
        let sent = fake.requests.lock().unwrap().pop().unwrap();
        assert_eq!(sent["reasoning"], json!({"effort": "low"}));
    }
}

/// xAI's refusal of an effort, on both wires; the user's own choice stays.
#[test]
fn repairs_an_effort_xai_refuses() {
    let message = "Model grok-build-0.1 does not support parameter reasoningEffort.";
    for (req, left) in [
        (
            json!({"reasoning": {"effort": "low", "summary": "auto"}}),
            json!({"reasoning": {"summary": "auto"}}),
        ),
        (json!({"reasoning_effort": "low"}), json!({})),
    ] {
        assert!(!repair_openai_with_effort(&mut req.clone(), message, true));
        let mut repaired = req;
        assert!(repair_openai_with_effort(&mut repaired, message, false));
        assert_eq!(repaired, left);
        assert!(!repair_openai_request(&mut repaired, message));
    }
}

/// [`WireFake`] taking only functions, as xAI does.
struct FunctionsOnly(Arc<WireFake>);

impl Upstream for FunctionsOnly {
    fn credentials(&self) -> futures::future::BoxFuture<'_, Result<UpstreamCredentials>> {
        self.0.credentials()
    }
    fn models(&self) -> futures::future::BoxFuture<'_, Result<Vec<UpstreamModel>>> {
        self.0.models()
    }
    fn functions_only(&self) -> bool {
        true
    }
}

/// Codex's freeform and namespaced tools reach such an upstream as functions,
/// those in its history too, and the calls come back as Codex offered them.
#[tokio::test]
async fn codex_tools_become_functions_and_calls_come_back() {
    let output = json!([
        {"type": "function_call", "id": "1", "call_id": "c1", "name": "apply_patch",
         "arguments": r#"{"input":"*** Begin Patch"}"#},
        {"type": "function_call", "id": "2", "call_id": "c2", "name": "mcp__docs__search",
         "arguments": r#"{"q":"x"}"#},
    ]);
    let events = vec![
        json!({"type": "response.created", "response": {"id": "r", "model": "grok-4.7"}}),
        json!({"type": "response.output_item.done", "output_index": 0, "item": output[0]}),
        json!({"type": "response.output_item.done", "output_index": 1, "item": output[1]}),
        json!({"type": "response.completed", "response": {"id": "r", "status": "completed"}}),
    ];
    let reply = json!({"id": "r", "status": "completed", "output": output});
    let fake = WireFake::start(RESPONSES_PATH, "grok-4.7", None, reply, events).await;
    let gateway = start().await.unwrap();
    gateway.set_upstream("grok", Arc::new(FunctionsOnly(fake.clone())));
    let body = json!({
        "model": "grok-4.7", "prompt_cache_key": "k",
        "tools": [
            {"type": "custom", "name": "apply_patch", "description": "Patches.",
             "format": {"type": "grammar", "syntax": "lark", "definition": "start: x"}},
            {"type": "namespace", "name": "mcp__docs", "tools": [
                {"type": "function", "name": "search", "parameters": {"type": "object"}}]},
        ],
        "input": [
            {"type": "message", "role": "user", "content": "hi"},
            {"type": "custom_tool_call", "call_id": "c0", "name": "apply_patch", "input": "old"},
            {"type": "custom_tool_call_output", "call_id": "c0", "output": "done"},
        ],
    });
    let url = format!("{}/responses", gateway.openai_base("grok"));
    let (status, text) = post_json(url.clone(), &gateway.secret, body.clone()).await;
    assert_eq!(status, StatusCode::OK, "{text}");

    let sent = fake.requests.lock().unwrap().pop().unwrap();
    let kinds: Vec<&str> = (sent["tools"].as_array().unwrap().iter())
        .map(|t| t["type"].as_str().unwrap())
        .collect();
    assert_eq!(kinds, ["function", "function"]);
    assert_eq!(sent["input"][1]["type"], "function_call");
    assert_eq!(sent["input"][1]["arguments"], r#"{"input":"old"}"#);
    assert_eq!(sent["input"][2]["type"], "function_call_output");
    assert_eq!(sent["prompt_cache_key"], "k");

    let check = |output: &Value| {
        assert_eq!(output[0]["type"], "custom_tool_call");
        assert_eq!(output[0]["input"], "*** Begin Patch");
        assert_eq!(output[1]["namespace"], "mcp__docs");
        assert_eq!(output[1]["name"], "search");
    };
    check(&serde_json::from_str::<Value>(&text).unwrap()["output"]);

    let mut streamed = body;
    streamed["stream"] = json!(true);
    let (status, text) = post_json(url, &gateway.secret, streamed).await;
    assert_eq!(status, StatusCode::OK, "{text}");
    let last = text.lines().rfind(|l| l.starts_with("data: ")).unwrap();
    let last: Value = serde_json::from_str(&last["data: ".len()..]).unwrap();
    check(&last["response"]["output"]);
}

/// Credentials refused before their time are replaced, once per request.
#[tokio::test]
async fn refused_credentials_are_renewed_once() {
    struct Expiring {
        base: String,
        /// The token handed out, and whether it can be replaced.
        token: Mutex<u32>,
        renews: bool,
    }
    impl Upstream for Expiring {
        fn credentials(&self) -> futures::future::BoxFuture<'_, Result<UpstreamCredentials>> {
            let headers = vec![("x-token".into(), self.token.lock().unwrap().to_string())];
            let api_base = self.base.clone();
            Box::pin(async { Ok(UpstreamCredentials { api_base, headers }) })
        }
        fn models(&self) -> futures::future::BoxFuture<'_, Result<Vec<UpstreamModel>>> {
            Box::pin(async { Ok(vec![UpstreamModel::new("m", &[CHAT_PATH])]) })
        }
        fn credentials_refused<'a>(
            &'a self,
            creds: &'a UpstreamCredentials,
        ) -> futures::future::BoxFuture<'a, bool> {
            let mut token = self.token.lock().unwrap();
            assert_eq!(creds.headers[0].1, token.to_string());
            *token += 1;
            Box::pin(async { self.renews })
        }
    }
    // Accepts only token 1.
    let seen = Arc::new(Mutex::new(Vec::new()));
    let log = seen.clone();
    let app = Router::new().route(
        CHAT_PATH,
        post(move |headers: HeaderMap| async move {
            let token = headers["x-token"].to_str().unwrap().to_string();
            log.lock().unwrap().push(token.clone());
            if token == "1" {
                Json(json!({"choices": []})).into_response()
            } else {
                (StatusCode::UNAUTHORIZED, Json(json!({"error": "expired"}))).into_response()
            }
        }),
    );
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let gateway = start().await.unwrap();
    for (first, renews, want, tokens) in [
        (0, true, StatusCode::OK, vec!["0", "1"]),
        (5, true, StatusCode::UNAUTHORIZED, vec!["5", "6"]),
        (0, false, StatusCode::UNAUTHORIZED, vec!["0"]),
    ] {
        let token = Mutex::new(first);
        let base = base.clone();
        gateway.set_upstream(
            "up",
            Arc::new(Expiring {
                base,
                token,
                renews,
            }),
        );
        let url = format!("{}/chat/completions", gateway.openai_base("up"));
        let body = json!({"model": "m", "messages": []});
        let (status, text) = post_json(url, &gateway.secret, body).await;
        assert_eq!(status, want, "{text}");
        assert_eq!(std::mem::take(&mut *seen.lock().unwrap()), tokens);
    }
    server.abort();
}
