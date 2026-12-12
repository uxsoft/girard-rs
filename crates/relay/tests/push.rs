//! Push delivery against a fake APNs: an HTTP/2 server on a loopback port
//! that records each request and answers by device token.

mod common;

use std::{collections::HashMap, net::SocketAddr, path::PathBuf, time::Duration};

use axum::{
    Json, Router,
    body::Bytes,
    extract::{Path, State},
    http::{HeaderMap, StatusCode, Version},
    response::{IntoResponse as _, Response},
    routing::post,
};
use common::{Host, config, limits, start_with, unix_now};
use jsonwebtoken::{Algorithm, DecodingKey, Validation};
use p256::pkcs8::{EncodePrivateKey as _, EncodePublicKey as _, LineEnding};
use relay::{RelayConfig, config::ApnsMode};
use remote_protocol::{
    RelayKey,
    push::{MAX_SEALED, apns_payload},
    relay::{ClientMessage, RelayMessage},
};
use serde::Deserialize;
use tokio::sync::mpsc;

const KEY_ID: &str = "KEY1234567";
const TEAM_ID: &str = "TEAM123456";
const TOPIC: &str = "cz.uxsoft.girard";

fn ok_token() -> String {
    "a1".repeat(32)
}
/// Answered `400 BadDeviceToken`.
fn bad_token() -> String {
    "badd".repeat(16)
}
/// Answered `410 Unregistered`.
fn gone_token() -> String {
    "dead".repeat(16)
}

/// One request the fake APNs got.
struct Seen {
    version: Version,
    token: String,
    headers: HeaderMap,
    body: Bytes,
}

struct FakeApns {
    addr: SocketAddr,
    seen: mpsc::UnboundedReceiver<Seen>,
    /// The `.p8` key the relay signs with, and the public half to check.
    key_file: PathBuf,
    public_pem: String,
    _dir: tempfile::TempDir,
}

impl FakeApns {
    async fn start() -> Self {
        let (tx, seen) = mpsc::unbounded_channel();
        let app = Router::new()
            .route("/3/device/{token}", post(apns))
            .with_state(tx);
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

        let mut bytes = [0; 32];
        getrandom::fill(&mut bytes).unwrap();
        let key = p256::SecretKey::from_slice(&bytes).unwrap();
        let dir = tempfile::tempdir().unwrap();
        let key_file = dir.path().join("AuthKey.p8");
        std::fs::write(
            &key_file,
            key.to_pkcs8_pem(LineEnding::LF).unwrap().as_bytes(),
        )
        .unwrap();
        let public_pem = key.public_key().to_public_key_pem(LineEnding::LF).unwrap();
        Self {
            addr,
            seen,
            key_file,
            public_pem,
            _dir: dir,
        }
    }

    fn mode(&self) -> ApnsMode {
        ApnsMode::Direct {
            key_file: self.key_file.to_str().unwrap().into(),
            key_id: KEY_ID.into(),
            team_id: TEAM_ID.into(),
            topic: TOPIC.into(),
            sandbox: false,
            endpoint: Some(format!("http://{}", self.addr)),
        }
    }

    async fn next(&mut self) -> Seen {
        tokio::time::timeout(Duration::from_secs(5), self.seen.recv())
            .await
            .expect("a request in time")
            .unwrap()
    }
}

async fn apns(
    State(tx): State<mpsc::UnboundedSender<Seen>>,
    Path(token): Path<String>,
    version: Version,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let answer = if token == bad_token() {
        (StatusCode::BAD_REQUEST, "BadDeviceToken")
    } else if token == gone_token() {
        (StatusCode::GONE, "Unregistered")
    } else {
        (StatusCode::OK, "")
    };
    let _ = tx.send(Seen {
        version,
        token,
        headers,
        body,
    });
    match answer {
        (StatusCode::OK, _) => StatusCode::OK.into_response(),
        (status, reason) => (status, Json(serde_json::json!({ "reason": reason }))).into_response(),
    }
}

fn relay_config(apns: ApnsMode, push_secret: Option<&str>) -> RelayConfig {
    RelayConfig {
        apns,
        push_secret: push_secret.map(Into::into),
        ..config(limits())
    }
}

fn push(id: u64, apns_token: String, sealed: Vec<u8>, collapse_id: Option<&str>) -> ClientMessage {
    ClientMessage::Push {
        id,
        apns_token,
        sealed,
        collapse_id: collapse_id.map(Into::into),
    }
}

/// Sends a push and waits for its result.
async fn result_of(host: &mut Host, message: ClientMessage) -> (bool, Option<String>) {
    let ClientMessage::Push { id, .. } = message else {
        unreachable!()
    };
    host.client.send_json(&message).await;
    match host.client.recv_control().await {
        RelayMessage::PushResult {
            id: got,
            ok,
            reason,
        } if got == id => (ok, reason),
        other => panic!("expected push result {id}, got {other:?}"),
    }
}

fn header<'a>(headers: &'a HeaderMap, name: &str) -> &'a str {
    headers
        .get(name)
        .unwrap_or_else(|| panic!("{name} is set"))
        .to_str()
        .unwrap()
}

#[derive(Deserialize)]
struct Claims {
    iss: String,
    iat: u64,
}

#[tokio::test]
async fn direct_push_reaches_apns() {
    let mut apns = FakeApns::start().await;
    let addr = start_with(relay_config(apns.mode(), None)).await;
    let mut host = Host::connect(addr, &RelayKey::generate()).await;
    let sealed = vec![1, 2, 3, 0xff];
    let (ok, reason) = result_of(&mut host, push(1, ok_token(), sealed.clone(), Some("s1"))).await;
    assert!(ok, "{reason:?}");
    assert_eq!(reason, None);

    let seen = apns.next().await;
    assert_eq!(seen.version, Version::HTTP_2);
    assert_eq!(seen.token, ok_token());
    let headers = &seen.headers;
    assert_eq!(header(headers, "apns-topic"), TOPIC);
    assert_eq!(header(headers, "apns-push-type"), "alert");
    assert_eq!(header(headers, "apns-collapse-id"), "s1");
    let expiration: u64 = header(headers, "apns-expiration").parse().unwrap();
    let now = unix_now() as u64;
    assert!(
        (now + 3500..now + 3700).contains(&expiration),
        "{expiration}"
    );

    let jwt = header(headers, "authorization")
        .strip_prefix("Bearer ")
        .expect("a bearer token");
    let jwt_header = jsonwebtoken::decode_header(jwt).unwrap();
    assert_eq!(jwt_header.alg, Algorithm::ES256);
    assert_eq!(jwt_header.kid.as_deref(), Some(KEY_ID));
    let mut validation = Validation::new(Algorithm::ES256);
    validation.required_spec_claims.clear();
    validation.validate_exp = false;
    let claims = jsonwebtoken::decode::<Claims>(
        jwt,
        &DecodingKey::from_ec_pem(apns.public_pem.as_bytes()).unwrap(),
        &validation,
    )
    .expect("the JWT verifies with the key's public half")
    .claims;
    assert_eq!(claims.iss, TEAM_ID);
    assert!(claims.iat.abs_diff(now) < 60);

    let body: serde_json::Value = serde_json::from_slice(&seen.body).unwrap();
    assert_eq!(body, apns_payload(&sealed));

    // Without a collapse id, the header is left out, and the token reused.
    assert!(
        result_of(&mut host, push(2, ok_token(), vec![1], None))
            .await
            .0
    );
    let seen = apns.next().await;
    assert!(seen.headers.get("apns-collapse-id").is_none());
    assert_eq!(
        header(&seen.headers, "authorization"),
        header(headers, "authorization")
    );
}

#[tokio::test]
async fn apns_reasons_pass_through() {
    let apns = FakeApns::start().await;
    let addr = start_with(relay_config(apns.mode(), None)).await;
    let mut host = Host::connect(addr, &RelayKey::generate()).await;
    assert_eq!(
        result_of(&mut host, push(1, bad_token(), vec![1], None)).await,
        (false, Some("BadDeviceToken".into()))
    );
    assert_eq!(
        result_of(&mut host, push(2, gone_token(), vec![1], None)).await,
        (false, Some("Unregistered".into()))
    );
}

#[tokio::test]
async fn oversize_sealed_is_refused_without_calling_apns() {
    let mut apns = FakeApns::start().await;
    let addr = start_with(relay_config(apns.mode(), None)).await;
    let mut host = Host::connect(addr, &RelayKey::generate()).await;
    assert_eq!(
        result_of(
            &mut host,
            push(1, ok_token(), vec![1; MAX_SEALED + 1], None)
        )
        .await,
        (false, Some("PayloadTooLarge".into()))
    );
    assert_eq!(
        result_of(&mut host, push(2, "not hex".into(), vec![1], None)).await,
        (false, Some("BadDeviceToken".into()))
    );
    // The cap itself passes, and is the first request APNs sees.
    assert!(
        result_of(&mut host, push(3, ok_token(), vec![1; MAX_SEALED], None))
            .await
            .0
    );
    assert_eq!(apns.next().await.token, ok_token());
    assert!(apns.seen.try_recv().is_err());
}

fn with_limits(config: RelayConfig, limits: relay::config::Limits) -> RelayConfig {
    RelayConfig { limits, ..config }
}

#[tokio::test]
async fn pushes_are_rate_limited_per_host() {
    let apns = FakeApns::start().await;
    let addr = start_with(with_limits(
        relay_config(apns.mode(), None),
        relay::config::Limits {
            pushes_per_host_minute: 3,
            ..limits()
        },
    ))
    .await;
    let key = RelayKey::generate();
    let mut host = Host::connect(addr, &key).await;
    for id in 1..=4 {
        host.client
            .send_json(&push(id, ok_token(), vec![1], None))
            .await;
    }
    // Results come back as they finish, not in order.
    let mut results = HashMap::new();
    for _ in 1..=4 {
        let RelayMessage::PushResult { id, ok, reason } = host.client.recv_control().await else {
            panic!("expected a push result");
        };
        results.insert(id, (ok, reason));
    }
    for id in 1..=3 {
        assert_eq!(results[&id], (true, None));
    }
    assert_eq!(results[&4], (false, Some("rate_limited".into())));

    // Reconnecting doesn't reset the budget; another host has its own.
    host.client.close().await;
    let mut host = Host::connect(addr, &key).await;
    assert_eq!(
        result_of(&mut host, push(5, ok_token(), vec![1], None)).await,
        (false, Some("rate_limited".into()))
    );
    let mut other = Host::connect(addr, &RelayKey::generate()).await;
    assert!(
        result_of(&mut other, push(6, ok_token(), vec![1], None))
            .await
            .0
    );
}

#[tokio::test]
async fn refused_pushes_dont_count_against_the_limit() {
    let apns = FakeApns::start().await;
    let one_a_minute = relay::config::Limits {
        pushes_per_host_minute: 1,
        ..limits()
    };
    // With push off, every push says so, never `rate_limited`.
    let addr = start_with(with_limits(config(limits()), one_a_minute.clone())).await;
    let mut host = Host::connect(addr, &RelayKey::generate()).await;
    for id in 1..=3 {
        assert_eq!(
            result_of(&mut host, push(id, ok_token(), vec![1], None)).await,
            (false, Some("push_unavailable".into()))
        );
    }
    // A push APNs would refuse doesn't use up the one allowed.
    let addr = start_with(with_limits(relay_config(apns.mode(), None), one_a_minute)).await;
    let mut host = Host::connect(addr, &RelayKey::generate()).await;
    assert_eq!(
        result_of(&mut host, push(1, "nothex".into(), vec![1], None)).await,
        (false, Some("BadDeviceToken".into()))
    );
    assert!(
        result_of(&mut host, push(2, ok_token(), vec![1], None))
            .await
            .0
    );
}

#[tokio::test]
async fn forward_mode_uses_another_relays_v1_push() {
    let mut apns = FakeApns::start().await;
    let upstream = start_with(relay_config(apns.mode(), Some("shared"))).await;
    let addr = start_with(relay_config(
        ApnsMode::Forward {
            url: format!("http://{upstream}/v1/push"),
            secret: "shared".into(),
        },
        None,
    ))
    .await;
    let mut host = Host::connect(addr, &RelayKey::generate()).await;
    let sealed: Vec<u8> = (0..=255).collect();
    let (ok, reason) = result_of(&mut host, push(1, ok_token(), sealed.clone(), Some("s2"))).await;
    assert!(ok, "{reason:?}");
    let seen = apns.next().await;
    assert_eq!(seen.token, ok_token());
    assert_eq!(header(&seen.headers, "apns-collapse-id"), "s2");
    let body: serde_json::Value = serde_json::from_slice(&seen.body).unwrap();
    assert_eq!(body, apns_payload(&sealed));

    // APNs reasons come back through both relays.
    assert_eq!(
        result_of(&mut host, push(2, gone_token(), vec![1], None)).await,
        (false, Some("Unregistered".into()))
    );
}

#[tokio::test]
async fn forward_with_wrong_secret_fails() {
    let apns = FakeApns::start().await;
    let upstream = start_with(relay_config(apns.mode(), Some("shared"))).await;
    let addr = start_with(relay_config(
        ApnsMode::Forward {
            url: format!("http://{upstream}/v1/push"),
            secret: "guess".into(),
        },
        None,
    ))
    .await;
    let mut host = Host::connect(addr, &RelayKey::generate()).await;
    assert_eq!(
        result_of(&mut host, push(1, ok_token(), vec![1], None)).await,
        (false, Some("forward_401".into()))
    );
}

#[tokio::test]
async fn v1_push_is_absent_without_a_secret() {
    let addr = start_with(config(limits())).await;
    let body = serde_json::json!({ "apns_token": ok_token(), "sealed": "AQ" });
    let client = reqwest::Client::new();
    let status = client
        .post(format!("http://{addr}/v1/push"))
        .bearer_auth("anything")
        .json(&body)
        .send()
        .await
        .unwrap()
        .status();
    assert_eq!(status, 404);

    // With a secret: no bearer is 401, bad JSON 400, and a relay without
    // push answers with the reason.
    let addr = start_with(relay_config(ApnsMode::Off, Some("shared"))).await;
    let url = format!("http://{addr}/v1/push");
    let status = client.post(&url).json(&body).send().await.unwrap().status();
    assert_eq!(status, 401);
    let status = client
        .post(&url)
        .bearer_auth("shared")
        .body("{")
        .send()
        .await
        .unwrap()
        .status();
    assert_eq!(status, 400);
    let answer: serde_json::Value = client
        .post(&url)
        .bearer_auth("shared")
        .json(&body)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(
        answer,
        serde_json::json!({ "ok": false, "reason": "push_unavailable" })
    );
}

#[tokio::test]
async fn v1_push_accepts_any_case_bearer_and_limits_guesses() {
    let apns = FakeApns::start().await;
    let addr = start_with(with_limits(
        relay_config(apns.mode(), Some("shared")),
        relay::config::Limits {
            forwarded_pushes_per_ip_minute: 3,
            ..limits()
        },
    ))
    .await;
    let url = format!("http://{addr}/v1/push");
    let body = serde_json::json!({ "apns_token": ok_token(), "sealed": "AQ" });
    let client = reqwest::Client::new();
    let send = |authorization: &'static str| {
        client
            .post(&url)
            .header("authorization", authorization)
            .json(&body)
            .send()
    };
    let answer: serde_json::Value = send("bearer shared").await.unwrap().json().await.unwrap();
    assert_eq!(answer, serde_json::json!({ "ok": true }));
    // Wrong guesses count too: the third request is the last allowed.
    assert_eq!(send("Bearer guess1").await.unwrap().status(), 401);
    assert_eq!(send("Bearer guess2").await.unwrap().status(), 401);
    assert_eq!(send("Bearer guess3").await.unwrap().status(), 429);
    assert_eq!(send("Bearer shared").await.unwrap().status(), 429);
}

/// Relays forwarding through one Cloudflare edge don't share a limit, and
/// one that skips Cloudflare can't pick whose it uses.
#[tokio::test]
async fn forwarders_behind_cloudflare_have_their_own_limits() {
    let mut config = with_limits(
        relay_config(ApnsMode::Off, Some("shared")),
        relay::config::Limits {
            forwarded_pushes_per_ip_minute: 1,
            ..limits()
        },
    );
    config.trust_proxy = relay::config::TrustProxy::Cloudflare;
    let url = format!("http://{}/v1/push", start_with(config).await);
    let client = reqwest::Client::new();
    let send = async |hop: &str, connecting_ip: &str| {
        let request = client
            .post(&url)
            .header("x-forwarded-for", hop)
            .header("cf-connecting-ip", connecting_ip);
        request.send().await.unwrap().status()
    };
    let edge = "104.23.162.24";
    assert_eq!(send(edge, "198.51.100.1").await, 401);
    assert_eq!(send(edge, "198.51.100.1").await, 429);
    assert_eq!(send(edge, "198.51.100.2").await, 401);
    let direct = "203.0.113.9";
    assert_eq!(send(direct, "198.51.100.3").await, 401);
    assert_eq!(send(direct, "198.51.100.4").await, 429);
}

#[tokio::test]
async fn a_forward_loop_is_refused() {
    // A relay set to forward to its own `/v1/push`.
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let config = relay_config(
        ApnsMode::Forward {
            url: format!("http://{addr}/v1/push"),
            secret: "shared".into(),
        },
        Some("shared"),
    );
    let app = relay::router(&config)
        .unwrap()
        .into_make_service_with_connect_info::<SocketAddr>();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let mut host = Host::connect(addr, &RelayKey::generate()).await;
    assert_eq!(
        result_of(&mut host, push(1, ok_token(), vec![1], None)).await,
        (false, Some("forward_loop".into()))
    );
}
