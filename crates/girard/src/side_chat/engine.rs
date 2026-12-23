//! How a side chat reaches its model: the gateway's chat route, streamed,
//! or a tool-less Claude Code for the Claude subscription. Neither can
//! touch a file.

use agent_core::Event;
use anyhow::{Context as _, Result, bail};
use futures::{StreamExt as _, channel::mpsc};
use serde_json::{Value, json};

use super::Turn;

/// What the model is told it is.
pub const SYSTEM_PROMPT: &str = "You are a side conversation inside Girard, an app where the \
user runs coding agents. You have no tools and no access to files, the shell or the web: \
answer from what you know and from what the user tells you. The agent in the user's session \
never sees this conversation. Be concise and direct; use Markdown where it helps.";

/// Something the model streamed back.
#[derive(Debug, PartialEq)]
pub enum Delta {
    Text(String),
    /// The answer is complete.
    Done,
    Failed(String),
    /// Claude Code's process ended, for this reason. Only a failure if an
    /// answer was being written.
    Ended(String),
}

/// The system prompt with the session snapshot and the summary so far.
pub fn system_text(digest: Option<&str>, summary: Option<&str>) -> String {
    let mut out = SYSTEM_PROMPT.to_string();
    if let Some(digest) = digest.filter(|d| !d.trim().is_empty()) {
        out.push_str(
            "\n\nThe user is asking about this session with a coding agent, as it stood \
             when they opened this side chat:\n<session>\n",
        );
        out.push_str(digest);
        out.push_str("\n</session>");
    }
    if let Some(summary) = summary {
        out.push_str("\n\nEarlier in this side conversation (summarised):\n");
        out.push_str(summary);
    }
    out
}

/// OpenAI-style chat messages for a request.
pub fn messages(system: &str, turns: &[Turn]) -> Vec<Value> {
    std::iter::once(json!({"role": "system", "content": system}))
        .chain(turns.iter().map(|t| {
            json!({
                "role": if t.user { "user" } else { "assistant" },
                "content": t.text,
            })
        }))
        .collect()
}

/// Streams an answer from the gateway's chat route. Dropping the returned
/// guard stops the request.
pub fn stream_gateway(
    base_url: String,
    api_key: String,
    model: String,
    messages: Vec<Value>,
) -> (mpsc::UnboundedReceiver<Delta>, Abort) {
    let (tx, rx) = mpsc::unbounded();
    let task = crate::runtime::rt().spawn(async move {
        let result = gateway_turn(&base_url, &api_key, &model, messages, &tx).await;
        let _ = tx.unbounded_send(match result {
            Ok(()) => Delta::Done,
            Err(e) => Delta::Failed(format!("{e:#}")),
        });
    });
    (rx, Abort(task.abort_handle()))
}

/// Aborts its tokio task when dropped.
pub struct Abort(tokio::task::AbortHandle);

impl Drop for Abort {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// Who started a request, for providers that bill the two apart.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Initiator {
    /// The user's own question.
    User,
    /// Girard's own housekeeping, such as the rolling summary.
    Agent,
}

fn post(
    base_url: &str,
    api_key: &str,
    initiator: Initiator,
    body: &Value,
) -> reqwest::RequestBuilder {
    let initiator = match initiator {
        Initiator::User => "user",
        Initiator::Agent => "agent",
    };
    agent_core::http::streaming_client()
        .post(format!("{base_url}/chat/completions"))
        .bearer_auth(api_key)
        .header(agent_core::gateway_headers::INITIATOR, initiator)
        .json(body)
}

async fn gateway_turn(
    base_url: &str,
    api_key: &str,
    model: &str,
    messages: Vec<Value>,
    tx: &mpsc::UnboundedSender<Delta>,
) -> Result<()> {
    let body = json!({"model": model, "messages": messages, "stream": true});
    let resp = post(base_url, api_key, Initiator::User, &body)
        .send()
        .await?;
    let status = resp.status();
    if !status.is_success() {
        let text = resp.text().await.unwrap_or_default();
        bail!("{status}: {}", crate::text::truncate(&text, 300));
    }
    let mut events = agent_core::sse::Events::default();
    let mut body = resp.bytes_stream();
    let handle = |data: String| -> bool {
        if data.trim() == "[DONE]" {
            return true;
        }
        if let Ok(v) = serde_json::from_str::<Value>(&data)
            && let Some(text) = v["choices"][0]["delta"]["content"].as_str()
            && !text.is_empty()
        {
            let _ = tx.unbounded_send(Delta::Text(text.to_string()));
        }
        false
    };
    while let Some(chunk) = body.next().await {
        for data in events.push(&chunk?) {
            if handle(data) {
                return Ok(());
            }
        }
    }
    if let Some(data) = events.finish() {
        handle(data);
    }
    Ok(())
}

/// One whole answer from the gateway, for the rolling summary.
pub async fn complete_gateway(
    base_url: &str,
    api_key: &str,
    model: &str,
    prompt: String,
) -> Result<String> {
    let body = json!({
        "model": model,
        "messages": [{"role": "user", "content": prompt}],
    });
    let resp = post(base_url, api_key, Initiator::Agent, &body)
        .send()
        .await?;
    let status = resp.status();
    let text = resp.text().await?;
    if !status.is_success() {
        bail!("{status}: {}", crate::text::truncate(&text, 300));
    }
    let v: Value = serde_json::from_str(&text).context("reading the summary")?;
    let content = v["choices"][0]["message"]["content"]
        .as_str()
        .unwrap_or_default()
        .trim()
        .to_string();
    if content.is_empty() {
        bail!("the summary came back empty");
    }
    Ok(content)
}

/// The arguments that keep Claude Code to talk: no built-in tools, no MCP
/// servers, nothing saved, and its own system prompt.
pub fn claude_args(system: &str) -> Vec<String> {
    vec![
        "--tools".into(),
        String::new(),
        "--strict-mcp-config".into(),
        "--no-session-persistence".into(),
        "--system-prompt".into(),
        system.into(),
    ]
}

/// A tool-less Claude Code holding one side chat's conversation. Its folder
/// is empty and goes with it; the process is killed when this drops.
pub struct ClaudeChat {
    process: claude_harness::ClaudeProcess,
    _dir: tempfile::TempDir,
    /// Claude Code's settings file, beside the empty folder, not in it.
    _runtime: tempfile::TempDir,
}

impl ClaudeChat {
    /// Starts Claude Code on `model` with `system` as its whole prompt.
    pub fn start(
        model: &str,
        system: &str,
        env: &[(String, String)],
    ) -> Result<(Self, mpsc::UnboundedReceiver<Event>)> {
        let dir = tempfile::Builder::new()
            .prefix("girard-side-chat-")
            .tempdir()
            .context("making the side chat's empty folder")?;
        let runtime = tempfile::Builder::new()
            .prefix("girard-side-chat-run-")
            .tempdir()
            .context("making the side chat's runtime folder")?;
        let claude_path = agent_core::HarnessKind::ClaudeCode.locate()?;
        let opts = claude_harness::SpawnOptions {
            claude_path,
            cwd: dir.path().to_path_buf(),
            model: Some(model.to_string()),
            mode: claude_harness::PermissionMode::Plan,
            resume: None,
            endpoint: None,
            settings_env: env.iter().cloned().collect(),
            runtime_dir: runtime.path().to_path_buf(),
            mcp_servers: Vec::new(),
            extra_args: claude_args(system),
            tags: Vec::new(),
            container: None,
            auto_by_girard: false,
        };
        let _guard = crate::runtime::rt().enter();
        let (process, events) = claude_harness::ClaudeProcess::spawn(opts)?;
        Ok((
            Self {
                process,
                _dir: dir,
                _runtime: runtime,
            },
            events,
        ))
    }

    pub fn send(&self, text: &str) {
        self.process.send_user_message(text, &[]);
    }

    pub fn interrupt(&self) {
        self.process.interrupt();
    }

    pub fn ended(&self) -> bool {
        self.process.ended()
    }
}

impl Drop for ClaudeChat {
    fn drop(&mut self) {
        self.process.kill();
    }
}

/// A Claude Code event, as a side chat sees it.
pub fn claude_delta(event: Event) -> Option<Delta> {
    match event {
        Event::TextDelta {
            parent_tool_use_id: None,
            text,
        } => Some(Delta::Text(text)),
        Event::Result(info) if info.is_error => Some(Delta::Failed(
            info.result
                .unwrap_or_else(|| "Claude Code couldn't answer.".into()),
        )),
        Event::Result(_) => Some(Delta::Done),
        Event::Exited { code, .. } => Some(Delta::Ended(format!(
            "Claude Code stopped{}.",
            code.map(|c| format!(" (exit {c})")).unwrap_or_default()
        ))),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn claude_runs_without_tools_mcp_or_saving() {
        let args = claude_args("be brief");
        let pos = args.iter().position(|a| a == "--tools").unwrap();
        assert_eq!(args[pos + 1], "");
        assert!(args.contains(&"--strict-mcp-config".to_string()));
        assert!(args.contains(&"--no-session-persistence".to_string()));
        assert!(!args.iter().any(|a| a == "--mcp-config"));
        let pos = args.iter().position(|a| a == "--system-prompt").unwrap();
        assert_eq!(args[pos + 1], "be brief");
    }

    #[test]
    fn the_snapshot_and_summary_go_in_the_system_prompt() {
        let s = system_text(Some("User: hi"), Some("They asked about jitter."));
        assert!(s.starts_with(SYSTEM_PROMPT));
        assert!(s.contains("<session>\nUser: hi\n</session>"));
        assert!(s.ends_with("They asked about jitter."));
        assert_eq!(system_text(Some("  "), None), SYSTEM_PROMPT);
        let m = messages(
            "sys",
            &[
                Turn {
                    user: true,
                    text: "q".into(),
                },
                Turn {
                    user: false,
                    text: "a".into(),
                },
            ],
        );
        assert_eq!(m[0]["role"], "system");
        assert_eq!(m[1]["role"], "user");
        assert_eq!(m[2]["role"], "assistant");
    }

    /// A gateway stand-in answering one request with `body` as an event
    /// stream (or `status` and `body`).
    async fn fake(status: u16, body: &'static str) -> String {
        use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.unwrap();
            let mut buf = vec![0u8; 65536];
            let _ = sock.read(&mut buf).await;
            let resp = format!(
                "HTTP/1.1 {status} X\r\ncontent-type: text/event-stream\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                body.len()
            );
            sock.write_all(resp.as_bytes()).await.unwrap();
            let _ = sock.shutdown().await;
        });
        format!("http://{addr}")
    }

    async fn collect(base: String) -> Vec<Delta> {
        let (rx, _abort) = stream_gateway(base, "k".into(), "m".into(), Vec::new());
        rx.collect().await
    }

    #[test]
    fn streams_text_from_the_gateway() {
        crate::runtime::rt().block_on(async {
            let base = fake(
                200,
                "data: {\"choices\":[{\"delta\":{\"content\":\"Hel\"}}]}\n\n\
                 data: {\"choices\":[{\"delta\":{\"content\":\"lo\"}}]}\n\n\
                 data: [DONE]\n\n",
            )
            .await;
            assert_eq!(
                collect(base).await,
                vec![
                    Delta::Text("Hel".into()),
                    Delta::Text("lo".into()),
                    Delta::Done
                ]
            );
        });
    }

    #[test]
    fn reports_a_refused_request() {
        crate::runtime::rt().block_on(async {
            let base = fake(401, "no key").await;
            let out = collect(base).await;
            assert!(
                matches!(&out[..], [Delta::Failed(e)] if e.contains("401") && e.contains("no key")),
                "{out:?}"
            );
        });
    }
}
