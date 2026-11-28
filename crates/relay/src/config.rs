//! The relay's settings, all from environment variables.

use std::net::SocketAddr;

use anyhow::{Context as _, Result, bail};

#[derive(Clone, Debug, PartialEq)]
pub struct RelayConfig {
    /// `RELAY_BIND`; plain HTTP, behind a TLS-terminating proxy.
    pub bind: SocketAddr,
    pub apns: ApnsMode,
    pub limits: Limits,
    /// `RELAY_TRUST_PROXY=1`: take the client's address from the first
    /// `X-Forwarded-For` hop, for a relay behind a proxy that sets it.
    pub trust_proxy: bool,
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
    },
    /// `forward`: to another relay or push service that holds the key
    /// (`RELAY_APNS_FORWARD_URL`), for self-hosted relays.
    Forward { url: String },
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
        }
    }
}

impl RelayConfig {
    pub fn from_env() -> Result<Self> {
        Self::from_lookup(|key| std::env::var(key).ok())
    }

    pub fn from_lookup(var: impl Fn(&str) -> Option<String>) -> Result<Self> {
        let required = |key: &str| var(key).with_context(|| format!("{key} is required"));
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
                sandbox: var("RELAY_APNS_SANDBOX").is_some_and(|v| v == "1" || v == "true"),
            },
            "forward" => ApnsMode::Forward {
                url: required("RELAY_APNS_FORWARD_URL")?,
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
        };
        let trust_proxy = var("RELAY_TRUST_PROXY").is_some_and(|v| v == "1" || v == "true");
        Ok(Self {
            bind,
            apns,
            limits,
            trust_proxy,
        })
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
        assert!(!config.trust_proxy);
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
        assert!(config.trust_proxy);
    }

    #[test]
    fn direct_push_needs_its_key_settings() {
        assert!(config(&[("RELAY_APNS_MODE", "direct")]).is_err());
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
            ApnsMode::Direct { sandbox: false, .. }
        ));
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
