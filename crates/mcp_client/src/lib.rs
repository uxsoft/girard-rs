//! An MCP client: connects over stdio or streamable HTTP in either protocol
//! era, lists what a server offers, calls its tools, and answers what it
//! asks back (elicitation, ping) through a handler. It asks with the
//! stateless revision's `server/discover` first and falls back to the
//! `initialize` handshake, as the spec has clients do.

pub mod oauth;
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
use tokio::sync::watch;

use protocol::{LEGACY, MODERN};

mod errors;
use errors::Unreachable;
pub use errors::{HttpStatus, NeedsAuth, RpcError};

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

/// What a session's client tells servers it can do.
fn capabilities() -> Value {
    json!({ "elicitation": { "form": {}, "url": {} } })
}

/// Stops following list cursors after this many pages.
const MAX_PAGES: usize = 20;

/// A connected server.
pub struct Client {
    transport: Transport,
    /// Whether it speaks the stateless revision.
    pub modern: bool,
    /// What it offers, as `server/discover` or `initialize` said.
    pub capabilities: Value,
    /// The protocol revision it speaks, if it said.
    pub protocol: Option<String>,
    capabilities_sent: Value,
    next_id: AtomicU64,
    /// What the server says about using it, for the model.
    pub instructions: Option<String>,
    pub server_info: Value,
}

enum Transport {
    /// The process, and why it exited once it has.
    Stdio(Arc<RpcClient>, watch::Receiver<Option<String>>),
    Http(Http),
}

/// How a stdio server's process starts.
pub enum Launch<'a> {
    /// As an agent's tool: inside `container` when there is one, otherwise
    /// isolated as an agent's processes are.
    Agent(Option<&'a ContainerExec>),
    /// As a plain child of Girard in the home folder, to check it works.
    Plain,
}

/// How [`Client::connect_with`] connects.
pub struct Options<'a> {
    /// Added to a stdio server's environment.
    pub env: &'a [(String, String)],
    pub launch: Launch<'a>,
    /// What the client tells the server it can do.
    pub capabilities: Value,
    /// How long the connection may take: `npx -y` downloads a package first.
    pub connect_timeout: Duration,
    /// How long a stdio server gets to answer `server/discover` before it is
    /// taken for one that only speaks the handshake. A server that speaks
    /// only the handshake answers the unknown method with an error at once,
    /// so only one that stays silent, against JSON-RPC, waits this out.
    pub discover_timeout: Duration,
    /// Answers what the server asks.
    pub handler: Handler,
}

impl Client {
    /// Starts or connects to `server` for a session, in `container` for a
    /// stdio one. `env` is added to a stdio server's environment.
    pub async fn connect(
        server: &McpServer,
        env: &[(String, String)],
        container: Option<&ContainerExec>,
        handler: Handler,
    ) -> Result<Self> {
        let options = Options {
            env,
            launch: Launch::Agent(container),
            capabilities: capabilities(),
            connect_timeout: Duration::from_secs(60),
            discover_timeout: Duration::from_secs(20),
            handler,
        };
        Self::connect_with(server, options).await
    }

    /// Starts or connects to `server` as `options` say.
    pub async fn connect_with(server: &McpServer, options: Options<'_>) -> Result<Self> {
        let limit = options.connect_timeout;
        tokio::time::timeout(limit, Self::connect_inner(server, options))
            .await
            .unwrap_or_else(|_| Err(anyhow!("No answer within {} seconds", limit.as_secs())))
    }

    async fn connect_inner(server: &McpServer, options: Options<'_>) -> Result<Self> {
        let transport = match &server.transport {
            McpTransport::Stdio {
                command,
                args,
                env: server_env,
            } => {
                let mut cmd = tokio::process::Command::new(command);
                cmd.args(args)
                    .envs(options.env.iter().cloned())
                    .envs(server_env.iter().cloned());
                let started = match options.launch {
                    Launch::Agent(container) => RpcClient::spawn_agent(cmd, container),
                    Launch::Plain => {
                        if let Some(home) = std::env::home_dir() {
                            cmd.current_dir(home);
                        }
                        RpcClient::spawn(cmd)
                    }
                };
                let (rpc, incoming) =
                    started.map_err(|e| anyhow!("Couldn't start {command}: {}", e.root_cause()))?;
                let (exit_tx, exit) = watch::channel(None);
                tokio::spawn(answer_stdio(
                    rpc.clone(),
                    incoming,
                    options.handler,
                    exit_tx,
                ));
                Transport::Stdio(rpc, exit)
            }
            McpTransport::Http { url, headers } => Transport::Http(Http {
                url: url.clone(),
                headers: headers.clone(),
                session: Mutex::default(),
                protocol: Mutex::default(),
                handler: options.handler,
            }),
        };
        let mut client = Self {
            transport,
            modern: false,
            capabilities: Value::Null,
            protocol: None,
            capabilities_sent: options.capabilities,
            next_id: AtomicU64::new(1),
            instructions: None,
            server_info: Value::Null,
        };
        client.handshake(options.discover_timeout).await?;
        Ok(client)
    }

    async fn raw(&self, method: &str, params: Value, timeout: Option<Duration>) -> Result<Value> {
        let id = self.next_id.fetch_add(1, Ordering::SeqCst);
        let call = async {
            match &self.transport {
                Transport::Stdio(rpc, exit) => match rpc.request(method, params).await {
                    Ok(value) => Ok(value),
                    // The process is gone; say why.
                    Err(_) if rpc.is_closed() => Err(exited(exit.clone()).await),
                    Err(err) => Err(errors::from_rpc(err)),
                },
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
            protocol::with_meta(params, self.capabilities_sent.clone())
        } else {
            params
        };
        self.raw(method, params, timeout).await
    }

    async fn handshake(&mut self, discover_timeout: Duration) -> Result<()> {
        let limit = match self.transport {
            Transport::Stdio(..) => Some(discover_timeout),
            Transport::Http(_) => None,
        };
        let discover = self.raw(
            "server/discover",
            protocol::with_meta(json!({}), self.capabilities_sent.clone()),
            None,
        );
        let answer = match limit {
            Some(limit) => tokio::time::timeout(limit, discover).await.ok(),
            None => Some(discover.await),
        };
        if let Some(result) = errors::discovered(answer)? {
            self.modern = true;
            self.protocol = Some(MODERN.to_string());
            self.capabilities = result["capabilities"].clone();
            self.instructions = result["instructions"].as_str().map(str::to_string);
            self.server_info = result["_meta"][protocol::META_SERVER_INFO].clone();
            return Ok(());
        }
        let init = self
            .raw(
                "initialize",
                json!({
                    "protocolVersion": LEGACY[0],
                    "capabilities": self.capabilities_sent,
                    "clientInfo": protocol::girard_info(),
                }),
                None,
            )
            .await
            .context("The MCP handshake failed")?;
        self.protocol = init["protocolVersion"].as_str().map(str::to_string);
        if let Transport::Http(http) = &self.transport {
            *http.protocol.lock().unwrap_or_else(PoisonError::into_inner) = self.protocol.clone();
        }
        self.notify("notifications/initialized").await;
        self.capabilities = init["capabilities"].clone();
        self.instructions = init["instructions"].as_str().map(str::to_string);
        self.server_info = init["serverInfo"].clone();
        Ok(())
    }

    async fn notify(&self, method: &str) {
        match &self.transport {
            Transport::Stdio(rpc, _) => rpc.notify(method, Value::Null),
            Transport::Http(http) => {
                let _ = http
                    .post(&json!({"jsonrpc": "2.0", "method": method}))
                    .await;
            }
        }
    }

    /// Every tool the server offers.
    pub async fn list_tools(&self) -> Result<Vec<Value>> {
        self.list_all("tools/list", "tools", Some(Duration::from_secs(30)))
            .await
    }

    /// Every item of a paginated list, the `key` of each page `method`
    /// answers, following `nextCursor` for up to [`MAX_PAGES`] pages, each
    /// within `timeout`.
    pub async fn list_all(
        &self,
        method: &str,
        key: &str,
        timeout: Option<Duration>,
    ) -> Result<Vec<Value>> {
        let mut items = Vec::new();
        let mut cursor: Option<String> = None;
        for _ in 0..MAX_PAGES {
            let params = match &cursor {
                Some(c) => json!({ "cursor": c }),
                None => json!({}),
            };
            let page = self.request(method, params, timeout).await?;
            items.extend(page[key].as_array().cloned().unwrap_or_default());
            cursor = page["nextCursor"]
                .as_str()
                .filter(|c| !c.is_empty())
                .map(str::to_string);
            if cursor.is_none() {
                break;
            }
        }
        Ok(items)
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
            Transport::Stdio(rpc, _) => rpc.kill(),
            Transport::Http(http) => http.close().await,
        }
    }
}

impl Drop for Client {
    fn drop(&mut self) {
        if let Transport::Stdio(rpc, _) = &self.transport {
            rpc.kill();
        }
    }
}

/// Answers a stdio server's requests until it exits, then says why it did
/// on `exit`.
async fn answer_stdio(
    rpc: Arc<RpcClient>,
    mut incoming: tokio::sync::mpsc::UnboundedReceiver<Incoming>,
    handler: Handler,
    exit: watch::Sender<Option<String>>,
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
            Incoming::Closed { code, stderr, .. } => {
                exit.send_replace(Some(exit_reason(code, &stderr)));
                return;
            }
        }
    }
    exit.send_replace(Some("Exited".into()));
}

/// `Exited (code): <last line of stderr>`.
fn exit_reason(code: Option<i32>, stderr: &str) -> String {
    let what = match code {
        Some(code) => format!("Exited ({code})"),
        None => "Exited".to_string(),
    };
    match stderr.lines().rev().map(str::trim).find(|l| !l.is_empty()) {
        Some(line) => format!("{what}: {line}"),
        None => what,
    }
}

/// Why a stdio server stopped talking, once its process has said.
async fn exited(mut exit: watch::Receiver<Option<String>>) -> anyhow::Error {
    match tokio::time::timeout(Duration::from_secs(5), exit.wait_for(Option::is_some)).await {
        Ok(Ok(reason)) => Unreachable(reason.as_deref().unwrap_or("Exited").to_string()).into(),
        _ => Unreachable("The server stopped answering".into()).into(),
    }
}

fn http_client() -> &'static reqwest::Client {
    static CLIENT: std::sync::OnceLock<reqwest::Client> = std::sync::OnceLock::new();
    CLIENT.get_or_init(agent_core::http::streaming_client)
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
        let response = self.with_headers(req).send().await.map_err(|e| {
            let cause = anyhow::Error::from(e);
            Unreachable(format!("Couldn't connect: {}", cause.root_cause()))
        })?;
        let status = response.status().as_u16();
        if matches!(status, 401 | 403) {
            return Err(NeedsAuth { status }.into());
        }
        if !response.status().is_success() {
            let body = response.text().await.unwrap_or_default();
            return Err(HttpStatus { status, body }.into());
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
            return errors::outcome(
                &msg.ok_or_else(|| anyhow!("The server didn't answer {method}"))?,
            );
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
                    return errors::outcome(&msg);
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
