use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
    time::{Duration, UNIX_EPOCH},
};

use axum::{Form, Json, Router, extract::State, http::StatusCode, routing::post};
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use serde_json::{Value, json};

use super::{
    device::{Step, classify},
    session::jwt_expiry,
    *,
};

/// A fake xAI: its refresh tokens work once, as the real ones do.
struct Xai {
    valid: String,
    issued: u32,
    /// Lifetime of the access tokens it gives.
    expires_in: u64,
    down: bool,
    /// Requests to the token endpoint.
    asked: u32,
    polls: u32,
    revoked: Vec<String>,
}

type Shared = Arc<Mutex<Xai>>;

async fn token(
    State(xai): State<Shared>,
    Form(form): Form<HashMap<String, String>>,
) -> (StatusCode, Json<Value>) {
    let mut xai = xai.lock().unwrap();
    xai.asked += 1;
    if xai.down {
        return (StatusCode::BAD_GATEWAY, Json(json!({})));
    }
    if let Some(refresh) = form.get("refresh_token") {
        if *refresh != xai.valid {
            return (
                StatusCode::BAD_REQUEST,
                Json(json!({"error": "invalid_grant"})),
            );
        }
    } else {
        xai.polls += 1;
        if xai.polls == 1 {
            return (
                StatusCode::BAD_REQUEST,
                Json(json!({"error": "authorization_pending"})),
            );
        }
    }
    xai.issued += 1;
    xai.valid = format!("r{}", xai.issued);
    let reply = json!({
        "access_token": format!("a{}", xai.issued),
        "refresh_token": xai.valid,
        "expires_in": xai.expires_in,
    });
    (StatusCode::OK, Json(reply))
}

async fn fake_xai() -> (String, Shared) {
    let xai = Arc::new(Mutex::new(Xai {
        valid: "r0".into(),
        issued: 0,
        expires_in: 21600,
        down: false,
        asked: 0,
        polls: 0,
        revoked: Vec::new(),
    }));
    let app = Router::new()
        .route("/token", post(token))
        .route(
            "/device/code",
            post(|| async {
                Json(json!({
                    "device_code": "d", "user_code": "AB-12", "interval": 0, "expires_in": 60,
                    "verification_uri": "https://x/device",
                    "verification_uri_complete": "https://x/device?user_code=AB-12",
                }))
            }),
        )
        .route(
            "/revoke",
            post(
                |State(xai): State<Shared>, Form(form): Form<HashMap<String, String>>| async move {
                    xai.lock().unwrap().revoked.push(form["token"].clone());
                },
            ),
        )
        .with_state(xai.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (url, xai)
}

/// A store that can refuse to save.
#[derive(Default)]
struct Memory {
    token: Mutex<Option<String>>,
    read_only: bool,
}

impl Memory {
    fn with(token: &str) -> Arc<Self> {
        Arc::new(Self {
            token: Mutex::new(Some(token.into())),
            read_only: false,
        })
    }

    fn get(&self) -> Option<String> {
        self.token.lock().unwrap().clone()
    }
}

impl TokenStore for Memory {
    fn load(&self) -> Result<Option<String>> {
        Ok(self.get())
    }
    fn save(&self, token: &str) -> Result<()> {
        anyhow::ensure!(!self.read_only, "locked");
        *self.token.lock().unwrap() = Some(token.into());
        Ok(())
    }
    fn clear(&self) -> Result<()> {
        *self.token.lock().unwrap() = None;
        Ok(())
    }
}

#[tokio::test]
async fn signs_in_and_out() {
    let (url, xai) = fake_xai().await;
    let store = Arc::new(Memory::default());
    let session = Arc::new(GrokSession::new(&url, store.clone()));
    assert_eq!(session.access_token().await.unwrap(), None);

    let code = session.start_sign_in().await.unwrap();
    assert_eq!(code.url(), "https://x/device?user_code=AB-12");
    assert_eq!(code.user_code, "AB-12");
    session.finish_sign_in(&code).await.unwrap();
    assert_eq!(store.get().as_deref(), Some("r1"));
    // The sign-in's own access token, without a refresh.
    assert_eq!(session.access_token().await.unwrap().as_deref(), Some("a1"));

    session.sign_out().await.unwrap();
    assert_eq!(xai.lock().unwrap().revoked, ["r1"]);
    assert_eq!(store.get(), None);
    assert_eq!(session.access_token().await.unwrap(), None);
}

#[tokio::test]
async fn concurrent_requests_refresh_once_and_keep_the_new_token() {
    let (url, xai) = fake_xai().await;
    let store = Memory::with("r0");
    let session = Arc::new(GrokSession::new(&url, store.clone()));
    let tokens = futures::future::join_all((0..8).map(|_| session.access_token())).await;
    for token in tokens {
        assert_eq!(token.unwrap().as_deref(), Some("a1"));
    }
    assert_eq!(xai.lock().unwrap().issued, 1);
    assert_eq!(store.get().as_deref(), Some("r1"));

    // One the API refused is replaced, unless it already was.
    session.refused("a0").await;
    assert_eq!(session.access_token().await.unwrap().as_deref(), Some("a1"));
    session.refused("a1").await;
    assert_eq!(session.access_token().await.unwrap().as_deref(), Some("a2"));
}

/// A token about to expire is replaced early, and used while xAI is down.
#[tokio::test]
async fn replaces_a_token_before_it_expires() {
    let (url, xai) = fake_xai().await;
    xai.lock().unwrap().expires_in = 120;
    let session = Arc::new(GrokSession::new(&url, Memory::with("r0")));
    assert_eq!(session.access_token().await.unwrap().as_deref(), Some("a1"));
    assert_eq!(session.access_token().await.unwrap().as_deref(), Some("a2"));
    xai.lock().unwrap().down = true;
    // Asked once, not again by each request while the token still works.
    for _ in 0..3 {
        assert_eq!(session.access_token().await.unwrap().as_deref(), Some("a2"));
    }
    assert_eq!(xai.lock().unwrap().asked, 3);
    session.refused("a2").await;
    let err = session.access_token().await.unwrap_err();
    assert!(err.to_string().contains("502"), "{err}");
}

/// Another Girard used the refresh token: its successor is in the store.
#[tokio::test]
async fn takes_over_the_token_another_process_stored() {
    /// Gives the spent token first, then what the other process saved.
    struct Raced(Mutex<Vec<&'static str>>);
    impl TokenStore for Raced {
        fn load(&self) -> Result<Option<String>> {
            Ok(self.0.lock().unwrap().pop().map(str::to_string))
        }
        fn save(&self, _: &str) -> Result<()> {
            Ok(())
        }
        fn clear(&self) -> Result<()> {
            Ok(())
        }
    }
    let (url, _) = fake_xai().await;
    let store = Arc::new(Raced(Mutex::new(vec!["r0", "spent"])));
    let session = Arc::new(GrokSession::new(&url, store));
    assert_eq!(session.access_token().await.unwrap().as_deref(), Some("a1"));

    let session = Arc::new(GrokSession::new(&url, Memory::with("spent")));
    let err = session.access_token().await.unwrap_err().to_string();
    assert!(err.contains("Sign in to Grok again"), "{err}");
}

/// The stored token is spent by then, so the new one has to be kept.
#[tokio::test]
async fn keeps_a_token_the_keychain_refuses() {
    let (url, _) = fake_xai().await;
    let store = Arc::new(Memory {
        token: Mutex::new(Some("r0".into())),
        read_only: true,
    });
    let session = Arc::new(GrokSession::new(&url, store));
    for want in ["a1", "a2"] {
        let token = session.access_token().await.unwrap().unwrap();
        assert_eq!(token, want);
        session.refused(&token).await;
    }
}

#[test]
fn classifies_polls_by_body_before_status() {
    let pending = classify(400, r#"{"error":"authorization_pending"}"#);
    assert!(matches!(pending, Step::Pending));
    assert!(matches!(
        classify(400, r#"{"error":"slow_down"}"#),
        Step::SlowDown
    ));
    assert!(matches!(classify(502, "<html>"), Step::Retry(_)));
    assert!(matches!(classify(429, "{}"), Step::Retry(_)));
    for (error, want) in [
        ("expired_token", "expired"),
        ("authorization_denied", "cancelled"),
        ("invalid_client", "invalid_client"),
    ] {
        let Step::Fail(message) = classify(400, &json!({ "error": error }).to_string()) else {
            panic!("{error}");
        };
        assert!(message.contains(want), "{message}");
    }
    assert!(matches!(
        classify(200, r#"{"access_token":"a"}"#),
        Step::Fail(_)
    ));
}

#[test]
fn reads_a_tokens_own_expiry() {
    let claims = URL_SAFE_NO_PAD.encode(r#"{"exp":1000}"#);
    assert_eq!(
        jwt_expiry(&format!("h.{claims}.s")),
        Some(UNIX_EPOCH + Duration::from_secs(1000))
    );
    assert_eq!(jwt_expiry("opaque"), None);
}
