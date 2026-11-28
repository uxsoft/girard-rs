//! Forwards harnesses' requests to OAuth MCP servers, adding the signed-in
//! user's access token, so harnesses never hold it and it can be refreshed
//! while a session runs. Served by [`crate::local_server::LocalServer`] at
//! `/oauth-mcp/{key}`, behind its bearer secret.

use std::collections::HashMap;
use std::sync::{Arc, LazyLock, OnceLock, RwLock};

use agent_core::{McpServer, McpTransport};
use axum::{
    Router,
    body::{Body, Bytes},
    extract::{Path, State},
    http::{HeaderMap, Method, StatusCode, header},
    response::{IntoResponse, Response},
    routing::any,
};
use tokio::sync::{Mutex, watch};

use super::{Grant, RefreshError, now, refresh};

/// The path the proxy is served under.
const PATH: &str = "oauth-mcp";

/// Request headers not passed on: the proxy sets credentials and framing
/// itself, and asks for an uncompressed body it can stream as is.
const DROPPED_REQUEST_HEADERS: &[&str] = &[
    "host",
    "authorization",
    "content-length",
    "connection",
    "keep-alive",
    "proxy-authorization",
    "proxy-connection",
    "te",
    "trailer",
    "transfer-encoding",
    "upgrade",
    "accept-encoding",
];

/// Response headers not passed back. A `WWW-Authenticate` challenge would
/// send the harness off to sign in by itself, which is Girard's job.
const DROPPED_RESPONSE_HEADERS: &[&str] = &[
    "content-length",
    "connection",
    "keep-alive",
    "transfer-encoding",
    "www-authenticate",
];

/// Girard's proxy, served once [`Proxy::start`] is called.
pub fn proxy() -> &'static Arc<Proxy> {
    static PROXY: LazyLock<Arc<Proxy>> = LazyLock::new(|| Arc::new(Proxy::new()));
    &PROXY
}

/// Whether `server` reaches its MCP server through the proxy.
pub fn is_proxied(server: &McpServer) -> bool {
    matches!(&server.transport, McpTransport::Http { url, .. } if url.contains(&format!("/{PATH}/")))
}

/// Why a server can't go through the proxy.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Miss {
    /// Nobody signed in to it, or the sign-in was lost.
    SignedOut,
    /// The server the proxy runs in didn't start.
    NotRunning,
}

struct Endpoint {
    base_url: String,
    secret: String,
}

/// One signed-in server.
struct Target {
    /// The server's id, scoped like its keychain entries.
    scoped: String,
    upstream: String,
    /// The keychain service its grant is saved under; `None` keeps it in
    /// memory only (tests).
    service: Option<String>,
    grant: Mutex<Grant>,
}

/// Why no token could be had.
enum TokenError {
    /// The user has to sign in again.
    Lost(String),
    /// The authorization server couldn't be reached; try again later.
    Unavailable(String),
}

impl Target {
    /// A token to use: the current one, or a refreshed one if it expires
    /// soon or the server just turned `rejected` down.
    async fn token(&self, rejected: Option<&str>) -> Result<String, TokenError> {
        let mut grant = self.grant.lock().await;
        let stale = match rejected {
            // Another request may have refreshed it meanwhile.
            Some(rejected) => grant.access_token == rejected,
            None => grant.expires_soon(now()),
        };
        if !stale {
            return Ok(grant.access_token.clone());
        }
        match refresh(&grant).await {
            Ok(next) => {
                *grant = next;
                if let Some(service) = self.service.clone() {
                    let saved = grant.clone();
                    tokio::task::spawn_blocking(move || {
                        if let Err(err) = super::save_grant(&service, &saved) {
                            tracing::warn!("{err:#}");
                        }
                    });
                }
                Ok(grant.access_token.clone())
            }
            Err(RefreshError::Rejected(why)) => Err(TokenError::Lost(why)),
            Err(RefreshError::Other(err)) => Err(TokenError::Unavailable(format!("{err:#}"))),
        }
    }
}

pub struct Proxy {
    endpoint: OnceLock<Endpoint>,
    /// By key.
    targets: RwLock<HashMap<String, Arc<Target>>>,
    /// Each server's key by scoped id; kept for the life of the process,
    /// so a server's proxied URL stays the same across sign-ins.
    keys: RwLock<HashMap<String, String>>,
    /// What each server, by scoped id, asked a wider sign-in for, until
    /// it is signed in again.
    wider: RwLock<HashMap<String, WiderSignIn>>,
    /// Bumped whenever a server is signed in or out.
    changed: watch::Sender<u64>,
    /// Bumped whenever a server asks for a scope it didn't ask for before.
    wider_changed: watch::Sender<u64>,
}

/// A server turned a call down for want of scope (`insufficient_scope`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WiderSignIn {
    /// The scopes it asked for since it was signed in to, space-separated;
    /// may be empty.
    pub scope: String,
    /// The tool, prompt or resource the first call turned down named, if
    /// it said.
    pub tool: Option<String>,
}

impl Default for Proxy {
    fn default() -> Self {
        Self::new()
    }
}

impl Proxy {
    pub fn new() -> Self {
        Self {
            endpoint: OnceLock::new(),
            targets: RwLock::default(),
            keys: RwLock::default(),
            wider: RwLock::default(),
            changed: watch::Sender::new(0),
            wider_changed: watch::Sender::new(0),
        }
    }

    /// Serves the proxy at `base_url`, behind bearer `secret`. Only the
    /// first call counts.
    pub fn start(&self, base_url: String, secret: String) {
        self.endpoint.set(Endpoint { base_url, secret }).ok();
    }

    /// The routes to serve under the server's base URL.
    pub fn router(self: &Arc<Self>) -> Router {
        Router::new()
            .route(&format!("/{PATH}/{{key}}"), any(forward))
            .with_state(self.clone())
    }

    fn key(&self, scoped: &str) -> String {
        if let Some(key) = self
            .keys
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .get(scoped)
        {
            return key.clone();
        }
        self.keys
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .entry(scoped.to_string())
            .or_insert_with(|| uuid::Uuid::new_v4().simple().to_string())
            .clone()
    }

    fn target(&self, scoped: &str) -> Option<Arc<Target>> {
        let key = self
            .keys
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .get(scoped)
            .cloned()?;
        self.targets
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .get(&key)
            .cloned()
    }

    /// Signs server `scoped` at `upstream` in with `grant`, saved under
    /// keychain `service` as it's refreshed.
    pub fn set(&self, scoped: &str, upstream: &str, service: Option<String>, grant: Grant) {
        let key = self.key(scoped);
        let target = Arc::new(Target {
            scoped: scoped.to_string(),
            upstream: upstream.to_string(),
            service,
            grant: Mutex::new(grant),
        });
        self.targets
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .insert(key, target);
        self.wider
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .remove(scoped);
        self.changed.send_modify(|n| *n += 1);
    }

    /// What server `scoped` asked a wider sign-in for, if it did since it
    /// was last signed in to.
    pub fn wider_sign_in(&self, scoped: &str) -> Option<WiderSignIn> {
        self.wider
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .get(scoped)
            .cloned()
    }

    /// Notes that `target` turned a call down for want of `wider`'s scope.
    /// The scopes add up; whoever watches hears of it only when one is new,
    /// so calls to other tools turned down for the same scope change nothing.
    fn asks_for_more(&self, target: &Target, wider: WiderSignIn) {
        let mut all = self.wider.write().unwrap_or_else(|e| e.into_inner());
        let grown = match all.get_mut(&target.scoped) {
            None => {
                all.insert(target.scoped.clone(), wider);
                true
            }
            Some(known) => {
                let mut grown = false;
                for scope in wider.scope.split_whitespace() {
                    if !known.scope.split_whitespace().any(|s| s == scope) {
                        if !known.scope.is_empty() {
                            known.scope.push(' ');
                        }
                        known.scope.push_str(scope);
                        grown = true;
                    }
                }
                grown
            }
        };
        if grown {
            tracing::info!("MCP server {} asks for a wider sign-in", target.scoped);
            drop(all);
            self.wider_changed.send_modify(|n| *n += 1);
        }
    }

    /// Changes whenever a server asks for a scope it didn't before.
    pub fn subscribe_wider(&self) -> watch::Receiver<u64> {
        self.wider_changed.subscribe()
    }

    /// Signs server `scoped` out, here only; the caller clears the keychain.
    pub fn clear(&self, scoped: &str) {
        let Some(key) = self
            .keys
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .get(scoped)
            .cloned()
        else {
            return;
        };
        let removed = self
            .targets
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&key);
        if removed.is_some() {
            self.changed.send_modify(|n| *n += 1);
        }
    }

    /// Whether server `scoped` is signed in at `upstream`.
    pub fn signed_in(&self, scoped: &str, upstream: &str) -> bool {
        self.target(scoped).is_some_and(|t| t.upstream == upstream)
    }

    /// The URL and bearer secret a harness reaches server `scoped` at
    /// `upstream` with.
    pub fn route(&self, scoped: &str, upstream: &str) -> Result<(String, String), Miss> {
        let endpoint = self.endpoint.get().ok_or(Miss::NotRunning)?;
        if !self.signed_in(scoped, upstream) {
            return Err(Miss::SignedOut);
        }
        Ok((
            format!("{}/{PATH}/{}", endpoint.base_url, self.key(scoped)),
            endpoint.secret.clone(),
        ))
    }

    /// Changes whenever a server is signed in or out, including when a
    /// sign-in is lost while forwarding.
    pub fn subscribe(&self) -> watch::Receiver<u64> {
        self.changed.subscribe()
    }

    /// Drops `target`'s sign-in, which the authorization server no longer
    /// accepts, unless it was replaced meanwhile.
    fn lost(&self, target: &Arc<Target>, why: &str) {
        let key = self.key(&target.scoped);
        let mut targets = self.targets.write().unwrap_or_else(|e| e.into_inner());
        if !targets.get(&key).is_some_and(|t| Arc::ptr_eq(t, target)) {
            return;
        }
        targets.remove(&key);
        drop(targets);
        tracing::warn!("signed out of MCP server {}: {why}", target.scoped);
        if let Some(service) = target.service.clone() {
            tokio::task::spawn_blocking(move || {
                if let Err(err) = super::clear_grant(&service) {
                    tracing::warn!("{err:#}");
                }
            });
        }
        self.changed.send_modify(|n| *n += 1);
    }
}

fn upstream_client() -> &'static reqwest::Client {
    static CLIENT: OnceLock<reqwest::Client> = OnceLock::new();
    CLIENT.get_or_init(|| {
        // No overall timeout: event streams stay open.
        agent_core::http::builder()
            .connect_timeout(std::time::Duration::from_secs(30))
            .build()
            .unwrap_or_default()
    })
}

fn error(status: StatusCode, message: &str) -> Response {
    (status, message.to_string()).into_response()
}

async fn forward(
    State(proxy): State<Arc<Proxy>>,
    Path(key): Path<String>,
    method: Method,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let Some(endpoint) = proxy.endpoint.get() else {
        return error(StatusCode::SERVICE_UNAVAILABLE, "Not running");
    };
    let authorized = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        == Some(endpoint.secret.as_str());
    if !authorized {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    let target = proxy
        .targets
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .get(&key)
        .cloned();
    let Some(target) = target else {
        return error(
            StatusCode::UNAUTHORIZED,
            "Not signed in to this MCP server. Sign in to it in Girard.",
        );
    };
    // reqwest and axum may link different `http` versions, so go through
    // plain strings and bytes.
    let Ok(method) = reqwest::Method::from_bytes(method.as_str().as_bytes()) else {
        return StatusCode::METHOD_NOT_ALLOWED.into_response();
    };
    let mut rejected: Option<String> = None;
    for attempt in 0..2 {
        let token = match target.token(rejected.as_deref()).await {
            Ok(token) => token,
            Err(TokenError::Lost(why)) => {
                proxy.lost(&target, &why);
                return error(
                    StatusCode::UNAUTHORIZED,
                    "The sign-in to this MCP server expired. Sign in to it again in Girard.",
                );
            }
            Err(TokenError::Unavailable(why)) => return error(StatusCode::BAD_GATEWAY, &why),
        };
        let mut request = upstream_client()
            .request(method.clone(), &target.upstream)
            .header("authorization", format!("Bearer {token}"))
            .body(body.clone());
        for (name, value) in &headers {
            if !DROPPED_REQUEST_HEADERS.contains(&name.as_str()) {
                request = request.header(name.as_str(), value.as_bytes());
            }
        }
        let response = match request.send().await {
            Ok(response) => response,
            Err(err) => {
                let err = anyhow::Error::from(err);
                return error(
                    StatusCode::BAD_GATEWAY,
                    &format!("Couldn't reach the MCP server: {}", err.root_cause()),
                );
            }
        };
        if response.status().as_u16() == 403
            && let Some(scope) = super::bearer_challenge(response.headers())
                .and_then(|c| super::insufficient_scope(&c))
        {
            let tool = headers
                .get("mcp-name")
                .and_then(|v| v.to_str().ok())
                .and_then(crate::mcp_protocol::header_value_decode);
            proxy.asks_for_more(&target, WiderSignIn { scope, tool });
        }
        if response.status().as_u16() == 401 {
            if attempt == 0 {
                rejected = Some(token);
                continue;
            }
            proxy.lost(&target, "the server turned a fresh token down");
            return error(
                StatusCode::UNAUTHORIZED,
                "The MCP server no longer accepts this sign-in. Sign in to it again in Girard.",
            );
        }
        return relay(response);
    }
    unreachable!("the second attempt always returns")
}

/// `response` as the proxy's own, its body streamed through.
fn relay(response: reqwest::Response) -> Response {
    let mut builder = Response::builder().status(response.status().as_u16());
    for (name, value) in response.headers() {
        if !DROPPED_RESPONSE_HEADERS.contains(&name.as_str()) {
            builder = builder.header(name.as_str(), value.as_bytes());
        }
    }
    builder
        .body(Body::from_stream(response.bytes_stream()))
        .unwrap_or_else(|err| error(StatusCode::BAD_GATEWAY, &err.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wider_scopes_add_up_and_only_new_ones_are_heard() {
        let proxy = Proxy::new();
        let mut heard = proxy.subscribe_wider();
        let target = Target {
            scoped: "docs".into(),
            upstream: "https://mcp.example.com".into(),
            service: None,
            grant: Mutex::new(Grant {
                issuer: None,
                client_id: "c".into(),
                client_secret: None,
                token_endpoint: "https://auth.example.com/token".into(),
                resource: None,
                access_token: "a".into(),
                refresh_token: None,
                expires_at: 0,
            }),
        };
        let ask = |scope: &str, tool: &str| WiderSignIn {
            scope: scope.into(),
            tool: Some(tool.into()),
        };
        proxy.asks_for_more(&target, ask("issues:write", "create_issue"));
        assert!(heard.has_changed().unwrap());
        heard.mark_unchanged();
        // Another tool turned down for the same scope changes nothing.
        proxy.asks_for_more(&target, ask("issues:write", "edit_issue"));
        assert!(!heard.has_changed().unwrap());
        proxy.asks_for_more(&target, ask("pages:write", "edit_page"));
        assert!(heard.has_changed().unwrap());
        assert_eq!(
            proxy.wider_sign_in("docs"),
            Some(ask("issues:write pages:write", "create_issue"))
        );
    }
}
