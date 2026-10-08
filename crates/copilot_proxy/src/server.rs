use std::{
    collections::HashMap,
    sync::{Arc, Mutex, PoisonError, RwLock},
};

use anyhow::Result;
use axum::{
    Json, Router,
    body::{Body, Bytes},
    extract::{Path, State},
    http::{HeaderMap, HeaderValue, StatusCode, header},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use futures::StreamExt;
use serde_json::{Value, json};
use tokio::net::TcpListener;

use crate::{
    CHAT_PATH, Flavor, MESSAGES_PATH, RESPONSES_PATH, Upstream, UpstreamCredentials, responses,
    translate,
};
use copilot_auth::Model;

/// A running gateway. Dropping it shuts the server down.
pub struct ProxyHandle {
    pub base_url: String,
    pub secret: String,
    state: Shared,
    task: tokio::task::JoinHandle<()>,
}

impl ProxyHandle {
    /// Serves `upstream` under `/p/<id>/`, replacing any previous one.
    pub fn set_upstream(&self, id: &str, upstream: Arc<dyn Upstream>) {
        self.state
            .upstreams
            .write()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(id.to_string(), upstream);
    }

    pub fn remove_upstream(&self, id: &str) {
        self.state
            .upstreams
            .write()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(id);
    }

    pub fn has_upstream(&self, id: &str) -> bool {
        self.state
            .upstreams
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .contains_key(id)
    }

    /// Anthropic-style base URL for provider `id` (clients append `/v1/messages`).
    pub fn anthropic_base(&self, id: &str) -> String {
        format!("{}/p/{id}", self.base_url)
    }

    /// OpenAI-style base URL for provider `id` (clients append `/responses`, ...).
    pub fn openai_base(&self, id: &str) -> String {
        format!("{}/p/{id}/v1", self.base_url)
    }
}

impl Drop for ProxyHandle {
    fn drop(&mut self) {
        self.task.abort();
    }
}

struct AppState {
    upstreams: RwLock<HashMap<String, Arc<dyn Upstream>>>,
    http: reqwest::Client,
    secret: String,
    /// Upstream 400 messages already repaired, per model, replayed on later requests.
    learned_fixes: Mutex<HashMap<String, Vec<String>>>,
}

type Shared = Arc<AppState>;

/// Binds the gateway on a random localhost port. Must be called inside a tokio runtime.
pub async fn start() -> Result<ProxyHandle> {
    let secret = format!("zp-{}", uuid::Uuid::new_v4().simple());
    let state = Arc::new(AppState {
        upstreams: Default::default(),
        http: copilot_auth::http_client(),
        secret: secret.clone(),
        learned_fixes: Default::default(),
    });
    let app = Router::new()
        .route("/p/{provider}/v1/messages", post(messages))
        .route("/p/{provider}/v1/messages/count_tokens", post(count_tokens))
        .route("/p/{provider}/v1/models", get(models))
        .route("/p/{provider}/v1/responses", post(responses_route))
        .route("/p/{provider}/v1/chat/completions", post(chat))
        .fallback(fallback)
        .with_state(state.clone());
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    let task = tokio::spawn(async move {
        if let Err(e) = axum::serve(listener, app).await {
            tracing::error!("gateway stopped: {e}");
        }
    });
    tracing::info!("model gateway listening on http://{addr}");
    Ok(ProxyHandle {
        base_url: format!("http://{addr}"),
        secret,
        state,
        task,
    })
}

/// Which API's error shape the client expects.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Api {
    Anthropic,
    OpenAi,
}

fn api_error(api: Api, status: StatusCode, kind: &str, message: impl Into<String>) -> Response {
    let message = message.into();
    let body = match api {
        Api::Anthropic => json!({ "type": "error", "error": { "type": kind, "message": message } }),
        Api::OpenAi => json!({ "error": { "type": kind, "message": message, "code": null } }),
    };
    (status, Json(body)).into_response()
}

fn anthropic_error(status: StatusCode, kind: &str, message: impl Into<String>) -> Response {
    api_error(Api::Anthropic, status, kind, message)
}

fn authorized(st: &AppState, headers: &HeaderMap) -> bool {
    let bearer = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "));
    let api_key = headers.get("x-api-key").and_then(|v| v.to_str().ok());
    bearer == Some(st.secret.as_str()) || api_key == Some(st.secret.as_str())
}

/// The upstream, its credentials, its models and the parsed request body.
struct Prepared {
    upstream: Arc<dyn Upstream>,
    creds: UpstreamCredentials,
    models: Vec<Model>,
    req: Value,
}

/// Checks the request; `Err` is the error response to send back.
#[allow(clippy::result_large_err)]
async fn prepare(
    st: &AppState,
    api: Api,
    provider: &str,
    headers: &HeaderMap,
    body: &[u8],
) -> Result<Prepared, Response> {
    if !authorized(st, headers) {
        return Err(api_error(
            api,
            StatusCode::UNAUTHORIZED,
            "authentication_error",
            "bad gateway secret",
        ));
    }
    let upstream = st
        .upstreams
        .read()
        .unwrap_or_else(PoisonError::into_inner)
        .get(provider)
        .cloned();
    let Some(upstream) = upstream else {
        return Err(api_error(
            api,
            StatusCode::NOT_FOUND,
            "not_found_error",
            format!("provider {provider} is not signed in"),
        ));
    };
    let req: Value = serde_json::from_slice(body).map_err(|e| {
        api_error(
            api,
            StatusCode::BAD_REQUEST,
            "invalid_request_error",
            e.to_string(),
        )
    })?;
    let creds = upstream.credentials().await.map_err(|e| {
        api_error(
            api,
            StatusCode::UNAUTHORIZED,
            "authentication_error",
            format!("{e:#}"),
        )
    })?;
    let models = upstream.models().await.unwrap_or_else(|e| {
        tracing::warn!("could not list models for {provider}: {e:#}");
        Vec::new()
    });
    Ok(Prepared {
        upstream,
        creds,
        models,
        req,
    })
}

/// Copilot bills a premium request only for user-initiated turns; follow-up
/// turns that merely carry tool results are agent-initiated.
fn initiator(req: &Value) -> &'static str {
    let last = req["messages"].as_array().and_then(|m| m.last());
    let Some(last) = last else { return "user" };
    if last["role"] == "tool" {
        return "agent";
    }
    if last["role"] != "user" {
        return "agent";
    }
    match &last["content"] {
        Value::Array(blocks) if blocks.iter().any(|b| b["type"] == "tool_result") => "agent",
        _ => "user",
    }
}

/// [`initiator`] for an OpenAI Responses request.
fn responses_initiator(req: &Value) -> &'static str {
    let Some(last) = req["input"].as_array().and_then(|i| i.last()) else {
        return "user";
    };
    match last["type"].as_str() {
        Some("message") | None if last["role"] == "user" => "user",
        _ => "agent",
    }
}

/// Maps whatever model id Claude Code sends (Anthropic-style ids such as
/// `claude-sonnet-4-5-20250929`, aliases, or Copilot ids) to a Copilot model id.
pub(crate) fn resolve_model(requested: &str, models: &[Model]) -> Option<String> {
    if models.iter().any(|m| m.id == requested) {
        return None;
    }
    let claude: Vec<&Model> = models.iter().filter(|m| m.is_claude()).collect();
    let claude_like = ["claude", "opus", "sonnet", "haiku"]
        .iter()
        .any(|f| requested.contains(f));
    if claude.is_empty() || !claude_like {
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

/// Whether the upstream serves `model` on `path` natively.
fn serves(flavor: Flavor, model: &str, models: &[Model], path: &str) -> bool {
    match models.iter().find(|m| m.id == model) {
        Some(m) if !m.supported_endpoints.is_empty() => {
            m.supported_endpoints.iter().any(|e| e == path)
        }
        // Copilot lists endpoints for every model it can route; assume the
        // native API for unknown models there, Chat Completions elsewhere.
        _ => match flavor {
            Flavor::Copilot => path != CHAT_PATH,
            Flavor::OpenAi => path == CHAT_PATH,
        },
    }
}

fn upstream_request(
    st: &AppState,
    flavor: Flavor,
    creds: &UpstreamCredentials,
    path: &str,
    initiator: &str,
) -> reqwest::RequestBuilder {
    let mut req = st.http.post(format!("{}{}", creds.api_base, path));
    for (k, v) in &creds.headers {
        req = req.header(k.as_str(), v.as_str());
    }
    if flavor == Flavor::Copilot {
        req = req
            .header("x-initiator", initiator)
            .header("openai-intent", "conversation-agent")
            .header("x-request-id", uuid::Uuid::new_v4().to_string());
    }
    req
}

async fn messages(
    State(st): State<Shared>,
    Path(provider): Path<String>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let p = match prepare(&st, Api::Anthropic, &provider, &headers, &body).await {
        Ok(p) => p,
        Err(r) => return r,
    };
    let flavor = p.upstream.flavor();
    let Prepared {
        creds,
        models,
        mut req,
        ..
    } = p;
    let requested = req["model"].as_str().unwrap_or_default().to_string();
    if flavor == Flavor::Copilot
        && let Some(mapped) = resolve_model(&requested, &models)
    {
        tracing::debug!("mapping model {requested} -> {mapped}");
        req["model"] = Value::String(mapped);
    }
    let model = req["model"].as_str().unwrap_or_default().to_string();
    let initiator = initiator(&req);
    let streaming = req["stream"].as_bool().unwrap_or(false);

    if !serves(flavor, &model, &models, MESSAGES_PATH) {
        return chat_completions_fallback(&st, flavor, &creds, req, initiator, streaming, &model)
            .await;
    }

    let mut up = upstream_request(&st, flavor, &creds, MESSAGES_PATH, initiator).header(
        "anthropic-version",
        headers
            .get("anthropic-version")
            .cloned()
            .unwrap_or(HeaderValue::from_static("2023-06-01")),
    );
    if let Some(beta) = headers.get("anthropic-beta") {
        up = up.header("anthropic-beta", beta.clone());
    }
    let explicit_effort = headers
        .get("x-wisp-explicit-effort")
        .is_some_and(|v| v == "true");
    sanitize_messages_request(&mut req);
    let known = st
        .learned_fixes
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .get(&model)
        .cloned();
    for msg in known.iter().flatten() {
        repair_with_effort(&mut req, msg, explicit_effort);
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
            return relay(resp, &model, Api::Anthropic).await;
        }
        let text = resp.text().await.unwrap_or_default();
        let message = error_message(&text);
        if !repair_with_effort(&mut req, &message, explicit_effort) {
            tracing::warn!("upstream 400 for model {model}: {text}");
            return match serde_json::from_str::<Value>(&text) {
                Ok(v) if v["type"] == "error" => (StatusCode::BAD_REQUEST, Json(v)).into_response(),
                _ => anthropic_error(StatusCode::BAD_REQUEST, "invalid_request_error", text),
            };
        }
        tracing::info!("retrying {model} after upstream rejected request: {message}");
        let mut learned = st
            .learned_fixes
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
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

fn error_message(text: &str) -> String {
    serde_json::from_str::<Value>(text)
        .ok()
        .and_then(|v| v["error"]["message"].as_str().map(str::to_string))
        .unwrap_or_else(|| text.to_string())
}

async fn responses_route(
    State(st): State<Shared>,
    Path(provider): Path<String>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let p = match prepare(&st, Api::OpenAi, &provider, &headers, &body).await {
        Ok(p) => p,
        Err(r) => return r,
    };
    let flavor = p.upstream.flavor();
    let model = p.req["model"].as_str().unwrap_or_default().to_string();
    let initiator = responses_initiator(&p.req);
    if serves(flavor, &model, &p.models, RESPONSES_PATH) {
        return forward_openai(
            &st,
            flavor,
            &p.creds,
            RESPONSES_PATH,
            headers
                .get("x-wisp-explicit-effort")
                .is_some_and(|v| v == "true"),
            p.req,
            initiator,
        )
        .await;
    }
    let streaming = p.req["stream"].as_bool().unwrap_or(false);
    let (body, ctx) = responses::request_to_chat(&p.req);
    let chat_initiator = initiator;
    let resp = match upstream_request(&st, flavor, &p.creds, CHAT_PATH, chat_initiator)
        .json(&body)
        .send()
        .await
    {
        Ok(r) => r,
        Err(e) => {
            return api_error(
                Api::OpenAi,
                StatusCode::BAD_GATEWAY,
                "api_error",
                format!("upstream: {e}"),
            );
        }
    };
    if !resp.status().is_success() {
        return relay(resp, &model, Api::OpenAi).await;
    }
    if streaming {
        let events = responses::stream_chat_to_responses(resp.bytes_stream(), model, ctx);
        sse_response(events)
    } else {
        match resp.json::<Value>().await {
            Ok(v) => Json(responses::response_from_chat(&v, &model, &ctx)).into_response(),
            Err(e) => api_error(
                Api::OpenAi,
                StatusCode::BAD_GATEWAY,
                "api_error",
                e.to_string(),
            ),
        }
    }
}

async fn chat(
    State(st): State<Shared>,
    Path(provider): Path<String>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let p = match prepare(&st, Api::OpenAi, &provider, &headers, &body).await {
        Ok(p) => p,
        Err(r) => return r,
    };
    let initiator = initiator(&p.req);
    forward_openai(
        &st,
        p.upstream.flavor(),
        &p.creds,
        CHAT_PATH,
        headers
            .get("x-wisp-explicit-effort")
            .is_some_and(|v| v == "true"),
        p.req,
        initiator,
    )
    .await
}

/// Passes an OpenAI-format request through, dropping parameters the upstream
/// rejects and retrying.
async fn forward_openai(
    st: &AppState,
    flavor: Flavor,
    creds: &UpstreamCredentials,
    path: &str,
    explicit_effort: bool,
    mut req: Value,
    initiator: &str,
) -> Response {
    let model = req["model"].as_str().unwrap_or_default().to_string();
    for attempt in 0..5 {
        let resp = match upstream_request(st, flavor, creds, path, initiator)
            .json(&req)
            .send()
            .await
        {
            Ok(r) => r,
            Err(e) => {
                return api_error(
                    Api::OpenAi,
                    StatusCode::BAD_GATEWAY,
                    "api_error",
                    format!("upstream: {e}"),
                );
            }
        };
        if resp.status() != reqwest::StatusCode::BAD_REQUEST || attempt == 4 {
            return relay(resp, &model, Api::OpenAi).await;
        }
        let text = resp.text().await.unwrap_or_default();
        let message = error_message(&text);
        if !repair_openai_with_effort(&mut req, &message, explicit_effort) {
            tracing::warn!("upstream 400 for model {model}: {text}");
            return match serde_json::from_str::<Value>(&text) {
                Ok(v) if v["error"].is_object() => {
                    (StatusCode::BAD_REQUEST, Json(v)).into_response()
                }
                _ => api_error(
                    Api::OpenAi,
                    StatusCode::BAD_REQUEST,
                    "invalid_request_error",
                    text,
                ),
            };
        }
        tracing::info!("retrying {model} after upstream rejected request: {message}");
    }
    api_error(
        Api::OpenAi,
        StatusCode::BAD_GATEWAY,
        "api_error",
        "upstream request could not be retried",
    )
}

/// Drops the parameter an OpenAI-style 400 complains about. Returns false when
/// the error isn't about an unsupported parameter.
fn repair_openai_with_effort(req: &mut Value, message: &str, explicit: bool) -> bool {
    let mut candidate = req.clone();
    if !repair_openai_request(&mut candidate, message) {
        return false;
    }
    if explicit
        && (candidate["reasoning"]["effort"] != req["reasoning"]["effort"]
            || candidate["reasoning_effort"] != req["reasoning_effort"])
    {
        return false;
    }
    *req = candidate;
    true
}

pub(crate) fn repair_openai_request(req: &mut Value, message: &str) -> bool {
    if let Some(path) = message.strip_suffix(": Extra inputs are not permitted") {
        let path: Vec<&str> = path.trim().split('.').collect();
        return remove_path(req, &path);
    }
    let lower = message.to_ascii_lowercase();
    let about_param = [
        "unsupported parameter",
        "unknown parameter",
        "unrecognized request argument",
        "not supported",
    ]
    .iter()
    .any(|p| lower.contains(p));
    if !about_param {
        return false;
    }
    let Some(name) = quoted(message) else {
        return false;
    };
    let path: Vec<&str> = name.split('.').collect();
    remove_path(req, &path)
}

/// The first `'...'`, `"..."` or `` `...` `` quoted word in `s`.
fn quoted(s: &str) -> Option<&str> {
    let start = s.find(['\'', '"', '`'])?;
    let q = s[start..].chars().next()?;
    let rest = &s[start + 1..];
    let end = rest.find(q)?;
    Some(&rest[..end]).filter(|n| !n.is_empty() && !n.contains(' '))
}

fn sse_response(events: impl futures::Stream<Item = Bytes> + Send + 'static) -> Response {
    stream_response(
        StatusCode::OK,
        HeaderValue::from_static("text/event-stream"),
        Body::from_stream(events.map(Ok::<_, std::convert::Infallible>)),
    )
}

/// An uncached streaming response; built directly so it cannot fail.
fn stream_response(status: StatusCode, content_type: HeaderValue, body: Body) -> Response {
    let mut response = Response::new(body);
    *response.status_mut() = status;
    let headers = response.headers_mut();
    headers.insert(header::CONTENT_TYPE, content_type);
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-cache"));
    response
}

/// Upstream's content type if it is a valid header value, else JSON.
fn relay_content_type(upstream: Option<&[u8]>) -> HeaderValue {
    upstream
        .and_then(|v| HeaderValue::from_bytes(v).ok())
        .unwrap_or_else(|| HeaderValue::from_static("application/json"))
}

async fn relay(resp: reqwest::Response, model: &str, api: Api) -> Response {
    let status = StatusCode::from_u16(resp.status().as_u16()).unwrap_or(StatusCode::BAD_GATEWAY);
    if !status.is_success() {
        let text = resp.text().await.unwrap_or_default();
        tracing::warn!("upstream {status} for model {model}: {text}");
        return match (api, serde_json::from_str::<Value>(&text)) {
            (Api::Anthropic, Ok(v)) if v["type"] == "error" => (status, Json(v)).into_response(),
            (Api::OpenAi, Ok(v)) if v["error"].is_object() => (status, Json(v)).into_response(),
            _ => api_error(api, status, "api_error", format!("upstream error: {text}")),
        };
    }
    // reqwest and axum may link different `http` versions; go through bytes.
    let content_type = relay_content_type(
        resp.headers()
            .get(reqwest::header::CONTENT_TYPE)
            .map(|v| v.as_bytes()),
    );
    stream_response(status, content_type, Body::from_stream(resp.bytes_stream()))
}

async fn chat_completions_fallback(
    st: &AppState,
    flavor: Flavor,
    creds: &UpstreamCredentials,
    req: Value,
    initiator: &str,
    streaming: bool,
    model: &str,
) -> Response {
    let body = translate::request_to_openai(&req);
    let resp = match upstream_request(st, flavor, creds, CHAT_PATH, initiator)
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
        return relay(resp, model, Api::Anthropic).await;
    }
    if streaming {
        sse_response(translate::stream_openai_to_anthropic(
            resp.bytes_stream(),
            model.to_string(),
        ))
    } else {
        match resp.json::<Value>().await {
            Ok(v) => Json(translate::response_from_openai(&v, model)).into_response(),
            Err(e) => anthropic_error(StatusCode::BAD_GATEWAY, "api_error", e.to_string()),
        }
    }
}

async fn count_tokens(
    State(st): State<Shared>,
    Path(_provider): Path<String>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if !authorized(&st, &headers) {
        return anthropic_error(
            StatusCode::UNAUTHORIZED,
            "authentication_error",
            "bad gateway secret",
        );
    }
    // Upstreams don't expose token counting; a rough estimate is enough for
    // Claude Code's context-usage heuristics.
    let estimate = (body.len() / 4).max(1);
    Json(json!({ "input_tokens": estimate })).into_response()
}

/// Model list in a shape both Anthropic and OpenAI clients accept.
async fn models(
    State(st): State<Shared>,
    Path(provider): Path<String>,
    headers: HeaderMap,
) -> Response {
    if !authorized(&st, &headers) {
        return anthropic_error(
            StatusCode::UNAUTHORIZED,
            "authentication_error",
            "bad gateway secret",
        );
    }
    let upstream = st
        .upstreams
        .read()
        .unwrap_or_else(PoisonError::into_inner)
        .get(&provider)
        .cloned();
    let models = match upstream {
        Some(u) => u.models().await.unwrap_or_default(),
        None => Vec::new(),
    };
    let data: Vec<Value> = models
        .iter()
        .filter(|m| m.is_enabled() && m.model_picker_enabled)
        .map(|m| {
            json!({
                "type": "model",
                "object": "model",
                "id": m.id,
                "display_name": m.display_name(),
                "created_at": "2025-01-01T00:00:00Z",
                "owned_by": m.vendor,
            })
        })
        .collect();
    Json(json!({
        "object": "list",
        "data": data,
        "has_more": false,
        "first_id": data.first().map(|m| m["id"].clone()),
        "last_id": data.last().map(|m| m["id"].clone()),
    }))
    .into_response()
}

async fn fallback(req: axum::extract::Request) -> Response {
    tracing::debug!("gateway: unhandled {} {}", req.method(), req.uri());
    anthropic_error(
        StatusCode::NOT_FOUND,
        "not_found_error",
        format!("{} not supported", req.uri().path()),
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
fn repair_with_effort(req: &mut Value, message: &str, explicit: bool) -> bool {
    let mut candidate = req.clone();
    if !repair_messages_request(&mut candidate, message) {
        return false;
    }
    if explicit && candidate["output_config"]["effort"] != req["output_config"]["effort"] {
        return false;
    }
    *req = candidate;
    true
}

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

#[cfg(test)]
mod tests {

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

    fn model(id: &str) -> Model {
        serde_json::from_value(json!({"id": id, "vendor": "Anthropic"})).unwrap()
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
