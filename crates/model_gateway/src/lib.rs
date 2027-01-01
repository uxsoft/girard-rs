//! Girard's local model gateway.
//!
//! One localhost server, many upstreams: each signed-in provider registers an
//! [`Upstream`] under an id and is served at `/p/<id>/v1/...` in every wire
//! format a harness may speak:
//!
//! * `/v1/messages` — Anthropic Messages (Claude Code).
//! * `/v1/responses` — OpenAI Responses (Codex).
//! * `/v1/chat/completions` — OpenAI Chat Completions (Copilot CLI).
//!
//! A request is passed through when the upstream serves the model in the
//! client's format, and takes the tools that come in it
//! ([`Upstream::functions_only`]). Otherwise it is decoded into the wire-neutral `ir` and
//! encoded in a format the upstream does serve, and the answer comes back
//! the same way (see `wire`). Each format has one codec, so any harness
//! reaches any model in one translation, and a harness speaking a new format
//! needs only a codec for it.
//!
//! Requests are authenticated with a per-launch secret; upstream credentials
//! (refreshed Copilot tokens, API keys) never leave the app.

pub mod ir;
mod server;
mod wire;

use anyhow::Result;
use axum::http::HeaderValue;
use bytes::Bytes;
use futures::{future::BoxFuture, stream::BoxStream};
use serde_json::Value;

pub use server::{
    CallOpts, Client, GatewayHandle, SendError, initiator_of, resolve_claude_model, start,
};
pub use wire::{ClientContext, Codec, EventStream, codec, collect, events_of};

/// Endpoint paths, relative to [`UpstreamCredentials::api_base`].
pub const MESSAGES_PATH: &str = "/v1/messages";
pub const CHAT_PATH: &str = "/chat/completions";
pub const RESPONSES_PATH: &str = "/responses";

/// Where to send upstream requests and how to authenticate them.
#[derive(Clone, Debug)]
pub struct UpstreamCredentials {
    pub api_base: String,
    pub headers: Vec<(String, String)>,
}

/// A model an upstream serves, as far as the gateway needs to know it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct UpstreamModel {
    pub id: String,
    /// Shown to clients that list models; the id when empty.
    pub name: String,
    pub vendor: String,
    /// The endpoint paths (the `*_PATH` constants) it is served on; empty
    /// when the upstream doesn't say.
    pub endpoints: Vec<String>,
    /// The upstream offers it for use (Copilot lists models an account's
    /// policy has turned off).
    pub enabled: bool,
    /// Offered in model lists, rather than only reachable by id.
    pub listed: bool,
}

impl UpstreamModel {
    /// An enabled, listed model served on `endpoints`.
    pub fn new(id: impl Into<String>, endpoints: &[&str]) -> Self {
        let id = id.into();
        Self {
            vendor: id.split('/').next().unwrap_or_default().to_string(),
            name: id.clone(),
            id,
            endpoints: endpoints.iter().map(|e| e.to_string()).collect(),
            enabled: true,
            listed: true,
        }
    }

    pub fn display_name(&self) -> &str {
        if self.name.is_empty() {
            &self.id
        } else {
            &self.name
        }
    }
}

/// A reply an upstream produced itself, in the wire format of the path it
/// was asked for (see [`Upstream::send`]).
pub enum UpstreamReply {
    /// A complete body, for a non-streaming request.
    Json(Value),
    /// Server-sent events, already framed.
    Sse(BoxStream<'static, Bytes>),
}

/// A failure an upstream answering requests itself (see [`Upstream::send`])
/// attaches to its error, so the client sees the HTTP status the upstream
/// meant rather than a blanket 502: a harness retries a 5xx, but should not
/// retry an invalid request, and should report a rate limit as one.
#[derive(Debug, thiserror::Error)]
#[error("{message}")]
pub struct UpstreamError {
    pub status: u16,
    pub message: String,
}

/// The Anthropic error `type` for an HTTP status; OpenAI clients go by the
/// status and take the same names.
pub fn error_type(status: u16) -> &'static str {
    match status {
        400 => "invalid_request_error",
        401 => "authentication_error",
        403 => "permission_error",
        404 => "not_found_error",
        413 => "request_too_large",
        429 => "rate_limit_error",
        503 | 529 => "overloaded_error",
        _ => "api_error",
    }
}

/// The `anthropic-beta` values a client asked for, read from its headers only
/// when an upstream answering for itself wants them (see [`Upstream::send`]).
#[derive(Clone, Copy, Default)]
pub struct ClientBetas<'a>(&'a [(&'static str, HeaderValue)]);

impl<'a> ClientBetas<'a> {
    pub(crate) fn new(headers: &'a [(&'static str, HeaderValue)]) -> Self {
        Self(headers)
    }

    pub fn iter(self) -> impl Iterator<Item = &'a str> {
        self.0
            .iter()
            .filter(|(name, _)| *name == "anthropic-beta")
            .filter_map(|(_, value)| value.to_str().ok())
            .flat_map(|value| value.split(','))
            .map(str::trim)
            .filter(|beta| !beta.is_empty())
    }
}

/// Something that can produce fresh upstream credentials and model metadata.
/// The provided methods describe a plain OpenAI-compatible API; providers
/// with their own conventions (GitHub Copilot) override them.
pub trait Upstream: Send + Sync + 'static {
    fn credentials(&self) -> BoxFuture<'_, Result<UpstreamCredentials>>;
    fn models(&self) -> BoxFuture<'_, Result<Vec<UpstreamModel>>>;

    /// Sends the request itself, for upstreams that are not a plain HTTP+JSON
    /// endpoint: Bedrock signs each request, puts the model in the URL and
    /// frames its own stream. `None` — the default — leaves the gateway to
    /// POST `body` to `{api_base}{path}` as usual. An HTTP upstream gets
    /// `client_betas` as a header.
    fn send(
        &self,
        path: &str,
        body: &Value,
        streaming: bool,
        client_betas: ClientBetas<'_>,
    ) -> Option<BoxFuture<'_, Result<UpstreamReply>>> {
        let _ = (path, body, streaming, client_betas);
        None
    }

    /// Whether the upstream reviews Claude Code's auto mode tool calls for
    /// `model` when a request asks with `safeguards`. Only one that does gets
    /// the field: the others fail a request over it, each in its own words,
    /// and a client may send it whatever it was launched with.
    fn answers_safeguards(&self, model: &str) -> bool {
        let _ = model;
        false
    }

    /// The upstream refused `safeguards` (or their beta) for `model` and
    /// answered once they were left off: from now on it should say it
    /// doesn't answer them for `model`, for a while at least. Only called on
    /// an upstream that [`Self::answers_safeguards`] for `model`.
    fn refused_safeguards(&self, model: &str) {
        let _ = model;
    }

    /// Extra headers for a request, given whether the user (`"user"`) or
    /// the agent (`"agent"`) initiated it.
    fn request_headers(&self, initiator: &str) -> Vec<(String, String)> {
        let _ = initiator;
        Vec::new()
    }

    /// Changes a request for `path` to what an HTTP upstream takes, such as
    /// leaving out a field it always refuses.
    fn adapt_request(&self, path: &str, body: &mut Value) {
        let _ = (path, body);
    }

    /// The only tools it takes on Responses are functions (and its own web
    /// search): Codex's `custom` and `namespace` tools are turned into
    /// functions, and the calls to them back.
    fn functions_only(&self) -> bool {
        false
    }

    /// The upstream answered 401 to `creds`. True when it can give others,
    /// which [`Self::credentials`] is then asked for.
    fn credentials_refused<'a>(&'a self, creds: &'a UpstreamCredentials) -> BoxFuture<'a, bool> {
        let _ = creds;
        Box::pin(async { false })
    }

    /// Gets `model` ready before a request for it is sent, when the
    /// upstream has something to do first; an error is the client's answer.
    /// Ollama makes the copy of the model with its full context window here.
    fn prepare(&self, model: &str) -> Option<BoxFuture<'_, Result<()>>> {
        let _ = model;
        None
    }

    /// The upstream's id for a model a client asked for by another name.
    fn map_model(&self, requested: &str, models: &[UpstreamModel]) -> Option<String> {
        let _ = (requested, models);
        None
    }

    /// Whether a model whose endpoints aren't listed is served on `path`.
    fn serves_unlisted(&self, path: &str) -> bool {
        path == CHAT_PATH
    }
}

/// [`Upstream`] for an OpenAI-compatible endpoint (OpenRouter, a local
/// server, ...), serving the models its provider listed.
pub struct OpenAiUpstream {
    api_base: String,
    api_key: String,
    models: Vec<UpstreamModel>,
}

impl OpenAiUpstream {
    /// `api_base` is the URL the API paths hang off, e.g. `https://openrouter.ai/api/v1`.
    pub fn new(api_base: &str, api_key: &str, models: Vec<UpstreamModel>) -> Self {
        Self {
            api_base: api_base.trim_end_matches('/').to_string(),
            api_key: api_key.to_string(),
            models,
        }
    }
}

impl Upstream for OpenAiUpstream {
    fn credentials(&self) -> BoxFuture<'_, Result<UpstreamCredentials>> {
        Box::pin(async move {
            let mut headers = Vec::new();
            if !self.api_key.is_empty() {
                headers.push((
                    "authorization".to_string(),
                    format!("Bearer {}", self.api_key),
                ));
            }
            Ok(UpstreamCredentials {
                api_base: self.api_base.clone(),
                headers,
            })
        })
    }

    fn models(&self) -> BoxFuture<'_, Result<Vec<UpstreamModel>>> {
        Box::pin(async move { Ok(self.models.clone()) })
    }
}
