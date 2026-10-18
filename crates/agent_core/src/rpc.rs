//! Newline-delimited JSON-RPC 2.0 over a child process's stdio, as spoken by
//! `codex app-server` and ACP agents (`copilot --acp --stdio`).
//!
//! Must be created inside a tokio runtime.

use std::{
    collections::HashMap,
    sync::{
        Arc, Mutex, PoisonError,
        atomic::{AtomicU64, Ordering},
    },
};

use anyhow::{Context as _, Result, anyhow};
use serde_json::{Value, json};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    process::{Child, Command},
    sync::{mpsc, oneshot},
};

/// A message the agent sent us unprompted.
#[derive(Debug, Clone)]
pub enum Incoming {
    Notification {
        method: String,
        params: Value,
    },
    /// Must be answered with [`RpcClient::respond`] or [`RpcClient::respond_error`].
    Request {
        id: Value,
        method: String,
        params: Value,
    },
    /// The process exited (stdout closed). Carries the tail of stderr.
    Closed {
        code: Option<i32>,
        stderr: String,
    },
}

#[derive(Default)]
struct PendingRequests {
    closed: bool,
    requests: HashMap<u64, oneshot::Sender<Result<Value>>>,
}

type Pending = Arc<Mutex<PendingRequests>>;

fn close_pending(pending: &Pending) {
    let mut pending = pending.lock().unwrap_or_else(PoisonError::into_inner);
    pending.closed = true;
    for (_, tx) in pending.requests.drain() {
        let _ = tx.send(Err(anyhow!("the agent process exited")));
    }
}

pub struct RpcClient {
    out: mpsc::UnboundedSender<String>,
    pending: Pending,
    next_id: AtomicU64,
    child: Arc<Mutex<Option<Child>>>,
}

impl RpcClient {
    /// Spawns `cmd` (stdio is configured here) and starts the reader/writer
    /// tasks. Incoming notifications and requests arrive on the receiver.
    pub fn spawn(mut cmd: Command) -> Result<(Arc<Self>, mpsc::UnboundedReceiver<Incoming>)> {
        cmd.stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .kill_on_drop(true);
        let mut child = cmd.spawn().context("could not start the agent process")?;
        let mut stdin = child.stdin.take().context("no stdin")?;
        let stdout = child.stdout.take().context("no stdout")?;
        let stderr = child.stderr.take().context("no stderr")?;

        let (out_tx, mut out_rx) = mpsc::unbounded_channel::<String>();
        let (in_tx, in_rx) = mpsc::unbounded_channel();
        let pending: Pending = Arc::default();

        let writer_pending = pending.clone();
        tokio::spawn(async move {
            while let Some(line) = out_rx.recv().await {
                tracing::trace!(target: "rpc", bytes = line.len(), "sending RPC message");
                if stdin.write_all(line.as_bytes()).await.is_err()
                    || stdin.write_all(b"\n").await.is_err()
                    || stdin.flush().await.is_err()
                {
                    close_pending(&writer_pending);
                    break;
                }
            }
        });

        let stderr_tail = Arc::new(Mutex::new(String::new()));
        let tail = stderr_tail.clone();
        tokio::spawn(async move {
            let mut lines = BufReader::new(stderr).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                tracing::debug!(target: "rpc", "stderr: {line}");
                let mut t = tail.lock().unwrap_or_else(PoisonError::into_inner);
                t.push_str(&line);
                t.push('\n');
                if t.len() > 4000 {
                    let cut = t.len() - 4000;
                    let cut = (cut..t.len()).find(|i| t.is_char_boundary(*i)).unwrap_or(0);
                    t.drain(..cut);
                }
            }
        });

        let child = Arc::new(Mutex::new(Some(child)));
        let reader_child = child.clone();
        let reader_pending = pending.clone();
        tokio::spawn(async move {
            let mut lines = BufReader::new(stdout).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                tracing::trace!(target: "rpc", bytes = line.len(), "received RPC message");
                let Ok(msg) = serde_json::from_str::<Value>(&line) else {
                    continue;
                };
                let method = msg["method"].as_str().map(str::to_string);
                let id = msg.get("id").filter(|v| !v.is_null()).cloned();
                match (method, id) {
                    (Some(method), Some(id)) => {
                        let params = msg.get("params").cloned().unwrap_or(Value::Null);
                        let _ = in_tx.send(Incoming::Request { id, method, params });
                    }
                    (Some(method), None) => {
                        let params = msg.get("params").cloned().unwrap_or(Value::Null);
                        let _ = in_tx.send(Incoming::Notification { method, params });
                    }
                    (None, Some(id)) => {
                        let Some(id) = id.as_u64() else { continue };
                        let Some(tx) = reader_pending
                            .lock()
                            .unwrap_or_else(PoisonError::into_inner)
                            .requests
                            .remove(&id)
                        else {
                            continue;
                        };
                        let result = match msg.get("error").filter(|e| !e.is_null()) {
                            Some(err) => Err(anyhow!(
                                "{}",
                                err["message"]
                                    .as_str()
                                    .map(str::to_string)
                                    .unwrap_or_else(|| err.to_string())
                            )),
                            None => Ok(msg.get("result").cloned().unwrap_or(Value::Null)),
                        };
                        let _ = tx.send(result);
                    }
                    (None, None) => {}
                }
            }
            // Fail anything still waiting.
            close_pending(&reader_pending);
            let child = reader_child
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .take();
            let code = match child {
                Some(mut child) => {
                    match tokio::time::timeout(std::time::Duration::from_secs(3), child.wait())
                        .await
                    {
                        Ok(Ok(status)) => status.code(),
                        _ => {
                            let _ = child.start_kill();
                            None
                        }
                    }
                }
                None => None,
            };
            // Give the stderr reader a moment to drain.
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
            let stderr = stderr_tail
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .clone();
            let _ = in_tx.send(Incoming::Closed { code, stderr });
        });

        Ok((
            Arc::new(Self {
                out: out_tx,
                pending,
                next_id: AtomicU64::new(1),
                child,
            }),
            in_rx,
        ))
    }

    fn send(&self, msg: Value) {
        let _ = self.out.send(msg.to_string());
    }

    /// Sends a request and waits for its result.
    pub async fn request(&self, method: &str, params: Value) -> Result<Value> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = oneshot::channel();
        {
            // Registration and closure share one lock: no request can be inserted
            // after the reader has drained pending requests on shutdown.
            let mut pending = self.pending.lock().unwrap_or_else(PoisonError::into_inner);
            if pending.closed {
                return Err(anyhow!("the agent process exited"));
            }
            pending.requests.insert(id, tx);
        }
        let msg = json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params});
        if self.out.send(msg.to_string()).is_err() {
            close_pending(&self.pending);
        }
        rx.await
            .map_err(|_| anyhow!("the agent process exited"))?
            .with_context(|| format!("{method} failed"))
    }

    /// Sends a request whose result we don't wait for.
    pub fn request_detached(self: &Arc<Self>, method: &str, params: Value) {
        let this = self.clone();
        let method = method.to_string();
        tokio::spawn(async move {
            if let Err(e) = this.request(&method, params).await {
                tracing::warn!("{e:#}");
            }
        });
    }

    /// Sends a notification; `Value::Null` sends it without `params`.
    pub fn notify(&self, method: &str, params: Value) {
        let mut msg = json!({"jsonrpc": "2.0", "method": method});
        if !params.is_null() {
            msg["params"] = params;
        }
        self.send(msg);
    }

    pub fn respond(&self, id: Value, result: Value) {
        self.send(json!({"jsonrpc": "2.0", "id": id, "result": result}));
    }

    pub fn respond_error(&self, id: Value, code: i64, message: &str) {
        self.send(json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": message}}));
    }

    /// Whether the process has stopped talking: requests fail from now on.
    pub fn is_closed(&self) -> bool {
        self.pending
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .closed
    }

    pub fn kill(&self) {
        if let Some(child) = self
            .child
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .as_mut()
        {
            let _ = child.start_kill();
        }
    }
}

impl Drop for RpcClient {
    fn drop(&mut self) {
        self.kill();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn round_trips_requests_and_notifications() {
        // A tiny echo "server": answers request id 1 and emits a notification.
        let script = r#"read line; echo '{"method":"note","params":{"x":1}}'; echo '{"id":1,"result":{"ok":true}}'; echo '{"id":7,"method":"ask","params":{}}'; read line; echo "$line" >&2"#;
        let mut cmd = Command::new("sh");
        cmd.arg("-c").arg(script);
        let (client, mut rx) = RpcClient::spawn(cmd).unwrap();
        let result = client.request("ping", json!({})).await.unwrap();
        assert_eq!(result, json!({"ok": true}));
        match rx.recv().await.unwrap() {
            Incoming::Notification { method, params } => {
                assert_eq!(method, "note");
                assert_eq!(params["x"], 1);
            }
            other => panic!("{other:?}"),
        }
        match rx.recv().await.unwrap() {
            Incoming::Request { id, method, .. } => {
                assert_eq!(method, "ask");
                client.respond(id, json!({"answer": 42}));
            }
            other => panic!("{other:?}"),
        }
        match rx.recv().await.unwrap() {
            Incoming::Closed { code, stderr } => {
                assert_eq!(code, Some(0));
                assert!(stderr.contains("\"answer\":42"));
            }
            other => panic!("{other:?}"),
        }
    }
    #[tokio::test]
    async fn requests_after_exit_fail_instead_of_hanging() {
        let mut cmd = Command::new("sh");
        cmd.args(["-c", "exit 0"]);
        let (client, mut incoming) = RpcClient::spawn(cmd).unwrap();
        assert!(matches!(
            incoming.recv().await,
            Some(Incoming::Closed { .. })
        ));
        let result = tokio::time::timeout(
            std::time::Duration::from_millis(500),
            client.request("late", json!({})),
        )
        .await
        .expect("request after exit must not hang");
        assert!(result.is_err());
    }
}
