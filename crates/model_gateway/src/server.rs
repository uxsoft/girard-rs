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

use agent_core::WireApi;

#[cfg(test)]
use crate::{CHAT_PATH, MESSAGES_PATH, RESPONSES_PATH};
use crate::{
    Upstream, UpstreamCredentials, UpstreamError, UpstreamModel, UpstreamReply, wire::codec,
};

/// A running gateway. Dropping it shuts the server down.
pub struct GatewayHandle {
    pub base_url: String,
    pub secret: String,
    state: Shared,
    task: tokio::task::JoinHandle<()>,
}

impl GatewayHandle {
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

impl Drop for GatewayHandle {
    fn drop(&mut self) {
        self.task.abort();
    }
}

/// A registration owns its repairs. In-flight requests retain the old Arc when
/// a provider is replaced, so late responses cannot affect its replacement.
struct UpstreamRegistration {
    upstream: Arc<dyn Upstream>,
    /// Upstream errors a model's requests were repaired after, by wire.
    learned_fixes: Mutex<HashMap<(WireApi, String), Vec<String>>>,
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
    agent_core::http::streaming_client()
}

/// The largest request the gateway buffers: twice Anthropic's 32 MB cap, so
/// upstreams, not axum's 2 MB default, decide what is too large. Claude Code
/// reports any 413 as images overflowing the 32 MB limit, and its `/compact`
/// sends the whole conversation, so a lower cap here can't be compacted away.
const MAX_REQUEST_BYTES: usize = 64 * 1024 * 1024;

/// Binds the gateway on a random localhost port. Must be called inside a tokio runtime.
pub async fn start() -> Result<GatewayHandle> {
    let secret = format!("girard-{}", uuid::Uuid::new_v4().simple());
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
    Ok(GatewayHandle {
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

/// The error shape a client of `wire` expects.
fn api_of(wire: WireApi) -> Api {
    match wire {
        WireApi::Messages => Api::Anthropic,
        WireApi::Responses | WireApi::ChatCompletions => Api::OpenAi,
    }
}

async fn messages(
    State(st): State<Shared>,
    Path(provider): Path<String>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    serve(st, WireApi::Messages, &provider, &headers, &body).await
}

async fn responses_route(
    State(st): State<Shared>,
    Path(provider): Path<String>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    serve(st, WireApi::Responses, &provider, &headers, &body).await
}

async fn chat(
    State(st): State<Shared>,
    Path(provider): Path<String>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    serve(st, WireApi::ChatCompletions, &provider, &headers, &body).await
}

/// Answers a `client`-format request from `provider`: passed through when
/// the upstream serves the model in that format, translated otherwise.
async fn serve(
    st: Shared,
    client: WireApi,
    provider: &str,
    headers: &HeaderMap,
    body: &[u8],
) -> Response {
    let api = api_of(client);
    let Prepared {
        registration,
        upstream,
        creds,
        models,
        mut req,
    } = match prepare(&st, api, provider, headers, body).await {
        Ok(p) => p,
        Err(r) => return r,
    };
    let requested = req["model"].as_str().unwrap_or_default().to_string();
    if let Some(preparing) = upstream.prepare(&requested)
        && let Err(e) = preparing.await
    {
        tracing::warn!("preparing {requested} failed: {e:#}");
        // Not a 5xx, which harnesses retry for minutes: it won't fix itself
        // until the user acts on what it says.
        return api_error(
            api,
            StatusCode::BAD_REQUEST,
            "invalid_request_error",
            format!("{e:#}"),
        );
    }
    if let Some(mapped) = upstream.map_model(&requested, &models) {
        tracing::debug!("mapping model {requested} -> {mapped}");
        req["model"] = Value::String(mapped);
    }
    let model = req["model"].as_str().unwrap_or_default().to_string();
    let explicit_effort = match client {
        WireApi::Messages => explicit_effort(headers, &requested, &model),
        _ => headers
            .get(agent_core::gateway_headers::EXPLICIT_EFFORT)
            .is_some_and(|v| v == "true"),
    };
    let wire = upstream_wire(upstream.as_ref(), client, &model, &models);
    let target = Target {
        st: &st,
        registration: &registration,
        upstream: upstream.as_ref(),
        creds: &creds,
        initiator: match (declared_initiator(headers), client) {
            (Some(declared), _) => declared,
            (None, WireApi::Responses) => responses_initiator(&req),
            (None, _) => initiator(&req),
        },
        explicit_effort,
        model: &model,
        requested: &requested,
        api,
    };
    let streaming = req["stream"].as_bool().unwrap_or(false);
    let rewritten = wire == WireApi::Responses && upstream.functions_only();
    if wire == client && !rewritten {
        passthrough(&target, wire, headers, req, streaming).await
    } else {
        tracing::debug!("translating {client:?} to {wire:?} for {model}");
        translated(&target, client, wire, req, streaming).await
    }
}

/// The initiator a Girard client declared with
/// [`agent_core::gateway_headers::INITIATOR`]; anything but `agent` or
/// `user` is ignored.
fn declared_initiator(headers: &HeaderMap) -> Option<&'static str> {
    match headers
        .get(agent_core::gateway_headers::INITIATOR)?
        .to_str()
        .ok()?
    {
        "agent" => Some("agent"),
        "user" => Some("user"),
        _ => None,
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

mod prepare;
use prepare::authorized;
use prepare::explicit_effort;
use prepare::initiator;
use prepare::prepare;
pub use prepare::resolve_claude_model;
use prepare::responses_initiator;
use prepare::upstream_wire;
mod client;
pub use client::{CallOpts, Client, SendError, initiator_of};
mod forward;
use forward::Target;
use forward::passthrough;
use forward::translated;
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
