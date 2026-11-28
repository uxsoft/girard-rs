//! Girard's relay: the one server between Girard hosts and the devices that
//! control them.
//!
//! It sees only who connects to whom: every session between a device and
//! its host is end-to-end encrypted (`remote_protocol::noise`), so the relay
//! can't read or forge it, and it keeps nothing on disk. Hosts tell it which
//! devices may reach them each time they connect.
//!
//! This is the skeleton: configuration and `/healthz`. Authentication,
//! splicing, limits and push are tracked in docs/remote-control.md.

pub mod config;

use axum::{Json, Router, routing::get};
use serde_json::json;

pub use config::RelayConfig;

pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// The relay's HTTP routes.
pub fn router(_config: &RelayConfig) -> Router {
    Router::new().route("/healthz", get(healthz))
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
