//! Delivering sealed pushes: to APNs with the app's token key (`direct`),
//! or to another relay or push service that holds it (`forward`).
//!
//! Nothing here logs a device token, a sealed body or a JWT. A device
//! token is part of the APNs URL, so transport errors are logged only
//! after `without_url`.

use std::{
    sync::Mutex,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use anyhow::{Context as _, Result};
use jsonwebtoken::{Algorithm, EncodingKey, Header};
use remote_protocol::push::{
    FORWARDED_HEADER, ForwardPush, ForwardResult, MAX_SEALED, apns_payload,
};
use serde::{Deserialize, Serialize};

use crate::config::ApnsMode;

const APNS_PRODUCTION: &str = "https://api.push.apple.com";
const APNS_SANDBOX: &str = "https://api.sandbox.push.apple.com";
/// How long one request to APNs may take.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(10);
/// How long a whole delivery to APNs may take, including the retry after a
/// refused provider token.
const APNS_SEND_TIMEOUT: Duration = Duration::from_secs(15);
/// How long a forwarder may take: longer than its own APNs delivery, so a
/// slow success isn't reported as `unreachable` (and then retried as a
/// duplicate). Forwarding is one hop ([`FORWARDED_HEADER`]), so this
/// doesn't compound.
const FORWARD_TIMEOUT: Duration = Duration::from_secs(20);
/// APNs drops a notification it couldn't deliver after this long.
const EXPIRATION_SECS: u64 = 60 * 60;
/// APNs refuses provider tokens older than an hour, and updates more often
/// than every 20 minutes.
const JWT_LIFETIME_SECS: u64 = 50 * 60;
/// APNs's own limit on `apns-collapse-id`.
const MAX_COLLAPSE_ID: usize = 64;

/// Why a push wasn't delivered: an APNs reason such as `BadDeviceToken`
/// or `Unregistered`, passed through so the host can drop dead tokens, or
/// one of the relay's own.
pub type Reason = String;

pub const RATE_LIMITED: &str = "rate_limited";
pub const PUSH_UNAVAILABLE: &str = "push_unavailable";
pub const FORWARD_LOOP: &str = "forward_loop";
const UNREACHABLE: &str = "unreachable";

pub enum Pusher {
    Off,
    Direct(Apns),
    Forward(Forwarder),
}

impl Pusher {
    /// Reads the APNs key for `direct`, so a bad one stops the relay at
    /// startup rather than failing every push.
    pub fn new(mode: &ApnsMode) -> Result<Self> {
        Ok(match mode {
            ApnsMode::Off => Self::Off,
            ApnsMode::Direct {
                key_file,
                key_id,
                team_id,
                topic,
                sandbox,
                endpoint,
            } => {
                let pem = std::fs::read(key_file)
                    .with_context(|| format!("reading RELAY_APNS_KEY_FILE {key_file}"))?;
                let key = EncodingKey::from_ec_pem(&pem).context(
                    "RELAY_APNS_KEY_FILE must be an APNs .p8 key (a PKCS#8 P-256 private key)",
                )?;
                let base = endpoint.clone().unwrap_or_else(|| {
                    if *sandbox {
                        APNS_SANDBOX
                    } else {
                        APNS_PRODUCTION
                    }
                    .into()
                });
                Self::Direct(Apns {
                    // APNs speaks only HTTP/2; over TLS this offers ALPN h2.
                    client: reqwest::Client::builder()
                        .http2_prior_knowledge()
                        .timeout(REQUEST_TIMEOUT)
                        .build()?,
                    base: base.trim_end_matches('/').into(),
                    topic: topic.clone(),
                    jwt: JwtCache::new(key, key_id.clone(), team_id.clone()),
                })
            }
            ApnsMode::Forward { url, secret } => Self::Forward(Forwarder {
                client: reqwest::Client::builder()
                    .timeout(FORWARD_TIMEOUT)
                    .build()?,
                url: url.clone(),
                secret: secret.clone(),
            }),
        })
    }

    /// Whether `push` would be refused without asking anyone: push is off
    /// here, or APNs would refuse it.
    pub fn check(&self, push: &ForwardPush) -> Result<(), Reason> {
        match self {
            Self::Off => Err(PUSH_UNAVAILABLE.into()),
            Self::Direct(_) | Self::Forward(_) => validate(push),
        }
    }

    pub fn forwards(&self) -> bool {
        matches!(self, Self::Forward(_))
    }

    pub async fn send(&self, push: &ForwardPush) -> Result<(), Reason> {
        self.check(push)?;
        match self {
            Self::Off => Err(PUSH_UNAVAILABLE.into()),
            Self::Direct(apns) => tokio::time::timeout(APNS_SEND_TIMEOUT, apns.send(push))
                .await
                .unwrap_or_else(|_| {
                    tracing::debug!("APNs unreachable: delivery timed out");
                    Err(UNREACHABLE.into())
                }),
            Self::Forward(forwarder) => forwarder.send(push).await,
        }
    }
}

/// Refuses what APNs would, without asking it, under APNs's own reasons.
fn validate(push: &ForwardPush) -> Result<(), Reason> {
    if push.sealed.is_empty() || push.sealed.len() > MAX_SEALED {
        return Err("PayloadTooLarge".into());
    }
    let token = &push.apns_token;
    if !(64..=200).contains(&token.len()) || !token.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err("BadDeviceToken".into());
    }
    if push
        .collapse_id
        .as_ref()
        .is_some_and(|id| id.len() > MAX_COLLAPSE_ID)
    {
        return Err("BadCollapseId".into());
    }
    Ok(())
}

/// A reason from an upstream answer, kept only if it looks like one, so a
/// misbehaving server can't send the host arbitrary text.
fn clean_reason(reason: String) -> Option<Reason> {
    let ok = !reason.is_empty()
        && reason.len() <= 64
        && reason
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_');
    ok.then_some(reason)
}

fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

fn transport_error(error: reqwest::Error, to: &str) -> Reason {
    let error = error.without_url();
    tracing::debug!(%error, "{to} unreachable");
    UNREACHABLE.into()
}

pub struct Apns {
    client: reqwest::Client,
    base: String,
    topic: String,
    jwt: JwtCache,
}

#[derive(Deserialize)]
struct ApnsError {
    reason: String,
}

impl Apns {
    async fn send(&self, push: &ForwardPush) -> Result<(), Reason> {
        let body = serde_json::to_vec(&apns_payload(&push.sealed)).expect("payloads serialize");
        let mut retried = false;
        loop {
            let now = unix_now();
            let jwt = self.jwt.token(now)?;
            let mut request = self
                .client
                .post(format!("{}/3/device/{}", self.base, push.apns_token))
                .bearer_auth(&jwt)
                .header("apns-topic", &self.topic)
                .header("apns-push-type", "alert")
                .header("apns-priority", "10")
                .header("apns-expiration", (now + EXPIRATION_SECS).to_string())
                .header("content-type", "application/json")
                .body(body.clone());
            if let Some(id) = &push.collapse_id {
                request = request.header("apns-collapse-id", id);
            }
            let response = request
                .send()
                .await
                .map_err(|e| transport_error(e, "APNs"))?;
            let status = response.status();
            if status.is_success() {
                return Ok(());
            }
            let reason = response
                .json::<ApnsError>()
                .await
                .ok()
                .and_then(|e| clean_reason(e.reason))
                .unwrap_or_else(|| format!("apns_{}", status.as_u16()));
            if !retried && matches!(&*reason, "ExpiredProviderToken" | "InvalidProviderToken") {
                tracing::info!(%reason, "APNs refused the provider token; minting a new one");
                self.jwt.invalidate(&jwt);
                retried = true;
                continue;
            }
            return Err(reason);
        }
    }
}

/// The provider token APNs wants on every request: an ES256 JWT signed
/// with the `.p8` key, reused until it's [`JWT_LIFETIME_SECS`] old.
struct JwtCache {
    key: EncodingKey,
    key_id: String,
    team_id: String,
    /// The token and when it was issued (unix seconds).
    current: Mutex<Option<(String, u64)>>,
}

#[derive(Serialize)]
struct Claims<'a> {
    iss: &'a str,
    iat: u64,
}

impl JwtCache {
    fn new(key: EncodingKey, key_id: String, team_id: String) -> Self {
        Self {
            key,
            key_id,
            team_id,
            current: Mutex::new(None),
        }
    }

    fn token(&self, now: u64) -> Result<String, Reason> {
        let mut current = self.current.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((token, iat)) = &*current
            && now.saturating_sub(*iat) < JWT_LIFETIME_SECS
        {
            return Ok(token.clone());
        }
        let mut header = Header::new(Algorithm::ES256);
        header.kid = Some(self.key_id.clone());
        let claims = Claims {
            iss: &self.team_id,
            iat: now,
        };
        let token = jsonwebtoken::encode(&header, &claims, &self.key).map_err(|error| {
            tracing::warn!(%error, "couldn't sign an APNs provider token");
            "InvalidProviderToken".to_string()
        })?;
        *current = Some((token.clone(), now));
        Ok(token)
    }

    /// Forgets `token` after APNs refused it, unless another request has
    /// already replaced it.
    fn invalidate(&self, token: &str) {
        let mut current = self.current.lock().unwrap_or_else(|e| e.into_inner());
        if current.as_ref().is_some_and(|(t, _)| t == token) {
            *current = None;
        }
    }
}

pub struct Forwarder {
    client: reqwest::Client,
    url: String,
    secret: String,
}

impl Forwarder {
    async fn send(&self, push: &ForwardPush) -> Result<(), Reason> {
        let response = self
            .client
            .post(&self.url)
            .bearer_auth(&self.secret)
            .header(FORWARDED_HEADER, "1")
            .json(push)
            .send()
            .await
            .map_err(|e| transport_error(e, "push forwarder"))?;
        let status = response.status();
        if status == reqwest::StatusCode::TOO_MANY_REQUESTS {
            return Err(RATE_LIMITED.into());
        }
        if !status.is_success() {
            return Err(format!("forward_{}", status.as_u16()));
        }
        match response.json::<ForwardResult>().await {
            Ok(ForwardResult { ok: true, .. }) => Ok(()),
            Ok(ForwardResult { reason, .. }) => Err(reason
                .and_then(clean_reason)
                .unwrap_or_else(|| "forward_failed".into())),
            Err(_) => Err("forward_failed".into()),
        }
    }
}

/// The credentials of an `Authorization: Bearer …` header. The scheme is
/// case-insensitive (RFC 7235).
pub fn bearer(value: &str) -> Option<&str> {
    let (scheme, credentials) = value.trim().split_once(' ')?;
    scheme
        .eq_ignore_ascii_case("bearer")
        .then(|| credentials.trim())
}

/// Compares bearer secrets in time that doesn't depend on where they
/// differ.
pub fn secret_matches(given: &str, secret: &str) -> bool {
    use sha2::{Digest as _, Sha256};
    let (a, b) = (Sha256::digest(given), Sha256::digest(secret));
    a.iter().zip(b.iter()).fold(0, |acc, (x, y)| acc | (x ^ y)) == 0
}

#[cfg(test)]
mod tests {
    use super::*;

    fn push(token: &str, sealed: usize, collapse_id: Option<&str>) -> ForwardPush {
        ForwardPush {
            apns_token: token.into(),
            sealed: vec![1; sealed],
            collapse_id: collapse_id.map(Into::into),
        }
    }

    #[test]
    fn validate_refuses_what_apns_would() {
        let token = "ab".repeat(32);
        assert_eq!(validate(&push(&token, 100, Some("s1"))), Ok(()));
        assert_eq!(validate(&push(&token, MAX_SEALED, None)), Ok(()));
        let too_large = Err("PayloadTooLarge".to_string());
        assert_eq!(validate(&push(&token, MAX_SEALED + 1, None)), too_large);
        assert_eq!(validate(&push(&token, 0, None)), too_large);
        let bad_token = Err("BadDeviceToken".to_string());
        assert_eq!(validate(&push(&"ab".repeat(31), 1, None)), bad_token);
        assert_eq!(validate(&push(&"zz".repeat(32), 1, None)), bad_token);
        assert_eq!(validate(&push(&"ab".repeat(101), 1, None)), bad_token);
        // A token can't smuggle a path into the APNs URL.
        assert_eq!(
            validate(&push(&format!("{}/../x", "ab".repeat(32)), 1, None)),
            bad_token
        );
        assert_eq!(
            validate(&push(&token, 1, Some(&"c".repeat(65)))),
            Err("BadCollapseId".to_string())
        );
    }

    #[test]
    fn upstream_reasons_are_kept_only_when_plain() {
        assert_eq!(
            clean_reason("Unregistered".into()).as_deref(),
            Some("Unregistered")
        );
        assert_eq!(
            clean_reason("rate_limited".into()).as_deref(),
            Some("rate_limited")
        );
        assert_eq!(clean_reason(String::new()), None);
        assert_eq!(clean_reason("has spaces".into()), None);
        assert_eq!(clean_reason("x".repeat(65)), None);
    }

    #[test]
    fn the_provider_token_lasts_fifty_minutes() {
        let mut bytes = [0; 32];
        getrandom::fill(&mut bytes).unwrap();
        let key = p256::SecretKey::from_slice(&bytes).unwrap();
        let pem = p256::pkcs8::EncodePrivateKey::to_pkcs8_pem(&key, Default::default()).unwrap();
        let cache = JwtCache::new(
            EncodingKey::from_ec_pem(pem.as_bytes()).unwrap(),
            "KEY123".into(),
            "TEAM45".into(),
        );
        let t = 1_800_000_000;
        let first = cache.token(t).unwrap();
        assert_eq!(cache.token(t + 49 * 60).unwrap(), first);
        let second = cache.token(t + 51 * 60).unwrap();
        assert_ne!(second, first);
        // Refusing an old token doesn't throw away its replacement.
        cache.invalidate(&first);
        assert_eq!(cache.token(t + 52 * 60).unwrap(), second);
        cache.invalidate(&second);
        assert_ne!(cache.token(t + 52 * 60).unwrap(), second);
    }

    #[test]
    fn bearer_schemes_ignore_case() {
        assert_eq!(bearer("Bearer s3cret"), Some("s3cret"));
        assert_eq!(bearer("bearer s3cret"), Some("s3cret"));
        assert_eq!(bearer("BEARER  s3cret "), Some("s3cret"));
        assert_eq!(bearer("Basic s3cret"), None);
        assert_eq!(bearer("s3cret"), None);
    }

    #[test]
    fn secrets_compare_whole() {
        assert!(secret_matches("s3cret", "s3cret"));
        assert!(!secret_matches("s3cre", "s3cret"));
        assert!(!secret_matches("", "s3cret"));
    }
}
