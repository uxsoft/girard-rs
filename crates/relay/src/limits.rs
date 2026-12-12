//! Fixed one-minute windows: connections per IP, checked before a socket
//! is upgraded, and pushes per host or per forwarding client.

use std::{
    collections::HashMap,
    hash::Hash,
    net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr},
    sync::Mutex,
    time::{Duration, Instant},
};

use axum::http::HeaderMap;

use crate::config::TrustProxy;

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

/// Cloudflare's addresses, from <https://www.cloudflare.com/ips/>. They
/// rarely change; clients behind one missing here share its limit, as they
/// would without [`TrustProxy::Cloudflare`].
const CLOUDFLARE: [(IpAddr, u32); 22] = [
    (v4(173, 245, 48), 20),
    (v4(103, 21, 244), 22),
    (v4(103, 22, 200), 22),
    (v4(103, 31, 4), 22),
    (v4(141, 101, 64), 18),
    (v4(108, 162, 192), 18),
    (v4(190, 93, 240), 20),
    (v4(188, 114, 96), 20),
    (v4(197, 234, 240), 22),
    (v4(198, 41, 128), 17),
    (v4(162, 158, 0), 15),
    (v4(104, 16, 0), 13),
    (v4(104, 24, 0), 14),
    (v4(172, 64, 0), 13),
    (v4(131, 0, 72), 22),
    (v6(0x2400, 0xcb00), 32),
    (v6(0x2606, 0x4700), 32),
    (v6(0x2803, 0xf800), 32),
    (v6(0x2405, 0xb500), 32),
    (v6(0x2405, 0x8100), 32),
    (v6(0x2a06, 0x98c0), 29),
    (v6(0x2c0f, 0xf248), 32),
];

const fn v4(a: u8, b: u8, c: u8) -> IpAddr {
    IpAddr::V4(Ipv4Addr::new(a, b, c, 0))
}

const fn v6(a: u16, b: u16) -> IpAddr {
    IpAddr::V6(Ipv6Addr::new(a, b, 0, 0, 0, 0, 0, 0))
}

fn is_cloudflare(ip: IpAddr) -> bool {
    CLOUDFLARE
        .iter()
        .any(|&(network, prefix)| match (ip.to_canonical(), network) {
            (IpAddr::V4(ip), IpAddr::V4(network)) => {
                (u32::from(ip) ^ u32::from(network)) >> (32 - prefix) == 0
            }
            (IpAddr::V6(ip), IpAddr::V6(network)) => {
                (u128::from(ip) ^ u128::from(network)) >> (128 - prefix) == 0
            }
            _ => false,
        })
}

/// The client's address. Behind a trusted proxy it's the last
/// `X-Forwarded-For` hop: the one that proxy added. Earlier hops are
/// whatever the client sent, so they're never trusted. Otherwise it's the
/// socket's peer.
///
/// With Cloudflare in front of that proxy, the hop is Cloudflare's and the
/// client is in `CF-Connecting-IP`. Cloudflare sets that header itself, but
/// a client that reaches the proxy directly can send any, so it counts only
/// when the hop is Cloudflare's.
pub fn client_ip(headers: &HeaderMap, peer: SocketAddr, trust: TrustProxy) -> IpAddr {
    if trust == TrustProxy::Off {
        return peer.ip();
    }
    let hop = last_ip(headers, "x-forwarded-for").unwrap_or(peer.ip());
    if trust == TrustProxy::Cloudflare
        && is_cloudflare(hop)
        && let Some(client) = last_ip(headers, "cf-connecting-ip")
    {
        return client;
    }
    hop
}

/// The last address in a header that lists them, across its repeats.
fn last_ip(headers: &HeaderMap, name: &str) -> Option<IpAddr> {
    let value = headers.get_all(name).iter().next_back()?.to_str().ok()?;
    value.rsplit(',').next()?.trim().parse().ok()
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
        assert_eq!(client_ip(&headers, peer, TrustProxy::Off), peer.ip());
        assert_eq!(
            client_ip(&headers, peer, TrustProxy::Proxy),
            "198.51.100.4".parse::<IpAddr>().unwrap()
        );
        headers.append("x-forwarded-for", "192.0.2.9".parse().unwrap());
        assert_eq!(
            client_ip(&headers, peer, TrustProxy::Proxy),
            "192.0.2.9".parse::<IpAddr>().unwrap()
        );
        headers.insert("x-forwarded-for", "nonsense".parse().unwrap());
        assert_eq!(client_ip(&headers, peer, TrustProxy::Proxy), peer.ip());
    }

    #[test]
    fn cloudflares_client_counts_only_from_cloudflare() {
        let peer: SocketAddr = "10.0.1.4:9".parse().unwrap();
        let ip = |text: &str| text.parse::<IpAddr>().unwrap();
        let client = |hop: &str, cf: Option<&str>, trust| {
            let mut headers = HeaderMap::new();
            headers.insert("x-forwarded-for", hop.parse().unwrap());
            if let Some(cf) = cf {
                headers.insert("cf-connecting-ip", cf.parse().unwrap());
            }
            client_ip(&headers, peer, trust)
        };
        let cloudflare = TrustProxy::Cloudflare;
        let (edge, edge6) = ("104.23.162.24", "2a06:98c1:3120::9");
        for edge in [edge, edge6] {
            assert_eq!(
                client(edge, Some("198.51.100.4"), cloudflare),
                ip("198.51.100.4")
            );
        }
        assert_eq!(
            client(edge, Some("2001:db8::1"), cloudflare),
            ip("2001:db8::1")
        );
        // Straight to the proxy, past Cloudflare, with a made-up header.
        assert_eq!(
            client("198.51.100.4", Some("203.0.113.8"), cloudflare),
            ip("198.51.100.4")
        );
        // Without a usable header, the edge is counted.
        assert_eq!(client(edge, None, cloudflare), ip(edge));
        assert_eq!(client(edge, Some("nonsense"), cloudflare), ip(edge));
        // The header means nothing unless Cloudflare is configured.
        assert_eq!(
            client(edge, Some("198.51.100.4"), TrustProxy::Proxy),
            ip(edge)
        );
        assert_eq!(
            client(edge, Some("198.51.100.4"), TrustProxy::Off),
            peer.ip()
        );
    }

    #[test]
    fn cloudflares_ranges_end_where_they_should() {
        for (ip, inside) in [
            ("104.15.255.255", false),
            ("104.16.0.0", true),
            ("104.27.255.255", true),
            ("104.28.0.0", false),
            ("::ffff:172.64.0.1", true),
            ("172.72.0.0", false),
            ("2606:4700::1", true),
            ("2606:4701::1", false),
            ("2a06:98c7:ffff::1", true),
            ("2a06:98c8::1", false),
            ("10.0.1.4", false),
        ] {
            assert_eq!(is_cloudflare(ip.parse().unwrap()), inside, "{ip}");
        }
    }
}
