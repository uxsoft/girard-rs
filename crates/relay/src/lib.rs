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
//! then splices each controller onto a channel of its host's socket. Push
//! is answered `push_unavailable` for now. See docs/remote-control.md.

pub mod config;
mod conn;
mod controller;
mod health;
mod host;
mod limits;
mod log;
mod state;

use std::{net::SocketAddr, sync::Arc};

use axum::{
    Json, Router,
    extract::{ConnectInfo, Path, State, WebSocketUpgrade},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse as _, Response},
    routing::get,
};
use remote_protocol::relay::{
    CONNECT_PATH, HOST_PATH, MAX_CONTROL, MAX_CONTROLLER_FRAME, MAX_HOST_FRAME,
};
use serde_json::json;

pub use config::RelayConfig;
pub use health::healthcheck;
use state::Relay;

pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// The relay's HTTP routes. Serve them with
/// `into_make_service_with_connect_info::<SocketAddr>()`: the WebSocket
/// endpoints limit connections per client address.
pub fn router(config: &RelayConfig) -> Router {
    let relay = Arc::new(Relay::new(config.clone()));
    Router::new()
        .route("/healthz", get(healthz))
        .route(HOST_PATH, get(host_endpoint))
        .route(CONNECT_PATH, get(connect_endpoint))
        .with_state(relay)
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
