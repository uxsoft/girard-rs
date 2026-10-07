use std::sync::Arc;

use anyhow::Result;
use axum::{
    Json, Router,
    body::{Body, Bytes},
    extract::State,
    http::{HeaderMap, HeaderValue, StatusCode, header},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use futures::StreamExt;
use serde_json::{Value, json};
use tokio::net::TcpListener;

use crate::{Upstream, UpstreamCredentials, translate};
use copilot_auth::{Model, consts::copilot_api_headers};

/// A running proxy. Dropping it shuts the server down.
pub struct ProxyHandle {
    pub base_url: String,
    pub secret: String,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for ProxyHandle {
    fn drop(&mut self) {
        self.task.abort();
    }
}

struct AppState {
    upstream: Arc<dyn Upstream>,
    http: reqwest::Client,
    secret: String,
    /// Upstream 400 messages already repaired, per model, replayed on later requests.
    learned_fixes: std::sync::Mutex<std::collections::HashMap<String, Vec<String>>>,
}

type Shared = Arc<AppState>;

/// Binds the proxy on a random localhost port. Must be called inside a tokio runtime.
pub async fn start(upstream: Arc<dyn Upstream>) -> Result<ProxyHandle> {
    let secret = format!("zp-{}", uuid::Uuid::new_v4().simple());
    let state = Arc::new(AppState {
        upstream,
        http: copilot_auth::http_client(),
        secret: secret.clone(),
        learned_fixes: Default::default(),
    });
    let app = Router::new()
        .route("/v1/messages", post(messages))
        .route("/v1/messages/count_tokens", post(count_tokens))
        .route("/v1/models", get(models))
        .fallback(fallback)
        .with_state(state);
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    let task = tokio::spawn(async move {
        if let Err(e) = axum::serve(listener, app).await {
            tracing::error!("proxy server stopped: {e}");
        }
    });
    tracing::info!("copilot proxy listening on http://{addr}");
    Ok(ProxyHandle {
        base_url: format!("http://{addr}"),
        secret,
        task,
    })
}

fn anthropic_error(status: StatusCode, kind: &str, message: impl Into<String>) -> Response {
    let body = json!({
        "type": "error",
        "error": { "type": kind, "message": message.into() }
    });
    (status, Json(body)).into_response()
}

fn authorized(st: &AppState, headers: &HeaderMap) -> bool {
    let bearer = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "));
    let api_key = headers.get("x-api-key").and_then(|v| v.to_str().ok());
    bearer == Some(st.secret.as_str()) || api_key == Some(st.secret.as_str())
}

/// Copilot bills a premium request only for user-initiated turns; follow-up
/// turns that merely carry tool results are agent-initiated.
fn initiator(req: &Value) -> &'static str {
    let last = req["messages"].as_array().and_then(|m| m.last());
    let Some(last) = last else { return "user" };
    if last["role"] != "user" {
        return "agent";
    }
    match &last["content"] {
        Value::Array(blocks) if blocks.iter().any(|b| b["type"] == "tool_result") => "agent",
        _ => "user",
    }
}

/// Maps whatever model id Claude Code sends (Anthropic-style ids such as
/// `claude-sonnet-4-5-20250929`, aliases, or Copilot ids) to a Copilot model id.
pub(crate) fn resolve_model(requested: &str, models: &[Model]) -> Option<String> {
    let claude: Vec<&Model> = models.iter().filter(|m| m.is_claude()).collect();
    if claude.is_empty() || claude.iter().any(|m| m.id == requested) {
        return None;
    }
    let normalize = |s: &str| -> String {
        let s = s.split('[').next().unwrap_or(s);
        let parts: Vec<&str> = s
            .split(['-', '.'])
            .filter(|p| !(p.len() == 8 && p.chars().all(|c| c.is_ascii_digit())))
            .collect();
        parts.join("-")
    };
    let wanted = normalize(requested);
    if let Some(m) = claude.iter().find(|m| normalize(&m.id) == wanted) {
        return Some(m.id.clone());
    }
    let family = ["opus", "sonnet", "haiku"]
        .into_iter()
        .find(|f| requested.contains(f));
    let mut candidates: Vec<&&Model> = claude
        .iter()
        .filter(|m| m.is_enabled() && family.is_none_or(|f| m.id.contains(f)))
        .collect();
    candidates.sort_by(|a, b| a.id.cmp(&b.id));
    candidates.last().map(|m| m.id.clone())
}

fn uses_chat_completions(model: &str, models: &[Model]) -> bool {
    models
        .iter()
        .find(|m| m.id == model)
        .is_some_and(|m| !m.supported_endpoints.is_empty() && !m.supports_messages_api())
}

fn upstream_request(
    st: &AppState,
    creds: &UpstreamCredentials,
    path: &str,
    initiator: &str,
) -> reqwest::RequestBuilder {
    let mut req = st
        .http
        .post(format!("{}{}", creds.api_base, path))
        .header("x-initiator", initiator)
        .header("openai-intent", "conversation-agent")
        .header("x-request-id", uuid::Uuid::new_v4().to_string());
    for (k, v) in copilot_api_headers(&creds.token) {
        req = req.header(k, v);
    }
    req
}

async fn messages(State(st): State<Shared>, headers: HeaderMap, body: Bytes) -> Response {
    if !authorized(&st, &headers) {
        return anthropic_error(
            StatusCode::UNAUTHORIZED,
            "authentication_error",
            "bad proxy secret",
        );
    }
    let mut req: Value = match serde_json::from_slice(&body) {
        Ok(v) => v,
        Err(e) => {
            return anthropic_error(
                StatusCode::BAD_REQUEST,
                "invalid_request_error",
                e.to_string(),
            );
        }
    };
    let creds = match st.upstream.credentials().await {
        Ok(c) => c,
        Err(e) => {
            return anthropic_error(
                StatusCode::UNAUTHORIZED,
                "authentication_error",
                format!("{e:#}"),
            );
        }
    };
    let models = st.upstream.models().await.unwrap_or_else(|e| {
        tracing::warn!("could not list models: {e:#}");
        Vec::new()
    });
    let requested = req["model"].as_str().unwrap_or_default().to_string();
    if let Some(mapped) = resolve_model(&requested, &models) {
        tracing::debug!("mapping model {requested} -> {mapped}");
        req["model"] = Value::String(mapped);
    }
    let model = req["model"].as_str().unwrap_or_default().to_string();
    let initiator = initiator(&req);
    let streaming = req["stream"].as_bool().unwrap_or(false);

    if uses_chat_completions(&model, &models) {
        return chat_completions_fallback(&st, &creds, req, initiator, streaming, &model).await;
    }

    let mut up = upstream_request(&st, &creds, "/v1/messages", initiator).header(
        "anthropic-version",
        headers
            .get("anthropic-version")
            .cloned()
            .unwrap_or(HeaderValue::from_static("2023-06-01")),
    );
    if let Some(beta) = headers.get("anthropic-beta") {
        up = up.header("anthropic-beta", beta.clone());
    }
    sanitize_messages_request(&mut req);
    let known = st.learned_fixes.lock().unwrap().get(&model).cloned();
    for msg in known.iter().flatten() {
        repair_messages_request(&mut req, msg);
    }
    // Copilot's Messages endpoint rejects some fields Claude Code sends, and the
    // set differs per model; repair the request from the error and retry.
    for attempt in 0.. {
        let Some(builder) = up.try_clone() else { break };
        let resp = match builder.json(&req).send().await {
            Ok(r) => r,
            Err(e) => {
                return anthropic_error(
                    StatusCode::BAD_GATEWAY,
                    "api_error",
                    format!("upstream: {e}"),
                );
            }
        };
        if resp.status() != reqwest::StatusCode::BAD_REQUEST || attempt >= 4 {
            return relay(resp, &model).await;
        }
        let text = resp.text().await.unwrap_or_default();
        let message = serde_json::from_str::<Value>(&text)
            .ok()
            .and_then(|v| v["error"]["message"].as_str().map(str::to_string))
            .unwrap_or_else(|| text.clone());
        if !repair_messages_request(&mut req, &message) {
            tracing::warn!("upstream 400 for model {model}: {text}");
            return match serde_json::from_str::<Value>(&text) {
                Ok(v) if v["type"] == "error" => (StatusCode::BAD_REQUEST, Json(v)).into_response(),
                _ => anthropic_error(StatusCode::BAD_REQUEST, "invalid_request_error", text),
            };
        }
        tracing::info!("retrying {model} after upstream rejected request: {message}");
        let mut learned = st.learned_fixes.lock().unwrap();
        let fixes = learned.entry(model.clone()).or_default();
        if !fixes.contains(&message) {
            fixes.push(message);
        }
    }
    anthropic_error(
        StatusCode::BAD_GATEWAY,
        "api_error",
        "upstream request could not be retried",
    )
}

/// Fields Claude Code sends that Copilot's Messages endpoint never accepts.
const UNSUPPORTED_FIELDS: &[&str] = &["safeguards"];

pub(crate) fn sanitize_messages_request(req: &mut Value) {
    let Some(obj) = req.as_object_mut() else {
        return;
    };
    for f in UNSUPPORTED_FIELDS {
        obj.remove(*f);
    }
    // "disabled" is the API default; newer models reject it explicitly.
    if obj.get("thinking").and_then(|t| t["type"].as_str()) == Some("disabled") {
        obj.remove("thinking");
    }
}

/// Adjusts `req` according to an upstream 400 `message`. Returns false when the
/// error isn't one we know how to fix.
pub(crate) fn repair_messages_request(req: &mut Value, message: &str) -> bool {
    if let Some(path) = message.strip_suffix(": Extra inputs are not permitted") {
        let path: Vec<&str> = path.trim().split('.').collect();
        return remove_path(req, &path);
    }
    if message.contains("does not support reasoning effort") {
        let removed = remove_path(req, &["output_config", "effort"]);
        if req["output_config"]
            .as_object()
            .is_some_and(|o| o.is_empty())
        {
            req.as_object_mut().map(|o| o.remove("output_config"));
        }
        return removed;
    }
    if message.contains("strategy requires `thinking`") {
        let Some(strategy) = message.split('`').nth(1) else {
            return false;
        };
        let Some(edits) = req["context_management"]["edits"].as_array_mut() else {
            return false;
        };
        let before = edits.len();
        edits.retain(|e| e["type"] != strategy);
        let removed = edits.len() != before;
        if edits.is_empty() {
            req.as_object_mut().map(|o| o.remove("context_management"));
        }
        return removed;
    }
    if message.contains("role 'system' is not supported") {
        return hoist_system_messages(req);
    }
    if message.contains("adaptive thinking is not supported") {
        return req
            .as_object_mut()
            .and_then(|o| o.remove("thinking"))
            .is_some();
    }
    if message.contains("thinking") {
        let replacement = if message.contains("\"between_tools\"") {
            json!({ "type": "between_tools" })
        } else if message.contains("adaptive") {
            json!({ "type": "adaptive" })
        } else {
            return req
                .as_object_mut()
                .and_then(|o| o.remove("thinking"))
                .is_some();
        };
        if req.get("thinking") == Some(&replacement) {
            return false;
        }
        req["thinking"] = replacement;
        return true;
    }
    false
}

/// Moves `role: "system"` entries out of `messages` into the top-level `system`.
fn hoist_system_messages(req: &mut Value) -> bool {
    let Some(messages) = req["messages"].as_array_mut() else {
        return false;
    };
    let mut blocks = Vec::new();
    messages.retain(|m| {
        if m["role"] != "system" {
            return true;
        }
        match &m["content"] {
            Value::String(t) => blocks.push(json!({"type": "text", "text": t})),
            Value::Array(parts) => blocks.extend(parts.iter().cloned()),
            _ => {}
        }
        false
    });
    if blocks.is_empty() {
        return false;
    }
    let mut system = match req.get("system") {
        Some(Value::String(t)) => vec![json!({"type": "text", "text": t})],
        Some(Value::Array(a)) => a.clone(),
        _ => Vec::new(),
    };
    system.extend(blocks);
    req["system"] = Value::Array(system);
    true
}

/// Removes `path` from every element (not just the first match).
fn remove_from_all(items: &mut [Value], path: &[&str]) -> bool {
    let mut removed = false;
    for x in items {
        removed |= remove_path(x, path);
    }
    removed
}

fn remove_path(v: &mut Value, path: &[&str]) -> bool {
    match path {
        [] => false,
        [last] => match v {
            Value::Object(o) => o.remove(*last).is_some(),
            Value::Array(a) => remove_from_all(a, path),
            _ => false,
        },
        [head, rest @ ..] => match v {
            Value::Object(o) => o.get_mut(*head).is_some_and(|c| remove_path(c, rest)),
            Value::Array(a) => match head.parse::<usize>() {
                Ok(i) => a.get_mut(i).is_some_and(|c| remove_path(c, rest)),
                Err(_) => remove_from_all(a, path),
            },
            _ => false,
        },
    }
}

async fn relay(resp: reqwest::Response, model: &str) -> Response {
    let status = StatusCode::from_u16(resp.status().as_u16()).unwrap_or(StatusCode::BAD_GATEWAY);
    if !status.is_success() {
        let text = resp.text().await.unwrap_or_default();
        tracing::warn!("upstream {status} for model {model}: {text}");
        return match serde_json::from_str::<Value>(&text) {
            Ok(v) if v["type"] == "error" => (status, Json(v)).into_response(),
            _ => anthropic_error(status, "api_error", format!("Copilot API error: {text}")),
        };
    }
    let content_type = resp
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("application/json")
        .to_string();
    let stream = resp.bytes_stream();
    Response::builder()
        .status(status)
        .header(header::CONTENT_TYPE, content_type)
        .header(header::CACHE_CONTROL, "no-cache")
        .body(Body::from_stream(stream))
        .unwrap()
}

async fn chat_completions_fallback(
    st: &AppState,
    creds: &UpstreamCredentials,
    req: Value,
    initiator: &str,
    streaming: bool,
    model: &str,
) -> Response {
    let body = translate::request_to_openai(&req);
    let resp = match upstream_request(st, creds, "/chat/completions", initiator)
        .json(&body)
        .send()
        .await
    {
        Ok(r) => r,
        Err(e) => {
            return anthropic_error(
                StatusCode::BAD_GATEWAY,
                "api_error",
                format!("upstream: {e}"),
            );
        }
    };
    if !resp.status().is_success() {
        return relay(resp, model).await;
    }
    if streaming {
        let events = translate::stream_openai_to_anthropic(resp.bytes_stream(), model.to_string());
        Response::builder()
            .header(header::CONTENT_TYPE, "text/event-stream")
            .header(header::CACHE_CONTROL, "no-cache")
            .body(Body::from_stream(
                events.map(Ok::<_, std::convert::Infallible>),
            ))
            .unwrap()
    } else {
        match resp.json::<Value>().await {
            Ok(v) => Json(translate::response_from_openai(&v, model)).into_response(),
            Err(e) => anthropic_error(StatusCode::BAD_GATEWAY, "api_error", e.to_string()),
        }
    }
}

async fn count_tokens(State(st): State<Shared>, headers: HeaderMap, body: Bytes) -> Response {
    if !authorized(&st, &headers) {
        return anthropic_error(
            StatusCode::UNAUTHORIZED,
            "authentication_error",
            "bad proxy secret",
        );
    }
    // Copilot does not expose token counting; a rough estimate is enough for
    // Claude Code's context-usage heuristics.
    let estimate = (body.len() / 4).max(1);
    Json(json!({ "input_tokens": estimate })).into_response()
}

async fn models(State(st): State<Shared>, headers: HeaderMap) -> Response {
    if !authorized(&st, &headers) {
        return anthropic_error(
            StatusCode::UNAUTHORIZED,
            "authentication_error",
            "bad proxy secret",
        );
    }
    let models = st.upstream.models().await.unwrap_or_default();
    let data: Vec<Value> = copilot_auth::claude_models(&models)
        .iter()
        .map(|m| {
            json!({
                "type": "model",
                "id": m.id,
                "display_name": m.display_name(),
                "created_at": "2025-01-01T00:00:00Z",
            })
        })
        .collect();
    Json(json!({
        "data": data,
        "has_more": false,
        "first_id": data.first().map(|m| m["id"].clone()),
        "last_id": data.last().map(|m| m["id"].clone()),
    }))
    .into_response()
}

async fn fallback(req: axum::extract::Request) -> Response {
    tracing::debug!("proxy: unhandled {} {}", req.method(), req.uri());
    anthropic_error(
        StatusCode::NOT_FOUND,
        "not_found_error",
        format!("{} not supported", req.uri().path()),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn model(id: &str) -> Model {
        serde_json::from_value(json!({"id": id, "vendor": "Anthropic"})).unwrap()
    }

    #[test]
    fn resolves_anthropic_ids_to_copilot_ids() {
        let models = vec![
            model("claude-sonnet-4.5"),
            model("claude-haiku-4.5"),
            model("claude-opus-4.1"),
        ];
        assert_eq!(resolve_model("claude-sonnet-4.5", &models), None);
        assert_eq!(
            resolve_model("claude-sonnet-4-5-20250929", &models).as_deref(),
            Some("claude-sonnet-4.5")
        );
        assert_eq!(
            resolve_model("claude-3-5-haiku-20241022", &models).as_deref(),
            Some("claude-haiku-4.5")
        );
        assert_eq!(
            resolve_model("claude-opus-4-1", &models).as_deref(),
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
        let mut req = json!({"model": "m", "safeguards": {}, "thinking": {"type": "disabled"}, "max_tokens": 1});
        sanitize_messages_request(&mut req);
        assert_eq!(req, json!({"model": "m", "max_tokens": 1}));

        let mut req =
            json!({"foo": 1, "messages": [{"content": [{"cache_hint": 1, "text": "x"}]}]});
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

        let mut req =
            json!({"context_management": {"edits": [{"type": "clear_thinking_20251015"}]}});
        let msg =
            "`clear_thinking_20251015` strategy requires `thinking` to be enabled or adaptive";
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
}
