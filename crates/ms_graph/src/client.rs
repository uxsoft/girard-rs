//! The connection the `microsoft365` tools call Graph through: the user's
//! app and sign-in, shared between the UI (which sets it) and the tools'
//! calls on the tokio runtime. Tokens are refreshed before they expire and
//! once more when Graph turns one away; a 429 or 503 waits as long as
//! Graph asks, within reason.

use std::collections::BTreeSet;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{OnceLock, RwLock};
use std::time::Duration;

use reqwest::Method;
use serde_json::Value;
use tokio::sync::watch;

use super::{Area, GraphConfig};
use mcp_client::oauth::{self as mcp_oauth, Grant, RefreshError};

/// The keychain service the sign-in is kept under.
pub fn keychain_service() -> String {
    format!("{}graph", secrets::SERVICE_PREFIX)
}

const GRAPH: &str = "https://graph.microsoft.com/v1.0";
const REQUEST_TIMEOUT: Duration = Duration::from_secs(60);
/// The longest Girard waits on Graph's `Retry-After` before giving up.
const MAX_RETRY_WAIT: Duration = Duration::from_secs(20);

#[derive(Clone)]
struct Connection {
    config: GraphConfig,
    grant: Option<Grant>,
    /// The permissions `grant`'s token carries; `None` when it can't be
    /// read.
    granted: Option<BTreeSet<String>>,
}

impl Connection {
    fn new(config: GraphConfig, grant: Option<Grant>) -> Self {
        let mut connection = Self {
            config,
            grant: None,
            granted: None,
        };
        connection.set_grant(grant);
        connection
    }

    fn set_grant(&mut self, grant: Option<Grant>) {
        self.granted = grant
            .as_ref()
            .and_then(|g| super::auth::granted_scopes(&g.access_token));
        self.grant = grant;
    }
}

struct Shared {
    state: RwLock<Option<Connection>>,
    /// One refresh at a time; the others wait for its token.
    refreshing: tokio::sync::Mutex<()>,
    /// Bumped when a sign-in changes outside the UI: refreshed, or
    /// turned down so the user has to sign in again.
    changes: watch::Sender<u64>,
    /// Where Graph is.
    base: RwLock<String>,
    /// Bumped whenever the app or sign-in is set, so a refresh that
    /// finishes after the user signed out or switched apps is dropped.
    generation: AtomicU64,
}

fn shared() -> &'static Shared {
    static SHARED: OnceLock<Shared> = OnceLock::new();
    SHARED.get_or_init(|| Shared {
        state: RwLock::new(None),
        refreshing: tokio::sync::Mutex::new(()),
        changes: watch::channel(0).0,
        base: RwLock::new(GRAPH.to_string()),
        generation: AtomicU64::new(0),
    })
}

fn http() -> &'static reqwest::Client {
    static CLIENT: OnceLock<reqwest::Client> = OnceLock::new();
    CLIENT.get_or_init(|| {
        agent_core::http::builder()
            .timeout(REQUEST_TIMEOUT)
            .build()
            .unwrap_or_default()
    })
}

/// Sets the app and sign-in the tools use; `None` disconnects them.
pub fn set(config: Option<GraphConfig>, grant: Option<Grant>) {
    let mut state = shared().state.write().unwrap_or_else(|e| e.into_inner());
    *state = config.map(|config| Connection::new(config, grant));
    shared().generation.fetch_add(1, Ordering::SeqCst);
}

/// Changes which areas the tools may use, keeping the app and sign-in.
pub fn set_areas(areas: BTreeSet<Area>) {
    if let Some(c) = shared()
        .state
        .write()
        .unwrap_or_else(|e| e.into_inner())
        .as_mut()
    {
        c.config.areas = areas;
    }
}

/// Replaces the sign-in with `grant`, but only while the connection is
/// still the one of `generation`; returns whether it did.
fn replace_grant(generation: u64, grant: Option<Grant>) -> bool {
    let mut state = shared().state.write().unwrap_or_else(|e| e.into_inner());
    if shared().generation.load(Ordering::SeqCst) != generation {
        return false;
    }
    match state.as_mut() {
        Some(c) => {
            c.set_grant(grant);
            shared().generation.fetch_add(1, Ordering::SeqCst);
            true
        }
        None => false,
    }
}

/// Notified when a sign-in changes outside the UI.
pub fn subscribe() -> watch::Receiver<u64> {
    shared().changes.subscribe()
}

fn changed() {
    shared().changes.send_modify(|n| *n += 1);
}

/// Whether someone is signed in.
pub fn signed_in() -> bool {
    shared()
        .state
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .as_ref()
        .is_some_and(|c| c.grant.is_some())
}

/// The areas the tools may use now: those turned on, once signed in.
pub fn connected_areas() -> BTreeSet<Area> {
    shared()
        .state
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .as_ref()
        .filter(|c| c.grant.is_some())
        .map(|c| c.config.areas.clone())
        .unwrap_or_default()
}

/// The permissions the current token carries, when it can be read.
pub fn granted_scopes() -> Option<BTreeSet<String>> {
    shared()
        .state
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .as_ref()
        .and_then(|c| c.granted.clone())
}

/// Whether the sign-in carries any of `needs`, or can't be told
/// ([`super::api::allows`]).
pub fn allows(needs: &[&str]) -> bool {
    let state = shared().state.read().unwrap_or_else(|e| e.into_inner());
    super::api::allows(needs, state.as_ref().and_then(|c| c.granted.as_ref()))
}

fn grant() -> Result<Grant, String> {
    shared()
        .state
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .as_ref()
        .and_then(|c| c.grant.clone())
        .ok_or_else(|| {
            "Microsoft 365 isn't connected. Ask the user to set it up in Girard's Settings › \
Microsoft 365."
                .to_string()
        })
}

/// A valid access token, refreshing it first when it expires soon or when
/// `force`.
async fn token(force: bool) -> Result<String, String> {
    let current = grant()?;
    if !force && !current.expires_soon(mcp_oauth::now()) {
        return Ok(current.access_token);
    }
    let _one = shared().refreshing.lock().await;
    // Another call may have refreshed it while this one waited.
    let generation = shared().generation.load(Ordering::SeqCst);
    let latest = grant()?;
    if latest.access_token != current.access_token && !latest.expires_soon(mcp_oauth::now()) {
        return Ok(latest.access_token);
    }
    match mcp_oauth::refresh(&latest).await {
        Ok(next) => {
            // The user signed out, reset or switched apps meanwhile: their
            // choice stands, and this token isn't kept or used.
            if !replace_grant(generation, Some(next.clone())) {
                return Err("The Microsoft 365 sign-in changed while it was being \
refreshed; try again."
                    .into());
            }
            let saved = next.clone();
            tokio::task::spawn_blocking(move || {
                if let Err(err) = mcp_oauth::save_grant(&keychain_service(), &saved) {
                    tracing::warn!("couldn't keep the Microsoft 365 sign-in: {err:#}");
                }
            });
            changed();
            Ok(next.access_token)
        }
        Err(RefreshError::Rejected(why)) => {
            // Only forget the sign-in that was turned down, not a newer one.
            if replace_grant(generation, None) {
                tokio::task::spawn_blocking(|| mcp_oauth::clear_grant(&keychain_service()).ok());
                changed();
            }
            Err(format!(
                "The Microsoft 365 sign-in has expired ({why}). Ask the user to sign in again \
in Girard's Settings › Microsoft 365."
            ))
        }
        Err(RefreshError::Other(err)) => Err(format!(
            "Couldn't refresh the Microsoft 365 sign-in: {err:#}"
        )),
    }
}

/// `path` under Graph v1.0, or an absolute URL Graph returned (a page's
/// `@odata.nextLink`), which must be Graph's own.
fn url(path: &str) -> Result<String, String> {
    let base = shared()
        .base
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .clone();
    if path.starts_with("https://") || path.starts_with("http://") {
        let origin = |u: &str| {
            reqwest::Url::parse(u)
                .ok()
                .map(|u| u.origin().ascii_serialization())
        };
        if origin(path).is_some() && origin(path) == origin(&base) {
            return Ok(path.to_string());
        }
        return Err("Only Microsoft Graph links can be followed.".into());
    }
    Ok(format!("{base}/{}", path.trim_start_matches('/')))
}

/// What a request sends.
pub struct Request<'a> {
    pub method: Method,
    pub path: &'a str,
    pub query: Vec<(&'a str, String)>,
    pub body: Option<Value>,
    /// Extra headers, such as `ConsistencyLevel: eventual` for `$search`.
    pub headers: Vec<(&'static str, &'static str)>,
    /// A page link Graph returned, which already carries the query.
    follow: bool,
}

impl<'a> Request<'a> {
    pub fn get(path: &'a str) -> Self {
        Self {
            method: Method::GET,
            path,
            query: Vec::new(),
            body: None,
            headers: Vec::new(),
            follow: false,
        }
    }

    /// The `@odata.nextLink` Graph returned for the next page. It carries
    /// the first request's query options, so [`Self::query`] adds none.
    pub fn follow(next: &'a str) -> Self {
        Self {
            follow: true,
            ..Self::get(next)
        }
    }

    pub fn post(path: &'a str, body: Value) -> Self {
        Self {
            method: Method::POST,
            body: Some(body),
            ..Self::get(path)
        }
    }

    pub fn patch(path: &'a str, body: Value) -> Self {
        Self {
            method: Method::PATCH,
            body: Some(body),
            ..Self::get(path)
        }
    }

    pub fn query(mut self, key: &'a str, value: impl Into<String>) -> Self {
        if !self.follow {
            self.query.push((key, value.into()));
        }
        self
    }

    pub fn header(mut self, name: &'static str, value: &'static str) -> Self {
        self.headers.push((name, value));
        self
    }
}

/// What Graph answered: JSON, or bytes for file content.
pub enum Body {
    Json(Value),
    Bytes(Vec<u8>),
}

/// Sends `request` with the user's token. JSON answers come back as JSON
/// (`null` for an empty one), anything else as bytes.
pub async fn send(request: Request<'_>) -> Result<Body, String> {
    let url = url(request.path)?;
    let mut refreshed = false;
    let mut waits = 0;
    loop {
        let access = token(false).await?;
        let mut builder = http()
            .request(request.method.clone(), &url)
            .bearer_auth(&access)
            .query(&request.query);
        for (name, value) in &request.headers {
            builder = builder.header(*name, *value);
        }
        if let Some(body) = &request.body {
            builder = builder.json(body);
        }
        let response = builder.send().await.map_err(|e| {
            format!(
                "Couldn't reach Microsoft Graph: {}",
                anyhow::Error::from(e).root_cause()
            )
        })?;
        let status = response.status();
        if status.as_u16() == 401 && !refreshed {
            refreshed = true;
            token(true).await?;
            continue;
        }
        if matches!(status.as_u16(), 429 | 503) && waits < 2 {
            waits += 1;
            let wait = response
                .headers()
                .get(reqwest::header::RETRY_AFTER)
                .and_then(|v| v.to_str().ok())
                .and_then(|v| v.trim().parse::<u64>().ok())
                .map_or(Duration::from_secs(2), Duration::from_secs);
            if wait > MAX_RETRY_WAIT {
                return Err(format!(
                    "Microsoft Graph is throttling requests; try again in {} seconds.",
                    wait.as_secs()
                ));
            }
            tokio::time::sleep(wait).await;
            continue;
        }
        let content_type = response
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .map(str::to_owned);
        let bytes = response.bytes().await.map_err(|e| {
            format!(
                "Microsoft Graph's answer broke off: {}",
                anyhow::Error::from(e).root_cause()
            )
        })?;
        if !status.is_success() {
            return Err(graph_error(status.as_u16(), &bytes));
        }
        let json = content_type.as_deref().is_some_and(|t| t.contains("json"));
        if bytes.is_empty() {
            return Ok(Body::Json(Value::Null));
        }
        return Ok(if json {
            Body::Json(serde_json::from_slice(&bytes).unwrap_or(Value::Null))
        } else {
            Body::Bytes(bytes.to_vec())
        });
    }
}

/// [`send`] for a JSON answer.
pub async fn json(request: Request<'_>) -> Result<Value, String> {
    match send(request).await? {
        Body::Json(value) => Ok(value),
        Body::Bytes(_) => Err("Microsoft Graph answered with something other than JSON.".into()),
    }
}

/// Graph's error, said so the agent knows what happened.
fn graph_error(status: u16, body: &[u8]) -> String {
    let value: Value = serde_json::from_slice(body).unwrap_or_default();
    let code = value["error"]["code"].as_str().unwrap_or("");
    let message = value["error"]["message"].as_str().unwrap_or("");
    let detail = match (code, message) {
        ("", "") => format!("HTTP {status}"),
        (code, "") => format!("{code} (HTTP {status})"),
        ("", message) => format!("{message} (HTTP {status})"),
        (code, message) => format!("{code}: {message} (HTTP {status})"),
    };
    match status {
        403 => format!(
            "Microsoft Graph refused this ({detail}). The app may lack the permission, or an \
admin hasn't approved it; the user can check Settings › Microsoft 365."
        ),
        404 => format!("Microsoft Graph found nothing there ({detail})."),
        _ => format!("Microsoft Graph returned an error: {detail}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_next_link_keeps_its_own_query() {
        let next = "https://graph.microsoft.com/v1.0/me/messages?$top=20&$skip=20";
        let request = Request::follow(next)
            .query("$top", "20")
            .query("$filter", "x");
        assert!(request.query.is_empty());
        let first = Request::get("me/messages").query("$top", "20");
        assert_eq!(first.query, vec![("$top", "20".to_string())]);
    }

    #[test]
    fn a_connection_keeps_what_its_token_carries() {
        use base64::Engine as _;
        let payload = base64::engine::general_purpose::URL_SAFE_NO_PAD
            .encode(br#"{"scp":"Mail.Read Chat.Read User.Read"}"#);
        let grant = Grant {
            issuer: None,
            client_id: "app".into(),
            client_secret: None,
            token_endpoint: "https://login.microsoftonline.com/t/oauth2/v2.0/token".into(),
            resource: None,
            access_token: format!("eyJhbGciOiJub25lIn0.{payload}.sig"),
            refresh_token: None,
            expires_at: 0,
        };
        let mut connection = Connection::new(GraphConfig::default(), Some(grant));
        let granted = connection.granted.clone().unwrap();
        assert!(granted.contains("Mail.Read") && granted.contains("Chat.Read"));
        assert!(super::super::api::allows(
            &["Mail.ReadWrite", "Mail.Read"],
            Some(&granted)
        ));
        assert!(!super::super::api::allows(&["Mail.Send"], Some(&granted)));
        connection.set_grant(None);
        assert!(connection.granted.is_none());
    }

    #[test]
    fn follows_only_graph_links() {
        assert_eq!(
            url("/me/messages").unwrap(),
            "https://graph.microsoft.com/v1.0/me/messages"
        );
        assert!(url("https://graph.microsoft.com/v1.0/me/messages?$skiptoken=x").is_ok());
        assert!(url("https://evil.example/v1.0/me").is_err());
    }

    #[test]
    fn graph_errors_say_what_happened() {
        let body = br#"{"error":{"code":"ErrorAccessDenied","message":"Access is denied."}}"#;
        let error = graph_error(403, body);
        assert!(error.contains("ErrorAccessDenied: Access is denied."));
        assert!(error.contains("Settings › Microsoft 365"));
        assert_eq!(
            graph_error(500, b""),
            "Microsoft Graph returned an error: HTTP 500"
        );
    }
}
