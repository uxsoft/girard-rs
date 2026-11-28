//! What a remote MCP server says about itself before it is added, to fill in
//! the add-server form: its Server Card (the `ext-server-card` extension,
//! SEP-2127) at `<url>/server-card` or through its domain's AI Catalog
//! (`/.well-known/ai-catalog.json`), and what the server answers to an
//! unauthenticated `server/discover`: its name, revision and extensions, and
//! whether it asks to sign in. Cards are advisory: nothing here is used for
//! security decisions.

use std::time::Duration;

use anyhow::Result;
use reqwest::Url;
use serde_json::{Value, json};

use crate::mcp_protocol::{self as protocol, MODERN};

const CARD_TYPE: &str = "application/mcp-server-card+json";
/// How long each request of a lookup may take.
const TIMEOUT: Duration = Duration::from_secs(8);

/// What Girard found out about a server.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Found {
    /// It came from a Server Card, not only from the server's answer.
    pub from_card: bool,
    /// The name to show and save, such as "Atlassian Rovo MCP".
    pub title: Option<String>,
    pub description: Option<String>,
    pub website: Option<String>,
    /// The newest protocol revision it speaks.
    pub protocol: Option<String>,
    /// "Streamable HTTP" or "SSE".
    pub transport: Option<String>,
    /// It asks to sign in with OAuth.
    pub oauth: bool,
    /// The headers it asks for, such as an API key.
    pub headers: Vec<Header>,
    pub skills: bool,
    pub tasks: bool,
}

/// A header a Server Card asks for.
#[derive(Clone, Debug, PartialEq)]
pub struct Header {
    pub name: String,
    pub description: Option<String>,
    /// What the value starts with before the part the user fills in, such
    /// as `Bearer ` for `Bearer {token}`.
    pub prefix: String,
    pub required: bool,
}

impl Found {
    /// The facts line under its name: revision, transport, sign-in and
    /// extensions.
    pub fn facts(&self) -> String {
        let mut facts = Vec::new();
        if let Some(protocol) = &self.protocol {
            facts.push(format!("MCP {protocol}"));
        }
        facts.extend(self.transport.clone());
        if self.oauth {
            facts.push("OAuth".into());
        } else if !self.headers.is_empty() {
            facts.push("API key header".into());
        }
        if self.skills {
            facts.push("Skills".into());
        }
        if self.tasks {
            facts.push("Tasks".into());
        }
        facts.join(" · ")
    }
}

fn client() -> &'static reqwest::Client {
    static CLIENT: std::sync::OnceLock<reqwest::Client> = std::sync::OnceLock::new();
    CLIENT.get_or_init(|| {
        agent_core::http::builder()
            .timeout(TIMEOUT)
            .build()
            .unwrap_or_default()
    })
}

/// Looks the server at `url` up; `None` when neither a card nor the server
/// said anything useful. Must run on the tokio runtime.
pub async fn lookup(url: &str) -> Option<Found> {
    let parsed = Url::parse(url).ok()?;
    let (card, answer) = futures::join!(card_for(&parsed), discover(&parsed));
    let mut found = card.map(|card| from_card(&card, url)).unwrap_or_default();
    let answer = answer.ok().flatten();
    if let Some(answer) = &answer {
        found.oauth |= answer.oauth;
        if let Some(info) = &answer.info {
            // Live values win over the card's.
            found.protocol = Some(MODERN.into());
            found.skills = info.extensions.iter().any(|e| e == protocol::EXT_SKILLS);
            found.tasks = info.extensions.iter().any(|e| e == protocol::EXT_TASKS);
            if found.title.is_none() {
                found.title = info.title.clone();
            }
            if found.description.is_none() {
                found.description = info.description.clone();
            }
            found
                .transport
                .get_or_insert_with(|| "Streamable HTTP".into());
        }
    }
    let useful = found.from_card || answer.is_some_and(|a| a.info.is_some() || a.oauth);
    useful.then_some(found)
}

/// The server's card: at `<url>/server-card`, else in its domain's catalog.
async fn card_for(url: &Url) -> Option<Value> {
    let at = format!("{}/server-card", url.as_str().trim_end_matches('/'));
    if let Some(card) = get_json(&at, CARD_TYPE).await.filter(is_card) {
        return Some(card);
    }
    let catalog = format!(
        "{}/.well-known/ai-catalog.json",
        url.origin().ascii_serialization()
    );
    let catalog = get_json(&catalog, "application/ai-catalog+json").await?;
    let mut fallback = None;
    for entry in catalog["entries"].as_array()?.iter().take(20) {
        if entry["type"] != CARD_TYPE {
            continue;
        }
        let card = match (&entry["data"], entry["url"].as_str()) {
            (data, _) if data.is_object() => Some(data.clone()),
            (_, Some(at)) => get_json(at, CARD_TYPE).await,
            _ => None,
        };
        let Some(card) = card.filter(is_card) else {
            continue;
        };
        if serves(&card, url.as_str()) {
            return Some(card);
        }
        fallback.get_or_insert(card);
    }
    // A catalog with a single card is about this server.
    (catalog["entries"].as_array()?.len() == 1)
        .then_some(fallback)
        .flatten()
}

/// Whether `card` names `url` among its remotes.
fn serves(card: &Value, url: &str) -> bool {
    let url = url.trim_end_matches('/');
    card["remotes"].as_array().is_some_and(|r| {
        r.iter()
            .any(|r| r["url"].as_str().map(|u| u.trim_end_matches('/')) == Some(url))
    })
}

fn is_card(card: &Value) -> bool {
    card["name"].is_string() && card["description"].is_string()
}

/// The JSON at `url`, asked for as `accept`; `None` when it isn't there.
async fn get_json(url: &str, accept: &str) -> Option<Value> {
    let response = client()
        .get(url)
        .header(
            reqwest::header::ACCEPT,
            format!("{accept}, application/json"),
        )
        .send()
        .await
        .ok()?;
    if !response.status().is_success() {
        return None;
    }
    response.json::<Value>().await.ok().filter(Value::is_object)
}

fn from_card(card: &Value, url: &str) -> Found {
    let text = |v: &Value| {
        v.as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
    };
    let remotes = card["remotes"].as_array().cloned().unwrap_or_default();
    let remote = remotes
        .iter()
        .find(|r| {
            r["url"].as_str().map(|u| u.trim_end_matches('/')) == Some(url.trim_end_matches('/'))
        })
        .or_else(|| remotes.first());
    let name = card["name"].as_str().unwrap_or_default();
    Found {
        from_card: true,
        title: text(&card["title"]).or_else(|| {
            // `com.example/weather` reads as "weather".
            name.rsplit('/').next().map(str::to_owned)
        }),
        description: text(&card["description"]),
        website: text(&card["websiteUrl"]).filter(|u| crate::text::is_http_url(u)),
        protocol: remote.and_then(|r| {
            r["supportedProtocolVersions"]
                .as_array()?
                .iter()
                .filter_map(Value::as_str)
                .max()
                .map(str::to_owned)
        }),
        transport: remote.and_then(|r| match r["type"].as_str() {
            Some("streamable-http") => Some("Streamable HTTP".into()),
            Some("sse") => Some("SSE".into()),
            _ => None,
        }),
        oauth: false,
        headers: remote
            .and_then(|r| r["headers"].as_array())
            .map(|headers| {
                headers
                    .iter()
                    .filter_map(|h| {
                        Some(Header {
                            name: h["name"].as_str()?.to_string(),
                            description: text(&h["description"]),
                            prefix: h["value"]
                                .as_str()
                                .and_then(|v| v.split_once('{'))
                                .map(|(before, _)| before.to_string())
                                .unwrap_or_default(),
                            required: h["isRequired"] == true,
                        })
                    })
                    .collect()
            })
            .unwrap_or_default(),
        skills: false,
        tasks: false,
    }
}

/// What the server answered without credentials.
struct Answer {
    /// It speaks the stateless revision and said this about itself.
    info: Option<Info>,
    /// It asked to sign in with a Bearer challenge.
    oauth: bool,
}

struct Info {
    title: Option<String>,
    description: Option<String>,
    extensions: Vec<String>,
}

/// Asks the server `server/discover` without credentials.
async fn discover(url: &Url) -> Result<Option<Answer>> {
    let response = client()
        .post(url.clone())
        .header(
            reqwest::header::ACCEPT,
            "application/json, text/event-stream",
        )
        .header("MCP-Protocol-Version", MODERN)
        .header("Mcp-Method", "server/discover")
        .json(&json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "server/discover",
            "params": protocol::with_meta(json!({}), json!({})),
        }))
        .send()
        .await?;
    if matches!(response.status().as_u16(), 401 | 403) {
        return Ok(Some(Answer {
            info: None,
            oauth: crate::mcp_oauth::bearer_challenge(response.headers()).is_some(),
        }));
    }
    if !response.status().is_success() {
        return Ok(None);
    }
    let sse = response
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|t| t.starts_with("text/event-stream"));
    let message: Value = if sse {
        let text = response.text().await?;
        text.lines()
            .filter_map(|l| l.strip_prefix("data:"))
            .filter_map(|d| serde_json::from_str(d.trim()).ok())
            .find(|m: &Value| m["id"] == 1)
            .unwrap_or_default()
    } else {
        response.json().await?
    };
    let result = &message["result"];
    let modern = result["supportedVersions"]
        .as_array()
        .is_some_and(|v| v.iter().any(|v| v == MODERN));
    if !modern {
        return Ok(None);
    }
    let server = &result["_meta"][protocol::META_SERVER_INFO];
    let text = |v: &Value| {
        v.as_str()
            .filter(|s| !s.trim().is_empty())
            .map(str::to_owned)
    };
    Ok(Some(Answer {
        info: Some(Info {
            title: text(&server["title"]).or_else(|| text(&server["name"])),
            description: text(&server["description"]),
            extensions: result["capabilities"]["extensions"]
                .as_object()
                .map(|e| e.keys().cloned().collect())
                .unwrap_or_default(),
        }),
        oauth: false,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{
        Json, Router,
        http::StatusCode,
        response::IntoResponse,
        routing::{get, post},
    };

    async fn serve(router: Router) -> String {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        format!("http://{addr}")
    }

    fn card() -> Value {
        json!({
            "$schema": "https://static.modelcontextprotocol.io/schemas/v1/server-card.schema.json",
            "name": "com.example/crm",
            "version": "2.1.0",
            "title": "Example CRM",
            "description": "Contacts and deals.",
            "websiteUrl": "https://example.com/docs",
            "remotes": [{
                "type": "streamable-http",
                "url": "https://example.com/mcp",
                "headers": [{
                    "name": "Authorization",
                    "description": "Your API key.",
                    "isRequired": true,
                    "isSecret": true,
                    "value": "Bearer {token}",
                }],
                "supportedProtocolVersions": ["2025-11-25", "2026-07-28"],
            }],
        })
    }

    #[test]
    fn reads_a_card() {
        let found = from_card(&card(), "https://example.com/mcp");
        assert_eq!(found.title.as_deref(), Some("Example CRM"));
        assert_eq!(found.protocol.as_deref(), Some("2026-07-28"));
        assert_eq!(found.website.as_deref(), Some("https://example.com/docs"));
        assert_eq!(
            found.headers,
            [Header {
                name: "Authorization".into(),
                description: Some("Your API key.".into()),
                prefix: "Bearer ".into(),
                required: true,
            }]
        );
        assert_eq!(
            found.facts(),
            "MCP 2026-07-28 · Streamable HTTP · API key header"
        );
        let untitled = from_card(
            &json!({ "name": "com.example/weather", "description": "x" }),
            "u",
        );
        assert_eq!(untitled.title.as_deref(), Some("weather"));
    }

    #[tokio::test]
    async fn finds_the_card_next_to_the_endpoint_and_asks_the_server() {
        let base = serve(
            Router::new()
                .route("/mcp/server-card", get(|| async { Json(card()) }))
                .route(
                    "/mcp",
                    post(|| async {
                        (
                            StatusCode::UNAUTHORIZED,
                            [("www-authenticate", "Bearer resource_metadata=\"x\"")],
                            "",
                        )
                    }),
                ),
        )
        .await;
        let found = lookup(&format!("{base}/mcp")).await.unwrap();
        assert!(found.from_card);
        assert!(found.oauth, "it asked to sign in");
        assert_eq!(found.title.as_deref(), Some("Example CRM"));
    }

    #[tokio::test]
    async fn finds_the_card_in_the_catalog() {
        let base = serve(
            Router::new()
                .route(
                    "/.well-known/ai-catalog.json",
                    get(|| async {
                        Json(json!({ "specVersion": "1.0", "entries": [
                            { "identifier": "urn:air:example.com:mcp:crm", "type": CARD_TYPE, "data": card() },
                        ]}))
                    }),
                )
                .route("/mcp", post(|| async { StatusCode::NOT_FOUND })),
        )
        .await;
        let found = lookup(&format!("{base}/mcp")).await.unwrap();
        assert_eq!(found.title.as_deref(), Some("Example CRM"));
    }

    #[tokio::test]
    async fn falls_back_on_what_the_server_says() {
        let base = serve(Router::new().route(
            "/mcp",
            post(|Json(msg): Json<Value>| async move {
                Json(json!({ "jsonrpc": "2.0", "id": msg["id"], "result": {
                    "resultType": "complete",
                    "supportedVersions": ["2026-07-28"],
                    "capabilities": { "tools": {}, "extensions": {
                        "io.modelcontextprotocol/skills": {}, "io.modelcontextprotocol/tasks": {},
                    }},
                    "_meta": { "io.modelcontextprotocol/serverInfo": { "name": "acme", "title": "Acme tools", "version": "1" } },
                }}))
                .into_response()
            }),
        ))
        .await;
        let found = lookup(&format!("{base}/mcp")).await.unwrap();
        assert!(!found.from_card);
        assert_eq!(found.title.as_deref(), Some("Acme tools"));
        assert_eq!(
            found.facts(),
            "MCP 2026-07-28 · Streamable HTTP · Skills · Tasks"
        );

        let nothing =
            serve(Router::new().route("/mcp", post(|| async { StatusCode::BAD_REQUEST }))).await;
        assert_eq!(lookup(&format!("{nothing}/mcp")).await, None);
    }
}
