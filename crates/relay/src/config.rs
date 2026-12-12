//! The relay's settings, all from environment variables.

use std::net::SocketAddr;

use anyhow::{Context as _, Result, bail};

#[derive(Clone, Debug, PartialEq)]
pub struct RelayConfig {
    /// `RELAY_BIND`; plain HTTP, behind a TLS-terminating proxy.
    pub bind: SocketAddr,
    pub apns: ApnsMode,
    pub limits: Limits,
    /// `RELAY_TRUST_PROXY`: where the client's address comes from.
    pub trust_proxy: TrustProxy,
    /// `RELAY_PUSH_SECRET`: the bearer secret other relays send to this
    /// one's `POST /v1/push`. Unset, the endpoint isn't served.
    pub push_secret: Option<String>,
}

/// Whose word the relay takes for a client's address, which every per-IP
/// limit counts by (`RELAY_TRUST_PROXY`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TrustProxy {
    /// Nobody's: the socket's peer is the client.
    #[default]
    Off,
    /// `1`: a proxy in front of the relay, whose `X-Forwarded-For` hop is
    /// the client.
    Proxy,
    /// `cloudflare`: the same proxy, with Cloudflare in front of it. When
    /// the proxy's hop is one of Cloudflare's addresses, the client is in
    /// `CF-Connecting-IP`.
    Cloudflare,
}

/// How the relay delivers pushes (`RELAY_APNS_MODE`).
#[derive(Clone, Debug, PartialEq)]
pub enum ApnsMode {
    /// `off`: pushes are refused with `push_unavailable`.
    Off,
    /// `direct`: to APNs with the app's token key.
    Direct {
        /// `RELAY_APNS_KEY_FILE`: the `.p8` key. A file, so the key stays
        /// out of the environment.
        key_file: String,
        /// `RELAY_APNS_KEY_ID`
        key_id: String,
        /// `RELAY_APNS_TEAM_ID`
        team_id: String,
        /// `RELAY_APNS_TOPIC`: the app's bundle id.
        topic: String,
        /// `RELAY_APNS_SANDBOX=1` for development builds.
        sandbox: bool,
        /// `RELAY_APNS_URL`: another APNs base URL, for tests or an egress
        /// proxy. Unset, the production or sandbox server per `sandbox`.
        endpoint: Option<String>,
    },
    /// `forward`: to another relay or push service that holds the key,
    /// for self-hosted relays.
    Forward {
        /// `RELAY_APNS_FORWARD_URL`: the full URL of its `POST /v1/push`.
        url: String,
        /// `RELAY_APNS_FORWARD_SECRET`: the bearer secret it expects.
        secret: String,
    },
}

#[derive(Clone, Debug, PartialEq)]
pub struct Limits {
    /// `RELAY_MAX_HOSTS`
    pub max_hosts: usize,
    /// `RELAY_MAX_CHANNELS_PER_HOST`
    pub max_channels_per_host: usize,
    /// `RELAY_MAX_CONNECTS_PER_IP_MINUTE`
    pub connects_per_ip_minute: u32,
    /// `RELAY_AUTH_TIMEOUT_SECS`: time to answer the challenge.
    pub auth_timeout_secs: u64,
    /// `RELAY_PING_SECS`: how often an open socket is pinged.
    pub ping_interval_secs: u64,
    /// `RELAY_IDLE_TIMEOUT_SECS`: a socket that sends nothing, not even a
    /// pong, for this long is closed.
    pub idle_timeout_secs: u64,
    /// `RELAY_WRITE_TIMEOUT_SECS`: a socket that can't take a frame for
    /// this long, because its client stopped reading or its queue stayed
    /// full, is dropped.
    pub write_timeout_secs: u64,
    /// `RELAY_MAX_PUSHES_PER_HOST_MINUTE`
    pub pushes_per_host_minute: u32,
    /// `RELAY_MAX_FORWARDED_PUSHES_PER_IP_MINUTE`: pushes other relays may
    /// hand to this one's `/v1/push`, per client address.
    pub forwarded_pushes_per_ip_minute: u32,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_hosts: 1000,
            max_channels_per_host: 16,
            connects_per_ip_minute: 30,
            auth_timeout_secs: 10,
            ping_interval_secs: 30,
            idle_timeout_secs: 75,
            write_timeout_secs: 10,
            pushes_per_host_minute: 60,
            forwarded_pushes_per_ip_minute: 600,
        }
    }
}

impl RelayConfig {
    pub fn from_env() -> Result<Self> {
        Self::from_lookup(|key| std::env::var(key).ok())
    }

    pub fn from_lookup(var: impl Fn(&str) -> Option<String>) -> Result<Self> {
        // An empty value counts as unset: compose's `${VAR:-}` passes one
        // for a variable nobody set.
        let required =
            |key: &str| optional(&var, key).with_context(|| format!("{key} is required"));
        let bind = var("RELAY_BIND")
            .unwrap_or_else(|| "0.0.0.0:8080".into())
            .parse()
            .context("RELAY_BIND must be an address such as 0.0.0.0:8080")?;
        let apns = match var("RELAY_APNS_MODE").as_deref().unwrap_or("off") {
            "off" => ApnsMode::Off,
            "direct" => ApnsMode::Direct {
                key_file: required("RELAY_APNS_KEY_FILE")?,
                key_id: required("RELAY_APNS_KEY_ID")?,
                team_id: required("RELAY_APNS_TEAM_ID")?,
                topic: required("RELAY_APNS_TOPIC")?,
                sandbox: flag(&var, "RELAY_APNS_SANDBOX")?,
                endpoint: optional(&var, "RELAY_APNS_URL"),
            },
            "forward" => ApnsMode::Forward {
                url: required("RELAY_APNS_FORWARD_URL")?,
                secret: required("RELAY_APNS_FORWARD_SECRET")?,
            },
            other => bail!("RELAY_APNS_MODE must be off, direct or forward, not {other:?}"),
        };
        let defaults = Limits::default();
        let limits = Limits {
            max_hosts: limit(&var, "RELAY_MAX_HOSTS", defaults.max_hosts)?,
            max_channels_per_host: limit(
                &var,
                "RELAY_MAX_CHANNELS_PER_HOST",
                defaults.max_channels_per_host,
            )?,
            connects_per_ip_minute: limit(
                &var,
                "RELAY_MAX_CONNECTS_PER_IP_MINUTE",
                defaults.connects_per_ip_minute,
            )?,
            auth_timeout_secs: limit(&var, "RELAY_AUTH_TIMEOUT_SECS", defaults.auth_timeout_secs)?,
            ping_interval_secs: limit(&var, "RELAY_PING_SECS", defaults.ping_interval_secs)?,
            idle_timeout_secs: limit(&var, "RELAY_IDLE_TIMEOUT_SECS", defaults.idle_timeout_secs)?,
            write_timeout_secs: limit(
                &var,
                "RELAY_WRITE_TIMEOUT_SECS",
                defaults.write_timeout_secs,
            )?,
            pushes_per_host_minute: limit(
                &var,
                "RELAY_MAX_PUSHES_PER_HOST_MINUTE",
                defaults.pushes_per_host_minute,
            )?,
            forwarded_pushes_per_ip_minute: limit(
                &var,
                "RELAY_MAX_FORWARDED_PUSHES_PER_IP_MINUTE",
                defaults.forwarded_pushes_per_ip_minute,
            )?,
        };
        if limits.idle_timeout_secs <= limits.ping_interval_secs {
            bail!(
                "RELAY_IDLE_TIMEOUT_SECS ({}) must be longer than RELAY_PING_SECS ({}), \
                 or quiet sockets close before a ping is answered",
                limits.idle_timeout_secs,
                limits.ping_interval_secs
            );
        }
        let trust_proxy = if optional(&var, "RELAY_TRUST_PROXY")
            .is_some_and(|text| text.eq_ignore_ascii_case("cloudflare"))
        {
            TrustProxy::Cloudflare
        } else if flag(&var, "RELAY_TRUST_PROXY")
            .context("RELAY_TRUST_PROXY must be cloudflare, or on or off")?
        {
            TrustProxy::Proxy
        } else {
            TrustProxy::Off
        };
        let push_secret = optional(&var, "RELAY_PUSH_SECRET");
        Ok(Self {
            bind,
            apns,
            limits,
            trust_proxy,
            push_secret,
        })
    }
}

/// A setting that may be left out, trimmed: a secret from a CRLF env file
/// or a file ending in a newline must still match. Empty counts as unset.
fn optional(var: &impl Fn(&str) -> Option<String>, key: &str) -> Option<String> {
    var(key)
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
}

/// An on/off setting from `key`, off when unset. Anything but the usual
/// spellings is an error, so a typo doesn't silently leave it off.
fn flag(var: &impl Fn(&str) -> Option<String>, key: &str) -> Result<bool> {
    let Some(text) = var(key) else {
        return Ok(false);
    };
    match text.trim().to_ascii_lowercase().as_str() {
        "1" | "true" | "yes" | "on" => Ok(true),
        "0" | "false" | "no" | "off" | "" => Ok(false),
        _ => bail!("{key} must be 1 or 0 (true/false, yes/no, on/off), not {text:?}"),
    }
}

/// A limit from `key`, parsed straight into its type so a value it can't
/// hold is an error rather than wrapping around, and at least 1, since a
/// zero limit would refuse everyone.
fn limit<T>(var: &impl Fn(&str) -> Option<String>, key: &str, default: T) -> Result<T>
where
    T: std::str::FromStr + Default + PartialEq,
{
    let Some(text) = var(key) else {
        return Ok(default);
    };
    match text.trim().parse::<T>() {
        Ok(value) if value != T::default() => Ok(value),
        Ok(_) => bail!("{key} must be at least 1"),
        Err(_) => bail!("{key} must be a whole number in range, not {text:?}"),
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use super::*;

    fn config(vars: &[(&str, &str)]) -> Result<RelayConfig> {
        let vars: HashMap<String, String> = vars
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect();
        RelayConfig::from_lookup(|key| vars.get(key).cloned())
    }

    #[test]
    fn defaults_listen_on_8080_without_push() {
        let config = config(&[]).unwrap();
        assert_eq!(config.bind, "0.0.0.0:8080".parse().unwrap());
        assert_eq!(config.apns, ApnsMode::Off);
        assert_eq!(config.limits, Limits::default());
        assert_eq!(config.trust_proxy, TrustProxy::Off);
        assert_eq!(config.push_secret, None);
    }

    #[test]
    fn idle_limits_and_proxy_trust_are_read() {
        let config = config(&[
            ("RELAY_PING_SECS", "5"),
            ("RELAY_IDLE_TIMEOUT_SECS", "12"),
            ("RELAY_TRUST_PROXY", "1"),
        ])
        .unwrap();
        assert_eq!(config.limits.ping_interval_secs, 5);
        assert_eq!(config.limits.idle_timeout_secs, 12);
        assert_eq!(config.trust_proxy, TrustProxy::Proxy);
        for (value, trust) in [
            ("TRUE", TrustProxy::Proxy),
            ("yes", TrustProxy::Proxy),
            ("cloudflare", TrustProxy::Cloudflare),
            (" Cloudflare\n", TrustProxy::Cloudflare),
            ("Off", TrustProxy::Off),
            ("0", TrustProxy::Off),
            ("", TrustProxy::Off),
        ] {
            let config = super::tests::config(&[("RELAY_TRUST_PROXY", value)]).unwrap();
            assert_eq!(config.trust_proxy, trust, "{value}");
        }
        assert!(super::tests::config(&[("RELAY_TRUST_PROXY", "maybe")]).is_err());
        let direct = [
            ("RELAY_APNS_MODE", "direct"),
            ("RELAY_APNS_KEY_FILE", "/k.p8"),
            ("RELAY_APNS_KEY_ID", "K"),
            ("RELAY_APNS_TEAM_ID", "T"),
            ("RELAY_APNS_TOPIC", "t"),
        ];
        let sandbox = |value| {
            let mut vars = direct.to_vec();
            vars.push(("RELAY_APNS_SANDBOX", value));
            super::tests::config(&vars)
        };
        assert!(sandbox("enabled").is_err());
        assert!(matches!(
            sandbox("Yes").unwrap().apns,
            ApnsMode::Direct { sandbox: true, .. }
        ));
    }

    #[test]
    fn idle_timeout_must_outlast_the_ping() {
        assert!(config(&[("RELAY_PING_SECS", "75")]).is_err());
        assert!(config(&[("RELAY_PING_SECS", "60")]).is_ok());
        assert!(config(&[("RELAY_IDLE_TIMEOUT_SECS", "20")]).is_err());
        assert!(config(&[("RELAY_IDLE_TIMEOUT_SECS", "30")]).is_err());
        assert!(config(&[("RELAY_IDLE_TIMEOUT_SECS", "31")]).is_ok());
    }

    #[test]
    fn direct_push_needs_its_key_settings() {
        assert!(config(&[("RELAY_APNS_MODE", "direct")]).is_err());
        let error = config(&[
            ("RELAY_APNS_MODE", "direct"),
            ("RELAY_APNS_KEY_FILE", "/run/secrets/apns.p8"),
            ("RELAY_APNS_KEY_ID", "K"),
            ("RELAY_APNS_TEAM_ID", " "),
            ("RELAY_APNS_TOPIC", "cz.uxsoft.girard"),
        ])
        .unwrap_err();
        assert_eq!(error.to_string(), "RELAY_APNS_TEAM_ID is required");
        assert!(
            config(&[
                ("RELAY_APNS_MODE", "forward"),
                ("RELAY_APNS_FORWARD_URL", "")
            ])
            .is_err()
        );
        let error = config(&[
            ("RELAY_APNS_MODE", "forward"),
            ("RELAY_APNS_FORWARD_URL", "https://push.example/v1/push"),
        ])
        .unwrap_err();
        assert_eq!(error.to_string(), "RELAY_APNS_FORWARD_SECRET is required");
        assert_eq!(
            config(&[
                ("RELAY_APNS_MODE", "forward"),
                ("RELAY_APNS_FORWARD_URL", "https://push.example/v1/push"),
                ("RELAY_APNS_FORWARD_SECRET", "s3cret"),
            ])
            .unwrap()
            .apns,
            ApnsMode::Forward {
                url: "https://push.example/v1/push".into(),
                secret: "s3cret".into(),
            }
        );
        let config = config(&[
            ("RELAY_APNS_MODE", "direct"),
            ("RELAY_APNS_KEY_FILE", "/run/secrets/apns.p8"),
            ("RELAY_APNS_KEY_ID", "K"),
            ("RELAY_APNS_TEAM_ID", "T"),
            ("RELAY_APNS_TOPIC", "cz.uxsoft.girard"),
        ])
        .unwrap();
        assert!(matches!(
            config.apns,
            ApnsMode::Direct {
                sandbox: false,
                endpoint: None,
                ..
            }
        ));
    }

    #[test]
    fn push_settings_are_read() {
        let config = config(&[
            ("RELAY_APNS_MODE", "direct"),
            ("RELAY_APNS_KEY_FILE", "/k.p8"),
            ("RELAY_APNS_KEY_ID", "K"),
            ("RELAY_APNS_TEAM_ID", "T"),
            ("RELAY_APNS_TOPIC", "t"),
            ("RELAY_APNS_URL", "http://127.0.0.1:9"),
            ("RELAY_PUSH_SECRET", "shared"),
            ("RELAY_MAX_PUSHES_PER_HOST_MINUTE", "5"),
            ("RELAY_MAX_FORWARDED_PUSHES_PER_IP_MINUTE", "50"),
        ])
        .unwrap();
        assert!(matches!(
            config.apns,
            ApnsMode::Direct { endpoint: Some(ref url), .. } if url == "http://127.0.0.1:9"
        ));
        assert_eq!(config.push_secret.as_deref(), Some("shared"));
        assert_eq!(
            super::tests::config(&[("RELAY_PUSH_SECRET", "s3cret\r\n")])
                .unwrap()
                .push_secret
                .as_deref(),
            Some("s3cret")
        );
        assert_eq!(config.limits.pushes_per_host_minute, 5);
        assert_eq!(config.limits.forwarded_pushes_per_ip_minute, 50);
        assert_eq!(
            super::tests::config(&[("RELAY_PUSH_SECRET", " ")])
                .unwrap()
                .push_secret,
            None
        );
        assert!(super::tests::config(&[("RELAY_MAX_PUSHES_PER_HOST_MINUTE", "0")]).is_err());
    }

    #[test]
    fn bad_values_are_errors() {
        assert!(config(&[("RELAY_APNS_MODE", "carrier-pigeon")]).is_err());
        assert!(config(&[("RELAY_MAX_HOSTS", "many")]).is_err());
        assert!(config(&[("RELAY_MAX_CONNECTS_PER_IP_MINUTE", "4294967296")]).is_err());
        assert!(config(&[("RELAY_MAX_CHANNELS_PER_HOST", "0")]).is_err());
        assert!(config(&[("RELAY_AUTH_TIMEOUT_SECS", "-1")]).is_err());
        assert!(config(&[("RELAY_PING_SECS", "0")]).is_err());
        let ok = config(&[("RELAY_MAX_CONNECTS_PER_IP_MINUTE", "4294967295")]).unwrap();
        assert_eq!(ok.limits.connects_per_ip_minute, u32::MAX);
        assert!(config(&[("RELAY_BIND", "localhost")]).is_err());
    }
}
