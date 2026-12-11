//! An MCP client for a session's servers: connects over stdio or streamable
//! HTTP in either protocol era, lists their tools, calls them, and answers
//! what the servers ask back (elicitation, ping) through a handler.

pub mod protocol;

use std::{
    sync::{
        Arc, Mutex, PoisonError,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};

use agent_core::{
    McpServer, McpTransport,
    container::ContainerExec,
    rpc::{Incoming, RpcClient},
    sse,
};
use anyhow::{Context as _, Result, anyhow, bail};
use futures::future::BoxFuture;
use serde_json::{Value, json};

use protocol::{LEGACY, MODERN};

/// Answers a request the server sends the client (`elicitation/create`):
/// the result, or a JSON-RPC error code and message.
pub type Handler =
    Arc<dyn Fn(String, Value) -> BoxFuture<'static, Result<Value, (i64, String)>> + Send + Sync>;

/// A handler that refuses every request.
pub fn refuse_all() -> Handler {
    Arc::new(|method, _| {
        Box::pin(async move {
            Err((
                protocol::METHOD_NOT_FOUND,
                format!("{method} is not supported"),
            ))
        })
    })
}

/// What the client tells servers it can do.
fn capabilities() -> Value {
    json!({ "elicitation": { "form": {}, "url": {} } })
}

/// A connected server.
pub struct Client {
    transport: Transport,
    modern: bool,
    next_id: AtomicU64,
    /// What the server says about using it, for the model.
    pub instructions: Option<String>,
    pub server_info: Value,
}

enum Transport {
    Stdio(Arc<RpcClient>),
    Http(Http),
}

/// How long the connection may take: `npx -y` downloads a package first.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(60);
/// How long a stdio server gets to answer `server/discover` before it is
/// taken for a legacy one.
const DISCOVER_TIMEOUT: Duration = Duration::from_secs(20);

impl Client {
    /// Starts or connects to `server`, in `container` for a stdio one.
    /// `env` is added to a stdio server's environment.
    pub async fn connect(
        server: &McpServer,
        env: &[(String, String)],
        container: Option<&ContainerExec>,
        handler: Handler,
    ) -> Result<Self> {
        tokio::time::timeout(
            CONNECT_TIMEOUT,
            Self::connect_inner(server, env, container, handler),
        )
        .await
        .unwrap_or_else(|_| {
            Err(anyhow!(
                "No answer within {} seconds",
                CONNECT_TIMEOUT.as_secs()
            ))
        })
    }

    async fn connect_inner(
        server: &McpServer,
        env: &[(String, String)],
        container: Option<&ContainerExec>,
        handler: Handler,
    ) -> Result<Self> {
        let transport = match &server.transport {
            McpTransport::Stdio {
                command,
                args,
                env: server_env,
            } => {
                let mut cmd = tokio::process::Command::new(command);
                cmd.args(args)
                    .envs(env.iter().cloned())
                    .envs(server_env.iter().cloned());
                let (rpc, incoming) = RpcClient::spawn_agent(cmd, container)
                    .map_err(|e| anyhow!("Couldn't start {command}: {}", e.root_cause()))?;
                tokio::spawn(answer_stdio(rpc.clone(), incoming, handler));
                Transport::Stdio(rpc)
            }
            McpTransport::Http { url, headers } => Transport::Http(Http {
                url: url.clone(),
                headers: headers.clone(),
                session: Mutex::default(),
                protocol: Mutex::default(),
                handler,
            }),
        };
        let mut client = Self {
            transport,
            modern: false,
            next_id: AtomicU64::new(1),
            instructions: None,
            server_info: Value::Null,
        };
        client.handshake().await?;
        Ok(client)
    }

    async fn raw(&self, method: &str, params: Value, timeout: Option<Duration>) -> Result<Value> {
        let id = self.next_id.fetch_add(1, Ordering::SeqCst);
        let call = async {
            match &self.transport {
                Transport::Stdio(rpc) => rpc.request(method, params).await.map_err(|e| {
                    if rpc.is_closed() {
                        anyhow!("The server exited")
                    } else {
                        e
                    }
                }),
                Transport::Http(http) => http.request(id, method, params).await,
            }
        };
        match timeout {
            Some(limit) => tokio::time::timeout(limit, call).await.unwrap_or_else(|_| {
                Err(anyhow!(
                    "No answer to {method} within {} seconds",
                    limit.as_secs()
                ))
            }),
            None => call.await,
        }
    }

    /// A request in the server's era.
    pub async fn request(
        &self,
        method: &str,
        params: Value,
        timeout: Option<Duration>,
    ) -> Result<Value> {
        let params = if self.modern {
            protocol::with_meta(params, capabilities())
        } else {
            params
        };
        self.raw(method, params, timeout).await
    }

    async fn handshake(&mut self) -> Result<()> {
        let discover_timeout = match self.transport {
            Transport::Stdio(_) => Some(DISCOVER_TIMEOUT),
            Transport::Http(_) => None,
        };
        let discovered = self
            .raw(
                "server/discover",
                protocol::with_meta(json!({}), capabilities()),
                discover_timeout,
            )
            .await;
        if let Ok(result) = &discovered
            && result["supportedVersions"]
                .as_array()
                .is_some_and(|v| v.iter().any(|v| v == MODERN))
        {
            self.modern = true;
            self.instructions = result["instructions"].as_str().map(str::to_string);
            self.server_info = result["_meta"][protocol::META_SERVER_INFO].clone();
            return Ok(());
        }
        let init = self
            .raw(
                "initialize",
                json!({
                    "protocolVersion": LEGACY[0],
                    "capabilities": capabilities(),
                    "clientInfo": protocol::girard_info(),
                }),
                None,
            )
            .await
            .context("The MCP handshake failed")?;
        if let Transport::Http(http) = &self.transport {
            *http.protocol.lock().unwrap_or_else(PoisonError::into_inner) =
                init["protocolVersion"].as_str().map(str::to_string);
        }
        self.notify("notifications/initialized").await;
        self.instructions = init["instructions"].as_str().map(str::to_string);
        self.server_info = init["serverInfo"].clone();
        Ok(())
    }

    async fn notify(&self, method: &str) {
        match &self.transport {
            Transport::Stdio(rpc) => rpc.notify(method, Value::Null),
            Transport::Http(http) => {
                let _ = http
                    .post(&json!({"jsonrpc": "2.0", "method": method}))
                    .await;
            }
        }
    }

    /// Every tool the server offers.
    pub async fn list_tools(&self) -> Result<Vec<Value>> {
        let mut tools = Vec::new();
        let mut cursor: Option<String> = None;
        for _ in 0..20 {
            let params = match &cursor {
                Some(c) => json!({ "cursor": c }),
                None => json!({}),
            };
            let page = self
                .request("tools/list", params, Some(Duration::from_secs(30)))
                .await?;
            tools.extend(page["tools"].as_array().cloned().unwrap_or_default());
            cursor = page["nextCursor"]
                .as_str()
                .filter(|c| !c.is_empty())
                .map(str::to_string);
            if cursor.is_none() {
                break;
            }
        }
        Ok(tools)
    }

    /// Calls tool `name`; its result (`content`, `isError`, ...).
    pub async fn call_tool(
        &self,
        name: &str,
        arguments: Value,
        timeout: Duration,
    ) -> Result<Value> {
        self.request(
            "tools/call",
            json!({ "name": name, "arguments": arguments }),
            Some(timeout),
        )
        .await
    }

    /// Ends the session: the process, or the HTTP session.
    pub async fn close(&self) {
        match &self.transport {
            Transport::Stdio(rpc) => rpc.kill(),
            Transport::Http(http) => http.close().await,
        }
    }
}

impl Drop for Client {
    fn drop(&mut self) {
        if let Transport::Stdio(rpc) = &self.transport {
            rpc.kill();
        }
    }
}

/// Answers a stdio server's requests until it exits.
async fn answer_stdio(
    rpc: Arc<RpcClient>,
    mut incoming: tokio::sync::mpsc::UnboundedReceiver<Incoming>,
    handler: Handler,
) {
    while let Some(msg) = incoming.recv().await {
        match msg {
            Incoming::Request { id, method, .. } if method == "ping" => rpc.respond(id, json!({})),
            Incoming::Request { id, method, params } => {
                let rpc = rpc.clone();
                let handler = handler.clone();
                tokio::spawn(async move {
                    match handler(method, params).await {
                        Ok(result) => rpc.respond(id, result),
                        Err((code, message)) => rpc.respond_error(id, code, &message),
                    }
                });
            }
            Incoming::Notification { .. } => {}
            Incoming::Closed { .. } => break,
        }
    }
}

fn http_client() -> &'static reqwest::Client {
    static CLIENT: std::sync::OnceLock<reqwest::Client> = std::sync::OnceLock::new();
    CLIENT.get_or_init(agent_core::http::streaming_client)
}

/// A JSON-RPC error a server answered with.
#[derive(Debug)]
pub struct RpcError {
    pub code: i64,
    pub message: String,
}

impl std::fmt::Display for RpcError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for RpcError {}

fn outcome(msg: &Value) -> Result<Value> {
    match msg.get("error") {
        Some(err) => Err(RpcError {
            code: err["code"].as_i64().unwrap_or_default(),
            message: err["message"]
                .as_str()
                .map_or_else(|| err.to_string(), str::to_owned),
        }
        .into()),
        None => Ok(msg["result"].clone()),
    }
}

struct Http {
    url: String,
    headers: Vec<(String, String)>,
    session: Mutex<Option<String>>,
    protocol: Mutex<Option<String>>,
    handler: Handler,
}

impl Http {
    fn with_headers(&self, mut req: reqwest::RequestBuilder) -> reqwest::RequestBuilder {
        for (name, value) in &self.headers {
            req = req.header(name, value);
        }
        if let Some(session) = self
            .session
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
        {
            req = req.header("Mcp-Session-Id", session);
        }
        if let Some(protocol) = self
            .protocol
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
        {
            req = req.header("MCP-Protocol-Version", protocol);
        }
        req
    }

    async fn post(&self, body: &Value) -> Result<reqwest::Response> {
        let mut req = http_client()
            .post(&self.url)
            .header(
                reqwest::header::ACCEPT,
                "application/json, text/event-stream",
            )
            .json(body);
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
        let response =
            self.with_headers(req).send().await.map_err(|e| {
                anyhow!("Couldn't connect: {}", anyhow::Error::from(e).root_cause())
            })?;
        let status = response.status();
        if matches!(status.as_u16(), 401 | 403) {
            bail!("The server needs a sign-in (HTTP {status})");
        }
        if !status.is_success() {
            let body = response.text().await.unwrap_or_default();
            let message = serde_json::from_str::<Value>(&body)
                .ok()
                .and_then(|v| v["error"]["message"].as_str().map(str::to_string))
                .unwrap_or(body);
            bail!("HTTP {status}: {message}");
        }
        if let Some(session) = response
            .headers()
            .get("mcp-session-id")
            .and_then(|v| v.to_str().ok())
        {
            *self.session.lock().unwrap_or_else(PoisonError::into_inner) =
                Some(session.to_string());
        }
        Ok(response)
    }

    /// Answers a request the server sent on a response stream.
    async fn answer(&self, msg: &Value) {
        let method = msg["method"].as_str().unwrap_or_default().to_string();
        let reply = if method == "ping" {
            json!({"jsonrpc": "2.0", "id": msg["id"], "result": {}})
        } else {
            match (self.handler)(method, msg["params"].clone()).await {
                Ok(result) => json!({"jsonrpc": "2.0", "id": msg["id"], "result": result}),
                Err((code, message)) => json!({"jsonrpc": "2.0", "id": msg["id"],
                    "error": {"code": code, "message": message}}),
            }
        };
        if let Err(e) = self.post(&reply).await {
            tracing::warn!("answering an MCP server's {}: {e:#}", msg["method"]);
        }
    }

    async fn request(&self, id: u64, method: &str, params: Value) -> Result<Value> {
        let body = json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params});
        let mut response = self.post(&body).await?;
        let is_sse = response
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .is_some_and(|t| t.starts_with("text/event-stream"));
        let answers = |msg: &Value| {
            msg["id"] == json!(id) && (msg.get("result").is_some() || msg.get("error").is_some())
        };
        if !is_sse {
            let body: Value = response.json().await?;
            let msg = match body {
                Value::Array(batch) => batch.into_iter().find(answers),
                msg => Some(msg).filter(answers),
            };
            return outcome(&msg.ok_or_else(|| anyhow!("The server didn't answer {method}"))?);
        }
        let mut parser = sse::Events::default();
        loop {
            let Some(chunk) = response.chunk().await? else {
                bail!("The server closed the stream without answering {method}");
            };
            for data in parser.push(&chunk) {
                let Ok(msg) = serde_json::from_str::<Value>(&data) else {
                    continue;
                };
                if answers(&msg) {
                    return outcome(&msg);
                }
                if msg.get("method").is_some() && msg.get("id").is_some() {
                    self.answer(&msg).await;
                }
            }
        }
    }

    async fn close(&self) {
        if self
            .session
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .is_some()
        {
            let req = self.with_headers(http_client().delete(&self.url));
            let _ = tokio::time::timeout(Duration::from_secs(5), req.send()).await;
        }
    }
}

/// A tool result's content: its text, and its pictures as (type, base64).
pub fn result_content(result: &Value) -> (String, Vec<(String, String)>) {
    let mut text = Vec::new();
    let mut images = Vec::new();
    for item in result["content"].as_array().into_iter().flatten() {
        match item["type"].as_str() {
            Some("text") => text.push(item["text"].as_str().unwrap_or_default().to_string()),
            Some("image") => images.push((
                item["mimeType"].as_str().unwrap_or("image/png").to_string(),
                item["data"].as_str().unwrap_or_default().to_string(),
            )),
            Some("resource") => {
                let resource = &item["resource"];
                match resource["text"].as_str() {
                    Some(t) => text.push(t.to_string()),
                    None => text.push(format!(
                        "[resource {}]",
                        resource["uri"].as_str().unwrap_or_default()
                    )),
                }
            }
            Some("resource_link") => text.push(format!(
                "[{}]({})",
                item["name"].as_str().unwrap_or_default(),
                item["uri"].as_str().unwrap_or_default()
            )),
            _ => text.push(item.to_string()),
        }
    }
    if text.is_empty()
        && let Some(structured) = result.get("structuredContent")
    {
        text.push(structured.to_string());
    }
    (text.join("\n"), images)
}

#[cfg(test)]
mod tests;
