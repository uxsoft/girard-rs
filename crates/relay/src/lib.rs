//! Girard's relay: the one server between Girard hosts and the devices that
//! control them.
//!
//! It sees only who connects to whom: every session between a device and
//! its host is end-to-end encrypted (`remote_protocol::noise`), so the relay
//! can't read or forge it, and it keeps nothing on disk. Hosts tell it which
//! devices may reach them each time they connect.
//!
//! Hosts dial `/v1/host` and controllers `/v1/connect/{host_id}`
//! (`remote_protocol::relay`); both answer a signed challenge, and the relay
//! then splices each controller onto a channel of its host's socket. Hosts'
//! sealed pushes go to APNs, or to another relay's `POST /v1/push`
//! (`push`). See docs/remote-control.md.

pub mod config;
mod conn;
mod controller;
mod health;
mod host;
mod limits;
mod log;
mod push;
mod state;
#[cfg(feature = "testing")]
pub mod testing;

use std::{net::SocketAddr, sync::Arc};

use axum::{
    Json, Router,
    body::Bytes,
    extract::{ConnectInfo, DefaultBodyLimit, Path, State, WebSocketUpgrade},
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse as _, Response},
    routing::{get, post},
};
use remote_protocol::{
    push::{FORWARD_PATH, FORWARDED_HEADER, ForwardPush, ForwardResult},
    relay::{CONNECT_PATH, HOST_PATH, MAX_CONTROL, MAX_CONTROLLER_FRAME, MAX_HOST_FRAME},
};
use serde_json::json;

pub use config::RelayConfig;
pub use health::healthcheck;
use state::Relay;

pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// The relay's HTTP routes. Serve them with
/// `into_make_service_with_connect_info::<SocketAddr>()`: the WebSocket
/// endpoints limit connections per client address. Fails when the APNs
/// key for `direct` mode can't be read.
pub fn router(config: &RelayConfig) -> anyhow::Result<Router> {
    let relay = Arc::new(Relay::new(config.clone())?);
    Ok(Router::new()
        .route("/healthz", get(healthz))
        .route(HOST_PATH, get(host_endpoint))
        .route(CONNECT_PATH, get(connect_endpoint))
        .route(
            FORWARD_PATH,
            post(push_endpoint).layer(DefaultBodyLimit::max(MAX_FORWARD_BODY)),
        )
        .with_state(relay))
}

/// A `ForwardPush` body: a sealed push at its cap is about 4 KiB of JSON.
const MAX_FORWARD_BODY: usize = 16 * 1024;

/// `POST /v1/push`: delivers a push another relay hands over, through this
/// relay's own mode. Served only with `RELAY_PUSH_SECRET`. Every request
/// counts against the caller's limit before the secret is checked, so the
/// secret can't be guessed at line rate.
async fn push_endpoint(
    State(relay): State<Arc<Relay>>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let Some(secret) = &relay.config.push_secret else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let ip = limits::client_ip(&headers, peer, relay.config.trust_proxy);
    if !relay
        .forwarded
        .allow(ip, relay.config.limits.forwarded_pushes_per_ip_minute)
    {
        return StatusCode::TOO_MANY_REQUESTS.into_response();
    }
    let given = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(push::bearer)
        .unwrap_or("");
    if !push::secret_matches(given, secret) {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    let Ok(request) = serde_json::from_slice::<ForwardPush>(&body) else {
        return StatusCode::BAD_REQUEST.into_response();
    };
    let outcome = if headers.contains_key(FORWARDED_HEADER) && relay.pusher.forwards() {
        tracing::warn!(
            "refused a forwarded push this relay would forward again; \
             RELAY_APNS_FORWARD_URL leads back here"
        );
        Err(push::FORWARD_LOOP.into())
    } else {
        relay.pusher.send(&request).await
    };
    let result = match outcome {
        Ok(()) => ForwardResult {
            ok: true,
            reason: None,
        },
        Err(reason) => {
            tracing::info!(%reason, "forwarded push failed");
            ForwardResult {
                ok: false,
                reason: Some(reason),
            }
        }
    };
    Json(result).into_response()
}

async fn host_endpoint(
    State(relay): State<Arc<Relay>>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    ws: WebSocketUpgrade,
) -> Response {
    if !admit(&relay, &headers, peer) {
        return StatusCode::TOO_MANY_REQUESTS.into_response();
    }
    capped(ws, MAX_HOST_FRAME).on_upgrade(move |ws| host::run(relay, ws))
}

async fn connect_endpoint(
    State(relay): State<Arc<Relay>>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    Path(host_id): Path<String>,
    headers: HeaderMap,
    ws: WebSocketUpgrade,
) -> Response {
    if !admit(&relay, &headers, peer) {
        return StatusCode::TOO_MANY_REQUESTS.into_response();
    }
    capped(ws, MAX_CONTROLLER_FRAME).on_upgrade(move |ws| controller::run(relay, ws, host_id))
}

fn admit(relay: &Relay, headers: &HeaderMap, peer: SocketAddr) -> bool {
    let ip = limits::client_ip(headers, peer, relay.config.trust_proxy);
    let ok = relay
        .ips
        .allow(ip, relay.config.limits.connects_per_ip_minute);
    if !ok {
        tracing::debug!("connection refused: rate limited");
    }
    ok
}

/// The WebSocket library's own limit, at twice the relay's caps so memory
/// stays bounded while a frame just over a cap still arrives whole, to be
/// refused with a `protocol` error (`conn::Socket::next`).
fn capped(ws: WebSocketUpgrade, max_binary: usize) -> WebSocketUpgrade {
    let limit = 2 * max_binary.max(MAX_CONTROL);
    ws.max_message_size(limit).max_frame_size(limit)
}

async fn healthz() -> Json<serde_json::Value> {
    Json(json!({
        "status": "ok",
        "version": VERSION,
        "protocol": remote_protocol::PROTOCOL_VERSION,
    }))
}

#[cfg(test)]
mod tests {
    use axum::{body::Body, http::Request};
    use http_body_util::BodyExt as _;
    use tower::ServiceExt as _;

    use super::*;

    #[tokio::test]
    async fn healthz_reports_the_version() {
        let config = RelayConfig::from_lookup(|_| None).unwrap();
        let response = router(&config)
            .unwrap()
            .oneshot(Request::get("/healthz").body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(response.status(), 200);
        let body = response.into_body().collect().await.unwrap().to_bytes();
        let body: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(body["status"], "ok");
        assert_eq!(
            body["protocol"]["major"],
            remote_protocol::PROTOCOL_VERSION.major
        );
    }
}
