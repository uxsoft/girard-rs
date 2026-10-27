use super::*;
use agent_core::{
    gateway_headers,
    models::{ClaudeFamily, claude_family},
};

pub(super) fn authorized(st: &AppState, headers: &HeaderMap) -> bool {
    let bearer = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "));
    let api_key = headers.get("x-api-key").and_then(|v| v.to_str().ok());
    bearer == Some(st.secret.as_str()) || api_key == Some(st.secret.as_str())
}

/// The upstream, its credentials, its models and the parsed request body.
pub(super) struct Prepared {
    pub(super) registration: Arc<UpstreamRegistration>,
    pub(super) upstream: Arc<dyn Upstream>,
    pub(super) creds: UpstreamCredentials,
    pub(super) models: Vec<UpstreamModel>,
    pub(super) req: Value,
}

/// Checks the request; `Err` is the error response to send back.
#[allow(clippy::result_large_err)]
pub(super) async fn prepare(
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
    let registration = st
        .upstreams
        .read()
        .unwrap_or_else(PoisonError::into_inner)
        .get(provider)
        .cloned();
    let Some(registration) = registration else {
        return Err(api_error(
            api,
            StatusCode::NOT_FOUND,
            "not_found_error",
            format!("provider {provider} is not signed in"),
        ));
    };
    let upstream = registration.upstream.clone();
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
        registration,
        upstream,
        creds,
        models,
        req,
    })
}

/// Whether a turn is user- or agent-initiated: follow-up turns that only carry
/// tool results are the agent's. Upstreams that bill per user turn (Copilot)
/// send it from `request_headers`.
pub(super) fn initiator(req: &Value) -> &'static str {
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
pub(super) fn responses_initiator(req: &Value) -> &'static str {
    let Some(last) = req["input"].as_array().and_then(|i| i.last()) else {
        return "user";
    };
    match last["type"].as_str() {
        Some("message") | None if last["role"] == "user" => "user",
        _ => "agent",
    }
}

/// Whether the client marked its reasoning effort as the user's explicit
/// choice for this request, so repairs must not drop it. Claude Code's
/// requests to its small model (WebFetch's summaries) carry the session's
/// effort too, though nobody chose one for that model.
pub(super) fn explicit_effort(headers: &HeaderMap, requested: &str, model: &str) -> bool {
    let header = |name: &str| headers.get(name).and_then(|v| v.to_str().ok());
    header(gateway_headers::EXPLICIT_EFFORT) == Some("true")
        && !header(gateway_headers::SMALL_MODEL)
            .is_some_and(|small| small == requested || small == model)
}

/// Maps whatever model id Claude Code sends (Anthropic-style ids such as
/// `claude-sonnet-4-5-20250929`, or aliases) to the id of the Claude model
/// in `models` it means, for upstreams that name Claude models their own way
/// (GitHub Copilot's `claude-sonnet-4.5`). `None` when `requested` is served
/// as it is or isn't a Claude model.
pub fn resolve_claude_model(requested: &str, models: &[UpstreamModel]) -> Option<String> {
    if models.iter().any(|m| m.id == requested) {
        return None;
    }
    let claude: Vec<&UpstreamModel> = models
        .iter()
        .filter(|m| m.vendor.eq_ignore_ascii_case("anthropic") || claude_family(&m.id).is_some())
        .collect();
    let family = claude_family(requested)?;
    if claude.is_empty() {
        return None;
    }
    let normalize = |s: &str| -> String {
        let s = s.split('[').next().unwrap_or(s);
        // Bedrock wraps the Anthropic id in a region prefix and a revision
        // suffix: `us.anthropic.claude-sonnet-4-5-20250929-v1:0`.
        let s = s.rsplit_once("anthropic.").map_or(s, |(_, id)| id);
        let s = s.split(':').next().unwrap_or(s);
        let parts: Vec<&str> = s
            .split(['-', '.'])
            .filter(|p| !(p.len() == 8 && p.chars().all(|c| c.is_ascii_digit())))
            .filter(|p| !(p.starts_with('v') && p.len() > 1 && p[1..].parse::<u32>().is_ok()))
            .collect();
        parts.join("-")
    };
    let wanted = normalize(requested);
    if let Some(m) = claude.iter().find(|m| normalize(&m.id) == wanted) {
        return Some(m.id.clone());
    }
    let family = Some(family).filter(|f| *f != ClaudeFamily::Other);
    let mut candidates: Vec<&&UpstreamModel> = claude
        .iter()
        .filter(|m| m.enabled && family.is_none_or(|f| claude_family(&m.id) == Some(f)))
        .collect();
    candidates.sort_by(|a, b| a.id.cmp(&b.id));
    candidates.last().map(|m| m.id.clone())
}

/// Whether the upstream serves `model` on `path` natively.
pub(super) fn serves(
    upstream: &dyn Upstream,
    model: &str,
    models: &[UpstreamModel],
    path: &str,
) -> bool {
    match models.iter().find(|m| m.id == model) {
        Some(m) if !m.endpoints.is_empty() => m.endpoints.iter().any(|e| e == path),
        // The upstream knows what it serves unlisted models on.
        _ => upstream.serves_unlisted(path),
    }
}

/// The wire format to ask the upstream in: the client's own when the upstream
/// serves the model on it, so nothing is lost in translation; otherwise the
/// richest one it does serve — Messages for a Claude model, whose thinking
/// and prompt caching only it carries, Responses for the rest.
pub(super) fn upstream_wire(
    upstream: &dyn Upstream,
    client: WireApi,
    model: &str,
    models: &[UpstreamModel],
) -> WireApi {
    let served = |wire: WireApi| serves(upstream, model, models, codec(wire).path());
    if served(client) {
        return client;
    }
    let order = if claude_family(model).is_some() {
        [
            WireApi::Messages,
            WireApi::Responses,
            WireApi::ChatCompletions,
        ]
    } else {
        [
            WireApi::Responses,
            WireApi::ChatCompletions,
            WireApi::Messages,
        ]
    };
    order
        .into_iter()
        .find(|wire| served(*wire))
        .unwrap_or(WireApi::ChatCompletions)
}
