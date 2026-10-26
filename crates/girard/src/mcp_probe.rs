//! Checks whether an MCP server works: starts it (or connects to it), runs
//! the MCP handshake and lists its tools, then shuts it down. [`probe`]
//! sums that up for Settings; [`report`] details it for an agent, with
//! secret values hidden.

use std::{sync::Arc, sync::OnceLock, time::Duration};

use agent_core::{
    McpServer, McpTransport,
    rpc::{Incoming, RpcClient},
    sse,
};
use anyhow::{Result, anyhow, bail};
use serde_json::{Value, json};
use tokio::sync::mpsc;

use crate::{local_server::PROTOCOL_VERSIONS, mcp::McpCheck};

/// Generous, since `npx -y` downloads the package on its first run.
const TIMEOUT: Duration = Duration::from_secs(30);
/// Stops following `tools/list` cursors after this many pages.
const MAX_PAGES: u64 = 20;

/// The server asked for credentials Girard doesn't have.
#[derive(Debug)]
struct NeedsAuth;

impl std::fmt::Display for NeedsAuth {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("needs sign-in")
    }
}

impl std::error::Error for NeedsAuth {}

/// Longest tool description [`report`] passes on, in characters.
const MAX_DESCRIPTION_CHARS: usize = 300;
/// Most tools [`report`] lists.
const MAX_TOOLS: usize = 200;

/// Checks `server`. Must run on the tokio runtime.
pub async fn probe(server: McpServer) -> McpCheck {
    match connect(server).await {
        Ok(handshake) => McpCheck::Connected {
            tools: handshake
                .tools
                .iter()
                .filter_map(|tool| tool["name"].as_str().map(str::to_string))
                .collect(),
        },
        Err(err) if err.is::<NeedsAuth>() => McpCheck::NeedsAuth,
        Err(err) => McpCheck::Failed(format!("{err:#}")),
    }
}

/// What an agent testing `server` learns: its name and tools, or why it
/// failed. Every secret value of the server is replaced by `[secret NAME]`.
/// Must run on the tokio runtime.
pub async fn report(server: McpServer) -> Value {
    let secrets = server.values().to_vec();
    let mut report = match connect(server).await {
        Ok(Handshake { server_info, tools }) => {
            let mut listed: Vec<Value> = tools
                .iter()
                .take(MAX_TOOLS)
                .map(|t| {
                    json!({
                        "name": t["name"],
                        "description": crate::local_server::excerpt(
                            t["description"].as_str().unwrap_or_default(),
                            MAX_DESCRIPTION_CHARS,
                        ),
                    })
                })
                .collect();
            if tools.len() > MAX_TOOLS {
                listed.push(json!({ "more": tools.len() - MAX_TOOLS }));
            }
            json!({ "ok": true, "server_info": server_info, "tools": listed })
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

/// The server's answer to the handshake.
struct Handshake {
    server_info: Value,
    tools: Vec<Value>,
}

async fn connect(server: McpServer) -> Result<Handshake> {
    tokio::time::timeout(TIMEOUT, async {
        match server.transport {
            McpTransport::Stdio { command, args, env } => {
                let mut rpc = StdioRpc::start(&command, &args, &env)?;
                handshake(&mut rpc).await
            }
            McpTransport::Http { url, headers } => {
                let mut rpc = HttpRpc::new(url, headers);
                let tools = handshake(&mut rpc).await;
                rpc.close().await;
                tools
            }
        }
    })
    .await
    .unwrap_or_else(|_| Err(anyhow!("No answer within {} seconds", TIMEOUT.as_secs())))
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

trait Rpc {
    async fn request(&mut self, id: u64, method: &str, params: Value) -> Result<Value>;
    async fn notify(&mut self, method: &str) -> Result<()>;
}

/// Initializes the session and lists the server's tools.
async fn handshake(rpc: &mut impl Rpc) -> Result<Handshake> {
    let init = rpc
        .request(
            1,
            "initialize",
            json!({
                "protocolVersion": PROTOCOL_VERSIONS[0],
                "capabilities": {},
                "clientInfo": { "name": "girard", "version": env!("CARGO_PKG_VERSION") },
            }),
        )
        .await?;
    rpc.notify("notifications/initialized").await?;
    let mut handshake = Handshake {
        server_info: init["serverInfo"].clone(),
        tools: Vec::new(),
    };
    if init["capabilities"].get("tools").is_none() {
        return Ok(handshake);
    }
    let mut cursor: Option<String> = None;
    for page in 0..MAX_PAGES {
        let params = match &cursor {
            Some(cursor) => json!({ "cursor": cursor }),
            None => json!({}),
        };
        let list = rpc.request(2 + page, "tools/list", params).await?;
        handshake
            .tools
            .extend(list["tools"].as_array().cloned().unwrap_or_default());
        cursor = list["nextCursor"]
            .as_str()
            .filter(|c| !c.is_empty())
            .map(str::to_owned);
        if cursor.is_none() {
            break;
        }
    }
    Ok(handshake)
}

fn message(id: u64, method: &str, params: Value) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params })
}

/// Whether `msg` answers request `id`.
fn answers(msg: &Value, id: u64) -> bool {
    msg["id"] == json!(id) && (msg.get("result").is_some() || msg.get("error").is_some())
}

/// The result of a response, or its error.
fn outcome(msg: Value) -> Result<Value> {
    match msg.get("error") {
        Some(err) => bail!(
            "{}",
            err["message"]
                .as_str()
                .map_or_else(|| err.to_string(), str::to_owned)
        ),
        None => Ok(msg["result"].clone()),
    }
}

// MARK: Stdio

struct StdioRpc {
    rpc: Arc<RpcClient>,
    incoming: mpsc::UnboundedReceiver<Incoming>,
}

impl StdioRpc {
    fn start(command: &str, args: &[String], env: &[(String, String)]) -> Result<Self> {
        let mut cmd = tokio::process::Command::new(command);
        cmd.args(args).envs(env.iter().map(|(k, v)| (k, v)));
        if let Some(home) = dirs::home_dir() {
            cmd.current_dir(home);
        }
        let (rpc, incoming) = RpcClient::spawn(cmd)
            .map_err(|e| anyhow!("Couldn't start {command}: {}", e.root_cause()))?;
        Ok(Self { rpc, incoming })
    }

    /// Answers requests from the server, which would otherwise wait for an
    /// answer. `Some` once the server has exited, with why.
    fn handle(&self, msg: Option<Incoming>) -> Option<anyhow::Error> {
        match msg {
            Some(Incoming::Request { id, method, .. }) if method == "ping" => {
                self.rpc.respond(id, json!({}));
                None
            }
            Some(Incoming::Request { id, .. }) => {
                self.rpc.respond_error(id, -32601, "Method not found");
                None
            }
            Some(Incoming::Notification { .. }) => None,
            Some(Incoming::Closed { code, stderr }) => Some(exited(code, &stderr)),
            None => Some(anyhow!("Exited")),
        }
    }

    /// Why the server stopped talking.
    async fn exited(&mut self) -> anyhow::Error {
        loop {
            match tokio::time::timeout(Duration::from_secs(5), self.incoming.recv()).await {
                Ok(msg) => {
                    if let Some(err) = self.handle(msg) {
                        return err;
                    }
                }
                Err(_) => return anyhow!("The server stopped answering"),
            }
        }
    }
}

/// `Exited (code): <last line of stderr>`.
fn exited(code: Option<i32>, stderr: &str) -> anyhow::Error {
    let what = match code {
        Some(code) => format!("Exited ({code})"),
        None => "Exited".to_string(),
    };
    match stderr.lines().rev().map(str::trim).find(|l| !l.is_empty()) {
        Some(line) => anyhow!("{what}: {line}"),
        None => anyhow!(what),
    }
}

impl Rpc for StdioRpc {
    async fn request(&mut self, _id: u64, method: &str, params: Value) -> Result<Value> {
        let rpc = self.rpc.clone();
        let method = method.to_string();
        let answer = async move { rpc.request(&method, params).await };
        tokio::pin!(answer);
        loop {
            tokio::select! {
                result = &mut answer => {
                    return match result {
                        Ok(value) => Ok(value),
                        // The process is gone; say why.
                        Err(_) if self.rpc.is_closed() => Err(self.exited().await),
                        Err(err) => Err(anyhow!("{}", err.root_cause())),
                    };
                }
                msg = self.incoming.recv() => {
                    if let Some(err) = self.handle(msg) {
                        return Err(err);
                    }
                }
            }
        }
    }

    async fn notify(&mut self, method: &str) -> Result<()> {
        self.rpc.notify(method, Value::Null);
        Ok(())
    }
}

// MARK: Streamable HTTP

fn client() -> &'static reqwest::Client {
    static CLIENT: OnceLock<reqwest::Client> = OnceLock::new();
    CLIENT.get_or_init(|| {
        reqwest::Client::builder()
            .user_agent(concat!("girard/", env!("CARGO_PKG_VERSION")))
            .build()
            .unwrap_or_default()
    })
}

struct HttpRpc {
    url: String,
    headers: Vec<(String, String)>,
    session: Option<String>,
    protocol: Option<String>,
}

impl HttpRpc {
    fn new(url: String, headers: Vec<(String, String)>) -> Self {
        Self {
            url,
            headers,
            session: None,
            protocol: None,
        }
    }

    fn with_headers(&self, mut req: reqwest::RequestBuilder) -> reqwest::RequestBuilder {
        for (name, value) in &self.headers {
            req = req.header(name, value);
        }
        if let Some(session) = &self.session {
            req = req.header("Mcp-Session-Id", session);
        }
        if let Some(protocol) = &self.protocol {
            req = req.header("MCP-Protocol-Version", protocol);
        }
        req
    }

    async fn post(&self, body: &Value) -> Result<reqwest::Response> {
        let req = client()
            .post(&self.url)
            .header(
                reqwest::header::ACCEPT,
                "application/json, text/event-stream",
            )
            .json(body);
        let response = self.with_headers(req).send().await.map_err(|e| {
            let err = anyhow::Error::from(e);
            anyhow!("Couldn't connect: {}", err.root_cause())
        })?;
        match response.status().as_u16() {
            401 | 403 => Err(NeedsAuth.into()),
            _ if !response.status().is_success() => bail!("HTTP {}", response.status().as_u16()),
            _ => Ok(response),
        }
    }

    /// Ends the session, if the server gave one. Errors don't matter here.
    async fn close(&self) {
        if self.session.is_some() {
            let req = self.with_headers(client().delete(&self.url));
            let _ = tokio::time::timeout(Duration::from_secs(5), req.send()).await;
        }
    }
}

impl Rpc for HttpRpc {
    async fn request(&mut self, id: u64, method: &str, params: Value) -> Result<Value> {
        let mut response = self.post(&message(id, method, params)).await?;
        if let Some(session) = response
            .headers()
            .get("mcp-session-id")
            .and_then(|v| v.to_str().ok())
        {
            self.session = Some(session.to_string());
        }
        let sse = response
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .is_some_and(|t| t.starts_with("text/event-stream"));
        let result = if sse {
            let mut parser = sse::Events::default();
            loop {
                let Some(chunk) = response.chunk().await? else {
                    bail!("The server closed the stream without answering {method}");
                };
                if let Some(msg) = parser
                    .push(&chunk)
                    .into_iter()
                    .filter_map(|data| serde_json::from_str::<Value>(&data).ok())
                    .find(|msg| answers(msg, id))
                {
                    break outcome(msg)?;
                }
            }
        } else {
            let body: Value = response.json().await?;
            let msg = match body {
                Value::Array(batch) => batch.into_iter().find(|msg| answers(msg, id)),
                msg => Some(msg).filter(|msg| answers(msg, id)),
            };
            outcome(msg.ok_or_else(|| anyhow!("The server didn't answer {method}"))?)?
        };
        if method == "initialize" {
            self.protocol = result["protocolVersion"].as_str().map(str::to_owned);
        }
        Ok(result)
    }

    async fn notify(&mut self, method: &str) -> Result<()> {
        self.post(&json!({ "jsonrpc": "2.0", "method": method }))
            .await
            .map(drop)
    }
}

#[cfg(test)]
mod tests {
    use super::{probe, redact, report};
    use crate::mcp::McpCheck;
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
        let script = r#"
            read l
            echo '{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":"2025-06-18","capabilities":{"tools":{}},"serverInfo":{"name":"t","version":"1"}}}'
            read l; read l
            echo 'starting up'
            echo '{"jsonrpc":"2.0","method":"notifications/message","params":{}}'
            echo '{"jsonrpc":"2.0","id":2,"result":{"tools":[{"name":"a"},{"name":"b"}]}}'
            read l
        "#;
        assert_eq!(
            probe(stdio("sh", &["-c", script])).await,
            McpCheck::Connected {
                tools: vec!["a".into(), "b".into()]
            }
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

    #[tokio::test]
    async fn lists_tools_of_an_http_server() {
        async fn handle(Json(msg): Json<Value>) -> axum::response::Response {
            match msg["method"].as_str() {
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
            McpCheck::Connected {
                tools: vec!["a".into()]
            }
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
        let script = r#"
            read l
            echo '{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":"2025-06-18","capabilities":{"tools":{}},"serverInfo":{"name":"t","version":"1"}}}'
            read l; read l
            echo '{"jsonrpc":"2.0","id":2,"result":{"tools":[{"name":"search","description":"Uses key '"$TOKEN"'"}]}}'
            read l
        "#;
        let ok = report(with_token(script)).await;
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
