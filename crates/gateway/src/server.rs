use std::{
    collections::HashMap,
    sync::{Arc, Mutex, PoisonError, RwLock},
};

use anyhow::Result;
use axum::{
    Json, Router,
    body::{Body, Bytes},
    extract::{DefaultBodyLimit, Path, State},
    http::{HeaderMap, HeaderValue, StatusCode, header},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use futures::StreamExt;
use serde_json::{Value, json};
use tokio::net::TcpListener;

use crate::{
    CHAT_PATH, MESSAGES_PATH, RESPONSES_PATH, Upstream, UpstreamCredentials, UpstreamError,
    UpstreamModel, UpstreamReply, responses, translate,
};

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
            .insert(
                id.to_string(),
                Arc::new(UpstreamRegistration {
                    upstream,
                    learned_fixes: Default::default(),
                }),
            );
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

/// A registration owns its repairs. In-flight requests retain the old Arc when
/// a provider is replaced, so late responses cannot affect its replacement.
struct UpstreamRegistration {
    upstream: Arc<dyn Upstream>,
    learned_fixes: Mutex<HashMap<String, Vec<String>>>,
}

struct AppState {
    upstreams: RwLock<HashMap<String, Arc<UpstreamRegistration>>>,
    http: reqwest::Client,
    secret: String,
}

type Shared = Arc<AppState>;

/// The client upstream requests go out on. Upstreams that need their own
/// user agent (Copilot) send it with their credentials.
fn http_client() -> reqwest::Client {
    reqwest::Client::builder()
        .user_agent(concat!("wisp/", env!("CARGO_PKG_VERSION")))
        .connect_timeout(std::time::Duration::from_secs(10))
        .build()
        .unwrap_or_default()
}

/// The largest request the gateway buffers: twice Anthropic's 32 MB cap, so
/// upstreams, not axum's 2 MB default, decide what is too large. Claude Code
/// reports any 413 as images overflowing the 32 MB limit, and its `/compact`
/// sends the whole conversation, so a lower cap here can't be compacted away.
const MAX_REQUEST_BYTES: usize = 64 * 1024 * 1024;

/// Binds the gateway on a random localhost port. Must be called inside a tokio runtime.
pub async fn start() -> Result<ProxyHandle> {
    let secret = format!("zp-{}", uuid::Uuid::new_v4().simple());
    let state = Arc::new(AppState {
        upstreams: Default::default(),
        http: http_client(),
        secret: secret.clone(),
    });
    let app = Router::new()
        .route("/p/{provider}/v1/messages", post(messages))
        .route("/p/{provider}/v1/messages/count_tokens", post(count_tokens))
        .route("/p/{provider}/v1/models", get(models))
        .route("/p/{provider}/v1/responses", post(responses_route))
        .route("/p/{provider}/v1/chat/completions", post(chat))
        .fallback(fallback)
        .layer(DefaultBodyLimit::max(MAX_REQUEST_BYTES))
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
    let Prepared {
        creds,
        models,
        mut req,
        registration,
        upstream,
    } = p;
    let upstream = upstream.as_ref();
    let requested = req["model"].as_str().unwrap_or_default().to_string();
    if let Some(mapped) = upstream.map_model(&requested, &models) {
        tracing::debug!("mapping model {requested} -> {mapped}");
        req["model"] = Value::String(mapped);
    }
    let model = req["model"].as_str().unwrap_or_default().to_string();
    let initiator = initiator(&req);
    let streaming = req["stream"].as_bool().unwrap_or(false);

    if !serves(upstream, &model, &models, MESSAGES_PATH) {
        return chat_completions_fallback(&st, upstream, &creds, req, initiator, streaming, &model)
            .await;
    }

    sanitize_messages_request(&mut req);
    // An upstream that speaks Anthropic but not HTTP+JSON (Bedrock) takes the
    // request from here; it needs none of the repairs below.
    if let Some(resp) = own_reply(upstream, MESSAGES_PATH, &req, streaming, Api::Anthropic).await {
        return resp;
    }

    let mut up = upstream_request(&st, upstream, &creds, MESSAGES_PATH, initiator).header(
        "anthropic-version",
        headers
            .get("anthropic-version")
            .cloned()
            .unwrap_or(HeaderValue::from_static("2023-06-01")),
    );
    if let Some(beta) = headers.get("anthropic-beta") {
        up = up.header("anthropic-beta", beta.clone());
    }
    let explicit_effort = explicit_effort(&headers, &requested, &model);
    let known = registration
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
        let mut learned = registration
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
    let upstream = p.upstream.as_ref();
    let model = p.req["model"].as_str().unwrap_or_default().to_string();
    let initiator = responses_initiator(&p.req);
    if serves(upstream, &model, &p.models, RESPONSES_PATH) {
        return forward_openai(
            &st,
            upstream,
            &p.creds,
            RESPONSES_PATH,
            headers
                .get(agent_core::gateway_headers::EXPLICIT_EFFORT)
                .is_some_and(|v| v == "true"),
            p.req,
            initiator,
        )
        .await;
    }
    let streaming = p.req["stream"].as_bool().unwrap_or(false);
    let (body, ctx) = responses::request_to_chat(&p.req);
    let chat_initiator = initiator;
    // An Anthropic-only upstream (Bedrock) answers the Chat request itself,
    // in Chat format, which the Responses translation below then consumes.
    if let Some(reply) = upstream.send(CHAT_PATH, &body, streaming) {
        return match reply.await {
            Ok(UpstreamReply::Sse(events)) => sse_response(responses::stream_chat_to_responses(
                events.map(Ok::<_, std::convert::Infallible>),
                model,
                ctx,
            )),
            Ok(UpstreamReply::Json(v)) => {
                Json(responses::response_from_chat(&v, &model, &ctx)).into_response()
            }
            Err(e) => {
                tracing::warn!("upstream failed on {CHAT_PATH}: {e:#}");
                reply_error(Api::OpenAi, &e)
            }
        };
    }
    let resp = match upstream_request(&st, upstream, &p.creds, CHAT_PATH, chat_initiator)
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
        p.upstream.as_ref(),
        &p.creds,
        CHAT_PATH,
        headers
            .get(agent_core::gateway_headers::EXPLICIT_EFFORT)
            .is_some_and(|v| v == "true"),
        p.req,
        initiator,
    )
    .await
}

/// Passes an OpenAI-format request through, dropping parameters the upstream
/// rejects and retrying.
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
        Some(u) => u.upstream.models().await.unwrap_or_default(),
        None => Vec::new(),
    };
    let data: Vec<Value> = models
        .iter()
        .filter(|m| m.enabled && m.listed)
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

mod prepare;
use prepare::authorized;
use prepare::explicit_effort;
use prepare::initiator;
use prepare::prepare;
pub use prepare::resolve_claude_model;
use prepare::responses_initiator;
use prepare::serves;
mod forward;
use forward::chat_completions_fallback;
use forward::error_message;
use forward::forward_openai;
use forward::own_reply;
use forward::relay;
use forward::reply_error;
use forward::sse_response;
use forward::upstream_request;
#[cfg(test)]
use forward::{relay_content_type, stream_response};
mod repair;
#[cfg(test)]
pub(crate) use repair::repair_messages_request;
#[cfg(test)]
pub(crate) use repair::repair_openai_request;
use repair::repair_openai_with_effort;
use repair::repair_with_effort;
pub(crate) use repair::sanitize_messages_request;
#[cfg(test)]
mod tests;

use prepare::Prepared;
