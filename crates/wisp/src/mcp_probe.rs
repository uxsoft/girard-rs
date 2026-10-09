//! Starts an MCP server the way a harness would and lists its tools, so an
//! agent can tell whether it works. Secret values never appear in the
//! report: every string in it has them replaced by `[secret NAME]`.

use std::collections::VecDeque;
use std::path::Path;
use std::process::Stdio;
use std::time::Duration;

use agent_core::{McpServer, McpTransport};
use anyhow::{Context as _, Result, anyhow, bail};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt as _, AsyncReadExt as _, AsyncWriteExt as _, BufReader};

/// How long the whole probe may take.
const TIMEOUT: Duration = Duration::from_secs(30);
/// How much of the server's error output the report keeps, in bytes.
const STDERR_TAIL_BYTES: usize = 4096;
const MAX_TOOLS: usize = 200;
const MAX_DESCRIPTION_CHARS: usize = 300;
const PROTOCOL_VERSION: &str = "2025-06-18";

/// Runs `initialize` and `tools/list` against `server`, a stdio one started
/// in `cwd`. Must run within the tokio runtime.
pub async fn probe(server: &McpServer, cwd: &Path) -> Value {
    let stderr = std::sync::Arc::new(std::sync::Mutex::new(Tail::default()));
    let outcome = tokio::time::timeout(TIMEOUT, async {
        match &server.transport {
            McpTransport::Stdio { command, args, env } => {
                stdio(command, args, env, cwd, stderr.clone()).await
            }
            McpTransport::Http { url, headers } => http(url, headers).await,
        }
    })
    .await
    .unwrap_or_else(|_| Err(anyhow!("No answer within {} seconds.", TIMEOUT.as_secs())));
    let tail = stderr.lock().map(|t| t.text()).unwrap_or_default();
    let mut report = match outcome {
        Ok((init, tools)) => json!({
            "ok": true,
            "protocol_version": init.get("protocolVersion"),
            "server_info": init.get("serverInfo"),
            "tools": tool_summaries(&tools),
        }),
        Err(err) => json!({ "ok": false, "error": format!("{err:#}") }),
    };
    if !tail.trim().is_empty() {
        report["stderr_tail"] = tail.into();
    }
    redact(&mut report, server.values());
    report
}

fn tool_summaries(list: &Value) -> Value {
    let tools = list["tools"].as_array().cloned().unwrap_or_default();
    let mut out: Vec<Value> = tools
        .iter()
        .take(MAX_TOOLS)
        .map(|t| {
            json!({
                "name": t["name"],
                "description": crate::peers::excerpt(
                    t["description"].as_str().unwrap_or_default(),
                    MAX_DESCRIPTION_CHARS,
                ),
            })
        })
        .collect();
    if tools.len() > MAX_TOOLS {
        out.push(json!({ "more": tools.len() - MAX_TOOLS }));
    }
    Value::Array(out)
}

fn request(id: u64, method: &str, params: Value) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params })
}

fn initialize() -> Value {
    request(
        1,
        "initialize",
        json!({
            "protocolVersion": PROTOCOL_VERSION,
            "capabilities": {},
            "clientInfo": { "name": "wisp", "version": env!("CARGO_PKG_VERSION") },
        }),
    )
}

fn initialized() -> Value {
    json!({ "jsonrpc": "2.0", "method": "notifications/initialized" })
}

/// The result of reply `message`, or its error.
fn result_of(message: Value) -> Result<Value> {
    if let Some(err) = message.get("error") {
        bail!(
            "The server answered with an error: {}",
            err.get("message")
                .and_then(Value::as_str)
                .map_or_else(|| err.to_string(), str::to_string)
        );
    }
    Ok(message.get("result").cloned().unwrap_or(Value::Null))
}

/// The end of a server's error output.
#[derive(Default)]
struct Tail(VecDeque<u8>);

impl Tail {
    fn push(&mut self, bytes: &[u8]) {
        self.0.extend(bytes);
        let extra = self.0.len().saturating_sub(STDERR_TAIL_BYTES);
        self.0.drain(..extra);
    }

    fn text(&self) -> String {
        let bytes: Vec<u8> = self.0.iter().copied().collect();
        String::from_utf8_lossy(&bytes).into_owned()
    }
}

async fn stdio(
    command: &str,
    args: &[String],
    env: &[(String, String)],
    cwd: &Path,
    stderr_tail: std::sync::Arc<std::sync::Mutex<Tail>>,
) -> Result<(Value, Value)> {
    let mut child = tokio::process::Command::new(command)
        .args(args)
        .envs(env.iter().map(|(k, v)| (k, v)))
        .current_dir(cwd)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .with_context(|| format!("Couldn't start {command}"))?;
    let mut stdin = child.stdin.take().context("no stdin")?;
    let mut stdout = BufReader::new(child.stdout.take().context("no stdout")?).lines();
    let mut stderr = child.stderr.take().context("no stderr")?;
    tokio::spawn(async move {
        let mut buf = [0u8; 1024];
        while let Ok(n) = stderr.read(&mut buf).await {
            if n == 0 {
                break;
            }
            if let Ok(mut tail) = stderr_tail.lock() {
                tail.push(&buf[..n]);
            }
        }
    });
    let mut send = async |message: Value| -> Result<()> {
        let mut line = serde_json::to_vec(&message)?;
        line.push(b'\n');
        stdin
            .write_all(&line)
            .await
            .context("The server closed its input")
    };
    send(initialize()).await?;
    let init = reply(&mut stdout, 1, &mut child).await?;
    send(initialized()).await?;
    send(request(2, "tools/list", json!({}))).await?;
    let tools = reply(&mut stdout, 2, &mut child).await?;
    Ok((init, tools))
}

/// Reads stdout lines until the reply to `id`, skipping notifications,
/// requests and anything that isn't JSON.
async fn reply(
    stdout: &mut tokio::io::Lines<BufReader<tokio::process::ChildStdout>>,
    id: u64,
    child: &mut tokio::process::Child,
) -> Result<Value> {
    loop {
        let Some(line) = stdout.next_line().await? else {
            let status = tokio::time::timeout(Duration::from_secs(2), child.wait())
                .await
                .ok()
                .and_then(Result::ok);
            return Err(match status {
                Some(status) => anyhow!("The server exited ({status}) before answering."),
                None => anyhow!("The server closed its output before answering."),
            });
        };
        let Ok(message) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        if message.get("id").and_then(Value::as_u64) == Some(id) && message.get("method").is_none()
        {
            return result_of(message);
        }
    }
}

async fn http(url: &str, headers: &[(String, String)]) -> Result<(Value, Value)> {
    let client = reqwest::Client::builder()
        .user_agent(concat!("wisp/", env!("CARGO_PKG_VERSION")))
        .build()?;
    let mut session: Option<String> = None;
    let mut post = async |message: Value| -> Result<Option<Value>> {
        let id = message.get("id").and_then(Value::as_u64);
        let mut req = client
            .post(url)
            .header("Accept", "application/json, text/event-stream")
            .json(&message);
        for (name, value) in headers {
            req = req.header(name, value);
        }
        if let Some(session) = &session {
            req = req.header("Mcp-Session-Id", session);
        }
        let resp = req.send().await.context("Couldn't reach the server")?;
        if let Some(id) = resp
            .headers()
            .get("mcp-session-id")
            .and_then(|v| v.to_str().ok())
        {
            session = Some(id.to_string());
        }
        let status = resp.status();
        let event_stream = resp
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .is_some_and(|t| t.starts_with("text/event-stream"));
        let body = resp.text().await.unwrap_or_default();
        if !status.is_success() {
            bail!(
                "The server answered HTTP {status}: {}",
                crate::peers::excerpt(&body, 500)
            );
        }
        let Some(id) = id else { return Ok(None) };
        let message = if event_stream {
            sse_reply(&body, id)
        } else {
            serde_json::from_str::<Value>(&body)
                .ok()
                .and_then(|v| match v {
                    Value::Array(batch) => batch
                        .into_iter()
                        .find(|m| m.get("id").and_then(Value::as_u64) == Some(id)),
                    v => Some(v),
                })
        };
        let message = message.ok_or_else(|| {
            anyhow!(
                "The server's answer isn't JSON-RPC: {}",
                crate::peers::excerpt(&body, 500)
            )
        })?;
        result_of(message).map(Some)
    };
    let init = post(initialize()).await?.unwrap_or_default();
    post(initialized()).await?;
    let tools = post(request(2, "tools/list", json!({})))
        .await?
        .unwrap_or_default();
    Ok((init, tools))
}

/// The JSON-RPC message answering `id` in a server-sent event stream.
fn sse_reply(body: &str, id: u64) -> Option<Value> {
    let mut data = String::new();
    let mut found = None;
    let mut flush = |data: &mut String| {
        if let Ok(message) = serde_json::from_str::<Value>(data)
            && message.get("id").and_then(Value::as_u64) == Some(id)
            && found.is_none()
        {
            found = Some(message);
        }
        data.clear();
    };
    for line in body.lines() {
        if let Some(rest) = line.strip_prefix("data:") {
            if !data.is_empty() {
                data.push('\n');
            }
            data.push_str(rest.strip_prefix(' ').unwrap_or(rest));
        } else if line.trim().is_empty() {
            flush(&mut data);
        }
    }
    flush(&mut data);
    found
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

#[cfg(test)]
mod tests {
    use super::*;

    fn stdio_server(script: &str, env: &[(&str, &str)]) -> McpServer {
        McpServer {
            name: "fake".into(),
            transport: McpTransport::Stdio {
                command: "sh".into(),
                args: vec!["-c".into(), script.into()],
                env: env
                    .iter()
                    .map(|(k, v)| (k.to_string(), v.to_string()))
                    .collect(),
            },
            tool_timeout_secs: None,
        }
    }

    #[tokio::test]
    async fn lists_the_tools_of_a_stdio_server() {
        let script = r#"
read line
echo 'not json, a log line'
echo '{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":"2025-06-18","serverInfo":{"name":"fake","version":"1"},"capabilities":{"tools":{}}}}'
read line
read line
echo '{"jsonrpc":"2.0","method":"notifications/message","params":{}}'
echo '{"jsonrpc":"2.0","id":2,"result":{"tools":[{"name":"search","description":"Searches with key '"$TOKEN"'"}]}}'
"#;
        let server = stdio_server(script, &[("TOKEN", "sk-live-123456")]);
        let report = probe(&server, &std::env::temp_dir()).await;
        assert_eq!(report["ok"], true, "{report}");
        assert_eq!(report["server_info"]["name"], "fake");
        assert_eq!(report["tools"][0]["name"], "search");
        assert_eq!(
            report["tools"][0]["description"],
            "Searches with key [secret TOKEN]"
        );
    }

    #[tokio::test]
    async fn reports_failures_with_hidden_secrets() {
        let script = r#"echo "auth failed for token $TOKEN" >&2; exit 3"#;
        let server = stdio_server(script, &[("TOKEN", "sk-live-123456")]);
        let report = probe(&server, &std::env::temp_dir()).await;
        assert_eq!(report["ok"], false);
        let text = report.to_string();
        assert!(!text.contains("sk-live-123456"), "{text}");
        assert!(
            report["stderr_tail"]
                .as_str()
                .unwrap()
                .contains("auth failed for token [secret TOKEN]"),
            "{report}"
        );
        assert!(
            report["error"]
                .as_str()
                .unwrap()
                .contains("before answering")
        );

        let missing = McpServer {
            transport: McpTransport::Stdio {
                command: "/nonexistent/wisp-test-server".into(),
                args: Vec::new(),
                env: Vec::new(),
            },
            ..stdio_server("", &[])
        };
        let report = probe(&missing, &std::env::temp_dir()).await;
        assert!(report["error"].as_str().unwrap().contains("Couldn't start"));
    }

    #[tokio::test]
    async fn talks_to_an_http_server_with_sessions_and_event_streams() {
        use axum::{Router, http::HeaderMap, routing::post};
        async fn handle(headers: HeaderMap, body: String) -> axum::response::Response {
            use axum::response::IntoResponse as _;
            let message: Value = serde_json::from_str(&body).unwrap();
            if headers.get("authorization").and_then(|v| v.to_str().ok())
                != Some("Bearer tok-abcdefgh")
            {
                return (
                    axum::http::StatusCode::UNAUTHORIZED,
                    "bad token tok-abcdefgh",
                )
                    .into_response();
            }
            match message["method"].as_str() {
                Some("initialize") => (
                    [("mcp-session-id", "s-1")],
                    axum::Json(json!({"jsonrpc":"2.0","id":1,"result":{
                        "protocolVersion":"2025-06-18","serverInfo":{"name":"remote"}}})),
                )
                    .into_response(),
                Some("tools/list") => {
                    assert_eq!(headers.get("mcp-session-id").unwrap(), "s-1");
                    (
                        [("content-type", "text/event-stream")],
                        "event: message\ndata: {\"jsonrpc\":\"2.0\",\"id\":2,\"result\":\
{\"tools\":[{\"name\":\"fetch\"}]}}\n\n",
                    )
                        .into_response()
                }
                _ => axum::http::StatusCode::ACCEPTED.into_response(),
            }
        }
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            axum::serve(listener, Router::new().route("/mcp", post(handle)))
                .await
                .ok();
        });
        let server = |token: &str| McpServer {
            name: "remote".into(),
            transport: McpTransport::Http {
                url: format!("http://{addr}/mcp"),
                headers: vec![("Authorization".into(), format!("Bearer {token}"))],
            },
            tool_timeout_secs: None,
        };
        let report = probe(&server("tok-abcdefgh"), Path::new("/")).await;
        assert_eq!(report["ok"], true, "{report}");
        assert_eq!(report["tools"][0]["name"], "fetch");

        let report = probe(&server("tok-wrong-one"), Path::new("/")).await;
        assert_eq!(report["ok"], false);
        assert!(report["error"].as_str().unwrap().contains("401"));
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

    #[test]
    fn finds_the_reply_in_an_event_stream() {
        let body = "data: {\"jsonrpc\":\"2.0\",\"method\":\"x\"}\n\n\
data: {\"jsonrpc\":\"2.0\",\n\
data: \"id\":2,\"result\":{}}\n\n";
        assert_eq!(sse_reply(body, 2).unwrap()["id"], 2);
        assert!(sse_reply(body, 3).is_none());
    }
}
