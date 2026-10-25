//! The DevTools connections of the agents' browser tools.

use std::sync::Arc;

use axum::{
    extract::{
        Path, State,
        ws::{Message, WebSocketUpgrade},
    },
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Response},
};
use futures::channel::{mpsc, oneshot};

use super::{AppState, BROWSER_GROUP, BrowserConnect};

/// A session's browser tools connecting over the DevTools protocol; they
/// reach the canvas browser through [`crate::canvas::browser::proxy`].
pub(super) async fn cdp_socket(
    State(state): State<Arc<AppState>>,
    Path(session_id): Path<String>,
    headers: HeaderMap,
    ws: WebSocketUpgrade,
) -> Response {
    let token = state
        .cdp_tokens
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .get(&session_id)
        .cloned();
    let presented = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "));
    if token.is_none() || presented != token.as_deref() {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    if state
        .disabled
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .contains(BROWSER_GROUP)
    {
        return (
            StatusCode::FORBIDDEN,
            "The Browser tools are turned off in Girard settings.",
        )
            .into_response();
    }
    let Some(browser) = state.browser.get() else {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    };
    let (reply, answer) = oneshot::channel();
    if browser
        .unbounded_send(BrowserConnect {
            caller: session_id.clone(),
            reply,
        })
        .is_err()
    {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    }
    let host = match answer.await {
        Ok(Ok(host)) => host,
        Ok(Err(message)) => return (StatusCode::SERVICE_UNAVAILABLE, message).into_response(),
        Err(_) => return StatusCode::SERVICE_UNAVAILABLE.into_response(),
    };
    ws.on_upgrade(move |socket| async move {
        use futures::{SinkExt as _, StreamExt as _};
        let (mut sink, stream) = socket.split();
        let incoming = stream
            .take_while(|message| futures::future::ready(message.is_ok()))
            .filter_map(|message| {
                futures::future::ready(match message {
                    Ok(Message::Text(text)) => Some(text.to_string()),
                    Ok(Message::Binary(bytes)) => String::from_utf8(bytes.to_vec()).ok(),
                    _ => None,
                })
            });
        let (outgoing, mut to_client) = mpsc::unbounded::<String>();
        let writer = tokio::spawn(async move {
            while let Some(text) = to_client.next().await {
                if sink.send(Message::Text(text.into())).await.is_err() {
                    break;
                }
            }
        });
        crate::canvas::browser::proxy::run(host, session_id, Box::pin(incoming), outgoing).await;
        writer.abort();
    })
}
