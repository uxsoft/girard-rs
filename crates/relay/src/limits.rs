//! Fixed one-minute windows: connections per IP, checked before a socket
//! is upgraded, and pushes per host or per forwarding client.

use std::{
    collections::HashMap,
    hash::Hash,
    net::{IpAddr, Ipv6Addr, SocketAddr},
    sync::Mutex,
    time::{Duration, Instant},
};

use axum::http::HeaderMap;

const WINDOW: Duration = Duration::from_secs(60);
/// The most keys counted at once. Past it, a key not already counted is
/// refused until windows expire, so the table can't grow without bound.
const MAX_TRACKED: usize = 100_000;

/// A fixed one-minute window per key.
pub struct WindowLimiter<K> {
    state: Mutex<Windows<K>>,
}

impl<K> Default for WindowLimiter<K> {
    fn default() -> Self {
        Self {
            state: Mutex::new(Windows {
                counts: HashMap::new(),
                pruned: None,
            }),
        }
    }
}

struct Windows<K> {
    counts: HashMap<K, (Instant, u32)>,
    pruned: Option<Instant>,
}

impl<K: Hash + Eq> Windows<K> {
    /// Drops windows that have ended, at most once a second.
    fn prune(&mut self, now: Instant) {
        if self
            .pruned
            .is_none_or(|at| now - at >= Duration::from_secs(1))
        {
            self.counts.retain(|_, (start, _)| now - *start < WINDOW);
            self.pruned = Some(now);
        }
    }
}

impl<K: Hash + Eq + Clone> WindowLimiter<K> {
    /// Counts one event for `key`; false once it's over `per_minute`.
    pub fn allow(&self, key: &K, per_minute: u32) -> bool {
        self.allow_within(key, per_minute, MAX_TRACKED)
    }

    fn allow_within(&self, key: &K, per_minute: u32, max_tracked: usize) -> bool {
        let now = Instant::now();
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if state.pruned.is_none_or(|at| now - at >= WINDOW) {
            state.prune(now);
        }
        if !state.counts.contains_key(key) && state.counts.len() >= max_tracked {
            state.prune(now);
            if state.counts.len() >= max_tracked {
                return false;
            }
        }
        let (start, count) = state.counts.entry(key.clone()).or_insert((now, 0));
        if now - *start >= WINDOW {
            *start = now;
            *count = 0;
        }
        *count = count.saturating_add(1);
        *count <= per_minute
    }
}

/// Clients by address. IPv6 clients are counted by their /64, since one
/// host usually holds a whole /64.
#[derive(Default)]
pub struct IpLimiter(WindowLimiter<IpAddr>);

impl IpLimiter {
    /// Counts a connection from `ip`; false once it's over `per_minute`.
    pub fn allow(&self, ip: IpAddr, per_minute: u32) -> bool {
        self.0.allow(&client_key(ip), per_minute)
    }

    #[cfg(test)]
    fn allow_within(&self, ip: IpAddr, per_minute: u32, max_tracked: usize) -> bool {
        self.0
            .allow_within(&client_key(ip), per_minute, max_tracked)
    }
}

/// What a client is counted by: an IPv4 address, or an IPv6 /64.
fn client_key(ip: IpAddr) -> IpAddr {
    match ip {
        IpAddr::V4(_) => ip,
        IpAddr::V6(v6) => match v6.to_ipv4_mapped() {
            Some(v4) => IpAddr::V4(v4),
            None => {
                let bits = u128::from(v6) & !((1u128 << 64) - 1);
                IpAddr::V6(Ipv6Addr::from(bits))
            }
        },
    }
}

/// The client's address. Behind a trusted proxy it's the last
/// `X-Forwarded-For` hop: the one that proxy added. Earlier hops are
/// whatever the client sent, so they're never trusted. Otherwise it's the
/// socket's peer.
pub fn client_ip(headers: &HeaderMap, peer: SocketAddr, trust_proxy: bool) -> IpAddr {
    if trust_proxy
        && let Some(ip) = headers
            .get_all("x-forwarded-for")
            .iter()
            .next_back()
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.rsplit(',').next())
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
    fn ipv6_is_counted_by_its_64() {
        let limiter = IpLimiter::default();
        assert!(limiter.allow("2001:db8::1".parse().unwrap(), 1));
        assert!(!limiter.allow("2001:db8::ffff:2".parse().unwrap(), 1));
        assert!(limiter.allow("2001:db8:0:1::1".parse().unwrap(), 1));
        // An IPv4-mapped address counts as its IPv4 address.
        assert!(limiter.allow("192.0.2.1".parse().unwrap(), 1));
        assert!(!limiter.allow("::ffff:192.0.2.1".parse().unwrap(), 1));
    }

    #[test]
    fn a_full_table_refuses_new_clients_only() {
        let limiter = IpLimiter::default();
        let a: IpAddr = "10.0.0.1".parse().unwrap();
        assert!(limiter.allow_within(a, 10, 2));
        assert!(limiter.allow_within("10.0.0.2".parse().unwrap(), 10, 2));
        assert!(!limiter.allow_within("10.0.0.3".parse().unwrap(), 10, 2));
        assert!(limiter.allow_within(a, 10, 2));
    }

    #[test]
    fn any_key_has_its_own_window() {
        let limiter = WindowLimiter::<String>::default();
        let (a, b) = ("host-a".to_string(), "host-b".to_string());
        for _ in 0..3 {
            assert!(limiter.allow(&a, 3));
        }
        assert!(!limiter.allow(&a, 3));
        assert!(limiter.allow(&b, 3));
    }

    #[test]
    fn forwarded_for_counts_only_behind_a_trusted_proxy() {
        let peer: SocketAddr = "127.0.0.1:9".parse().unwrap();
        let mut headers = HeaderMap::new();
        // The client wrote the first hop; the proxy appended the last.
        headers.insert(
            "x-forwarded-for",
            "203.0.113.7, 198.51.100.4".parse().unwrap(),
        );
        assert_eq!(client_ip(&headers, peer, false), peer.ip());
        assert_eq!(
            client_ip(&headers, peer, true),
            "198.51.100.4".parse::<IpAddr>().unwrap()
        );
        headers.append("x-forwarded-for", "192.0.2.9".parse().unwrap());
        assert_eq!(
            client_ip(&headers, peer, true),
            "192.0.2.9".parse::<IpAddr>().unwrap()
        );
        headers.insert("x-forwarded-for", "nonsense".parse().unwrap());
        assert_eq!(client_ip(&headers, peer, true), peer.ip());
    }
}
