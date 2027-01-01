use super::*;
use crate::wire::{self, ByteStream};
use agent_core::Locked as _;

/// Where a request goes and what it was asked with.
pub(super) struct Target<'a> {
    pub(super) st: &'a AppState,
    pub(super) registration: &'a UpstreamRegistration,
    pub(super) upstream: &'a dyn Upstream,
    pub(super) creds: &'a UpstreamCredentials,
    pub(super) initiator: &'static str,
    /// The client marked its reasoning effort as the user's choice, so no
    /// repair may drop it.
    pub(super) explicit_effort: bool,
    pub(super) model: &'a str,
    /// The model as the client named it, which a translated answer names
    /// too: the upstream may serve it under another id (`map_model`).
    pub(super) requested: &'a str,
    /// The error shape the client expects.
    pub(super) api: Api,
}

/// What the upstream answered with, when it succeeded.
pub(super) enum Sent {
    /// The upstream answered the request itself (see [`Upstream::send`]).
    Own(UpstreamReply),
    Http(reqwest::Response),
}

/// The error response for an upstream's own failure: the status it attached
/// as an [`UpstreamError`], or 502 when it attached none.
pub(super) fn reply_error(api: Api, e: &anyhow::Error) -> Response {
    let status = e
        .chain()
        .find_map(|cause| cause.downcast_ref::<UpstreamError>())
        .and_then(|e| StatusCode::from_u16(e.status).ok())
        .unwrap_or(StatusCode::BAD_GATEWAY);
    api_error(
        api,
        status,
        crate::error_type(status.as_u16()),
        format!("{e:#}"),
    )
}

pub(super) fn upstream_request(
    st: &AppState,
    upstream: &dyn Upstream,
    creds: &UpstreamCredentials,
    path: &str,
    initiator: &str,
) -> reqwest::RequestBuilder {
    let mut req = st.http.post(format!("{}{}", creds.api_base, path));
    for (k, v) in &creds.headers {
        req = req.header(k.as_str(), v.as_str());
    }
    for (k, v) in upstream.request_headers(initiator) {
        req = req.header(k, v);
    }
    req
}

/// What an upstream's error body says: OpenAI's and Anthropic's
/// `{"error": {"message"}}`, or xAI's `{"code", "error"}`.
pub(super) fn error_message(text: &str) -> String {
    serde_json::from_str::<Value>(text)
        .ok()
        .and_then(|v| {
            v["error"]["message"]
                .as_str()
                .or_else(|| v["error"].as_str())
                .map(str::to_string)
        })
        .unwrap_or_else(|| text.to_string())
}

/// An upstream error `text` with `status` for the client: as the upstream
/// put it when that is the client's own error shape, else rewrapped.
fn upstream_failure(api: Api, status: StatusCode, text: &str, kind: &str) -> Response {
    match (api, serde_json::from_str::<Value>(text)) {
        (Api::Anthropic, Ok(v)) if v["type"] == "error" => (status, Json(v)).into_response(),
        (Api::OpenAi, Ok(v)) if v["error"].is_object() => (status, Json(v)).into_response(),
        _ => api_error(
            api,
            status,
            kind,
            format!("upstream error: {}", error_message(text)),
        ),
    }
}

/// What an agent is told when its model can't call tools (Ollama's
/// `"<model>" does not support tools`): it can't work without them.
pub(crate) const NO_TOOLS: &str =
    "This model can't call tools, so agents can't use it. Pick another model.";

/// Drops what the upstream complained about from `req`, unless that is the
/// effort the user chose. False when there is nothing to drop.
fn repair(wire: WireApi, req: &mut Value, message: &str, explicit_effort: bool) -> bool {
    match wire {
        WireApi::Messages => repair_with_effort(req, message, explicit_effort),
        WireApi::Responses | WireApi::ChatCompletions => {
            repair_openai_with_effort(req, message, explicit_effort)
        }
    }
}

/// Sends `req` to the upstream on `wire`'s path. An upstream answering for
/// itself gets it as it is; an HTTP one gets it with the repairs its earlier
/// rejections taught, and again after each new rejection it can be repaired
/// for — upstreams reject some fields, and which differs per model.
#[allow(clippy::result_large_err)]
pub(super) async fn send_upstream(
    t: &Target<'_>,
    wire: WireApi,
    mut req: Value,
    streaming: bool,
    headers: &[(&'static str, HeaderValue)],
) -> Result<Sent, Response> {
    let mut headers = headers.to_vec();
    // Whether the upstream refused `safeguards` and they were left off.
    let mut refused_safeguards = false;
    // Set once the upstream refused the credentials and gave others.
    let mut renewed: Option<UpstreamCredentials> = None;
    let path = codec(wire).path();
    let betas = crate::ClientBetas::new(&headers);
    if let Some(reply) = t.upstream.send(path, &req, streaming, betas) {
        return reply.await.map(Sent::Own).map_err(|e| {
            tracing::warn!("upstream failed on {path}: {e:#}");
            reply_error(t.api, &e)
        });
    }
    t.upstream.adapt_request(path, &mut req);
    let key = (wire, t.model.to_string());
    let known = t.registration.learned_fixes.locked().get(&key).cloned();
    for message in known.iter().flatten() {
        repair(wire, &mut req, message, t.explicit_effort);
    }
    for attempt in 0..5 {
        let creds = renewed.as_ref().unwrap_or(t.creds);
        let mut builder = upstream_request(t.st, t.upstream, creds, path, t.initiator);
        for (name, value) in &headers {
            builder = builder.header(*name, value.clone());
        }
        let resp = match builder.json(&req).send().await {
            Ok(r) => r,
            Err(e) => {
                return Err(api_error(
                    t.api,
                    StatusCode::BAD_GATEWAY,
                    "api_error",
                    format!("upstream: {e}"),
                ));
            }
        };
        if resp.status().is_success() {
            if refused_safeguards {
                t.upstream.refused_safeguards(t.model);
            }
            return Ok(Sent::Http(resp));
        }
        if resp.status() == reqwest::StatusCode::UNAUTHORIZED
            && renewed.is_none()
            && attempt < 4
            && t.upstream.credentials_refused(creds).await
        {
            tracing::info!("upstream refused its credentials; retrying with new ones");
            let fresh = t.upstream.credentials().await.map_err(|e| {
                api_error(
                    t.api,
                    StatusCode::UNAUTHORIZED,
                    "authentication_error",
                    format!("{e:#}"),
                )
            })?;
            renewed = Some(fresh);
            continue;
        }
        if resp.status() != reqwest::StatusCode::BAD_REQUEST || attempt == 4 {
            return Err(relay(resp, t.model, t.api).await);
        }
        let text = resp.text().await.unwrap_or_default();
        let message = error_message(&text);
        if message
            .to_ascii_lowercase()
            .contains("does not support tools")
        {
            tracing::warn!("upstream 400 for model {}: {text}", t.model);
            return Err(api_error(
                t.api,
                StatusCode::BAD_REQUEST,
                "invalid_request_error",
                NO_TOOLS,
            ));
        }
        if wire == WireApi::Messages
            && !refused_safeguards
            && refuses_safeguards(&message)
            && req
                .as_object_mut()
                .and_then(|fields| fields.remove("safeguards"))
                .is_some()
        {
            // Not a learned fix: the upstream keeps its own refusals, which
            // run out, and its sessions get Girard's reviewer meanwhile.
            tracing::info!(
                "{} refused safeguards; retrying without them: {message}",
                t.model
            );
            headers = without_safeguard_betas(headers);
            refused_safeguards = true;
            continue;
        }
        if !repair(wire, &mut req, &message, t.explicit_effort) {
            tracing::warn!("upstream 400 for model {}: {text}", t.model);
            return Err(upstream_failure(
                t.api,
                StatusCode::BAD_REQUEST,
                &text,
                "invalid_request_error",
            ));
        }
        tracing::info!(
            "retrying {} after upstream rejected request: {message}",
            t.model
        );
        let mut learned = t.registration.learned_fixes.locked();
        let fixes = learned.entry(key.clone()).or_default();
        if !fixes.contains(&message) {
            fixes.push(message);
        }
    }
    Err(api_error(
        t.api,
        StatusCode::BAD_GATEWAY,
        "api_error",
        "upstream request could not be retried",
    ))
}

/// The `anthropic-beta` values that pair with `safeguards`. A prefix, so a
/// Claude Code release that moves the date keeps working.
const SAFEGUARD_BETA_PREFIX: &str = "dangerous-tool-use-";

/// Whether an upstream's 400 `message` blames `safeguards` or their beta
/// ("invalid beta flag" names no beta; with `safeguards` sent, theirs is the
/// likely one, and a retry without them that fails again is reported as
/// usual).
pub(super) fn refuses_safeguards(message: &str) -> bool {
    let message = message.to_ascii_lowercase();
    ["safeguards", SAFEGUARD_BETA_PREFIX, "invalid beta flag"]
        .iter()
        .any(|word| message.contains(word))
}

/// `headers` without the `anthropic-beta` values that pair with
/// `safeguards`, which go with them.
pub(super) fn without_safeguard_betas(
    headers: Vec<(&'static str, HeaderValue)>,
) -> Vec<(&'static str, HeaderValue)> {
    headers
        .into_iter()
        .filter_map(|(name, value)| {
            if name != "anthropic-beta" {
                return Some((name, value));
            }
            let kept: Vec<&str> = value
                .to_str()
                .ok()?
                .split(',')
                .map(str::trim)
                .filter(|beta| !beta.is_empty() && !beta.starts_with(SAFEGUARD_BETA_PREFIX))
                .collect();
            if kept.is_empty() {
                return None;
            }
            HeaderValue::from_str(&kept.join(","))
                .ok()
                .map(|v| (name, v))
        })
        .collect()
}

/// Sends a request on the client's own wire and relays the answer as it is.
pub(super) async fn passthrough(
    t: &Target<'_>,
    wire: WireApi,
    client_headers: &HeaderMap,
    mut req: Value,
    streaming: bool,
) -> Response {
    let mut headers = Vec::new();
    if wire == WireApi::Messages {
        sanitize_messages_request(&mut req);
        if !t.upstream.answers_safeguards(t.model)
            && req
                .as_object_mut()
                .and_then(|fields| fields.remove("safeguards"))
                .is_some()
        {
            tracing::debug!(
                "{} isn't reviewed upstream, so its session's classifier requests are billed",
                t.model
            );
        }
        headers.push((
            "anthropic-version",
            client_headers
                .get("anthropic-version")
                .cloned()
                .unwrap_or(HeaderValue::from_static(ANTHROPIC_VERSION)),
        ));
        for beta in client_headers.get_all("anthropic-beta") {
            headers.push(("anthropic-beta", beta.clone()));
        }
    }
    match send_upstream(t, wire, req, streaming, &headers).await {
        Ok(Sent::Own(UpstreamReply::Json(v))) => Json(v).into_response(),
        Ok(Sent::Own(UpstreamReply::Sse(events))) => sse_response(events),
        Ok(Sent::Http(resp)) => relay(resp, t.model, t.api).await,
        Err(resp) => resp,
    }
}

pub(super) const ANTHROPIC_VERSION: &str = "2023-06-01";

/// Translates a `client`-format request to `wire`, sends it, and translates
/// the answer back.
pub(super) async fn translated(
    t: &Target<'_>,
    client: WireApi,
    wire: WireApi,
    req: Value,
    streaming: bool,
) -> Response {
    let (down, up) = (codec(client), codec(wire));
    let (mut request, mut ctx) = match down.decode_request(&req) {
        Ok(decoded) => decoded,
        Err(e) => {
            return api_error(
                t.api,
                StatusCode::BAD_REQUEST,
                "invalid_request_error",
                format!("{e:#}"),
            );
        }
    };
    ctx.model = t.requested.to_string();
    if t.upstream.functions_only() {
        wire::make_functions(&mut request);
    }
    let mut body = up.encode_request(&request);
    if client == WireApi::Responses && wire == client {
        // What the IR has no place for, but this upstream reads.
        if let Some(key) = req.get("prompt_cache_key") {
            body["prompt_cache_key"] = key.clone();
        }
        if let Some(format) = req["text"].get("format") {
            body["text"] = json!({"format": format});
        }
    }
    let mut headers = Vec::new();
    if wire == WireApi::Messages {
        sanitize_messages_request(&mut body);
        headers.push((
            "anthropic-version",
            HeaderValue::from_static(ANTHROPIC_VERSION),
        ));
    }
    let sent = match send_upstream(t, wire, body, streaming, &headers).await {
        Ok(sent) => sent,
        Err(resp) => return resp,
    };
    if streaming {
        let events = match sent {
            Sent::Own(UpstreamReply::Sse(events)) => up.decode_stream(events.map(Ok).boxed()),
            Sent::Http(resp) if !is_json(&resp) => {
                let bytes: ByteStream = resp
                    .bytes_stream()
                    .map(|chunk| chunk.map_err(|e| e.to_string()))
                    .boxed();
                up.decode_stream(bytes)
            }
            // Answered whole although asked to stream.
            Sent::Http(resp) => match resp.json::<Value>().await {
                Ok(v) => match up.decode_response(&v) {
                    Ok(resp) => wire::events_of(resp),
                    Err(e) => return reply_error(t.api, &e),
                },
                Err(e) => return reply_error(t.api, &e.into()),
            },
            Sent::Own(UpstreamReply::Json(v)) => match up.decode_response(&v) {
                Ok(resp) => wire::events_of(resp),
                Err(e) => return reply_error(t.api, &e),
            },
        };
        return sse_response(down.encode_stream(events, ctx));
    }
    let decoded = match sent {
        Sent::Own(UpstreamReply::Json(v)) => up.decode_response(&v),
        Sent::Own(UpstreamReply::Sse(events)) => {
            wire::collect(up.decode_stream(events.map(Ok).boxed())).await
        }
        Sent::Http(resp) => match resp.json::<Value>().await {
            Ok(v) => up.decode_response(&v),
            Err(e) => Err(e.into()),
        },
    };
    match decoded {
        Ok(resp) => Json(down.encode_response(&resp, &ctx)).into_response(),
        Err(e) => reply_error(t.api, &e),
    }
}

/// The upstream answered with one JSON body rather than a stream.
pub(super) fn is_json(resp: &reqwest::Response) -> bool {
    resp.headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.starts_with("application/json"))
}

pub(super) fn sse_response(
    events: impl futures::Stream<Item = Bytes> + Send + 'static,
) -> Response {
    stream_response(
        StatusCode::OK,
        HeaderValue::from_static("text/event-stream"),
        Body::from_stream(events.map(Ok::<_, std::convert::Infallible>)),
    )
}

/// An uncached streaming response; built directly so it cannot fail.
pub(super) fn stream_response(
    status: StatusCode,
    content_type: HeaderValue,
    body: Body,
) -> Response {
    let mut response = Response::new(body);
    *response.status_mut() = status;
    let headers = response.headers_mut();
    headers.insert(header::CONTENT_TYPE, content_type);
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-cache"));
    response
}

/// Upstream's content type if it is a valid header value, else JSON.
pub(super) fn relay_content_type(upstream: Option<&[u8]>) -> HeaderValue {
    upstream
        .and_then(|v| HeaderValue::from_bytes(v).ok())
        .unwrap_or_else(|| HeaderValue::from_static("application/json"))
}

pub(super) async fn relay(resp: reqwest::Response, model: &str, api: Api) -> Response {
    let status = StatusCode::from_u16(resp.status().as_u16()).unwrap_or(StatusCode::BAD_GATEWAY);
    if !status.is_success() {
        let text = resp.text().await.unwrap_or_default();
        tracing::warn!("upstream {status} for model {model}: {text}");
        return upstream_failure(api, status, &text, crate::error_type(status.as_u16()));
    }
    // reqwest and axum may link different `http` versions; go through bytes.
    let content_type = relay_content_type(
        resp.headers()
            .get(reqwest::header::CONTENT_TYPE)
            .map(|v| v.as_bytes()),
    );
    stream_response(status, content_type, Body::from_stream(resp.bytes_stream()))
}
