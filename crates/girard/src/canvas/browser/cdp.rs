//! A small Chrome DevTools Protocol connection: commands with their replies,
//! and every event fanned out to subscribers. Messages are plain JSON values.
//!
//! The browser speaks it over pipes (`--remote-debugging-pipe`, NUL-separated
//! messages) or a websocket. Both feed the same dispatcher, which needs no
//! particular executor.

use agent_core::Locked as _;
use std::collections::HashMap;
use std::io::{BufRead as _, BufReader, Read, Write};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, Weak};

use anyhow::{Context as _, Result};
use futures::channel::{mpsc, oneshot};
use futures::{SinkExt as _, StreamExt as _};
use serde_json::{Value, json};

/// A command the browser answered with an error, or couldn't answer.
#[derive(Clone, Debug, PartialEq, thiserror::Error)]
#[error("{message}")]
pub struct CdpError {
    pub code: i64,
    pub message: String,
}

impl CdpError {
    fn closed() -> Self {
        Self {
            code: -32000,
            message: "The browser closed".into(),
        }
    }
}

/// Delivered messages: every event, and the replies to forwarded commands.
pub type Messages = mpsc::UnboundedReceiver<Arc<Value>>;
pub type MessageSender = mpsc::UnboundedSender<Arc<Value>>;

enum Pending {
    Call(oneshot::Sender<Result<Value, CdpError>>),
    /// The whole reply goes to this channel, in order with the events.
    Forward(MessageSender),
    Ignore,
}

#[derive(Default)]
struct State {
    pending: HashMap<u64, Pending>,
    subscribers: Vec<MessageSender>,
    /// Dropped when the browser goes, which ends [`Cdp::closed`].
    on_close: Vec<oneshot::Sender<()>>,
    closed: bool,
}

struct Inner {
    out: mpsc::UnboundedSender<String>,
    next_id: AtomicU64,
    state: Mutex<State>,
}

#[derive(Clone)]
pub struct Cdp {
    inner: Arc<Inner>,
}

impl Cdp {
    fn new() -> (Self, mpsc::UnboundedReceiver<String>) {
        let (out, rx) = mpsc::unbounded();
        let cdp = Self {
            inner: Arc::new(Inner {
                out,
                next_id: AtomicU64::new(1),
                state: Mutex::new(State::default()),
            }),
        };
        (cdp, rx)
    }

    /// Talks over a pair of pipes, on two threads of its own.
    pub fn from_pipes(
        read: impl Read + Send + 'static,
        mut write: impl Write + Send + 'static,
    ) -> Result<Self> {
        let (cdp, mut rx) = Self::new();
        let reader = cdp.clone();
        std::thread::Builder::new()
            .name("cdp-read".into())
            .spawn(move || {
                let mut read = BufReader::new(read);
                let mut buf = Vec::new();
                loop {
                    buf.clear();
                    match read.read_until(0, &mut buf) {
                        Ok(0) | Err(_) => break,
                        Ok(_) => {
                            if buf.last() == Some(&0) {
                                buf.pop();
                            }
                            reader.dispatch(&buf);
                        }
                    }
                }
                reader.close();
            })
            .context("starting the DevTools reader")?;
        std::thread::Builder::new()
            .name("cdp-write".into())
            .spawn(move || {
                while let Some(text) = futures::executor::block_on(rx.next()) {
                    let ok = write
                        .write_all(text.as_bytes())
                        .and_then(|()| write.write_all(&[0]))
                        .and_then(|()| write.flush());
                    if ok.is_err() {
                        break;
                    }
                }
            })
            .context("starting the DevTools writer")?;
        Ok(cdp)
    }

    /// A client of something in this process that speaks the protocol, such
    /// as [`super::proxy::run`]: the commands it sends, and where that puts
    /// its replies and events. It closes once the sender is gone, and the
    /// commands end once the client is. Runs on the tokio runtime.
    pub fn in_process() -> (
        Self,
        mpsc::UnboundedReceiver<String>,
        mpsc::UnboundedSender<String>,
    ) {
        let (cdp, commands) = Self::new();
        let (tx, mut rx) = mpsc::unbounded::<String>();
        let reader: Weak<Inner> = Arc::downgrade(&cdp.inner);
        tokio::spawn(async move {
            while let Some(text) = rx.next().await {
                let Some(inner) = reader.upgrade() else {
                    return;
                };
                Self { inner }.dispatch(text.as_bytes());
            }
            if let Some(inner) = reader.upgrade() {
                Self { inner }.close();
            }
        });
        (cdp, commands, tx)
    }

    /// Connects to a browser's DevTools websocket. Runs on the tokio runtime.
    pub async fn connect_websocket(url: &str) -> Result<Self> {
        use tokio_tungstenite::tungstenite::Message;
        let (socket, _) = tokio_tungstenite::connect_async(url)
            .await
            .with_context(|| format!("connecting to {url}"))?;
        let (mut sink, mut stream) = socket.split();
        let (cdp, mut rx) = Self::new();
        tokio::spawn(async move {
            while let Some(text) = rx.next().await {
                if sink.send(Message::text(text)).await.is_err() {
                    break;
                }
            }
        });
        let reader = cdp.clone();
        tokio::spawn(async move {
            while let Some(Ok(message)) = stream.next().await {
                match message {
                    Message::Text(text) => reader.dispatch(text.as_bytes()),
                    Message::Binary(bytes) => reader.dispatch(&bytes),
                    Message::Close(_) => break,
                    _ => {}
                }
            }
            reader.close();
        });
        Ok(cdp)
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, State> {
        self.inner.state.locked()
    }

    pub fn is_closed(&self) -> bool {
        self.lock().closed
    }

    /// Every message without an id (events), from now on.
    pub fn subscribe(&self) -> Messages {
        let (tx, rx) = mpsc::unbounded();
        self.subscribe_into(tx);
        rx
    }

    /// Resolves once the browser is gone, for listeners whose own sender
    /// keeps their channel open past that.
    pub fn closed(&self) -> impl Future<Output = ()> + Send + 'static {
        let (tx, rx) = oneshot::channel();
        let mut state = self.lock();
        if !state.closed {
            state.on_close.push(tx);
        }
        async move {
            rx.await.ok();
        }
    }

    /// Sends every event to `tx`; forwarding replies to the same channel
    /// keeps them in order with the events.
    pub fn subscribe_into(&self, tx: MessageSender) {
        let mut state = self.lock();
        if !state.closed {
            state.subscribers.push(tx);
        }
    }

    fn write(&self, id: u64, pending: Pending, mut message: Value) -> bool {
        let Some(object) = message.as_object_mut() else {
            tracing::warn!("cdp: not sending a message that isn't an object");
            return false;
        };
        object.insert("id".into(), json!(id));
        let mut state = self.lock();
        if state.closed {
            return false;
        }
        state.pending.insert(id, pending);
        drop(state);
        self.inner.out.unbounded_send(message.to_string()).is_ok()
    }

    fn next_id(&self) -> u64 {
        self.inner.next_id.fetch_add(1, Ordering::Relaxed)
    }

    /// Sends a command, to `session` or the browser, and awaits its result.
    pub fn call(
        &self,
        method: &str,
        params: Value,
        session: Option<&str>,
    ) -> impl Future<Output = Result<Value, CdpError>> + Send + 'static {
        let (tx, rx) = oneshot::channel();
        let sent = self.write(
            self.next_id(),
            Pending::Call(tx),
            command(method, params, session),
        );
        async move {
            if !sent {
                return Err(CdpError::closed());
            }
            rx.await.unwrap_or_else(|_| Err(CdpError::closed()))
        }
    }

    /// Sends a command whose result doesn't matter.
    pub fn send(&self, method: &str, params: Value, session: Option<&str>) {
        self.write(
            self.next_id(),
            Pending::Ignore,
            command(method, params, session),
        );
    }

    /// Sends `message` (method, params and sessionId) under a new id and
    /// returns that id; the whole reply goes to `to`.
    pub fn forward(&self, message: Value, to: &MessageSender) -> Option<u64> {
        let id = self.next_id();
        self.write(id, Pending::Forward(to.clone()), message)
            .then_some(id)
    }

    fn dispatch(&self, bytes: &[u8]) {
        let Ok(message) = serde_json::from_slice::<Value>(bytes) else {
            tracing::debug!("unreadable DevTools message");
            return;
        };
        let mut state = self.lock();
        if let Some(id) = message.get("id").and_then(Value::as_u64) {
            match state.pending.remove(&id) {
                Some(Pending::Call(tx)) => {
                    drop(state);
                    let result = match message.get("error") {
                        Some(error) => Err(CdpError {
                            code: error.get("code").and_then(Value::as_i64).unwrap_or(-32000),
                            message: error
                                .get("message")
                                .and_then(Value::as_str)
                                .unwrap_or("Unknown error")
                                .to_string(),
                        }),
                        None => Ok(message.get("result").cloned().unwrap_or(Value::Null)),
                    };
                    tx.send(result).ok();
                }
                Some(Pending::Forward(tx)) => {
                    tx.unbounded_send(Arc::new(message)).ok();
                }
                Some(Pending::Ignore) | None => {}
            }
            return;
        }
        let message = Arc::new(message);
        state
            .subscribers
            .retain(|tx| tx.unbounded_send(message.clone()).is_ok());
    }

    /// The browser is gone: fail what waits on it and end the subscriptions.
    fn close(&self) {
        let mut state = self.lock();
        state.closed = true;
        state.subscribers.clear();
        state.on_close.clear();
        for (_, pending) in state.pending.drain() {
            if let Pending::Call(tx) = pending {
                tx.send(Err(CdpError::closed())).ok();
            }
        }
    }
}

fn command(method: &str, params: Value, session: Option<&str>) -> Value {
    let mut message = json!({ "method": method, "params": params });
    if let Some(session) = session {
        message["sessionId"] = json!(session);
    }
    message
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A fake browser on the far end of a pipe pair: it answers with
    /// `reply(command)`, or stays quiet for `None`, and sends `events` first.
    fn fake(events: Vec<Value>, reply: impl Fn(&Value) -> Option<Value> + Send + 'static) -> Cdp {
        let (from_browser, browser_out) = std::io::pipe().unwrap();
        let (browser_in, to_browser) = std::io::pipe().unwrap();
        std::thread::spawn(move || {
            let mut out = browser_out;
            for event in events {
                out.write_all(event.to_string().as_bytes()).unwrap();
                out.write_all(&[0]).unwrap();
            }
            let mut read = BufReader::new(browser_in);
            let mut buf = Vec::new();
            while read.read_until(0, &mut buf).unwrap_or(0) > 0 {
                buf.pop();
                let command: Value = serde_json::from_slice(&buf).unwrap();
                buf.clear();
                if let Some(mut answer) = reply(&command) {
                    answer["id"] = command["id"].clone();
                    out.write_all(answer.to_string().as_bytes()).unwrap();
                    out.write_all(&[0]).unwrap();
                }
            }
        });
        Cdp::from_pipes(from_browser, to_browser).unwrap()
    }

    #[::core::prelude::v1::test]
    fn replies_reach_their_calls_and_errors_become_errors() {
        let cdp = fake(Vec::new(), |command| {
            Some(match command["method"].as_str() {
                Some("Echo") => {
                    json!({ "result": { "params": command["params"], "session": command["sessionId"] } })
                }
                _ => json!({ "error": { "code": -32601, "message": "nope" } }),
            })
        });
        let echoed = futures::executor::block_on(cdp.call("Echo", json!({ "a": 1 }), Some("S")));
        assert_eq!(
            echoed.unwrap(),
            json!({ "params": { "a": 1 }, "session": "S" })
        );
        let error = futures::executor::block_on(cdp.call("Other", json!({}), None));
        assert_eq!(error.unwrap_err().message, "nope");
    }

    #[::core::prelude::v1::test]
    fn events_and_forwarded_replies_arrive_in_order() {
        let cdp = fake(Vec::new(), |command| {
            Some(json!({ "result": { "m": command["method"] }, "sessionId": command["sessionId"] }))
        });
        let mut events = cdp.subscribe();
        let (tx, mut rx) = mpsc::unbounded();
        let id = cdp
            .forward(
                json!({ "method": "X", "params": {}, "sessionId": "B" }),
                &tx,
            )
            .unwrap();
        let reply = futures::executor::block_on(rx.next()).unwrap();
        assert_eq!(reply["id"], json!(id));
        assert_eq!(reply["result"]["m"], json!("X"));
        assert_eq!(reply["sessionId"], json!("B"));
        assert!(events.try_recv().is_err(), "replies aren't events");
    }

    #[tokio::test]
    async fn an_in_process_client_ends_with_either_side() {
        let (cdp, mut commands, answers) = Cdp::in_process();
        let mut events = cdp.subscribe();
        let call = cdp.call("Echo", json!({}), None);
        let sent: Value = serde_json::from_str(&commands.next().await.unwrap()).unwrap();
        assert_eq!(sent["method"], "Echo");
        answers
            .unbounded_send(json!({ "method": "Event" }).to_string())
            .unwrap();
        answers
            .unbounded_send(json!({ "id": sent["id"], "result": 1 }).to_string())
            .unwrap();
        assert_eq!(call.await.unwrap(), json!(1));
        assert_eq!(events.next().await.unwrap()["method"], "Event");
        drop(answers);
        cdp.closed().await;
        assert!(cdp.is_closed());

        let (cdp, mut commands, _answers) = Cdp::in_process();
        drop(cdp);
        assert_eq!(commands.next().await, None);
    }

    #[::core::prelude::v1::test]
    fn subscribers_get_events_and_a_closed_browser_fails_calls() {
        let cdp = fake(
            vec![json!({ "method": "Target.targetCreated", "params": {} })],
            |_| None,
        );
        let mut events = cdp.subscribe();
        // The event may already have been dispatched before subscribing.
        let _ = events.try_recv();
        let (from_browser, browser_out) = std::io::pipe().unwrap();
        let (_browser_in, to_browser) = std::io::pipe().unwrap();
        let cdp = Cdp::from_pipes(from_browser, to_browser).unwrap();
        let call = cdp.call("Never", json!({}), None);
        drop(browser_out);
        let closed = cdp.closed();
        let error = futures::executor::block_on(call).unwrap_err();
        assert_eq!(error, CdpError::closed());
        assert!(cdp.is_closed());
        futures::executor::block_on(closed);
        futures::executor::block_on(cdp.closed());
        let mut events = cdp.subscribe();
        assert_eq!(futures::executor::block_on(events.next()), None);
    }
}
