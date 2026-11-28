use std::sync::{Arc, Mutex as StdMutex};

use axum::{
    Form, Json, Router,
    extract::{Query, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Redirect, Response},
    routing::{get, post},
};
use serde_json::{Value, json};

use super::*;

async fn serve(router: Router) -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    format!("http://{addr}")
}

fn unauthorized(challenge: String) -> Response {
    (
        StatusCode::UNAUTHORIZED,
        [("www-authenticate", challenge)],
        "{}",
    )
        .into_response()
}

#[test]
fn pkce_challenge_matches_rfc_7636() {
    assert_eq!(
        code_challenge("dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk"),
        "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM"
    );
    let v = verifier();
    assert_eq!(v.len(), 64);
    assert!(v.chars().all(|c| c.is_ascii_alphanumeric()));
}

#[test]
fn reads_challenge_parameters() {
    let header = r#"Bearer realm="OAuth", error="invalid_token", resource_metadata="https://x.test/.well-known/oauth-protected-resource", scope="read write""#;
    assert_eq!(
        auth_param(header, "resource_metadata").as_deref(),
        Some("https://x.test/.well-known/oauth-protected-resource")
    );
    assert_eq!(auth_param(header, "scope").as_deref(), Some("read write"));
    assert_eq!(auth_param(header, "realm").as_deref(), Some("OAuth"));
    assert_eq!(
        auth_param("Bearer error=x, scope=y", "scope").as_deref(),
        Some("y")
    );
    assert_eq!(auth_param(r#"Bearer realm="OAuth""#, "scope"), None);
}

#[tokio::test]
async fn discovers_like_atlassian_from_the_origin() {
    let base = Arc::new(std::sync::OnceLock::<String>::new());
    let meta_base = base.clone();
    let router = Router::new()
        .route(
            "/v1/mcp",
            post(|| async { unauthorized(r#"Bearer realm="OAuth""#.into()) }),
        )
        .route(
            "/.well-known/oauth-authorization-server",
            get(move || async move {
                let b = meta_base.get().unwrap();
                Json(json!({
                    "issuer": b,
                    "authorization_endpoint": format!("{b}/v1/authorize"),
                    "token_endpoint": format!("{b}/v1/token"),
                    "registration_endpoint": format!("{b}/v1/register"),
                    "code_challenge_methods_supported": ["plain", "S256"],
                }))
            }),
        );
    let url = serve(router).await;
    base.set(url.clone()).unwrap();
    let auth = discover(&format!("{url}/v1/mcp")).await.unwrap();
    assert_eq!(
        auth,
        AuthServer {
            issuer: Some(url.clone()),
            sends_iss: false,
            takes_cimd: false,
            authorization_endpoint: format!("{url}/v1/authorize"),
            token_endpoint: format!("{url}/v1/token"),
            registration_endpoint: Some(format!("{url}/v1/register")),
            scopes: vec![],
            resource: None,
            offline_access: false,
        }
    );
}

#[tokio::test]
async fn discovers_from_protected_resource_metadata() {
    let base = Arc::new(std::sync::OnceLock::<String>::new());
    let (b1, b2, b3) = (base.clone(), base.clone(), base.clone());
    let router = Router::new()
        .route(
            "/mcp",
            post(move || async move {
                unauthorized(format!(
                    r#"Bearer resource_metadata="{}/prm""#,
                    b1.get().unwrap()
                ))
            }),
        )
        .route(
            "/prm",
            get(move || async move {
                let b = b2.get().unwrap();
                Json(json!({
                    "resource": format!("{b}/mcp"),
                    "authorization_servers": [format!("{b}/auth")],
                    "scopes_supported": ["read"],
                }))
            }),
        )
        .route(
            "/.well-known/oauth-authorization-server/auth",
            get(move || async move {
                let b = b3.get().unwrap();
                Json(json!({
                    "authorization_endpoint": format!("{b}/auth/authorize"),
                    "token_endpoint": format!("{b}/auth/token"),
                }))
            }),
        );
    let url = serve(router).await;
    base.set(url.clone()).unwrap();
    let auth = discover(&format!("{url}/mcp")).await.unwrap();
    assert_eq!(auth.authorization_endpoint, format!("{url}/auth/authorize"));
    assert_eq!(auth.registration_endpoint, None);
    assert_eq!(auth.scopes, ["read"]);
    assert_eq!(auth.resource, Some(format!("{url}/mcp")));
}

#[tokio::test]
async fn discovers_well_known_metadata_and_falls_back_to_defaults() {
    let base = Arc::new(std::sync::OnceLock::<String>::new());
    let (b1, b2) = (base.clone(), base.clone());
    let router =
        Router::new()
            .route("/mcp", post(|| async { StatusCode::UNAUTHORIZED }))
            .route(
                "/.well-known/oauth-protected-resource/mcp",
                get(move || async move {
                    Json(json!({ "authorization_servers": [b1.get().unwrap()] }))
                }),
            )
            .route(
                "/.well-known/openid-configuration",
                get(move || async move {
                    let b = b2.get().unwrap();
                    Json(json!({
                        "authorization_endpoint": format!("{b}/a"),
                        "token_endpoint": format!("{b}/t"),
                        "registration_endpoint": format!("{b}/r"),
                    }))
                }),
            );
    let url = serve(router).await;
    base.set(url.clone()).unwrap();
    let auth = discover(&format!("{url}/mcp")).await.unwrap();
    assert_eq!(auth.token_endpoint, format!("{url}/t"));
    assert_eq!(auth.resource, Some(format!("{url}/mcp")));

    let bare =
        serve(Router::new().route("/mcp", post(|| async { StatusCode::UNAUTHORIZED }))).await;
    let auth = discover(&format!("{bare}/mcp")).await.unwrap();
    assert_eq!(auth.authorization_endpoint, format!("{bare}/authorize"));
    assert_eq!(auth.registration_endpoint, Some(format!("{bare}/register")));
    assert_eq!(auth.resource, None);
}

/// What the mock authorization server saw.
#[derive(Default)]
struct Seen {
    registration: Value,
    authorize: HashMap<String, String>,
    tokens: Vec<HashMap<String, String>>,
    /// Set by a test: more authorization server metadata, and the `iss`
    /// the redirect carries.
    extra_meta: Value,
    redirect_iss: Option<String>,
}

#[derive(Clone)]
struct Mock {
    base: Arc<std::sync::OnceLock<String>>,
    seen: Arc<StdMutex<Seen>>,
}

async fn mock_auth_server() -> (String, Mock) {
    let mock = Mock {
        base: Arc::default(),
        seen: Arc::default(),
    };
    let router = Router::new()
        .route(
            "/mcp",
            post(|| async { unauthorized(r#"Bearer realm="OAuth""#.into()) }),
        )
        .route(
            "/.well-known/oauth-authorization-server",
            get(|State(m): State<Mock>| async move {
                let b = m.base.get().unwrap();
                let mut meta = json!({
                    "authorization_endpoint": format!("{b}/authorize"),
                    "token_endpoint": format!("{b}/token"),
                    "registration_endpoint": format!("{b}/register"),
                    "code_challenge_methods_supported": ["S256"],
                    "scopes_supported": ["openid", "offline_access"],
                });
                if let Value::Object(extra) = m.seen.lock().unwrap().extra_meta.clone() {
                    meta.as_object_mut().unwrap().extend(extra);
                }
                Json(meta)
            }),
        )
        .route(
            "/register",
            post(
                |State(m): State<Mock>, Json(body): Json<Value>| async move {
                    // Like Figma, which only registers the apps it lists.
                    if body["client_name"] == "Unlisted" {
                        return (StatusCode::FORBIDDEN, Json(Value::Null));
                    }
                    m.seen.lock().unwrap().registration = body;
                    (
                        StatusCode::CREATED,
                        Json(json!({ "client_id": "girard-client" })),
                    )
                },
            ),
        )
        .route(
            "/authorize",
            get(
                |State(m): State<Mock>, Query(q): Query<HashMap<String, String>>| async move {
                    let mut seen = m.seen.lock().unwrap();
                    let mut target =
                        format!("{}?code=the-code&state={}", q["redirect_uri"], q["state"]);
                    if let Some(iss) = &seen.redirect_iss {
                        target.push_str(&format!("&iss={iss}"));
                    }
                    seen.authorize = q;
                    Redirect::to(&target)
                },
            ),
        )
        .route(
            "/token",
            post(
                |State(m): State<Mock>, Form(form): Form<HashMap<String, String>>| async move {
                    let mut seen = m.seen.lock().unwrap();
                    seen.tokens.push(form.clone());
                    match form["grant_type"].as_str() {
                        "authorization_code" => {
                            let challenge = &seen.authorize["code_challenge"];
                            if form["code"] != "the-code"
                                || code_challenge(&form["code_verifier"]) != *challenge
                            {
                                return (
                                    StatusCode::BAD_REQUEST,
                                    Json(json!({ "error": "invalid_grant" })),
                                );
                            }
                            (
                                StatusCode::OK,
                                Json(json!({
                                    "access_token": "a1",
                                    "refresh_token": "r1",
                                    "expires_in": 3600,
                                    "token_type": "Bearer",
                                })),
                            )
                        }
                        _ if form["refresh_token"] == "dead" => (
                            StatusCode::BAD_REQUEST,
                            Json(json!({
                                "error": "invalid_grant",
                                "error_description": "revoked",
                            })),
                        ),
                        _ => (
                            StatusCode::OK,
                            Json(json!({ "access_token": "a2", "expires_in": "60" })),
                        ),
                    }
                },
            ),
        )
        .with_state(mock.clone());
    let url = serve(router).await;
    mock.base.set(url.clone()).unwrap();
    (url, mock)
}

/// Plays the browser: follows the sign-in page's redirect to Girard.
fn browser(page: &str) {
    let page = page.to_string();
    tokio::spawn(async move { reqwest::get(page).await.unwrap() });
}

#[tokio::test]
async fn signs_in_with_pkce_and_a_loopback_redirect() {
    let (url, mock) = mock_auth_server().await;
    let grant = sign_in(&format!("{url}/mcp"), "Docs", "Girard", None, browser)
        .await
        .unwrap();
    assert_eq!(grant.client_id, "girard-client");
    assert_eq!(grant.access_token, "a1");
    assert_eq!(grant.refresh_token.as_deref(), Some("r1"));
    assert_eq!(grant.token_endpoint, format!("{url}/token"));
    assert_eq!(grant.resource, None);
    assert!(grant.expires_at > now() + 3000);

    let seen = mock.seen.lock().unwrap();
    let redirect = seen.registration["redirect_uris"][0].as_str().unwrap();
    assert!(redirect.starts_with("http://127.0.0.1:") && redirect.ends_with("/callback"));
    assert_eq!(seen.registration["client_name"], "Girard");
    assert_eq!(seen.registration["application_type"], "native");
    assert_eq!(seen.registration["token_endpoint_auth_method"], "none");
    assert_eq!(seen.authorize["code_challenge_method"], "S256");
    assert_eq!(seen.authorize["client_id"], "girard-client");
    assert!(
        !seen.authorize.contains_key("resource"),
        "servers without resource metadata get no resource indicator"
    );
    assert_eq!(seen.tokens[0]["redirect_uri"], redirect);
}

#[tokio::test]
async fn signs_in_as_a_preset_client_on_its_port() {
    let (url, mock) = mock_auth_server().await;
    // A port free a moment ago may be taken by another test; try another.
    let (port, grant) = 'tries: {
        for _ in 0..5 {
            let port = std::net::TcpListener::bind("127.0.0.1:0")
                .unwrap()
                .local_addr()
                .unwrap()
                .port();
            let preset = PresetClient {
                client_id: "entra-public".into(),
                redirect_port: Some(port),
            };
            match sign_in(
                &format!("{url}/mcp"),
                "Docs",
                "Girard",
                Some(&preset),
                browser,
            )
            .await
            {
                Ok(grant) => break 'tries (port, grant),
                Err(e) if format!("{e:#}").contains("Couldn't listen") => continue,
                Err(e) => panic!("{e:#}"),
            }
        }
        panic!("no free port for the redirect");
    };
    assert_eq!(grant.client_id, "entra-public");
    assert_eq!(grant.client_secret, None);
    assert_eq!(grant.access_token, "a1");

    let seen = mock.seen.lock().unwrap();
    assert!(
        seen.registration.is_null(),
        "a preset client isn't registered"
    );
    assert_eq!(seen.authorize["client_id"], "entra-public");
    assert_eq!(
        seen.authorize["scope"], "offline_access",
        "asks for a refresh token where the server lists offline_access"
    );
    let redirect = format!("http://localhost:{port}/");
    assert_eq!(seen.authorize["redirect_uri"], redirect);
    assert_eq!(seen.tokens[0]["redirect_uri"], redirect);
    assert_eq!(seen.tokens[0]["client_id"], "entra-public");
}

#[test]
fn sends_entra_no_resource_indicator() {
    let entra = Url::parse("https://login.microsoftonline.com/organizations/v2.0").unwrap();
    assert!(is_entra(&entra));
    assert!(!is_entra(
        &Url::parse("https://auth.atlassian.com").unwrap()
    ));
}

#[tokio::test]
async fn a_preset_client_hears_the_redirect_on_the_ipv6_loopback() {
    // `localhost` may resolve to ::1 first; nothing to check without IPv6.
    let Ok(probe) = std::net::TcpListener::bind(("::1", 0)) else {
        return;
    };
    let port = probe.local_addr().unwrap().port();
    drop(probe);
    let (url, _) = mock_auth_server().await;
    let preset = PresetClient {
        client_id: "entra-public".into(),
        redirect_port: Some(port),
    };
    let v6_browser = |page: &str| {
        let page = page.to_string();
        tokio::spawn(async move {
            let q: HashMap<String, String> = Url::parse(&page)
                .unwrap()
                .query_pairs()
                .into_owned()
                .collect();
            // The authorize call records the challenge; the redirect it
            // answers with is followed on the IPv6 loopback only.
            let no_redirects = reqwest::Client::builder()
                .redirect(reqwest::redirect::Policy::none())
                .build()
                .unwrap();
            no_redirects.get(&page).send().await.unwrap();
            let target = format!("http://[::1]:{port}/?code=the-code&state={}", q["state"]);
            assert!(reqwest::get(target).await.unwrap().status().is_success());
        });
    };
    let grant = sign_in(
        &format!("{url}/mcp"),
        "Docs",
        "Girard",
        Some(&preset),
        v6_browser,
    )
    .await
    .unwrap();
    assert_eq!(grant.access_token, "a1");
}

#[tokio::test]
async fn the_redirect_lands_on_a_page_naming_the_server() {
    let (url, _) = mock_auth_server().await;
    let visits = Arc::new(std::sync::Mutex::new(None));
    let browser = {
        let visits = visits.clone();
        move |page: &str| {
            let page = page.to_string();
            *visits.lock().unwrap() = Some(tokio::spawn(async move {
                let q: HashMap<String, String> = Url::parse(&page)
                    .unwrap()
                    .query_pairs()
                    .into_owned()
                    .collect();
                let no_redirects = reqwest::Client::builder()
                    .redirect(reqwest::redirect::Policy::none())
                    .build()
                    .unwrap();
                no_redirects.get(&page).send().await.unwrap();
                let redirect = &q["redirect_uri"];
                let stale = reqwest::get(format!("{redirect}?code=old&state=earlier"))
                    .await
                    .unwrap();
                let stale = (stale.status().as_u16(), stale.text().await.unwrap());
                let signed_in =
                    reqwest::get(format!("{redirect}?code=the-code&state={}", q["state"]))
                        .await
                        .unwrap();
                let signed_in = (signed_in.status().as_u16(), signed_in.text().await.unwrap());
                (stale, signed_in)
            }));
        }
    };
    let grant = sign_in(&format!("{url}/mcp"), "Docs", "Girard", None, browser)
        .await
        .unwrap();
    assert_eq!(grant.access_token, "a1");
    let visit = visits.lock().unwrap().take().unwrap();
    let ((stale_status, stale), (status, signed_in)) = visit.await.unwrap();
    assert_eq!(stale_status, 400);
    assert!(stale.contains("This link is out of date"), "{stale}");
    assert_eq!(status, 200);
    assert!(signed_in.contains("Signed in to Docs"), "{signed_in}");
}

#[test]
fn the_sign_in_page_says_how_it_went() {
    let render = |server: &str, shown: PageState| page(server, &shown).0;

    let signed_in = render("Atlassian", PageState::SignedIn);
    assert!(signed_in.contains("<title>Signed in to Atlassian · Girard</title>"));
    assert!(signed_in.contains("<b>Atlassian</b>"));
    assert!(signed_in.contains(r#"<main class="ok">"#));
    assert!(signed_in.contains(r#"<div class="end server">A</div>"#));
    assert!(!signed_in.contains("{{"), "every placeholder is filled");
    assert!(
        !signed_in.contains("orbiting-light"),
        "the icon's tooltip is gone"
    );

    let failed = render(
        "Atlassian",
        PageState::Failed("access_denied: <b>no</b>".into()),
    );
    assert!(failed.contains("Couldn't sign in to Atlassian"));
    assert!(failed.contains("access_denied: &lt;b&gt;no&lt;/b&gt;"));
    assert!(failed.contains(r#"<main class="err">"#));

    assert!(render("Docs", PageState::WrongLink).contains("This link is out of date"));
    let done = render("Docs", PageState::AlreadyDone);
    assert!(done.contains("Already done") && done.contains(r#"<main class="info">"#));
    assert!(
        !signed_in.contains(r#"class="detail"#) && !done.contains(r#"class="detail"#),
        "only a failure shows a detail"
    );
}

#[test]
fn the_sign_in_page_escapes_the_server_name() {
    let html = page(r#"<script>"x"</script>{{title}}"#, &PageState::SignedIn).0;
    assert!(!html.contains("<script>\""), "{html}");
    assert!(html.contains("&lt;script&gt;&quot;x&quot;&lt;/script&gt;{{title}}"));

    let unnamed = page("  ", &PageState::SignedIn).0;
    assert!(unnamed.contains("Signed in to the server"));
    assert!(unnamed.contains(r#"<div class="end server">?</div>"#));

    let lower = page("élan", &PageState::SignedIn).0;
    assert!(lower.contains(r#"<div class="end server">É</div>"#));
}

#[tokio::test]
async fn names_the_client_name_a_server_refused() {
    let (url, _) = mock_auth_server().await;
    let err = sign_in(
        &format!("{url}/mcp"),
        "Docs",
        "Unlisted",
        None,
        |_: &str| panic!("no sign-in page after a refused registration"),
    )
    .await
    .unwrap_err()
    .to_string();
    assert!(
        err.contains(r#"register Girard as "Unlisted" (HTTP 403)"#),
        "{err}"
    );
    assert!(err.contains("another client name"), "{err}");
}

#[test]
fn registers_as_a_listed_app_with_figma() {
    assert_eq!(
        default_client_name("https://mcp.figma.com/mcp"),
        "Claude Code"
    );
    assert_eq!(
        default_client_name("https://mcp.atlassian.com/v1/mcp"),
        "Girard"
    );
    assert_eq!(default_client_name("not a url"), "Girard");
}

#[tokio::test]
async fn ignores_a_redirect_with_the_wrong_state() {
    let (url, _) = mock_auth_server().await;
    let grant = sign_in(
        &format!("{url}/mcp"),
        "Docs",
        "Girard",
        None,
        |page: &str| {
            let page = page.to_string();
            tokio::spawn(async move {
                let q: HashMap<String, String> = Url::parse(&page)
                    .unwrap()
                    .query_pairs()
                    .into_owned()
                    .collect();
                let forged = format!("{}?code=evil&state=nope", q["redirect_uri"]);
                let answer = reqwest::get(forged).await.unwrap();
                assert_eq!(answer.status(), 400);
                reqwest::get(page).await.unwrap();
            });
        },
    )
    .await
    .unwrap();
    assert_eq!(grant.access_token, "a1");
}

#[tokio::test]
async fn refreshes_keeping_the_refresh_token() {
    let (url, _) = mock_auth_server().await;
    let grant = Grant {
        issuer: None,
        client_id: "girard-client".into(),
        client_secret: None,
        token_endpoint: format!("{url}/token"),
        resource: None,
        access_token: "a1".into(),
        refresh_token: Some("r1".into()),
        expires_at: 1,
    };
    let next = refresh(&grant).await.unwrap();
    assert_eq!(next.access_token, "a2");
    assert_eq!(next.refresh_token.as_deref(), Some("r1"));
    assert!(!next.expires_soon(now()) || next.expires_at > now());

    let dead = Grant {
        refresh_token: Some("dead".into()),
        ..grant.clone()
    };
    match refresh(&dead).await {
        Err(RefreshError::Rejected(why)) => assert_eq!(why, "invalid_grant (revoked)"),
        other => panic!("expected a rejection, got {other:?}"),
    }
    let none = Grant {
        refresh_token: None,
        ..grant
    };
    assert!(matches!(
        refresh(&none).await,
        Err(RefreshError::Rejected(_))
    ));
}

// MARK: Proxy

/// An MCP server accepting `token`; it records the Authorization it got.
async fn upstream(token: &'static str) -> (String, Arc<StdMutex<Vec<String>>>) {
    let seen: Arc<StdMutex<Vec<String>>> = Arc::default();
    let log = seen.clone();
    let router = Router::new().route(
        "/mcp",
        post(move |headers: HeaderMap, body: String| {
            let log = log.clone();
            async move {
                let auth = headers
                    .get("authorization")
                    .and_then(|v| v.to_str().ok())
                    .unwrap_or_default()
                    .to_string();
                log.lock().unwrap().push(auth.clone());
                if auth != format!("Bearer {token}") {
                    return unauthorized("Bearer".into());
                }
                (
                    [
                        ("content-type", "text/event-stream"),
                        ("mcp-session-id", "s1"),
                    ],
                    format!("data: {body}\n\n"),
                )
                    .into_response()
            }
        }),
    );
    (format!("{}/mcp", serve(router).await), seen)
}

async fn running_proxy() -> Arc<Proxy> {
    let proxy = Arc::new(Proxy::new());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    proxy.start(format!("http://{addr}"), "peer-secret".into());
    let router = proxy.router();
    tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    proxy
}

fn grant(token_endpoint: String, access: &str, refresh: &str, expires_at: u64) -> Grant {
    Grant {
        issuer: None,
        client_id: "girard-client".into(),
        client_secret: None,
        token_endpoint,
        resource: None,
        access_token: access.into(),
        refresh_token: Some(refresh.into()),
        expires_at,
    }
}

async fn call(url: &str, secret: &str) -> reqwest::Response {
    reqwest::Client::new()
        .post(url)
        .header("authorization", format!("Bearer {secret}"))
        .body(r#"{"jsonrpc":"2.0","id":1,"method":"ping"}"#)
        .send()
        .await
        .unwrap()
}

#[tokio::test]
async fn proxy_adds_the_token_and_streams_the_answer() {
    let (auth, _) = mock_auth_server().await;
    let (mcp, seen) = upstream("a1").await;
    let proxy = running_proxy().await;
    assert_eq!(proxy.route("docs", &mcp), Err(Miss::SignedOut));
    proxy.set(
        "docs",
        &mcp,
        None,
        grant(format!("{auth}/token"), "a1", "r1", 0),
    );
    let (url, secret) = proxy.route("docs", &mcp).unwrap();
    assert!(url.contains("/oauth-mcp/"));
    assert_eq!(
        proxy.route("docs", "https://elsewhere"),
        Err(Miss::SignedOut)
    );

    let answer = call(&url, &secret).await;
    assert_eq!(answer.status(), 200);
    assert_eq!(answer.headers()["mcp-session-id"], "s1");
    assert_eq!(answer.headers()["content-type"], "text/event-stream");
    assert_eq!(
        answer.text().await.unwrap(),
        "data: {\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"ping\"}\n\n"
    );
    assert_eq!(*seen.lock().unwrap(), ["Bearer a1"]);

    assert_eq!(call(&url, "wrong").await.status(), 401);
    assert_eq!(
        seen.lock().unwrap().len(),
        1,
        "unauthorized calls go nowhere"
    );
}

#[tokio::test]
async fn proxy_refreshes_expired_and_rejected_tokens() {
    let (auth, _) = mock_auth_server().await;
    let (mcp, seen) = upstream("a2").await;
    let proxy = running_proxy().await;

    // Expired: refreshed before use.
    proxy.set(
        "a",
        &mcp,
        None,
        grant(format!("{auth}/token"), "a1", "r1", 1),
    );
    let (url, secret) = proxy.route("a", &mcp).unwrap();
    assert_eq!(call(&url, &secret).await.status(), 200);
    assert_eq!(*seen.lock().unwrap(), ["Bearer a2"]);

    // Turned down: refreshed and retried once.
    seen.lock().unwrap().clear();
    proxy.set(
        "b",
        &mcp,
        None,
        grant(format!("{auth}/token"), "a1", "r1", 0),
    );
    let (url, secret) = proxy.route("b", &mcp).unwrap();
    assert_eq!(call(&url, &secret).await.status(), 200);
    assert_eq!(*seen.lock().unwrap(), ["Bearer a1", "Bearer a2"]);
}

#[tokio::test]
async fn proxy_signs_out_when_the_refresh_token_is_dead() {
    let (auth, _) = mock_auth_server().await;
    let (mcp, _) = upstream("a2").await;
    let proxy = running_proxy().await;
    proxy.set(
        "docs",
        &mcp,
        None,
        grant(format!("{auth}/token"), "a1", "dead", 1),
    );
    let (url, secret) = proxy.route("docs", &mcp).unwrap();
    let mut changes = proxy.subscribe();
    changes.mark_unchanged();
    let answer = call(&url, &secret).await;
    assert_eq!(answer.status(), 401);
    assert!(answer.headers().get("www-authenticate").is_none());
    assert!(!proxy.signed_in("docs", &mcp));
    assert!(changes.has_changed().unwrap());
    assert!(is_proxied(&agent_core::McpServer {
        name: "docs".into(),
        transport: agent_core::McpTransport::Http {
            url,
            headers: vec![],
        },
        tool_timeout_secs: None,
        trusted: false,
    }));
}

/// Atlassian's remote MCP server, which predates protected resource
/// metadata. Needs the network.
#[tokio::test]
#[ignore]
async fn discovers_atlassian() {
    let auth = discover("https://mcp.atlassian.com/v1/mcp").await.unwrap();
    assert_eq!(
        auth.authorization_endpoint,
        "https://mcp.atlassian.com/v1/authorize"
    );
    assert_eq!(auth.token_endpoint, "https://mcp.atlassian.com/v1/token");
    assert_eq!(
        auth.registration_endpoint.as_deref(),
        Some("https://mcp.atlassian.com/v1/register")
    );
    assert_eq!(auth.resource, None);
}

#[tokio::test]
async fn signs_in_with_the_client_id_metadata_document() {
    let (url, mock) = mock_auth_server().await;
    {
        let mut seen = mock.seen.lock().unwrap();
        seen.extra_meta = json!({
            "issuer": url,
            "client_id_metadata_document_supported": true,
            "authorization_response_iss_parameter_supported": true,
        });
        seen.redirect_iss = Some(url.clone());
    }
    let grant = sign_in(&format!("{url}/mcp"), "Docs", "Girard", None, browser)
        .await
        .unwrap();
    assert_eq!(grant.client_id, CIMD_URL);
    assert_eq!(grant.issuer.as_deref(), Some(url.as_str()));
    let seen = mock.seen.lock().unwrap();
    assert!(seen.registration.is_null(), "nothing is registered");
    assert_eq!(seen.authorize["client_id"], CIMD_URL);
    assert_eq!(seen.tokens[0]["client_id"], CIMD_URL);
}

#[tokio::test]
async fn refuses_a_redirect_from_another_issuer() {
    let (url, mock) = mock_auth_server().await;
    {
        let mut seen = mock.seen.lock().unwrap();
        seen.extra_meta = json!({ "issuer": url });
        seen.redirect_iss = Some("https://evil.example".into());
    }
    let err = sign_in(&format!("{url}/mcp"), "Docs", "Girard", None, browser)
        .await
        .unwrap_err();
    assert!(format!("{err:#}").contains("different server"), "{err:#}");
    assert!(
        mock.seen.lock().unwrap().tokens.is_empty(),
        "the code isn't redeemed"
    );

    // A server that says it always sends `iss` must send it.
    mock.seen.lock().unwrap().extra_meta = json!({
        "issuer": url,
        "authorization_response_iss_parameter_supported": true,
    });
    mock.seen.lock().unwrap().redirect_iss = None;
    let err = sign_in(&format!("{url}/mcp"), "Docs", "Girard", None, browser)
        .await
        .unwrap_err();
    assert!(format!("{err:#}").contains("without saying"), "{err:#}");
}

#[test]
fn figma_registers_by_name_even_with_cimd() {
    assert!(registers_by_name("https://mcp.figma.com/mcp"));
    assert!(!registers_by_name("https://mcp.linear.app/mcp"));
}

#[test]
fn credentials_go_only_over_https_or_to_this_computer() {
    assert!(safe_endpoint("https://auth.example.com/token"));
    assert!(safe_endpoint("http://127.0.0.1:8080/token"));
    assert!(safe_endpoint("http://localhost/token"));
    assert!(safe_endpoint("http://[::1]:9/token"));
    assert!(!safe_endpoint("http://auth.example.com/token"));
    assert!(!safe_endpoint("ftp://auth.example.com/token"));
    assert!(!safe_endpoint("not a url"));
}

#[test]
fn reads_a_wider_scope_challenge() {
    assert_eq!(
        insufficient_scope(r#"Bearer error="insufficient_scope", scope="read write""#).as_deref(),
        Some("read write")
    );
    assert_eq!(insufficient_scope(r#"Bearer error="invalid_token""#), None);
}

#[tokio::test]
async fn proxy_passes_the_stateless_headers_and_notes_a_wider_scope() {
    let (auth, _) = mock_auth_server().await;
    let seen: Arc<StdMutex<Vec<(String, String)>>> = Arc::default();
    let log = seen.clone();
    let router = Router::new().route(
        "/mcp",
        post(move |headers: HeaderMap| {
            let log = log.clone();
            async move {
                for name in [
                    "mcp-protocol-version",
                    "mcp-method",
                    "mcp-name",
                    "mcp-param-region",
                ] {
                    if let Some(value) = headers.get(name).and_then(|v| v.to_str().ok()) {
                        log.lock().unwrap().push((name.into(), value.into()));
                    }
                }
                (
                    StatusCode::FORBIDDEN,
                    [(
                        "www-authenticate",
                        r#"Bearer error="insufficient_scope", scope="issues:write""#,
                    )],
                    "{}",
                )
                    .into_response()
            }
        }),
    );
    let mcp = format!("{}/mcp", serve(router).await);
    let proxy = running_proxy().await;
    proxy.set(
        "docs",
        &mcp,
        None,
        grant(format!("{auth}/token"), "a1", "r1", 0),
    );
    let (url, secret) = proxy.route("docs", &mcp).unwrap();
    let answer = reqwest::Client::new()
        .post(&url)
        .bearer_auth(&secret)
        .header("MCP-Protocol-Version", "2026-07-28")
        .header("Mcp-Method", "tools/call")
        .header("Mcp-Name", "create_issue")
        .header("Mcp-Param-Region", "eu")
        .body("{}")
        .send()
        .await
        .unwrap();
    assert_eq!(answer.status(), 403);
    assert!(
        answer.headers().get("www-authenticate").is_none(),
        "the harness doesn't start a sign-in of its own"
    );
    assert_eq!(
        *seen.lock().unwrap(),
        [
            ("mcp-protocol-version".to_string(), "2026-07-28".to_string()),
            ("mcp-method".into(), "tools/call".into()),
            ("mcp-name".into(), "create_issue".into()),
            ("mcp-param-region".into(), "eu".into()),
        ]
    );
    assert_eq!(
        proxy.wider_sign_in("docs"),
        Some(WiderSignIn {
            scope: "issues:write".into(),
            tool: Some("create_issue".into()),
        })
    );
    // Signing in again clears it.
    proxy.set(
        "docs",
        &mcp,
        None,
        grant(format!("{auth}/token"), "a1", "r1", 0),
    );
    assert_eq!(proxy.wider_sign_in("docs"), None);
}

#[test]
fn the_client_id_metadata_document_names_itself() {
    let document: Value =
        serde_json::from_str(include_str!("../../../../packaging/oauth/client.json")).unwrap();
    assert_eq!(document["client_id"], CIMD_URL);
    assert_eq!(document["token_endpoint_auth_method"], "none");
    let redirects = document["redirect_uris"].as_array().unwrap();
    assert!(redirects.contains(&json!("http://127.0.0.1/callback")));
}

#[tokio::test]
async fn a_grant_is_dropped_once_its_server_signs_in_elsewhere() {
    let (url, mock) = mock_auth_server().await;
    mock.seen.lock().unwrap().extra_meta = json!({ "issuer": url });
    let server = format!("{url}/mcp");
    let issued_by = |issuer: Option<&str>| Grant {
        issuer: issuer.map(str::to_owned),
        ..grant(format!("{url}/token"), "a1", "r1", 0)
    };
    assert_eq!(moved_issuer(&server, &issued_by(Some(&url))).await, None);
    assert_eq!(
        moved_issuer(&server, &issued_by(Some("https://old.example"))).await,
        Some(url.clone())
    );
    assert_eq!(moved_issuer(&server, &issued_by(None)).await, None);
}
