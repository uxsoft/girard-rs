//! OAuth sign-in for remote MCP servers, following the MCP authorization
//! spec: Girard finds the server's authorization server, identifies itself
//! with its client ID metadata document where the authorization server
//! takes one ([`CIMD_URL`]) or registers itself as a client, opens the
//! system browser for the user to sign in, and catches the redirect on a
//! loopback port (PKCE, no client secret), checking that it came from that
//! authorization server (RFC 9207). The tokens it gets ([`Grant`]) stay in
//! the keychain and in [`proxy`], which adds them to the harnesses'
//! requests; harnesses never see them.

use std::{collections::HashMap, sync::Arc, time::Duration};

use anyhow::{Context as _, Result, anyhow, bail};
use axum::{
    Router,
    extract::{Query, State},
    http::StatusCode,
    response::{Html, IntoResponse, Response},
    routing::get,
};
use base64::Engine as _;
use reqwest::Url;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest as _, Sha256};
use tokio::sync::{Mutex, oneshot};

use crate::mcp_protocol::{self as protocol, LEGACY};

mod proxy;
pub use proxy::{Miss, Proxy, WiderSignIn, is_proxied, proxy};

/// The keychain account a server's [`Grant`] is kept under, next to its
/// secret values.
pub const GRANT_ACCOUNT: &str = "oauth";
/// How long Girard waits for the user to finish signing in.
const SIGN_IN_TIMEOUT: Duration = Duration::from_secs(5 * 60);
/// How long one request to the server or its authorization server may take.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);
/// Tokens this close to expiring are refreshed before use.
const EXPIRY_MARGIN_SECS: u64 = 60;
/// Girard's client ID metadata document, its `client_id` at authorization
/// servers that take one instead of registering it. Served from GitHub
/// Pages of the girard-marketplace repository; its contents are
/// `packaging/oauth/client.json` in this one.
pub const CIMD_URL: &str = "https://uxsoft.github.io/girard-marketplace/oauth/client.json";

/// What signing in to a server got: the client Girard registered and its
/// tokens. Kept in the keychain as JSON.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Grant {
    /// The authorization server that issued it. Its tokens only ever go to
    /// that server's token endpoint, kept here; once the MCP server names
    /// another authorization server, the grant is dropped
    /// ([`moved_issuer`]). Missing from grants saved before Girard kept it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub issuer: Option<String>,
    pub client_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client_secret: Option<String>,
    pub token_endpoint: String,
    /// The resource indicator (RFC 8707) sent when signing in, sent again
    /// on refresh.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resource: Option<String>,
    pub access_token: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub refresh_token: Option<String>,
    /// When the access token expires, in Unix seconds; 0 when the server
    /// didn't say.
    #[serde(default)]
    pub expires_at: u64,
}

impl Grant {
    /// Whether the access token should be refreshed before use.
    pub fn expires_soon(&self, now: u64) -> bool {
        self.expires_at != 0 && self.expires_at <= now + EXPIRY_MARGIN_SECS
    }
}

/// Where and how to sign in to a server.
#[derive(Clone, Debug, PartialEq)]
pub struct AuthServer {
    /// Its `issuer`, which the redirect's `iss` must match (RFC 9207).
    pub issuer: Option<String>,
    /// It always sends `iss` with the redirect.
    pub sends_iss: bool,
    /// It takes a client ID metadata document's URL as a `client_id`.
    pub takes_cimd: bool,
    pub authorization_endpoint: String,
    pub token_endpoint: String,
    pub registration_endpoint: Option<String>,
    /// The scopes to ask for; none when the server doesn't say.
    pub scopes: Vec<String>,
    /// The resource indicator to send; only for servers that publish
    /// protected resource metadata (RFC 9728), as older ones may refuse it,
    /// and not to Microsoft Entra ID, which takes the audience from the
    /// scope and refuses one that doesn't match it.
    pub resource: Option<String>,
    /// Whether the authorization server lists `offline_access`, the scope
    /// some (Entra ID) want before they hand out a refresh token.
    pub offline_access: bool,
}

/// Why a refresh failed.
#[derive(Debug)]
pub enum RefreshError {
    /// The authorization server turned the refresh token down: the user
    /// has to sign in again.
    Rejected(String),
    /// It couldn't be reached, or answered something unexpected.
    Other(anyhow::Error),
}

impl std::fmt::Display for RefreshError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Rejected(why) => write!(f, "The sign-in was turned down: {why}"),
            Self::Other(err) => write!(f, "{err:#}"),
        }
    }
}

pub fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

fn client() -> &'static reqwest::Client {
    static CLIENT: std::sync::OnceLock<reqwest::Client> = std::sync::OnceLock::new();
    CLIENT.get_or_init(|| {
        agent_core::http::builder()
            .timeout(REQUEST_TIMEOUT)
            .build()
            .unwrap_or_default()
    })
}

// MARK: Discovery

/// Finds out how to sign in to the MCP server at `server_url`: from its
/// protected resource metadata when it publishes some, otherwise from its
/// origin, as the 2025-03-26 MCP spec has it.
pub async fn discover(server_url: &str) -> Result<AuthServer> {
    let url = Url::parse(server_url).context("The server URL isn't valid")?;
    let challenge = challenge_of(&url).await?;
    let metadata = match challenge.as_ref().and_then(|c| c.resource_metadata.clone()) {
        Some(at) => get_json(&at).await?,
        None => {
            let mut found = None;
            for at in well_known(&url, "oauth-protected-resource") {
                if let Some(metadata) = get_json(&at).await? {
                    found = Some(metadata);
                    break;
                }
            }
            found
        }
    };
    let scope = challenge.and_then(|c| c.scope);
    let Some(metadata) = metadata else {
        let origin = origin(&url);
        let at = format!("{origin}/.well-known/oauth-authorization-server");
        return Ok(match get_json(&at).await? {
            Some(meta) => auth_server(&meta, scope_list(scope.as_deref()), None)?,
            None => AuthServer {
                issuer: None,
                sends_iss: false,
                takes_cimd: false,
                authorization_endpoint: format!("{origin}/authorize"),
                token_endpoint: format!("{origin}/token"),
                registration_endpoint: Some(format!("{origin}/register")),
                scopes: scope_list(scope.as_deref()),
                resource: None,
                offline_access: false,
            },
        });
    };
    let issuer = metadata["authorization_servers"][0]
        .as_str()
        .ok_or_else(|| anyhow!("The server doesn't name its authorization server"))?;
    let issuer = Url::parse(issuer).context("The authorization server's URL isn't valid")?;
    let mut meta = None;
    for at in issuer_metadata_urls(&issuer) {
        if let Some(found) = get_json(&at).await? {
            meta = Some(found);
            break;
        }
    }
    let meta = meta
        .ok_or_else(|| anyhow!("The authorization server {issuer} doesn't publish its metadata"))?;
    let scopes = match scope {
        Some(scope) => scope_list(Some(&scope)),
        None => metadata["scopes_supported"]
            .as_array()
            .map(|s| {
                s.iter()
                    .filter_map(Value::as_str)
                    .map(str::to_owned)
                    .collect()
            })
            .unwrap_or_default(),
    };
    let resource = metadata["resource"]
        .as_str()
        .map(str::to_owned)
        .unwrap_or_else(|| canonical(&url));
    auth_server(&meta, scopes, (!is_entra(&issuer)).then_some(resource))
}

/// The authorization server the MCP server at `server_url` names now, when
/// it differs from `grant`'s issuer: the grant must not be used with it.
/// `None` when it is the same, the grant predates issuers, or the server
/// couldn't be asked.
pub async fn moved_issuer(server_url: &str, grant: &Grant) -> Option<String> {
    let kept = grant.issuer.as_deref()?;
    let now = discover(server_url).await.ok()?.issuer?;
    (now != kept).then_some(now)
}

/// Whether `issuer` is Microsoft Entra ID, which doesn't take RFC 8707
/// resource indicators: it reads the audience from the scope.
fn is_entra(issuer: &Url) -> bool {
    issuer
        .host_str()
        .is_some_and(|host| host.eq_ignore_ascii_case("login.microsoftonline.com"))
}

/// What a server's `WWW-Authenticate` challenge points to.
struct Challenge {
    resource_metadata: Option<String>,
    scope: Option<String>,
}

/// Asks the server something without credentials and reads the challenge
/// of the 401 it should get: with the stateless revision's `server/discover`
/// and `tools/list` (a server may answer discovery to anyone), then with the
/// handshake's `initialize`. `None` when there's no challenge to read.
async fn challenge_of(url: &Url) -> Result<Option<Challenge>> {
    let modern = |method: &str| {
        (
            json!({
                "jsonrpc": "2.0",
                "id": 1,
                "method": method,
                "params": protocol::with_meta(json!({}), json!({})),
            }),
            Some(method.to_string()),
        )
    };
    let legacy = (
        json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "initialize",
            "params": {
                "protocolVersion": LEGACY[0],
                "capabilities": {},
                "clientInfo": protocol::girard_info(),
            },
        }),
        None,
    );
    let mut answered = false;
    for (body, method) in [modern("server/discover"), modern("tools/list"), legacy] {
        let mut request = client().post(url.clone()).header(
            reqwest::header::ACCEPT,
            "application/json, text/event-stream",
        );
        if let Some(method) = &method {
            request = request
                .header("MCP-Protocol-Version", protocol::MODERN)
                .header("Mcp-Method", method);
        }
        let response = request.json(&body).send().await.map_err(|e| {
            anyhow!(
                "Couldn't reach the server: {}",
                anyhow::Error::from(e).root_cause()
            )
        })?;
        if matches!(response.status().as_u16(), 401 | 403) {
            return Ok(bearer_challenge(response.headers()).map(|v| Challenge {
                resource_metadata: auth_param(&v, "resource_metadata"),
                scope: auth_param(&v, "scope"),
            }));
        }
        answered |= method.as_deref() != Some("server/discover") && response.status().is_success();
    }
    if answered {
        bail!("The server answered without asking to sign in, so it doesn't need OAuth");
    }
    Ok(None)
}

/// The `Bearer` challenge among `headers`' `WWW-Authenticate`s.
pub fn bearer_challenge(headers: &reqwest::header::HeaderMap) -> Option<String> {
    headers
        .get_all(reqwest::header::WWW_AUTHENTICATE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .find(|v| v.trim_start().to_ascii_lowercase().starts_with("bearer"))
        .map(str::to_owned)
}

/// The scope a `Bearer` challenge asks for when it says the token's scope
/// is too narrow (`error="insufficient_scope"`), for a wider sign-in.
pub fn insufficient_scope(challenge: &str) -> Option<String> {
    (auth_param(challenge, "error").as_deref() == Some("insufficient_scope"))
        .then(|| auth_param(challenge, "scope").unwrap_or_default())
}

/// Parameter `name` of a `WWW-Authenticate` challenge, quoted or not.
fn auth_param(header: &str, name: &str) -> Option<String> {
    let mut rest = header.trim_start();
    // Skip the scheme.
    rest = rest.split_once(char::is_whitespace).map_or("", |(_, r)| r);
    while !rest.is_empty() {
        rest = rest.trim_start_matches([' ', ',']);
        let (key, after) = rest.split_once('=')?;
        let after = after.trim_start();
        let (value, next) = if let Some(quoted) = after.strip_prefix('"') {
            let mut value = String::new();
            let mut chars = quoted.char_indices();
            let mut end = quoted.len();
            while let Some((i, c)) = chars.next() {
                match c {
                    '\\' => {
                        if let Some((_, escaped)) = chars.next() {
                            value.push(escaped);
                        }
                    }
                    '"' => {
                        end = i + 1;
                        break;
                    }
                    c => value.push(c),
                }
            }
            (value, &quoted[end..])
        } else {
            let end = after.find(',').unwrap_or(after.len());
            (after[..end].trim().to_string(), &after[end..])
        };
        if key.trim().eq_ignore_ascii_case(name) {
            return Some(value);
        }
        rest = next;
    }
    None
}

fn scope_list(scope: Option<&str>) -> Vec<String> {
    scope
        .map(|s| s.split_whitespace().map(str::to_owned).collect())
        .unwrap_or_default()
}

fn origin(url: &Url) -> String {
    url.origin().ascii_serialization()
}

/// The URL as a resource indicator: no fragment, no trailing slash.
fn canonical(url: &Url) -> String {
    let mut url = url.clone();
    url.set_fragment(None);
    url.as_str().trim_end_matches('/').to_string()
}

/// Where a document under `/.well-known/{name}` may be for `url`: with
/// the URL's path appended, then at the root.
fn well_known(url: &Url, name: &str) -> Vec<String> {
    let origin = origin(url);
    let path = url.path().trim_end_matches('/');
    let mut urls = Vec::new();
    if !path.is_empty() {
        urls.push(format!("{origin}/.well-known/{name}{path}"));
    }
    urls.push(format!("{origin}/.well-known/{name}"));
    urls
}

/// Where an issuer's metadata may be, in RFC 8414 and OpenID order.
fn issuer_metadata_urls(issuer: &Url) -> Vec<String> {
    let origin = origin(issuer);
    let path = issuer.path().trim_end_matches('/');
    if path.is_empty() {
        vec![
            format!("{origin}/.well-known/oauth-authorization-server"),
            format!("{origin}/.well-known/openid-configuration"),
        ]
    } else {
        vec![
            format!("{origin}/.well-known/oauth-authorization-server{path}"),
            format!("{origin}/.well-known/openid-configuration{path}"),
            format!("{origin}{path}/.well-known/openid-configuration"),
        ]
    }
}

/// The JSON at `url`; `None` when it isn't there.
async fn get_json(url: &str) -> Result<Option<Value>> {
    let response = client()
        .get(url)
        .header(reqwest::header::ACCEPT, "application/json")
        .send()
        .await
        .map_err(|e| {
            anyhow!(
                "Couldn't reach {url}: {}",
                anyhow::Error::from(e).root_cause()
            )
        })?;
    if !response.status().is_success() {
        return Ok(None);
    }
    Ok(response.json::<Value>().await.ok().filter(Value::is_object))
}

fn auth_server(meta: &Value, scopes: Vec<String>, resource: Option<String>) -> Result<AuthServer> {
    let field = |name: &str| meta[name].as_str().map(str::to_owned);
    let methods = meta["code_challenge_methods_supported"].as_array();
    if methods.is_some_and(|m| !m.iter().any(|m| m == "S256")) {
        bail!("The authorization server doesn't support PKCE with S256");
    }
    Ok(AuthServer {
        issuer: field("issuer"),
        sends_iss: meta["authorization_response_iss_parameter_supported"] == true,
        takes_cimd: meta["client_id_metadata_document_supported"] == true,
        authorization_endpoint: field("authorization_endpoint")
            .ok_or_else(|| anyhow!("The authorization server has no authorization endpoint"))?,
        token_endpoint: field("token_endpoint")
            .ok_or_else(|| anyhow!("The authorization server has no token endpoint"))?,
        registration_endpoint: field("registration_endpoint"),
        scopes,
        resource,
        offline_access: meta["scopes_supported"]
            .as_array()
            .is_some_and(|s| s.iter().any(|s| s == "offline_access")),
    })
}

// MARK: Signing in

/// The client Girard registered with the authorization server.
struct Registration {
    client_id: String,
    client_secret: Option<String>,
}

/// Whether Girard registers itself at the server at `server_url` even when
/// its authorization server takes a client ID metadata document: Figma
/// lets only the apps in its catalog in, by the name they register under.
fn registers_by_name(server_url: &str) -> bool {
    default_client_name(server_url) != "Girard"
}

/// The name Girard registers under at the server at `server_url` when the
/// server's settings don't name one. Figma only lets the apps in its MCP
/// catalog register, going by the name they give, so Girard gives one of
/// those there.
pub fn default_client_name(server_url: &str) -> String {
    let host = Url::parse(server_url)
        .ok()
        .and_then(|url| url.host_str().map(str::to_ascii_lowercase));
    match host.as_deref() {
        Some("mcp.figma.com") => "Claude Code",
        _ => "Girard",
    }
    .to_string()
}

async fn register(
    auth: &AuthServer,
    redirect_uri: &str,
    client_name: &str,
) -> Result<Registration> {
    let endpoint = auth.registration_endpoint.as_deref().ok_or_else(|| {
        anyhow!(
            "The server doesn't let apps register themselves (dynamic client registration), \
which Girard needs to sign in"
        )
    })?;
    let mut body = json!({
        "client_name": client_name,
        "application_type": "native",
        "redirect_uris": [redirect_uri],
        "grant_types": ["authorization_code", "refresh_token"],
        "response_types": ["code"],
        "token_endpoint_auth_method": "none",
    });
    if !auth.scopes.is_empty() {
        body["scope"] = auth.scopes.join(" ").into();
    }
    let response = client()
        .post(endpoint)
        .json(&body)
        .send()
        .await
        .map_err(|e| {
            anyhow!(
                "Couldn't register with the authorization server: {}",
                anyhow::Error::from(e).root_cause()
            )
        })?;
    let status = response.status();
    let answer: Value = response.json().await.unwrap_or_default();
    if matches!(status.as_u16(), 401 | 403) {
        bail!(
            "The authorization server refused to register Girard as \"{client_name}\" (HTTP {}){}. \
Some servers only let listed apps sign in; try another client name in the server's settings.",
            status.as_u16(),
            oauth_error(&answer).map_or(String::new(), |e| format!(": {e}"))
        );
    }
    if !status.is_success() {
        bail!(
            "The authorization server refused to register Girard (HTTP {}){}",
            status.as_u16(),
            oauth_error(&answer).map_or(String::new(), |e| format!(": {e}"))
        );
    }
    Ok(Registration {
        client_id: answer["client_id"]
            .as_str()
            .ok_or_else(|| anyhow!("The authorization server didn't give Girard a client id"))?
            .to_string(),
        client_secret: answer["client_secret"].as_str().map(str::to_owned),
    })
}

/// A PKCE code verifier: 64 random unreserved characters.
fn verifier() -> String {
    format!(
        "{}{}",
        uuid::Uuid::new_v4().simple(),
        uuid::Uuid::new_v4().simple()
    )
}

/// The S256 code challenge of `verifier`.
pub fn code_challenge(verifier: &str) -> String {
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()))
}

fn authorize_url(
    auth: &AuthServer,
    client_id: &str,
    redirect_uri: &str,
    challenge: &str,
    state: &str,
) -> Result<String> {
    let mut url = Url::parse(&auth.authorization_endpoint)
        .context("The authorization endpoint isn't a valid URL")?;
    {
        let mut query = url.query_pairs_mut();
        query
            .append_pair("response_type", "code")
            .append_pair("client_id", client_id)
            .append_pair("redirect_uri", redirect_uri)
            .append_pair("code_challenge", challenge)
            .append_pair("code_challenge_method", "S256")
            .append_pair("state", state);
        if !auth.scopes.is_empty() {
            query.append_pair("scope", &auth.scopes.join(" "));
        }
        if let Some(resource) = &auth.resource {
            query.append_pair("resource", resource);
        }
    }
    Ok(url.into())
}

/// What the redirect brought, handed from the callback route to [`sign_in`]:
/// the code and the `iss` it came with, or why there is none.
type Callback = Result<(String, Option<String>), String>;

struct CallbackState {
    state: String,
    /// The server's display name, for the page the browser lands on.
    server: String,
    done: Mutex<Option<oneshot::Sender<Callback>>>,
}

async fn callback(
    State(waiting): State<Arc<CallbackState>>,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    if query.get("state") != Some(&waiting.state) {
        return (
            StatusCode::BAD_REQUEST,
            page(&waiting.server, &PageState::WrongLink),
        )
            .into_response();
    }
    let outcome = match (query.get("code"), query.get("error")) {
        (_, Some(error)) => Err(match query.get("error_description") {
            Some(description) => format!("{error}: {description}"),
            None => error.clone(),
        }),
        (Some(code), None) => Ok((code.clone(), query.get("iss").cloned())),
        (None, None) => Err("The authorization server sent no code".into()),
    };
    let shown = match &outcome {
        Ok(_) => PageState::SignedIn,
        Err(why) => PageState::Failed(why.clone()),
    };
    match waiting.done.lock().await.take() {
        Some(done) => {
            done.send(outcome).ok();
            page(&waiting.server, &shown).into_response()
        }
        None => page(&waiting.server, &PageState::AlreadyDone).into_response(),
    }
}

/// What the page the sign-in redirect lands on says.
#[derive(Debug)]
enum PageState {
    SignedIn,
    /// Why not, as the authorization server put it.
    Failed(String),
    /// The redirect's `state` isn't the one this sign-in sent.
    WrongLink,
    /// The redirect came again after Girard had its answer.
    AlreadyDone,
}

const PAGE: &str = include_str!("mcp_oauth/page.html");
const GIRARD_ICON: &str = include_str!("../assets/app/icon.svg");
const CHECK_ICON: &str = r#"<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.4" stroke-linecap="round" stroke-linejoin="round"><path d="M5 12.5l4.5 4.5L19 7.5"/></svg>"#;
const CROSS_ICON: &str = r#"<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.4" stroke-linecap="round"><path d="M7 7l10 10M17 7L7 17"/></svg>"#;
const LINK_ICON: &str = r#"<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.2" stroke-linecap="round" stroke-linejoin="round"><path d="M10 14a4 4 0 0 0 5.7 0l3-3a4 4 0 0 0-5.7-5.7l-1 1"/><path d="M14 10a4 4 0 0 0-5.7 0l-3 3a4 4 0 0 0 5.7 5.7l1-1"/></svg>"#;
const INFO_ICON: &str = r#"<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.4" stroke-linecap="round"><path d="M12 11v6M12 7.5v.01"/></svg>"#;

/// The page the sign-in redirect lands on: Girard and `server` joined by a
/// line, with how the sign-in went on it.
fn page(server: &str, shown: &PageState) -> Html<String> {
    let server = server.trim();
    let name = escape(if server.is_empty() {
        "the server"
    } else {
        server
    });
    let monogram = server
        .chars()
        .find(|c| c.is_alphanumeric())
        .map_or_else(|| "?".to_string(), |c| c.to_uppercase().collect());
    let (tone, icon, title, body, detail) = match shown {
        PageState::SignedIn => (
            "ok",
            CHECK_ICON,
            format!("Signed in to {name}"),
            format!(
                "Girard has your sign-in to <b>{name}</b>. You can close this tab and return to Girard."
            ),
            None,
        ),
        PageState::Failed(why) => (
            "err",
            CROSS_ICON,
            format!("Couldn't sign in to {name}"),
            "Start signing in again from Girard.".to_string(),
            Some(why.as_str()),
        ),
        PageState::WrongLink => (
            "err",
            LINK_ICON,
            "This link is out of date".to_string(),
            "It isn't the sign-in Girard is waiting for, maybe an earlier one. \
             Start signing in again from Girard."
                .to_string(),
            None,
        ),
        PageState::AlreadyDone => (
            "info",
            INFO_ICON,
            "Already done".to_string(),
            "Girard already has the answer to this sign-in. You can close this tab.".to_string(),
            None,
        ),
    };
    let detail = detail.map_or_else(String::new, |why| {
        format!("<div class=\"detail mono\">{}</div>", escape(why))
    });
    // The icon's own <title> would show as a tooltip.
    let girard_icon = match (GIRARD_ICON.find("<title>"), GIRARD_ICON.find("</title>")) {
        (Some(start), Some(end)) => {
            format!(
                "{}{}",
                &GIRARD_ICON[..start],
                &GIRARD_ICON[end + "</title>".len()..]
            )
        }
        _ => GIRARD_ICON.to_string(),
    };
    let names = if server.is_empty() {
        "Server".to_string()
    } else {
        escape(server)
    };
    Html(fill(
        PAGE,
        &[
            ("page_title", &title),
            ("tone", tone),
            ("girard_icon", &girard_icon),
            ("status_icon", icon),
            ("monogram", &escape(&monogram)),
            ("server", &names),
            ("title", &title),
            ("body", &body),
            ("detail", &detail),
        ],
    ))
}

fn escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

/// Puts `values` in for the `{{key}}`s of `template` in one pass, so a
/// value that reads like a placeholder stays as it is.
fn fill(template: &str, values: &[(&str, &str)]) -> String {
    let mut out = String::with_capacity(template.len() * 2);
    let mut rest = template;
    while let Some(start) = rest.find("{{") {
        out.push_str(&rest[..start]);
        let after = &rest[start + 2..];
        let end = after
            .find("}}")
            .expect("an unclosed placeholder in the page");
        let key = &after[..end];
        let value = values
            .iter()
            .find(|(k, _)| *k == key)
            .unwrap_or_else(|| panic!("no value for {{{{{key}}}}} in the page"));
        out.push_str(value.1);
        rest = &after[end + 2..];
    }
    out.push_str(rest);
    out
}

/// A client registered with the authorization server ahead of time, for
/// servers without dynamic client registration (Microsoft Entra).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PresetClient {
    pub client_id: String,
    /// The loopback port its redirect URI is registered on; `None` takes
    /// any free port.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub redirect_port: Option<u16>,
}

/// Signs in to the MCP server at `server_url`: registers Girard with its
/// authorization server as `client_name`, or uses `preset`, calls `open`
/// with the page where the user signs in, and waits for the redirect back.
/// The page that redirect lands on names the server `server`. Dropping the
/// future stops waiting. Must run on the tokio runtime.
pub async fn sign_in(
    server_url: &str,
    server: &str,
    client_name: &str,
    preset: Option<&PresetClient>,
    open: impl FnOnce(&str),
) -> Result<Grant> {
    sign_in_wider(server_url, server, client_name, preset, "", open).await
}

/// [`sign_in`] asking for `more` scopes (space-separated) on top of those
/// the server names, for a server that asked for a wider sign-in.
pub async fn sign_in_wider(
    server_url: &str,
    server: &str,
    client_name: &str,
    preset: Option<&PresetClient>,
    more: &str,
    open: impl FnOnce(&str),
) -> Result<Grant> {
    let mut auth = discover(server_url).await?;
    for scope in more.split_whitespace() {
        if !auth.scopes.iter().any(|s| s == scope) {
            auth.scopes.push(scope.to_string());
        }
    }
    if registers_by_name(server_url) {
        auth.takes_cimd = false;
    }
    // A preset client is a desktop app's, which asks for a refresh token
    // where the authorization server wants that asked for (Entra ID).
    if preset.is_some() && auth.offline_access && !auth.scopes.iter().any(|s| s == "offline_access")
    {
        auth.scopes.push("offline_access".into());
    }
    sign_in_at(auth, server, client_name, preset, open).await
}

/// [`sign_in`] at an authorization server already known, such as the
/// Microsoft Graph tools' Entra tenant ([`crate::graph`]).
pub async fn sign_in_at(
    auth: AuthServer,
    server: &str,
    client_name: &str,
    preset: Option<&PresetClient>,
    open: impl FnOnce(&str),
) -> Result<Grant> {
    let port = preset.and_then(|p| p.redirect_port).unwrap_or(0);
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", port))
        .await
        .with_context(|| match port {
            0 => "Couldn't listen for the sign-in redirect".to_string(),
            port => format!("Couldn't listen for the sign-in redirect on port {port}; is another sign-in using it?"),
        })?;
    // A `localhost` redirect may reach the IPv6 loopback first, and not
    // every browser falls back, so a preset client listens on both; one
    // without IPv6 makes do with the IPv4 one.
    let ipv6 = match preset {
        Some(_) => tokio::net::TcpListener::bind(("::1", listener.local_addr()?.port()))
            .await
            .ok(),
        None => None,
    };
    let (redirect_uri, registration) = match preset {
        // Entra matches a public client's loopback redirect by host and
        // path, so it is the bare `localhost` root its clients register.
        Some(preset) => (
            format!("http://localhost:{}/", listener.local_addr()?.port()),
            Registration {
                client_id: preset.client_id.clone(),
                client_secret: None,
            },
        ),
        None => {
            let redirect_uri = format!(
                "http://127.0.0.1:{}/callback",
                listener.local_addr()?.port()
            );
            let registration = if auth.takes_cimd {
                Registration {
                    client_id: CIMD_URL.into(),
                    client_secret: None,
                }
            } else {
                register(&auth, &redirect_uri, client_name).await?
            };
            (redirect_uri, registration)
        }
    };
    let verifier = verifier();
    let state = uuid::Uuid::new_v4().simple().to_string();
    let url = authorize_url(
        &auth,
        &registration.client_id,
        &redirect_uri,
        &code_challenge(&verifier),
        &state,
    )?;
    let (done, answer) = oneshot::channel();
    let app = Router::new()
        .route("/", get(callback))
        .route("/callback", get(callback))
        .with_state(Arc::new(CallbackState {
            state,
            server: server.to_string(),
            done: Mutex::new(Some(done)),
        }));
    let server_v6 = ipv6.map(|listener| {
        let app = app.clone();
        AbortOnDrop(tokio::spawn(async move {
            axum::serve(listener, app).await.ok();
        }))
    });
    let server = AbortOnDrop(tokio::spawn(async move {
        axum::serve(listener, app).await.ok();
    }));
    open(&url);
    let (code, iss) = tokio::time::timeout(SIGN_IN_TIMEOUT, answer)
        .await
        .map_err(|_| {
            anyhow!(
                "Nobody finished signing in within {} minutes",
                SIGN_IN_TIMEOUT.as_secs() / 60
            )
        })?
        .map_err(|_| anyhow!("Stopped waiting for the sign-in"))?
        .map_err(|why| anyhow!("Signing in didn't work: {why}"))?;
    // Lets the browser get its page before the listener goes.
    tokio::time::sleep(Duration::from_millis(200)).await;
    drop((server, server_v6));
    check_issuer(&auth, iss.as_deref())?;
    let mut params = vec![
        ("grant_type", "authorization_code".to_string()),
        ("code", code),
        ("redirect_uri", redirect_uri),
        ("code_verifier", verifier),
    ];
    if let Some(resource) = &auth.resource {
        params.push(("resource", resource.clone()));
    }
    let tokens = token_request(
        &auth.token_endpoint,
        &registration.client_id,
        registration.client_secret.as_deref(),
        params,
    )
    .await
    .map_err(|err| anyhow!("Couldn't get tokens: {err}"))?;
    let refresh_token = tokens["refresh_token"].as_str().map(str::to_owned);
    grant_from(
        &tokens,
        Grant {
            issuer: auth.issuer,
            client_id: registration.client_id,
            client_secret: registration.client_secret,
            token_endpoint: auth.token_endpoint,
            resource: auth.resource,
            access_token: String::new(),
            refresh_token,
            expires_at: 0,
        },
    )
}

/// Uses `refresh_token` for a new access token. The refresh token is kept
/// unless the server hands out a new one.
pub async fn refresh(grant: &Grant) -> Result<Grant, RefreshError> {
    let Some(refresh_token) = grant.refresh_token.clone() else {
        return Err(RefreshError::Rejected(
            "the access token expired and there is no refresh token".into(),
        ));
    };
    let mut params = vec![
        ("grant_type", "refresh_token".to_string()),
        ("refresh_token", refresh_token),
    ];
    if let Some(resource) = &grant.resource {
        params.push(("resource", resource.clone()));
    }
    let tokens = token_request(
        &grant.token_endpoint,
        &grant.client_id,
        grant.client_secret.as_deref(),
        params,
    )
    .await?;
    let mut next = grant.clone();
    if let Some(token) = tokens["refresh_token"].as_str() {
        next.refresh_token = Some(token.to_string());
    }
    grant_from(&tokens, next).map_err(RefreshError::Other)
}

/// `grant` with the access token and expiry of token response `tokens`.
fn grant_from(tokens: &Value, mut grant: Grant) -> Result<Grant> {
    grant.access_token = tokens["access_token"]
        .as_str()
        .filter(|t| !t.is_empty())
        .ok_or_else(|| anyhow!("The token response has no access token"))?
        .to_string();
    grant.expires_at = tokens["expires_in"]
        .as_u64()
        .or_else(|| tokens["expires_in"].as_str()?.parse().ok())
        .map_or(0, |secs| now() + secs);
    Ok(grant)
}

/// Whether the redirect came from the authorization server Girard sent the
/// user to (RFC 9207): its `iss` must be that server's issuer, and is
/// required from a server that says it always sends one.
fn check_issuer(auth: &AuthServer, iss: Option<&str>) -> Result<()> {
    let expected = auth.issuer.as_deref();
    match (iss, expected) {
        (Some(iss), Some(expected)) if iss != expected => {
            bail!("The sign-in came back from a different server than expected ({iss})")
        }
        (None, _) if auth.sends_iss => {
            bail!("The sign-in came back without saying which server it came from")
        }
        _ => Ok(()),
    }
}

/// Whether credentials may go to token endpoint `endpoint`: only over
/// HTTPS, or to this computer.
fn safe_endpoint(endpoint: &str) -> bool {
    Url::parse(endpoint).is_ok_and(|url| match url.scheme() {
        "https" => true,
        "http" => matches!(url.host_str(), Some("localhost" | "127.0.0.1" | "[::1]")),
        _ => false,
    })
}

/// Posts `params` to `endpoint` as the public client `client_id`.
async fn token_request(
    endpoint: &str,
    client_id: &str,
    client_secret: Option<&str>,
    mut params: Vec<(&'static str, String)>,
) -> Result<Value, RefreshError> {
    if !safe_endpoint(endpoint) {
        return Err(RefreshError::Other(anyhow!(
            "Girard sends credentials only over HTTPS, and the token endpoint {endpoint} isn't"
        )));
    }
    params.push(("client_id", client_id.to_string()));
    if let Some(secret) = client_secret {
        params.push(("client_secret", secret.to_string()));
    }
    let response = client()
        .post(endpoint)
        .header(reqwest::header::ACCEPT, "application/json")
        .form(&params)
        .send()
        .await
        .map_err(|e| {
            RefreshError::Other(anyhow!(
                "Couldn't reach the authorization server: {}",
                anyhow::Error::from(e).root_cause()
            ))
        })?;
    let status = response.status();
    let body: Value = response.json().await.unwrap_or_default();
    if status.is_success() {
        return Ok(body);
    }
    let why = oauth_error(&body).unwrap_or_else(|| format!("HTTP {}", status.as_u16()));
    if matches!(status.as_u16(), 400 | 401) {
        Err(RefreshError::Rejected(why))
    } else {
        Err(RefreshError::Other(anyhow!(why)))
    }
}

/// The `error` and `error_description` of an OAuth error response.
fn oauth_error(body: &Value) -> Option<String> {
    let error = body["error"].as_str()?;
    Some(match body["error_description"].as_str() {
        Some(description) => format!("{error} ({description})"),
        None => error.to_string(),
    })
}

struct AbortOnDrop(tokio::task::JoinHandle<()>);

impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        self.0.abort();
    }
}

// MARK: Keychain

/// The grant kept for keychain service `service`, if any.
pub fn load_grant(service: &str) -> Result<Option<Grant>> {
    match secrets::load(service, GRANT_ACCOUNT)? {
        Some(json) => serde_json::from_str(&json)
            .map(Some)
            .context("Unreadable sign-in in the keychain"),
        None => Ok(None),
    }
}

pub fn save_grant(service: &str, grant: &Grant) -> Result<()> {
    secrets::save(service, GRANT_ACCOUNT, &serde_json::to_string(grant)?)
}

pub fn clear_grant(service: &str) -> Result<()> {
    secrets::clear(service, GRANT_ACCOUNT)
}

#[cfg(test)]
mod tests;
