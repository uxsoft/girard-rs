//! Checks whether an MCP server works: starts it (or connects to it), learns
//! which protocol era it speaks, lists its tools, prompts and skills, then
//! shuts it down. [`probe`] sums that up for Settings; [`report`] details it
//! for an agent, with secret values hidden.

use std::time::Duration;

use agent_core::McpServer;
use anyhow::{Result, anyhow};
use mcp_client::{Client, Launch, NeedsAuth, Options};
use serde_json::{Value, json};

use crate::{
    mcp::{McpCheck, Offered, ServerReport},
    mcp_protocol as protocol,
};

/// Generous, since `npx -y` downloads the package on its first run, and a
/// server that never answers `server/discover` waits out
/// [`DISCOVER_TIMEOUT`] before the handshake.
const TIMEOUT: Duration = Duration::from_secs(45);
/// How long a stdio server gets to answer `server/discover` before it is
/// taken for one that only speaks the handshake. Long enough for `npx -y`'s
/// first download.
const DISCOVER_TIMEOUT: Duration = if cfg!(test) {
    Duration::from_millis(300)
} else {
    Duration::from_secs(25)
};

/// Longest tool description [`report`] passes on, in characters.
const MAX_DESCRIPTION_CHARS: usize = 300;
/// Most tools [`report`] lists.
const MAX_TOOLS: usize = 200;

/// Checks `server`. Must run on the tokio runtime.
pub async fn probe(server: McpServer) -> McpCheck {
    match connect(server).await {
        Ok(found) => McpCheck::Connected(found.summary()),
        Err(err) if err.is::<NeedsAuth>() => McpCheck::NeedsAuth,
        Err(err) => McpCheck::Failed(format!("{err:#}")),
    }
}

/// What an agent testing `server` learns: its name, protocol, extensions and
/// tools, or why it failed. Every secret value of the server is replaced by
/// `[secret NAME]`. Must run on the tokio runtime.
pub async fn report(server: McpServer) -> Value {
    let secrets = server.values().to_vec();
    let mut report = match connect(server).await {
        Ok(found) => {
            let mut listed: Vec<Value> = found
                .tools
                .iter()
                .take(MAX_TOOLS)
                .map(|t| {
                    json!({
                        "name": t["name"],
                        "description": crate::text::excerpt(
                            t["description"].as_str().unwrap_or_default(),
                            MAX_DESCRIPTION_CHARS,
                        ),
                    })
                })
                .collect();
            if found.tools.len() > MAX_TOOLS {
                listed.push(json!({ "more": found.tools.len() - MAX_TOOLS }));
            }
            let names = |items: &[Offered]| -> Vec<String> {
                items.iter().map(|i| i.name.clone()).collect()
            };
            json!({
                "ok": true,
                "server_info": found.server_info,
                "protocol_version": found.protocol,
                "extensions": found.extensions,
                "tools": listed,
                "prompts": names(&found.prompts),
                "skills": names(&found.skills),
            })
        }
        Err(err) if err.is::<NeedsAuth>() => json!({
            "ok": false,
            "error": "The server turned the request away (HTTP 401 or 403): its credentials \
        are missing or wrong.",
        }),
        Err(err) => json!({ "ok": false, "error": format!("{err:#}") }),
    };
    redact(&mut report, &secrets);
    report
}

/// What the server said about itself.
struct Found {
    server_info: Value,
    protocol: Option<String>,
    modern: bool,
    extensions: Vec<String>,
    tools: Vec<Value>,
    prompts: Vec<Offered>,
    skills: Vec<Offered>,
}

impl Found {
    fn summary(&self) -> ServerReport {
        let has = |id: &str| self.extensions.iter().any(|e| e == id);
        ServerReport {
            protocol: self.protocol.clone(),
            modern: self.modern,
            tools: self
                .tools
                .iter()
                .filter_map(|tool| tool["name"].as_str().map(str::to_string))
                .collect(),
            prompts: self.prompts.clone(),
            skills: self.skills.clone(),
            tasks: has(protocol::EXT_TASKS),
            apps: has(protocol::EXT_UI),
        }
    }
}

async fn connect(server: McpServer) -> Result<Found> {
    connect_within(server, TIMEOUT).await
}

/// Connects and lists what `server` offers, all within `limit`: the
/// handshake under `connect_with`'s limit, the lists under what is left of
/// it. The session is closed however the lists went.
async fn connect_within(server: McpServer, limit: Duration) -> Result<Found> {
    let deadline = tokio::time::Instant::now() + limit;
    let options = Options {
        env: &[],
        launch: Launch::Plain,
        capabilities: json!({}),
        connect_timeout: limit,
        discover_timeout: DISCOVER_TIMEOUT,
        handler: mcp_client::refuse_all(),
    };
    let client = Client::connect_with(&server, options).await?;
    let found = tokio::time::timeout_at(deadline, offers(&client))
        .await
        .unwrap_or_else(|_| Err(anyhow!("No answer within {} seconds", limit.as_secs())));
    client.close().await;
    found
}

/// What the connected server offers.
async fn offers(client: &Client) -> Result<Found> {
    let capabilities = &client.capabilities;
    let mut found = Found {
        server_info: client.server_info.clone(),
        protocol: client.protocol.clone(),
        modern: client.modern,
        extensions: extensions_of(capabilities),
        tools: Vec::new(),
        prompts: Vec::new(),
        skills: Vec::new(),
    };
    if capabilities.get("tools").is_some() {
        found.tools = client.list_all("tools/list", "tools", None).await?;
    }
    if capabilities.get("prompts").is_some() {
        found.prompts = offered(client.list_all("prompts/list", "prompts", None).await?);
    }
    if client.modern && found.extensions.iter().any(|e| e == protocol::EXT_SKILLS) {
        let skills = client.list_all("skills/list", "skills", None).await?;
        found.skills = skills
            .iter()
            .map(|s| Offered {
                name: s["frontmatter"]["name"]
                    .as_str()
                    .map(str::to_owned)
                    .unwrap_or_else(|| skill_name(s["uri"].as_str().unwrap_or_default())),
                description: s["frontmatter"]["description"]
                    .as_str()
                    .unwrap_or_default()
                    .to_string(),
            })
            .collect();
    }
    Ok(found)
}

/// Replaces every secret value in the strings of `value` with
/// `[secret NAME]`. A value with spaces, like `Bearer <token>`, also has its
/// longer words hidden on their own.
pub fn redact(value: &mut Value, secrets: &[(String, String)]) {
    let mut needles: Vec<(&str, &str)> = Vec::new();
    for (name, secret) in secrets {
        if secret.chars().count() >= 4 {
            needles.push((secret, name));
        }
        if secret.contains(char::is_whitespace) {
            needles.extend(
                secret
                    .split_whitespace()
                    .filter(|word| word.chars().count() >= 8)
                    .map(|word| (word, name.as_str())),
            );
        }
    }
    // Longest first, so a value isn't half-hidden by one inside it.
    needles.sort_by_key(|(needle, _)| std::cmp::Reverse(needle.len()));
    redact_with(value, &needles);
}

fn redact_with(value: &mut Value, needles: &[(&str, &str)]) {
    match value {
        Value::String(text) => {
            for (needle, name) in needles {
                if text.contains(needle) {
                    *text = text.replace(needle, &format!("[secret {name}]"));
                }
            }
        }
        Value::Array(items) => items.iter_mut().for_each(|v| redact_with(v, needles)),
        Value::Object(map) => map.values_mut().for_each(|v| redact_with(v, needles)),
        _ => {}
    }
}

/// The extension ids in `capabilities`.
fn extensions_of(capabilities: &Value) -> Vec<String> {
    capabilities["extensions"]
        .as_object()
        .map(|e| e.keys().cloned().collect())
        .unwrap_or_default()
}

fn offered(items: Vec<Value>) -> Vec<Offered> {
    items
        .iter()
        .filter_map(|item| {
            Some(Offered {
                name: item["name"].as_str()?.to_string(),
                description: item["description"].as_str().unwrap_or_default().to_string(),
            })
        })
        .collect()
}

/// A skill's name from its `skill://<name>/SKILL.md` URI.
fn skill_name(uri: &str) -> String {
    let path = uri.split_once("://").map_or(uri, |(_, rest)| rest);
    let path = path.trim_end_matches("/SKILL.md");
    path.rsplit('/').next().unwrap_or(path).to_string()
}

#[cfg(test)]
mod tests {
    use super::{connect_within, probe, redact, report};
    use crate::mcp::{McpCheck, Offered, ServerReport};
    use agent_core::{McpServer, McpTransport};
    use axum::{Json, Router, http::StatusCode, response::IntoResponse, routing::post};
    use serde_json::{Value, json};

    fn stdio(command: &str, args: &[&str]) -> McpServer {
        McpServer {
            name: "test".into(),
            transport: McpTransport::Stdio {
                command: command.into(),
                args: args.iter().map(|a| a.to_string()).collect(),
                env: Vec::new(),
            },
            tool_timeout_secs: None,
            trusted: false,
        }
    }

    async fn serve(router: Router) -> McpServer {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        McpServer {
            name: "test".into(),
            transport: McpTransport::Http {
                url: format!("http://{addr}/mcp"),
                headers: Vec::new(),
            },
            tool_timeout_secs: None,
            trusted: false,
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn lists_tools_of_a_stdio_server() {
        let script = format!(
            r#"
            {LEGACY_DISCOVER}
            read l
            echo '{{"jsonrpc":"2.0","id":2,"result":{{"protocolVersion":"2025-06-18","capabilities":{{"tools":{{}}}},"serverInfo":{{"name":"t","version":"1"}}}}}}'
            read l; read l
            echo 'starting up'
            echo '{{"jsonrpc":"2.0","method":"notifications/message","params":{{}}}}'
            echo '{{"jsonrpc":"2.0","id":3,"result":{{"tools":[{{"name":"a"}},{{"name":"b"}}]}}}}'
            read l
        "#
        );
        assert_eq!(
            probe(stdio("sh", &["-c", &script])).await,
            McpCheck::Connected(ServerReport {
                protocol: Some("2025-06-18".into()),
                ..ServerReport::with_tools(&["a", "b"])
            })
        );
    }

    /// A legacy stdio server's answer to `server/discover`, request 1.
    const LEGACY_DISCOVER: &str = r#"read l
            echo '{"jsonrpc":"2.0","id":1,"error":{"code":-32601,"message":"Method not found"}}'"#;

    #[cfg(unix)]
    #[tokio::test]
    async fn learns_what_a_modern_stdio_server_offers() {
        let script = r#"
            read l
            case "$l" in *'"server/discover"'*'io.modelcontextprotocol/protocolVersion'*) ;; *) exit 9 ;; esac
            echo '{"jsonrpc":"2.0","id":1,"result":{"resultType":"complete","supportedVersions":["2026-07-28"],"capabilities":{"tools":{},"prompts":{},"extensions":{"io.modelcontextprotocol/tasks":{},"io.modelcontextprotocol/skills":{},"io.modelcontextprotocol/ui":{}}},"_meta":{"io.modelcontextprotocol/serverInfo":{"name":"m","version":"2"}},"ttlMs":0,"cacheScope":"public"}}'
            read l
            case "$l" in *'"tools/list"'*'protocolVersion'*) ;; *) exit 8 ;; esac
            echo '{"jsonrpc":"2.0","id":2,"result":{"resultType":"complete","tools":[{"name":"a"}],"nextCursor":"p2"}}'
            read l
            echo '{"jsonrpc":"2.0","id":3,"result":{"resultType":"complete","tools":[{"name":"b"}]}}'
            read l
            echo '{"jsonrpc":"2.0","id":4,"result":{"resultType":"complete","prompts":[{"name":"review","description":"Reviews a diff"}]}}'
            read l
            echo '{"jsonrpc":"2.0","id":5,"result":{"resultType":"complete","skills":[{"uri":"skill://triage/SKILL.md","frontmatter":{"name":"triage","description":"Sorts bugs"},"resources":[]}]}}'
            read l
        "#;
        let server = stdio("sh", &["-c", script]);
        assert_eq!(
            probe(server.clone()).await,
            McpCheck::Connected(ServerReport {
                protocol: Some("2026-07-28".into()),
                modern: true,
                tools: vec!["a".into(), "b".into()],
                prompts: vec![Offered {
                    name: "review".into(),
                    description: "Reviews a diff".into()
                }],
                skills: vec![Offered {
                    name: "triage".into(),
                    description: "Sorts bugs".into()
                }],
                tasks: true,
                apps: true,
            })
        );
        let detailed = report(server).await;
        assert_eq!(detailed["server_info"]["name"], "m");
        assert_eq!(detailed["protocol_version"], "2026-07-28");
        assert_eq!(detailed["skills"], json!(["triage"]));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn falls_back_when_a_stdio_server_ignores_discover() {
        // It never answers request 1, so the handshake follows.
        let script = r#"
            read l
            read l
            echo '{"jsonrpc":"2.0","id":2,"result":{"protocolVersion":"2025-03-26","capabilities":{}}}'
            read l
        "#;
        assert_eq!(
            probe(stdio("sh", &["-c", script])).await,
            McpCheck::Connected(ServerReport {
                protocol: Some("2025-03-26".into()),
                ..ServerReport::default()
            })
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn reports_why_a_stdio_server_stopped() {
        assert_eq!(
            probe(stdio("sh", &["-c", "echo boom >&2; exit 1"])).await,
            McpCheck::Failed("Exited (1): boom".into())
        );
        let McpCheck::Failed(err) = probe(stdio("girard-no-such-command", &[])).await else {
            panic!("expected a failure");
        };
        assert!(
            err.starts_with("Couldn't start girard-no-such-command"),
            "{err}"
        );
    }

    #[tokio::test]
    async fn rejected_credentials_need_sign_in() {
        let server =
            serve(Router::new().route("/mcp", post(|| async { StatusCode::UNAUTHORIZED }))).await;
        assert_eq!(probe(server).await, McpCheck::NeedsAuth);
    }

    /// A server too slow to list its tools still has its session closed.
    #[tokio::test]
    async fn closes_the_session_when_listing_runs_out_of_time() {
        use std::sync::{
            Arc,
            atomic::{AtomicBool, Ordering},
        };
        async fn handle(Json(msg): Json<Value>) -> axum::response::Response {
            match msg["method"].as_str() {
                Some("initialize") => (
                    [("mcp-session-id", "s1")],
                    Json(json!({"jsonrpc": "2.0", "id": msg["id"], "result": {
                        "protocolVersion": "2025-06-18", "capabilities": {"tools": {}}
                    }})),
                )
                    .into_response(),
                Some("tools/list") => {
                    tokio::time::sleep(std::time::Duration::from_secs(30)).await;
                    StatusCode::ACCEPTED.into_response()
                }
                Some("server/discover") => StatusCode::NOT_FOUND.into_response(),
                _ => StatusCode::ACCEPTED.into_response(),
            }
        }
        let closed = Arc::new(AtomicBool::new(false));
        let on_delete = closed.clone();
        let router = Router::new().route(
            "/mcp",
            post(handle).delete(move || async move { on_delete.store(true, Ordering::SeqCst) }),
        );
        let server = serve(router).await;
        let err = connect_within(server, std::time::Duration::from_secs(1))
            .await
            .err()
            .unwrap();
        assert_eq!(err.to_string(), "No answer within 1 seconds");
        assert!(closed.load(Ordering::SeqCst));
    }

    #[tokio::test]
    async fn lists_tools_of_an_http_server() {
        async fn handle(Json(msg): Json<Value>) -> axum::response::Response {
            match msg["method"].as_str() {
                // As a legacy server without a session answers.
                Some("server/discover") => (
                    StatusCode::BAD_REQUEST,
                    Json(json!({"jsonrpc": "2.0", "id": msg["id"], "error": {
                        "code": -32000, "message": "Bad Request: No valid session ID provided"
                    }})),
                )
                    .into_response(),
                Some("initialize") => (
                    [("mcp-session-id", "s1")],
                    Json(json!({"jsonrpc": "2.0", "id": msg["id"], "result": {
                        "protocolVersion": "2025-06-18", "capabilities": {"tools": {}}
                    }})),
                )
                    .into_response(),
                Some("tools/list") => (
                    [("content-type", "text/event-stream")],
                    format!(
                        "data: {}\n\n",
                        json!({"jsonrpc": "2.0", "id": msg["id"], "result": {"tools": [{"name": "a"}]}})
                    ),
                )
                    .into_response(),
                _ => StatusCode::ACCEPTED.into_response(),
            }
        }
        let server = serve(Router::new().route("/mcp", post(handle).delete(|| async {}))).await;
        assert_eq!(
            probe(server).await,
            McpCheck::Connected(ServerReport {
                protocol: Some("2025-06-18".into()),
                ..ServerReport::with_tools(&["a"])
            })
        );
    }

    #[tokio::test]
    async fn speaks_the_stateless_revision_over_http() {
        async fn handle(
            headers: axum::http::HeaderMap,
            Json(msg): Json<Value>,
        ) -> axum::response::Response {
            let header = |name: &str| {
                headers
                    .get(name)
                    .and_then(|v| v.to_str().ok())
                    .unwrap_or("")
            };
            assert_eq!(header("mcp-protocol-version"), "2026-07-28");
            assert_eq!(header("mcp-method"), msg["method"].as_str().unwrap());
            assert!(headers.get("mcp-session-id").is_none());
            let result = match msg["method"].as_str() {
                Some("server/discover") => json!({
                    "resultType": "complete", "supportedVersions": ["2026-07-28"],
                    "capabilities": {"tools": {}}, "ttlMs": 0, "cacheScope": "public",
                }),
                Some("tools/list") => json!({"resultType": "complete", "tools": [{"name": "a"}]}),
                other => panic!("unexpected {other:?}"),
            };
            Json(json!({"jsonrpc": "2.0", "id": msg["id"], "result": result})).into_response()
        }
        let server = serve(Router::new().route("/mcp", post(handle))).await;
        assert_eq!(
            probe(server).await,
            McpCheck::Connected(ServerReport {
                protocol: Some("2026-07-28".into()),
                modern: true,
                ..ServerReport::with_tools(&["a"])
            })
        );
    }

    #[tokio::test]
    async fn says_which_revisions_a_newer_server_speaks() {
        let server = serve(Router::new().route(
            "/mcp",
            post(|Json(msg): Json<Value>| async move {
                (
                    StatusCode::BAD_REQUEST,
                    Json(json!({"jsonrpc": "2.0", "id": msg["id"], "error": {
                        "code": -32022, "message": "Unsupported protocol version",
                        "data": {"supported": ["2027-03-30"], "requested": "2026-07-28"}
                    }})),
                )
            }),
        ))
        .await;
        assert_eq!(
            probe(server).await,
            McpCheck::Failed("It speaks MCP 2027-03-30, which Girard doesn't yet".into())
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn reports_tools_and_failures_with_secrets_hidden() {
        let with_token = |script: &str| McpServer {
            name: "test".into(),
            transport: McpTransport::Stdio {
                command: "sh".into(),
                args: vec!["-c".into(), script.into()],
                env: vec![("TOKEN".into(), "sk-live-123456".into())],
            },
            tool_timeout_secs: None,
            trusted: false,
        };
        let script = format!(
            r#"
            {LEGACY_DISCOVER}
            read l
            echo '{{"jsonrpc":"2.0","id":2,"result":{{"protocolVersion":"2025-06-18","capabilities":{{"tools":{{}}}},"serverInfo":{{"name":"t","version":"1"}}}}}}'
            read l; read l
            echo '{{"jsonrpc":"2.0","id":3,"result":{{"tools":[{{"name":"search","description":"Uses key '"$TOKEN"'"}}]}}}}'
            read l
        "#
        );
        let ok = report(with_token(&script)).await;
        assert_eq!(ok["ok"], true, "{ok}");
        assert_eq!(ok["server_info"]["name"], "t");
        assert_eq!(ok["tools"][0]["name"], "search");
        assert_eq!(ok["tools"][0]["description"], "Uses key [secret TOKEN]");

        let failed = report(with_token("echo \"bad token $TOKEN\" >&2; exit 3")).await;
        assert_eq!(failed["ok"], false);
        assert_eq!(failed["error"], "Exited (3): bad token [secret TOKEN]");
    }

    #[test]
    fn redacts_values_and_their_words() {
        let mut value = json!({
            "a": "Bearer tok-abcdefgh and tok-abcdefgh alone",
            "b": ["key=abcd", 3],
            "c": "abc stays",
        });
        redact(
            &mut value,
            &[
                ("Authorization".into(), "Bearer tok-abcdefgh".into()),
                ("KEY".into(), "abcd".into()),
                ("SHORT".into(), "abc".into()),
            ],
        );
        assert_eq!(
            value,
            json!({
                "a": "[secret Authorization] and [secret Authorization] alone",
                "b": ["key=[secret KEY]", 3],
                "c": "abc stays",
            })
        );
    }
}
