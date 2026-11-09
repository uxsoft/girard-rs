//! The user's DevTools for a page: Chromium's DevTools frontend, loaded as a
//! page of its own and docked under the inspected one.
//!
//! CEF only opens its DevTools in a window of their own, so the frontend
//! (`devtools://devtools/bundled/devtools_app.html`) connects to a websocket
//! here instead, which attaches it to the inspected page's target over
//! Girard's own DevTools connection ([`BrowserHost`]). [`Bridge`] translates
//! between the two.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use axum::{
    Router,
    extract::{
        Path,
        ws::{Message, WebSocket, WebSocketUpgrade},
    },
    http::StatusCode,
    response::{IntoResponse, Response},
    routing::get,
};
use futures::channel::mpsc;
use futures::{SinkExt as _, StreamExt as _};
use serde_json::{Value, json};

use super::cdp::{Cdp, CdpError};
use super::host::BrowserHost;

/// How often, and how long apart, inspecting a point is tried while the
/// frontend is still enabling its DOM.
const INSPECT_TRIES: usize = 20;
const INSPECT_RETRY: Duration = Duration::from_millis(150);

/// A point to inspect, in CSS pixels of the page's viewport.
pub type Point = (f64, f64);

struct Entry {
    host: Arc<BrowserHost>,
    target: String,
    frontend: Frontend,
}

/// Where a registered frontend is.
enum Frontend {
    /// Loading; it inspects this point once connected.
    Waiting(Option<Point>),
    /// Connection `id` takes inspect requests.
    Connected(u64, mpsc::UnboundedSender<Point>),
    /// It was connected, and isn't any more.
    Gone,
}

/// Names each frontend connection, so a stale one can't unseat a newer.
static CONNECTIONS: AtomicU64 = AtomicU64::new(1);

type Entries = Arc<Mutex<HashMap<String, Entry>>>;

struct Server {
    port: u16,
    entries: Entries,
}

static SERVER: OnceLock<Result<Server, String>> = OnceLock::new();

fn server() -> Result<&'static Server, String> {
    SERVER
        .get_or_init(|| start().map_err(|e| format!("DevTools couldn't start: {e}")))
        .as_ref()
        .map_err(Clone::clone)
}

/// Binds a random localhost port and serves on the shared tokio runtime.
fn start() -> std::io::Result<Server> {
    let listener = std::net::TcpListener::bind("127.0.0.1:0")?;
    listener.set_nonblocking(true)?;
    let port = listener.local_addr()?.port();
    let entries = Entries::default();
    let app = Router::new().route(
        "/devtools/{token}",
        get({
            let entries = entries.clone();
            move |Path(token): Path<String>, ws: WebSocketUpgrade| {
                let entries = entries.clone();
                async move { upgrade(entries, token, ws) }
            }
        }),
    );
    crate::runtime::rt().spawn(async move {
        let result = match tokio::net::TcpListener::from_std(listener) {
            Ok(listener) => axum::serve(listener, app).await,
            Err(e) => Err(e),
        };
        if let Err(e) = result {
            tracing::error!("DevTools server stopped: {e}");
        }
    });
    Ok(Server { port, entries })
}

/// Lets a frontend attach to `target`; returns the token naming it and the
/// frontend's URL.
pub fn register(host: Arc<BrowserHost>, target: String) -> Result<(String, String), String> {
    let server = server()?;
    let token = uuid::Uuid::new_v4().simple().to_string();
    server
        .entries
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(
            token.clone(),
            Entry {
                host,
                target,
                frontend: Frontend::Waiting(None),
            },
        );
    let url = format!(
        "devtools://devtools/bundled/devtools_app.html?ws=127.0.0.1:{}/devtools/{token}",
        server.port
    );
    Ok((token, url))
}

/// Forgets `token`; its frontend, if still connected, stays so.
pub fn unregister(token: &str) {
    if let Ok(server) = server() {
        server
            .entries
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(token);
    }
}

/// Has `token`'s frontend inspect the element at `point`, now or once it
/// connects; `false` when its frontend has disconnected and never will.
pub fn inspect(token: &str, point: Point) -> bool {
    let Ok(server) = server() else { return false };
    let mut entries = server.entries.lock().unwrap_or_else(|e| e.into_inner());
    let Some(entry) = entries.get_mut(token) else {
        return false;
    };
    match &mut entry.frontend {
        Frontend::Waiting(at) => {
            *at = Some(point);
            true
        }
        Frontend::Connected(_, live) => live.unbounded_send(point).is_ok(),
        Frontend::Gone => false,
    }
}

fn upgrade(entries: Entries, token: String, ws: WebSocketUpgrade) -> Response {
    let (inspect_tx, inspect_rx) = mpsc::unbounded();
    let connection = CONNECTIONS.fetch_add(1, Ordering::Relaxed);
    let found = {
        let mut entries = entries.lock().unwrap_or_else(|e| e.into_inner());
        entries.get_mut(&token).map(|entry| {
            let frontend = std::mem::replace(
                &mut entry.frontend,
                Frontend::Connected(connection, inspect_tx),
            );
            let inspect_at = match frontend {
                Frontend::Waiting(at) => at,
                Frontend::Connected(..) | Frontend::Gone => None,
            };
            (entry.host.clone(), entry.target.clone(), inspect_at)
        })
    };
    let Some((host, target, inspect_at)) = found else {
        return StatusCode::NOT_FOUND.into_response();
    };
    ws.on_upgrade(move |socket| async move {
        run(socket, host, target, inspect_at, inspect_rx).await;
        let mut entries = entries.lock().unwrap_or_else(|e| e.into_inner());
        // A reconnected frontend keeps its own place.
        if let Some(entry) = entries.get_mut(&token)
            && matches!(entry.frontend, Frontend::Connected(id, _) if id == connection)
        {
            entry.frontend = Frontend::Gone;
        }
    })
}

/// Serves one frontend until it or the page goes away.
async fn run(
    socket: WebSocket,
    host: Arc<BrowserHost>,
    target: String,
    inspect_at: Option<Point>,
    mut inspect_rx: mpsc::UnboundedReceiver<Point>,
) {
    let _client = host.client();
    let cdp = host.cdp.clone();
    let session = match cdp
        .call(
            "Target.attachToTarget",
            json!({ "targetId": target, "flatten": true }),
            None,
        )
        .await
    {
        Ok(result) => match result.get("sessionId").and_then(Value::as_str) {
            Some(session) => session.to_string(),
            None => return,
        },
        Err(err) => {
            tracing::warn!("DevTools frontend: {err}");
            return;
        }
    };
    // Forwarded replies share the events' channel to stay in order with
    // them, so `tx` keeps it open: the browser going away shows as `closed`.
    let (tx, mut from_browser) = mpsc::unbounded();
    cdp.subscribe_into(tx.clone());
    let closed = cdp.closed();
    tokio::pin!(closed);
    let mut inspecting = true;
    let mut bridge = Bridge::new(session.clone());
    if let Some(point) = inspect_at {
        bridge.inspect(point);
    }
    let (mut sink, mut stream) = socket.split();
    let (to_client, mut outgoing) = mpsc::unbounded::<String>();
    let writer = tokio::spawn(async move {
        while let Some(text) = outgoing.next().await {
            if sink.send(Message::Text(text.into())).await.is_err() {
                break;
            }
        }
    });
    let inspect_point = |point: Point| {
        let cdp = cdp.clone();
        let session = session.clone();
        let to_client = to_client.clone();
        tokio::spawn(async move {
            if let Some(event) = inspect_event(&cdp, &session, point).await {
                to_client.unbounded_send(event.to_string()).ok();
            }
        });
    };
    loop {
        tokio::select! {
            message = stream.next() => {
                let text = match message {
                    Some(Ok(Message::Text(text))) => text.to_string(),
                    Some(Ok(Message::Binary(bytes))) => match String::from_utf8(bytes.to_vec()) {
                        Ok(text) => text,
                        Err(_) => continue,
                    },
                    Some(Ok(_)) => continue,
                    Some(Err(_)) | None => break,
                };
                let Ok(message) = serde_json::from_str::<Value>(&text) else {
                    continue;
                };
                if let Some((message, client_id)) = bridge.client_message(message) {
                    let overlay = message["method"] == "Overlay.enable";
                    if let Some(id) = cdp.forward(message, &tx) {
                        bridge.forwarded(id, client_id, overlay);
                    }
                }
            }
            message = from_browser.next() => {
                let Some(message) = message else { break };
                match bridge.browser_message(&message) {
                    Some(Out::ToClient(message, inspect)) => {
                        to_client.unbounded_send(message.to_string()).ok();
                        if let Some(point) = inspect {
                            inspect_point(point);
                        }
                    }
                    Some(Out::Detached) => break,
                    None => {}
                }
            }
            point = inspect_rx.next(), if inspecting => match point {
                Some(point) => {
                    if let Some(point) = bridge.inspect(point) {
                        inspect_point(point);
                    }
                }
                // Unregistered, or replaced by a newer connection.
                None => inspecting = false,
            },
            () = &mut closed => break,
        }
    }
    cdp.send(
        "Target.detachFromTarget",
        json!({ "sessionId": session }),
        None,
    );
    drop(to_client);
    writer.await.ok();
}

/// The event that has the frontend reveal the element at `point`.
async fn inspect_event(cdp: &Cdp, session: &str, point: Point) -> Option<Value> {
    let (x, y) = point;
    for _ in 0..INSPECT_TRIES {
        let found = cdp
            .call(
                "DOM.getNodeForLocation",
                json!({
                    "x": x.round() as i64,
                    "y": y.round() as i64,
                    "includeUserAgentShadowDOM": false,
                    "ignorePointerEventsNone": true,
                }),
                Some(session),
            )
            .await;
        match found {
            Ok(result) => {
                let node = result.get("backendNodeId")?.clone();
                return Some(json!({
                    "method": "Overlay.inspectNodeRequested",
                    "params": { "backendNodeId": node },
                }));
            }
            Err(err) if dom_not_ready(&err) => tokio::time::sleep(INSPECT_RETRY).await,
            // Nothing there, or the page went away.
            Err(_) => return None,
        }
    }
    None
}

/// Whether `err` only means the frontend hasn't enabled the DOM yet.
fn dom_not_ready(err: &CdpError) -> bool {
    let message = err.message.to_ascii_lowercase();
    message.contains("not enabled")
        || message.contains("hasn't been enabled")
        || message.contains("document is not available")
}

#[derive(Debug, PartialEq)]
enum Out {
    /// Send `message` to the frontend, then inspect the point, if any.
    ToClient(Value, Option<Point>),
    /// The page went away.
    Detached,
}

/// One frontend's view of its page's session: the frontend speaks to the
/// page as if it were the whole browser.
struct Bridge {
    session: String,
    /// Our ids of forwarded commands → the frontend's ids.
    ids: HashMap<u64, Value>,
    /// Our id of the frontend's `Overlay.enable`, until answered.
    overlay_enable: Option<u64>,
    /// The frontend can reveal inspected nodes.
    ready: bool,
    pending_inspect: Option<Point>,
}

impl Bridge {
    fn new(session: String) -> Self {
        Self {
            session,
            ids: HashMap::new(),
            overlay_enable: None,
            ready: false,
            pending_inspect: None,
        }
    }

    /// The command to forward for a frontend message, with its id.
    fn client_message(&self, mut message: Value) -> Option<(Value, Value)> {
        let object = message.as_object_mut()?;
        let client_id = object.remove("id")?;
        object.get("method")?.as_str()?;
        object.insert("sessionId".into(), json!(self.session));
        Some((message, client_id))
    }

    fn forwarded(&mut self, id: u64, client_id: Value, overlay_enable: bool) {
        self.ids.insert(id, client_id);
        if overlay_enable {
            self.overlay_enable = Some(id);
        }
    }

    /// What a browser message means for the frontend.
    fn browser_message(&mut self, message: &Value) -> Option<Out> {
        if let Some(id) = message.get("id").and_then(Value::as_u64) {
            let client_id = self.ids.remove(&id)?;
            let mut reply = message.clone();
            reply["id"] = client_id;
            reply.as_object_mut()?.remove("sessionId");
            let mut inspect = None;
            if self.overlay_enable == Some(id) {
                self.overlay_enable = None;
                self.ready = true;
                inspect = self.pending_inspect.take();
            }
            return Some(Out::ToClient(reply, inspect));
        }
        let ours = message.get("sessionId").and_then(Value::as_str) == Some(&self.session);
        if message["method"] == "Target.detachedFromTarget"
            && message["params"]["sessionId"].as_str() == Some(&self.session)
        {
            return Some(Out::Detached);
        }
        if !ours {
            return None;
        }
        let mut event = message.clone();
        event.as_object_mut()?.remove("sessionId");
        Some(Out::ToClient(event, None))
    }

    /// The point to inspect now, or `None` until the frontend is ready.
    fn inspect(&mut self, point: Point) -> Option<Point> {
        if self.ready {
            Some(point)
        } else {
            self.pending_inspect = Some(point);
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[::core::prelude::v1::test]
    fn commands_go_to_the_pages_session_and_replies_come_back_under_the_frontends_id() {
        let mut bridge = Bridge::new("S".into());
        let (message, client_id) = bridge
            .client_message(json!({ "id": 7, "method": "DOM.enable", "params": {} }))
            .unwrap();
        assert_eq!(
            message,
            json!({ "method": "DOM.enable", "params": {}, "sessionId": "S" })
        );
        bridge.forwarded(1001, client_id, false);
        assert_eq!(
            bridge.browser_message(&json!({ "id": 1001, "result": {}, "sessionId": "S" })),
            Some(Out::ToClient(json!({ "id": 7, "result": {} }), None))
        );
        // Answered once.
        assert_eq!(
            bridge.browser_message(&json!({ "id": 1001, "result": {}, "sessionId": "S" })),
            None
        );
        assert_eq!(bridge.client_message(json!({ "method": "X" })), None);
    }

    #[::core::prelude::v1::test]
    fn only_the_pages_events_reach_the_frontend() {
        let mut bridge = Bridge::new("S".into());
        assert_eq!(
            bridge.browser_message(
                &json!({ "method": "DOM.documentUpdated", "params": {}, "sessionId": "S" })
            ),
            Some(Out::ToClient(
                json!({ "method": "DOM.documentUpdated", "params": {} }),
                None
            ))
        );
        assert_eq!(
            bridge.browser_message(
                &json!({ "method": "DOM.documentUpdated", "params": {}, "sessionId": "T" })
            ),
            None
        );
        assert_eq!(
            bridge.browser_message(&json!({ "method": "Target.targetCreated", "params": {} })),
            None
        );
        assert_eq!(
            bridge.browser_message(&json!({
                "method": "Target.detachedFromTarget",
                "params": { "sessionId": "S" },
            })),
            Some(Out::Detached)
        );
    }

    #[::core::prelude::v1::test]
    fn only_an_unready_dom_is_worth_another_try() {
        let error = |message: &str| CdpError {
            code: -32000,
            message: message.into(),
        };
        assert!(dom_not_ready(&error("Document is not available")));
        assert!(dom_not_ready(&error("DOM agent hasn't been enabled")));
        assert!(!dom_not_ready(&error("No node found at given location")));
        assert!(!dom_not_ready(&error("Session with given id not found.")));
    }

    #[::core::prelude::v1::test]
    fn inspecting_waits_for_the_frontends_overlay() {
        let mut bridge = Bridge::new("S".into());
        assert_eq!(bridge.inspect((10., 20.)), None);
        let (_, client_id) = bridge
            .client_message(json!({ "id": 3, "method": "Overlay.enable" }))
            .unwrap();
        bridge.forwarded(50, client_id, true);
        assert_eq!(
            bridge.browser_message(&json!({ "id": 50, "result": {}, "sessionId": "S" })),
            Some(Out::ToClient(
                json!({ "id": 3, "result": {} }),
                Some((10., 20.))
            ))
        );
        assert_eq!(bridge.inspect((1., 2.)), Some((1., 2.)));
    }
}
