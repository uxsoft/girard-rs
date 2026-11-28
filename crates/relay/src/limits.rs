//! Connections per IP per minute, checked before a socket is upgraded.

use std::{
    collections::HashMap,
    net::{IpAddr, SocketAddr},
    sync::Mutex,
    time::{Duration, Instant},
};

use axum::http::HeaderMap;

const WINDOW: Duration = Duration::from_secs(60);

/// A fixed one-minute window per IP.
#[derive(Default)]
pub struct IpLimiter {
    state: Mutex<Windows>,
}

#[derive(Default)]
struct Windows {
    counts: HashMap<IpAddr, (Instant, u32)>,
    pruned: Option<Instant>,
}

impl IpLimiter {
    /// Counts a connection from `ip`; false once it's over `per_minute`.
    pub fn allow(&self, ip: IpAddr, per_minute: u32) -> bool {
        let now = Instant::now();
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if state.pruned.is_none_or(|at| now - at >= WINDOW) {
            state.counts.retain(|_, (start, _)| now - *start < WINDOW);
            state.pruned = Some(now);
        }
        let (start, count) = state.counts.entry(ip).or_insert((now, 0));
        if now - *start >= WINDOW {
            *start = now;
            *count = 0;
        }
        *count = count.saturating_add(1);
        *count <= per_minute
    }
}

/// The client's address: the first `X-Forwarded-For` hop when the proxy in
/// front is trusted to set it, else the socket's peer.
pub fn client_ip(headers: &HeaderMap, peer: SocketAddr, trust_proxy: bool) -> IpAddr {
    if trust_proxy
        && let Some(ip) = headers
            .get("x-forwarded-for")
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.split(',').next())
            .and_then(|v| v.trim().parse().ok())
    {
        return ip;
    }
    peer.ip()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_ip_has_its_own_budget() {
        let limiter = IpLimiter::default();
        let a: IpAddr = "10.0.0.1".parse().unwrap();
        let b: IpAddr = "10.0.0.2".parse().unwrap();
        assert!(limiter.allow(a, 2));
        assert!(limiter.allow(a, 2));
        assert!(!limiter.allow(a, 2));
        assert!(limiter.allow(b, 2));
    }

    #[test]
    fn forwarded_for_counts_only_behind_a_trusted_proxy() {
        let peer: SocketAddr = "127.0.0.1:9".parse().unwrap();
        let mut headers = HeaderMap::new();
        headers.insert("x-forwarded-for", "203.0.113.7, 10.0.0.1".parse().unwrap());
        assert_eq!(client_ip(&headers, peer, false), peer.ip());
        assert_eq!(
            client_ip(&headers, peer, true),
            "203.0.113.7".parse::<IpAddr>().unwrap()
        );
        headers.insert("x-forwarded-for", "nonsense".parse().unwrap());
        assert_eq!(client_ip(&headers, peer, true), peer.ip());
    }
}
