use super::*;

pub(super) fn upstream_request(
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

pub(super) fn error_message(text: &str) -> String {
    serde_json::from_str::<Value>(text)
        .ok()
        .and_then(|v| v["error"]["message"].as_str().map(str::to_string))
        .unwrap_or_else(|| text.to_string())
}

pub(super) async fn forward_openai(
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

pub(super) fn sse_response(
    events: impl futures::Stream<Item = Bytes> + Send + 'static,
) -> Response {
    Response::builder()
        .header(header::CONTENT_TYPE, "text/event-stream")
        .header(header::CACHE_CONTROL, "no-cache")
        .body(Body::from_stream(
            events.map(Ok::<_, std::convert::Infallible>),
        ))
        .unwrap()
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

pub(super) async fn chat_completions_fallback(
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
