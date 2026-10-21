use super::*;

/// Lets an upstream that isn't a plain HTTP endpoint answer the request
/// itself (see [`Upstream::send`]). `None` means it didn't, and the caller
/// should POST the request as usual.
pub(super) async fn own_reply(
    upstream: &dyn Upstream,
    path: &str,
    body: &Value,
    streaming: bool,
    api: Api,
) -> Option<Response> {
    Some(match upstream.send(path, body, streaming)?.await {
        Ok(UpstreamReply::Json(v)) => Json(v).into_response(),
        Ok(UpstreamReply::Sse(events)) => sse_response(events),
        Err(e) => {
            tracing::warn!("upstream failed on {path}: {e:#}");
            reply_error(api, &e)
        }
    })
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

pub(super) fn error_message(text: &str) -> String {
    serde_json::from_str::<Value>(text)
        .ok()
        .and_then(|v| v["error"]["message"].as_str().map(str::to_string))
        .unwrap_or_else(|| text.to_string())
}

pub(super) async fn forward_openai(
    st: &AppState,
    upstream: &dyn Upstream,
    creds: &UpstreamCredentials,
    path: &str,
    explicit_effort: bool,
    mut req: Value,
    initiator: &str,
) -> Response {
    let model = req["model"].as_str().unwrap_or_default().to_string();
    let streaming = req["stream"].as_bool().unwrap_or(false);
    if let Some(resp) = own_reply(upstream, path, &req, streaming, Api::OpenAi).await {
        return resp;
    }
    for attempt in 0..5 {
        let resp = match upstream_request(st, upstream, creds, path, initiator)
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

pub(super) async fn chat_completions_fallback(
    st: &AppState,
    upstream: &dyn Upstream,
    creds: &UpstreamCredentials,
    req: Value,
    initiator: &str,
    streaming: bool,
    model: &str,
) -> Response {
    let body = translate::request_to_openai(&req);
    let resp = match upstream_request(st, upstream, creds, CHAT_PATH, initiator)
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
