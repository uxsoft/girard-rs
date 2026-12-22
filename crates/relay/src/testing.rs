//! A relay on a loopback port, for tests of the relay and of its clients.

use std::net::SocketAddr;

use crate::{
    RelayConfig,
    config::{ApnsMode, Limits, TrustProxy},
};

/// The default limits, without the per-IP limit getting in the way of the
/// many sockets one test opens, or the push limit in the way of a host's
/// syncs.
pub fn limits() -> Limits {
    Limits {
        connects_per_ip_minute: 10_000,
        pushes_per_host_minute: 10_000,
        ..Limits::default()
    }
}

/// A relay on `127.0.0.1:0` without push.
pub fn config(limits: Limits) -> RelayConfig {
    RelayConfig {
        bind: "127.0.0.1:0".parse().unwrap(),
        apns: ApnsMode::Off,
        limits,
        trust_proxy: TrustProxy::Off,
        push_secret: None,
    }
}

/// Serves `config` on the current tokio runtime; the address it listens on.
pub async fn start(config: RelayConfig) -> SocketAddr {
    let listener = tokio::net::TcpListener::bind(config.bind).await.unwrap();
    let addr = listener.local_addr().unwrap();
    let app = crate::router(&config)
        .unwrap()
        .into_make_service_with_connect_info::<SocketAddr>();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    addr
}
