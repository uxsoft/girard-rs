//! Checks whether an MCP server works: starts it (or connects to it), learns
//! which protocol era it speaks, lists its tools, prompts and skills, then
//! shuts it down. It asks with the stateless revision's `server/discover`
//! first and falls back to the `initialize` handshake, as the spec has
//! clients do. [`probe`] sums that up for Settings; [`report`] details it for
//! an agent, with secret values hidden.

use std::{sync::Arc, sync::OnceLock, time::Duration};

use agent_core::{
    McpServer, McpTransport,
    rpc::{Incoming, RpcClient},
    sse,
};
use anyhow::{Result, anyhow, bail};
use serde_json::{Value, json};
use tokio::sync::mpsc;

use crate::{
    mcp::{McpCheck, Offered, ServerReport},
    mcp_protocol::{self as protocol, LEGACY, MODERN},
};

/// Generous, since `npx -y` downloads the package on its first run, and a
/// server that never answers `server/discover` waits out
/// [`DISCOVER_TIMEOUT`] before the handshake.
const TIMEOUT: Duration = Duration::from_secs(45);
/// How long a stdio server gets to answer `server/discover` before it is
/// taken for one that only speaks the handshake. Long enough for `npx -y`'s
/// first download: a server that speaks only the handshake answers the
/// unknown method with an error at once, so only one that stays silent,
/// against JSON-RPC, waits this out.
const DISCOVER_TIMEOUT: Duration = if cfg!(test) {
    Duration::from_millis(300)
} else {
    Duration::from_secs(25)
};
/// Stops following list cursors after this many pages.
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

/// An HTTP server answered with an error status, and maybe a JSON-RPC error.
#[derive(Debug)]
struct HttpStatus {
    status: u16,
    body: Option<Value>,
}

impl std::fmt::Display for HttpStatus {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self
            .body
            .as_ref()
            .and_then(|b| b["error"]["message"].as_str())
        {
            Some(message) => write!(f, "HTTP {}: {message}", self.status),
            None => write!(f, "HTTP {}", self.status),
        }
    }
}

impl std::error::Error for HttpStatus {}

/// A JSON-RPC error a server answered with.
#[derive(Debug)]
struct RpcError {
    code: i64,
    message: String,
    data: Value,
}

impl std::fmt::Display for RpcError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for RpcError {}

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
    tokio::time::timeout(TIMEOUT, async {
        match server.transport {
            McpTransport::Stdio { command, args, env } => {
                let mut rpc = StdioRpc::start(&command, &args, &env)?;
                handshake(&mut rpc).await
            }
            McpTransport::Http { url, headers } => {
                let mut rpc = HttpRpc::new(url, headers);
                let found = handshake(&mut rpc).await;
                rpc.close().await;
                found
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
    /// How long `server/discover` may take before the server is taken for
    /// a legacy one; `None` waits as long as the whole check.
    fn discover_timeout(&self) -> Option<Duration>;
}

/// How `server/discover` went.
enum Discovered {
    /// The server speaks the stateless revision; its discover result.
    Modern(Value),
    /// It doesn't: fall back to the handshake.
    Legacy,
}

/// The modern JSON-RPC error `err` carries, if the server sent one: a sign
/// that it speaks the stateless revision.
fn modern_error(err: &anyhow::Error) -> Option<RpcError> {
    let (code, message, data) = if let Some(rpc) = err.downcast_ref::<RpcError>() {
        (rpc.code, rpc.message.clone(), rpc.data.clone())
    } else {
        let error = &err.downcast_ref::<HttpStatus>()?.body.as_ref()?["error"];
        (
            error["code"].as_i64()?,
            error["message"].as_str().unwrap_or_default().to_string(),
            error["data"].clone(),
        )
    };
    protocol::is_modern_error(code).then_some(RpcError {
        code,
        message,
        data,
    })
}

/// `fut`'s output, unless `limit` passes first.
async fn rpc_timeout<T>(
    fut: impl std::future::Future<Output = T>,
    limit: Option<Duration>,
) -> Option<T> {
    match limit {
        Some(limit) => tokio::time::timeout(limit, fut).await.ok(),
        None => Some(fut.await),
    }
}

/// Learns the server's era and lists what it offers.
async fn handshake(rpc: &mut impl Rpc) -> Result<Found> {
    match discover_with_timeout(rpc).await? {
        Discovered::Modern(discovered) => {
            let capabilities = &discovered["capabilities"];
            let mut found = Found {
                server_info: discovered["_meta"][protocol::META_SERVER_INFO].clone(),
                protocol: Some(MODERN.to_string()),
                modern: true,
                extensions: extensions_of(capabilities),
                tools: Vec::new(),
                prompts: Vec::new(),
                skills: Vec::new(),
            };
            let meta = |params| protocol::with_meta(params, json!({}));
            if capabilities.get("tools").is_some() {
                found.tools = list_all(rpc, 10, "tools/list", "tools", meta).await?;
            }
            if capabilities.get("prompts").is_some() {
                found.prompts = offered(list_all(rpc, 40, "prompts/list", "prompts", meta).await?);
            }
            if found.extensions.iter().any(|e| e == protocol::EXT_SKILLS) {
                let skills = list_all(rpc, 70, "skills/list", "skills", meta).await?;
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
        Discovered::Legacy => legacy_handshake(rpc).await,
    }
}

async fn discover_with_timeout(rpc: &mut impl Rpc) -> Result<Discovered> {
    let limit = rpc.discover_timeout();
    let params = protocol::with_meta(json!({}), json!({}));
    let answer = match rpc_timeout(rpc.request(1, "server/discover", params), limit).await {
        Some(answer) => answer,
        None => return Ok(Discovered::Legacy),
    };
    classify(answer)
}

/// Whether a `server/discover` `answer` shows a modern server.
fn classify(answer: Result<Value>) -> Result<Discovered> {
    match answer {
        Ok(result)
            if result["supportedVersions"]
                .as_array()
                .is_some_and(|v| v.iter().any(|v| v == MODERN)) =>
        {
            Ok(Discovered::Modern(result))
        }
        Ok(_) => Ok(Discovered::Legacy),
        Err(err) if err.is::<NeedsAuth>() => Err(err),
        Err(err) => match modern_error(&err) {
            // It speaks the stateless revision, but not ours.
            Some(rpc) if rpc.code == protocol::UNSUPPORTED_VERSION => {
                let supported = rpc.data["supported"]
                    .as_array()
                    .map(|v| {
                        v.iter()
                            .filter_map(Value::as_str)
                            .collect::<Vec<_>>()
                            .join(", ")
                    })
                    .unwrap_or_default();
                bail!("It speaks MCP {supported}, which Girard doesn't yet")
            }
            Some(rpc) => bail!("{}", rpc.message),
            // It answered, with an error of the handshake era.
            None if err.is::<RpcError>() || err.is::<HttpStatus>() => Ok(Discovered::Legacy),
            // It couldn't answer at all, such as having exited.
            None => Err(err),
        },
    }
}

/// The handshake of 2025-11-25 and earlier.
async fn legacy_handshake(rpc: &mut impl Rpc) -> Result<Found> {
    let init = rpc
        .request(
            2,
            "initialize",
            json!({
                "protocolVersion": LEGACY[0],
                "capabilities": {},
                "clientInfo": protocol::girard_info(),
            }),
        )
        .await?;
    rpc.notify("notifications/initialized").await?;
    let capabilities = &init["capabilities"];
    let mut found = Found {
        server_info: init["serverInfo"].clone(),
        protocol: init["protocolVersion"].as_str().map(str::to_owned),
        modern: false,
        extensions: extensions_of(capabilities),
        tools: Vec::new(),
        prompts: Vec::new(),
        skills: Vec::new(),
    };
    if capabilities.get("tools").is_some() {
        found.tools = list_all(rpc, 10, "tools/list", "tools", |p| p).await?;
    }
    if capabilities.get("prompts").is_some() {
        found.prompts = offered(list_all(rpc, 40, "prompts/list", "prompts", |p| p).await?);
    }
    Ok(found)
}

/// Every item of a paginated list, following `nextCursor` for up to
/// [`MAX_PAGES`] pages; `params` adds what each request carries.
async fn list_all(
    rpc: &mut impl Rpc,
    first_id: u64,
    method: &str,
    key: &str,
    params: impl Fn(Value) -> Value,
) -> Result<Vec<Value>> {
    let mut items = Vec::new();
    let mut cursor: Option<String> = None;
    for page in 0..MAX_PAGES {
        let base = match &cursor {
            Some(cursor) => json!({ "cursor": cursor }),
            None => json!({}),
        };
        let list = rpc.request(first_id + page, method, params(base)).await?;
        items.extend(list[key].as_array().cloned().unwrap_or_default());
        cursor = list["nextCursor"]
            .as_str()
            .filter(|c| !c.is_empty())
            .map(str::to_owned);
        if cursor.is_none() {
            break;
        }
    }
    Ok(items)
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
        Some(err) => Err(RpcError {
            code: err["code"].as_i64().unwrap_or_default(),
            message: err["message"]
                .as_str()
                .map_or_else(|| err.to_string(), str::to_owned),
            data: err["data"].clone(),
        }
        .into()),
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
            Some(Incoming::Closed { code, stderr, .. }) => Some(exited(code, &stderr)),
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
                        Err(err) => Err(rpc_error(&err)),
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

    fn discover_timeout(&self) -> Option<Duration> {
        Some(DISCOVER_TIMEOUT)
    }
}

/// An [`RpcClient`] error as an [`RpcError`] when it carries the server's
/// JSON-RPC error.
fn rpc_error(err: &anyhow::Error) -> anyhow::Error {
    match err
        .chain()
        .find_map(|e| e.downcast_ref::<agent_core::rpc::RpcError>())
    {
        Some(rpc) => RpcError {
            code: rpc.code,
            message: rpc.message.clone(),
            data: rpc.data.clone(),
        }
        .into(),
        None => anyhow!("{}", err.root_cause()),
    }
}

// MARK: Streamable HTTP

fn client() -> &'static reqwest::Client {
    static CLIENT: OnceLock<reqwest::Client> = OnceLock::new();
    CLIENT.get_or_init(|| agent_core::http::builder().build().unwrap_or_default())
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
        let mut req = client()
            .post(&self.url)
            .header(
                reqwest::header::ACCEPT,
                "application/json, text/event-stream",
            )
            .json(body);
        // A modern request names its version, method and target in headers.
        let params = &body["params"];
        if let Some(version) = protocol::version_of(params) {
            let method = body["method"].as_str().unwrap_or_default();
            req = req
                .header("MCP-Protocol-Version", version)
                .header("Mcp-Method", method);
            if let Some(name) = protocol::name_of(method, params) {
                req = req.header("Mcp-Name", protocol::header_value_encode(&name));
            }
        }
        let response = self.with_headers(req).send().await.map_err(|e| {
            let err = anyhow::Error::from(e);
            anyhow!("Couldn't connect: {}", err.root_cause())
        })?;
        match response.status().as_u16() {
            401 | 403 => Err(NeedsAuth.into()),
            status if !response.status().is_success() => {
                let body = response.json::<Value>().await.ok();
                Err(HttpStatus { status, body }.into())
            }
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

    fn discover_timeout(&self) -> Option<Duration> {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::{probe, redact, report};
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
