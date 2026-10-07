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
}

type Shared = Arc<AppState>;

/// Binds the proxy on a random localhost port. Must be called inside a tokio runtime.
pub async fn start(upstream: Arc<dyn Upstream>) -> Result<ProxyHandle> {
    let secret = format!("zp-{}", uuid::Uuid::new_v4().simple());
    let state = Arc::new(AppState {
        upstream,
        http: copilot_auth::http_client(),
        secret: secret.clone(),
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
    let resp = match up.json(&req).send().await {
        Ok(r) => r,
        Err(e) => {
            return anthropic_error(
                StatusCode::BAD_GATEWAY,
                "api_error",
                format!("upstream: {e}"),
            );
        }
    };
    relay(resp, &model).await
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
}
