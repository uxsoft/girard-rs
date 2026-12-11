//! The gateway without HTTP in front: an in-process harness hands it an
//! [`ir::Request`] and gets the answer's [`ir::Event`]s back. It goes the same
//! way a translated request does — the upstream's richest wire, its learned
//! repairs, its retries — so the harness reaches every provider the gateway
//! serves.

use super::*;
use crate::{
    ir,
    wire::{self, ByteStream, EventStream},
};

/// A handle on a running gateway's upstreams, for in-process callers.
#[derive(Clone)]
pub struct Client {
    pub(super) state: Shared,
}

/// How a call was asked for.
#[derive(Clone, Debug, Default)]
pub struct CallOpts {
    /// The reasoning effort is the user's explicit choice: no repair may
    /// drop it.
    pub explicit_effort: bool,
    /// Who began the request, for upstreams that bill per user turn
    /// (Copilot); worked out from the request when `None`.
    pub initiator: Option<&'static str>,
}

/// Why a call failed, with the HTTP status the upstream (or the gateway)
/// answered.
#[derive(Clone, Debug, PartialEq)]
pub struct SendError {
    pub status: u16,
    pub message: String,
}

impl std::fmt::Display for SendError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} ({})", self.message, self.status)
    }
}

impl std::error::Error for SendError {}

impl SendError {
    fn new(status: u16, message: impl Into<String>) -> Self {
        Self {
            status,
            message: message.into(),
        }
    }

    /// The error an error response carries.
    async fn of(resp: Response) -> Self {
        let status = resp.status().as_u16();
        let bytes = axum::body::to_bytes(resp.into_body(), 1 << 20)
            .await
            .unwrap_or_default();
        let text = String::from_utf8_lossy(&bytes);
        let message = forward::error_message(&text);
        // The gateway's own wrapping of an upstream's text.
        let message = message
            .strip_prefix("upstream error: ")
            .map(forward::error_message)
            .unwrap_or(message);
        Self::new(status, message)
    }
}

/// Who began `req`: the agent when its last message carries only tool
/// results, else the user.
pub fn initiator_of(req: &ir::Request) -> &'static str {
    match req.messages.last() {
        Some(last) if last.role == ir::Role::User => {
            if last
                .parts
                .iter()
                .any(|p| matches!(p, ir::Part::ToolResult { .. }))
            {
                "agent"
            } else {
                "user"
            }
        }
        Some(_) => "agent",
        None => "user",
    }
}

impl Client {
    /// Whether provider `id` is registered.
    pub fn has_provider(&self, id: &str) -> bool {
        self.registration(id).is_some()
    }

    fn registration(&self, id: &str) -> Option<Arc<UpstreamRegistration>> {
        self.state
            .upstreams
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .get(id)
            .cloned()
    }

    /// The models provider `id` serves.
    pub async fn models(&self, provider: &str) -> Vec<UpstreamModel> {
        match self.registration(provider) {
            Some(r) => r.upstream.models().await.unwrap_or_default(),
            None => Vec::new(),
        }
    }

    /// Streams `req`'s answer from `provider`.
    pub async fn stream(
        &self,
        provider: &str,
        mut req: ir::Request,
        opts: CallOpts,
    ) -> Result<EventStream, SendError> {
        let Some(registration) = self.registration(provider) else {
            return Err(SendError::new(
                404,
                format!("provider {provider} is not signed in"),
            ));
        };
        let upstream = registration.upstream.clone();
        let creds = upstream
            .credentials()
            .await
            .map_err(|e| SendError::new(401, format!("{e:#}")))?;
        let models = upstream.models().await.unwrap_or_else(|e| {
            tracing::warn!("could not list models for {provider}: {e:#}");
            Vec::new()
        });
        let requested = req.model.clone();
        if let Some(preparing) = upstream.prepare(&requested)
            && let Err(e) = preparing.await
        {
            return Err(SendError::new(400, format!("{e:#}")));
        }
        if let Some(mapped) = upstream
            .map_model(&requested, &models)
            .or_else(|| crate::resolve_claude_model(&requested, &models))
        {
            req.model = mapped;
        }
        req.stream = true;
        let model = req.model.clone();
        let preferred = if agent_core::models::claude_family(&model).is_some() {
            WireApi::Messages
        } else {
            WireApi::Responses
        };
        let wire = upstream_wire(upstream.as_ref(), preferred, &model, &models);
        let target = Target {
            st: &self.state,
            registration: &registration,
            upstream: upstream.as_ref(),
            creds: &creds,
            initiator: opts.initiator.unwrap_or_else(|| initiator_of(&req)),
            explicit_effort: opts.explicit_effort,
            model: &model,
            requested: &requested,
            api: Api::Anthropic,
        };
        let up = codec(wire);
        let mut body = up.encode_request(&req);
        let mut headers = Vec::new();
        if wire == WireApi::Messages {
            sanitize_messages_request(&mut body);
            headers.push((
                "anthropic-version",
                HeaderValue::from_static(forward::ANTHROPIC_VERSION),
            ));
        }
        let sent = match forward::send_upstream(&target, wire, body, true, &headers).await {
            Ok(sent) => sent,
            Err(resp) => return Err(SendError::of(resp).await),
        };
        let reply_error = |e: anyhow::Error| {
            let status = e
                .chain()
                .find_map(|cause| cause.downcast_ref::<UpstreamError>())
                .map_or(502, |e| e.status);
            SendError::new(status, format!("{e:#}"))
        };
        Ok(match sent {
            forward::Sent::Own(UpstreamReply::Sse(events)) => {
                up.decode_stream(events.map(Ok).boxed())
            }
            forward::Sent::Own(UpstreamReply::Json(v)) => {
                wire::events_of(up.decode_response(&v).map_err(reply_error)?)
            }
            forward::Sent::Http(resp) if forward::is_json(&resp) => {
                let v = resp
                    .json::<Value>()
                    .await
                    .map_err(|e| reply_error(e.into()))?;
                wire::events_of(up.decode_response(&v).map_err(reply_error)?)
            }
            forward::Sent::Http(resp) => {
                let bytes: ByteStream = resp
                    .bytes_stream()
                    .map(|chunk| chunk.map_err(|e| e.to_string()))
                    .boxed();
                up.decode_stream(bytes)
            }
        })
    }
}

impl GatewayHandle {
    /// The gateway's upstreams for in-process callers.
    pub fn client(&self) -> Client {
        Client {
            state: self.state.clone(),
        }
    }
}
