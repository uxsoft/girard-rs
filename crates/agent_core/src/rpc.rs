//! Newline-delimited JSON-RPC 2.0 over a child process's stdio, as spoken by
//! `codex app-server` and ACP agents (`copilot --acp --stdio`).
//!
//! Must be created inside a tokio runtime.

use std::{
    collections::HashMap,
    sync::{
        Arc, Mutex, PoisonError,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
};

use crate::container::{ContainerExec, ExecGuard};
use crate::process_tree::Isolation;
use crate::{AgentProcess, Attachment, Event, PermissionDecision};
use anyhow::{Context as _, Result, anyhow};
use serde_json::{Value, json};

use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    process::{Child, Command},
    sync::{mpsc, oneshot},
};

/// An error response to one of our requests. It shows as its message; the
/// `data` is there for callers that tell errors apart (find it in the
/// error's [`chain`](anyhow::Error::chain)).
#[derive(Debug, Clone)]
pub struct RpcError {
    pub code: i64,
    pub message: String,
    pub data: Value,
}

impl RpcError {
    fn of(err: &Value) -> Self {
        Self {
            code: err["code"].as_i64().unwrap_or_default(),
            message: err["message"]
                .as_str()
                .map(str::to_string)
                .unwrap_or_else(|| err.to_string()),
            data: err.get("data").cloned().unwrap_or(Value::Null),
        }
    }

    /// The `RpcError` behind `e`, if a request failed with one.
    pub fn find(e: &anyhow::Error) -> Option<&Self> {
        e.chain().find_map(|c| c.downcast_ref::<Self>())
    }
}

impl std::fmt::Display for RpcError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for RpcError {}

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
        /// The signal that killed it (Unix).
        signal: Option<i32>,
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
    /// The process's pid on this computer, leading its own process group;
    /// `None` in a container.
    pid: Option<u32>,
    /// Ends the process inside its container, when it runs in one.
    guard: Mutex<Option<ExecGuard>>,
    /// Set once the process was reaped.
    exited: Arc<AtomicBool>,
    /// Where [`Self::kill`] ends the process, whatever thread calls it.
    runtime: tokio::runtime::Handle,
}

impl RpcClient {
    /// Spawns `cmd` (stdio is configured here) and starts the reader/writer
    /// tasks. Incoming notifications and requests arrive on the receiver.
    /// For helpers (probes, sign-in); agents use [`Self::spawn_agent`].
    pub fn spawn(cmd: Command) -> Result<(Arc<Self>, mpsc::UnboundedReceiver<Incoming>)> {
        Self::spawn_with(cmd, None, Isolation::Shared)
    }

    /// [`Self::spawn`] for an agent: inside `container` when there is one,
    /// otherwise isolated as [`Isolation::Agent`] describes.
    pub fn spawn_agent(
        cmd: Command,
        container: Option<&ContainerExec>,
    ) -> Result<(Arc<Self>, mpsc::UnboundedReceiver<Incoming>)> {
        Self::spawn_with(cmd, container, Isolation::Agent)
    }

    fn spawn_with(
        cmd: Command,
        container: Option<&ContainerExec>,
        isolation: Isolation,
    ) -> Result<(Arc<Self>, mpsc::UnboundedReceiver<Incoming>)> {
        let (mut cmd, guard) = match container {
            Some(container) => {
                let (cmd, guard) = container.wrap(cmd, false);
                (cmd, Some(guard))
            }
            None => (crate::process_tree::local(cmd, isolation), None),
        };
        cmd.stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .kill_on_drop(true);
        let mut child = cmd.spawn().context("could not start the agent process")?;
        let pid = if guard.is_none() { child.id() } else { None };
        if let Some(pid) = pid {
            crate::process_tree::track(pid);
        }
        let exited = Arc::new(AtomicBool::new(false));
        let reader_exited = exited.clone();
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
                            Some(err) => Err(anyhow::Error::new(RpcError::of(err))),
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
            let reader_exited_now = child.is_some();
            let (code, signal) = match child {
                Some(mut child) => {
                    match tokio::time::timeout(std::time::Duration::from_secs(3), child.wait())
                        .await
                    {
                        Ok(Ok(status)) => {
                            (status.code(), crate::process_tree::exit_signal(&status))
                        }
                        _ => {
                            if let Some(pid) = pid {
                                crate::process_tree::kill_tree(pid);
                            }
                            let _ = child.start_kill();
                            (None, None)
                        }
                    }
                }
                // Taken by `kill`, which reaps it.
                None => (None, None),
            };
            if reader_exited_now {
                if let Some(pid) = pid {
                    crate::process_tree::untrack(pid);
                }
                reader_exited.store(true, Ordering::Relaxed);
            }
            tracing::debug!("rpc process exited: code={code:?} signal={signal:?}");
            // Give the stderr reader a moment to drain.
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
            let stderr = stderr_tail
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .clone();
            let _ = in_tx.send(Incoming::Closed {
                code,
                signal,
                stderr,
            });
        });

        Ok((
            Arc::new(Self {
                out: out_tx,
                pending,
                next_id: AtomicU64::new(1),
                child,
                pid,
                guard: Mutex::new(guard),
                exited,
                runtime: tokio::runtime::Handle::current(),
            }),
            in_rx,
        ))
    }

    fn send(&self, msg: Value) {
        let _ = self.out.send(msg.to_string());
    }

    /// Sends a request and waits for its result.
    pub async fn request(&self, method: &str, params: Value) -> Result<Value> {
        self.start_request(method, params).await
    }

    /// Sends a request now, before anything sent after this call, and
    /// returns the wait for its result. A request made in a spawned task
    /// could go out after a later notification (a cancel overtaking the
    /// prompt it cancels).
    pub fn start_request(
        &self,
        method: &str,
        params: Value,
    ) -> impl Future<Output = Result<Value>> + Send + use<> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = oneshot::channel();
        let registered = {
            // Registration and closure share one lock: no request can be inserted
            // after the reader has drained pending requests on shutdown.
            let mut pending = self.pending.lock().unwrap_or_else(PoisonError::into_inner);
            if pending.closed {
                false
            } else {
                pending.requests.insert(id, tx);
                true
            }
        };
        if registered {
            let msg = json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params});
            if self.out.send(msg.to_string()).is_err() {
                close_pending(&self.pending);
            }
        }
        let method = method.to_string();
        async move {
            anyhow::ensure!(registered, "the agent process exited");
            rx.await
                .map_err(|_| anyhow!("the agent process exited"))?
                .with_context(|| format!("{method} failed"))
        }
    }

    /// Sends a request whose result we don't wait for.
    pub fn request_detached(&self, method: &str, params: Value) {
        let reply = self.start_request(method, params);
        tokio::spawn(async move {
            if let Err(e) = reply.await {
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

    /// The process's pid on this computer, while it runs; `None` in a
    /// container.
    pub fn pid(&self) -> Option<u32> {
        self.pid.filter(|_| !self.is_closed())
    }

    /// Whether the process has ended and been reaped.
    pub fn ended(&self) -> bool {
        self.exited.load(Ordering::Relaxed)
    }

    /// Ends the process and everything it started, in the background, with
    /// [`crate::process_tree::terminate_tree`]: killed outright, a harness
    /// can lose a sign-in it was refreshing.
    pub fn kill(&self) {
        let child = self
            .child
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        if let Some(mut child) = child {
            let exited = self.exited.clone();
            // Only while it hasn't been reaped: the pid could be reused.
            match (self.pid, child.try_wait()) {
                (Some(pid), Ok(None)) => {
                    self.runtime.spawn(async move {
                        let _ = crate::process_tree::terminate_tree(
                            Some(pid),
                            &mut child,
                            crate::process_tree::TERMINATE_GRACE,
                        )
                        .await;
                        crate::process_tree::untrack(pid);
                        exited.store(true, Ordering::Relaxed);
                    });
                }
                (pid, status) => {
                    let _ = child.start_kill();
                    if let Some(pid) = pid.filter(|_| matches!(status, Ok(Some(_)))) {
                        crate::process_tree::untrack(pid);
                    }
                    exited.store(true, Ordering::Relaxed);
                }
            }
        }
        self.guard
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
    }
}

impl Drop for RpcClient {
    fn drop(&mut self) {
        self.kill();
    }
}

/// What a session asks a running harness to do: the [`AgentProcess`] calls,
/// for a driver task to carry out.
#[derive(Debug)]
pub enum ProcessCommand {
    Send(String, Vec<Attachment>),
    Steer(String, Vec<Attachment>),
    Permission(String, PermissionDecision),
    Interrupt,
    Mode(String),
    Model(String),
    /// The session's effort and the model's default.
    Effort(Option<String>, Option<String>),
}

/// An [`AgentProcess`] that hands every call to a driver task (see
/// [`drive`]) as a [`ProcessCommand`]. Dropping it kills the process.
pub struct ChannelProcess<C> {
    rpc: Arc<RpcClient>,
    commands: mpsc::UnboundedSender<C>,
    steers: bool,
    sets_effort: bool,
    /// Whether the process can switch to a model without a restart.
    switches_model: Box<dyn Fn(&str) -> bool + Send>,
}

impl<C: From<ProcessCommand> + Send> ChannelProcess<C> {
    pub fn new(rpc: Arc<RpcClient>, commands: mpsc::UnboundedSender<C>) -> Self {
        Self {
            rpc,
            commands,
            steers: false,
            sets_effort: false,
            switches_model: Box::new(|_| true),
        }
    }

    /// The driver adds messages to a running turn ([`ProcessCommand::Steer`]).
    pub fn steering(mut self) -> Self {
        self.steers = true;
        self
    }

    /// The driver changes effort in place ([`ProcessCommand::Effort`]).
    pub fn setting_effort(mut self) -> Self {
        self.sets_effort = true;
        self
    }

    /// The model is fixed at launch, so changing it means a restart.
    pub fn fixed_model(self) -> Self {
        self.switching_model(|_| false)
    }

    /// The driver changes the model in place ([`ProcessCommand::Model`]) only
    /// to those `allowed`; others mean a restart.
    pub fn switching_model(mut self, allowed: impl Fn(&str) -> bool + Send + 'static) -> Self {
        self.switches_model = Box::new(allowed);
        self
    }

    fn send(&self, cmd: ProcessCommand) {
        let _ = self.commands.send(cmd.into());
    }
}

impl<C: From<ProcessCommand> + Send> AgentProcess for ChannelProcess<C> {
    fn send_user_message(&self, text: &str, attachments: &[Attachment]) {
        self.send(ProcessCommand::Send(text.into(), attachments.to_vec()));
    }

    fn steer(&self, text: &str, attachments: &[Attachment]) -> bool {
        if self.steers {
            self.send(ProcessCommand::Steer(text.into(), attachments.to_vec()));
        }
        self.steers
    }

    fn respond_permission(&self, request_id: &str, decision: PermissionDecision) {
        self.send(ProcessCommand::Permission(request_id.into(), decision));
    }

    fn interrupt(&self) {
        self.send(ProcessCommand::Interrupt);
    }

    fn set_mode(&self, mode: &str) {
        self.send(ProcessCommand::Mode(mode.into()));
    }

    fn set_model(&self, model: &str) -> bool {
        let in_place = (self.switches_model)(model);
        if in_place {
            self.send(ProcessCommand::Model(model.into()));
        }
        in_place
    }

    fn set_effort(&self, effort: Option<&str>, default: Option<&str>) -> bool {
        if self.sets_effort {
            self.send(ProcessCommand::Effort(
                effort.map(str::to_string),
                default.map(str::to_string),
            ));
        }
        self.sets_effort
    }

    fn kill(&self) {
        self.rpc.kill();
    }

    fn ended(&self) -> bool {
        self.rpc.ended()
    }

    fn pid(&self) -> Option<u32> {
        self.rpc.pid()
    }
}

impl<C> Drop for ChannelProcess<C> {
    fn drop(&mut self) {
        self.rpc.kill();
    }
}

/// A harness's protocol state: translates the agent's messages into
/// [`Event`]s and carries out the session's commands. Run by [`drive`].
pub trait Driver: Send {
    type Command: Send;
    fn emit(&self, event: Event);
    /// A notification or request from the agent.
    fn handle(&mut self, msg: Incoming);
    fn command(&mut self, cmd: Self::Command) -> impl Future<Output = ()> + Send;
}

/// Feeds `driver` the agent's messages and the session's commands until the
/// process exits, then reports its stderr and exit.
pub async fn drive<D: Driver>(
    mut driver: D,
    mut incoming: mpsc::UnboundedReceiver<Incoming>,
    mut commands: mpsc::UnboundedReceiver<D::Command>,
) {
    loop {
        tokio::select! {
            msg = incoming.recv() => match msg {
                Some(Incoming::Closed {
                    code,
                    signal,
                    stderr,
                }) => {
                    for line in stderr.lines().filter(|l| !l.trim().is_empty()) {
                        driver.emit(Event::Stderr(line.to_string()));
                    }
                    driver.emit(Event::Exited { code, signal });
                    return;
                }
                None => {
                    driver.emit(Event::Exited {
                        code: None,
                        signal: None,
                    });
                    return;
                }
                Some(msg) => driver.handle(msg),
            },
            Some(cmd) = commands.recv() => driver.command(cmd).await,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A process that ends on SIGTERM leaves nothing it started running.
    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn killing_ends_what_the_process_started_too() {
        let mut cmd = Command::new("sh");
        cmd.args(["-c", "trap 'exit 0' TERM; sleep 300 & wait"]);
        let (rpc, _incoming) = RpcClient::spawn(cmd).unwrap();
        let pid = rpc.pid().unwrap();
        let start = std::time::Instant::now();
        let tree = loop {
            let tree = crate::process_tree::descendants(pid);
            if !tree.is_empty() || start.elapsed() > std::time::Duration::from_secs(5) {
                break tree;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        };
        assert_eq!(tree.len(), 1, "{tree:?}");
        rpc.kill();
        let start = std::time::Instant::now();
        while !(rpc.ended() && !tree.iter().any(|p| crate::process_tree::running(*p)))
            && start.elapsed() < std::time::Duration::from_secs(5)
        {
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        assert!(rpc.ended());
        assert!(
            !tree.iter().any(|p| crate::process_tree::running(*p)),
            "{tree:?} still running"
        );
        // Well before the grace: it ended on SIGTERM.
        assert!(start.elapsed() < crate::process_tree::TERMINATE_GRACE);
    }

    #[tokio::test]
    async fn a_fixed_model_asks_for_a_restart() {
        let process = || {
            let (rpc, _incoming) = RpcClient::spawn(Command::new("true")).unwrap();
            let (tx, rx) = mpsc::unbounded_channel::<ProcessCommand>();
            (ChannelProcess::new(rpc, tx), rx)
        };
        let (switching, mut sent) = process();
        assert!(switching.set_model("m"));
        assert!(matches!(sent.try_recv(), Ok(ProcessCommand::Model(m)) if m == "m"));

        let (fixed, mut sent) = process();
        let fixed = fixed.fixed_model();
        assert!(!fixed.set_model("m"));
        assert!(sent.try_recv().is_err());

        let (some, mut sent) = process();
        let some = some.switching_model(|m| m == "known");
        assert!(!some.set_model("m"));
        assert!(sent.try_recv().is_err());
        assert!(some.set_model("known"));
        assert!(matches!(sent.try_recv(), Ok(ProcessCommand::Model(m)) if m == "known"));
    }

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
            Incoming::Closed {
                code,
                signal,
                stderr,
            } => {
                assert_eq!((code, signal), (Some(0), None));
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
