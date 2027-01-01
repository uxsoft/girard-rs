//! Lets an agent's DevTools client ([`super::agent`]) drive Girard's browser
//! while seeing only the pages it opened, and popups those open.
//!
//! Each client gets a browser session of its own (`Target.attachToBrowserTarget`):
//! its root commands go there, so its target discovery is its own.
//! [`ProxyState`] translates between the two, filtering targets by
//! [`Owners`]. A page nobody has claimed yet (the browser announces new pages
//! before `Target.createTarget` answers) holds the client's messages back
//! until its owner is known.
//!
//! The client's root auto-attach never reaches the browser: there it would
//! attach to every page, and while it is on, CEF's popups never load (the
//! user's sign-in popups stalled with an agent connected). The proxy attaches
//! the client to its own pages instead, one by one, as it learns of them.

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::Arc;
use std::time::{Duration, Instant};

use futures::StreamExt as _;
use futures::channel::mpsc;
use serde_json::{Value, json};

use super::host::BrowserHost;
use super::{Owner, Owners};

/// How long a page of unknown owner holds a client's messages back before
/// it is treated as someone else's.
pub const HOLD_LIMIT: Duration = Duration::from_secs(3);

/// Root commands agents may not send: they would close the browser or reach
/// every page.
const BLOCKED: [&str; 8] = [
    "Browser.close",
    "Browser.crash",
    "Browser.crashGpuProcess",
    "Target.attachToBrowserTarget",
    "Target.createBrowserContext",
    "Target.disposeBrowserContext",
    "Target.exposeDevToolsProtocol",
    "Target.setRemoteLocations",
];

/// Root commands naming a target in `targetId`, which must be the client's.
const TARGETED: [&str; 7] = [
    "Target.attachToTarget",
    "Target.activateTarget",
    "Target.closeTarget",
    "Target.getTargetInfo",
    "Target.detachFromTarget",
    "Target.openDevTools",
    "Browser.getWindowForTarget",
];

/// What to do with a message the client sent.
#[derive(Debug, PartialEq)]
pub enum FromClient {
    /// Send `message` (without an id) to the browser, and remember the
    /// client's id for the reply.
    Forward {
        message: Value,
        client_id: Value,
        method: String,
    },
    /// Answer the client directly.
    Reply(Value),
    /// Open a page at `url` in a canvas tab and answer with its target id.
    CreatePage { client_id: Value, url: String },
}

#[derive(Debug, PartialEq)]
pub enum Action {
    ToClient(Value),
    ToBrowser {
        method: &'static str,
        params: Value,
        session: String,
    },
}

#[derive(Debug, PartialEq)]
enum Visibility {
    Visible,
    Hidden,
    Unknown,
}

pub struct ProxyState {
    /// The agent session the client belongs to.
    me: String,
    /// The client's browser session; its root commands go here.
    browser_session: String,
    /// Sessions the client attached, at any depth.
    sessions: HashSet<String>,
    /// Targets the client was told about.
    announced: HashSet<String>,
    /// Forwarded commands by the id they were sent under: the client's id,
    /// and the method.
    pending: HashMap<u64, (Value, String)>,
    held: VecDeque<(Instant, Arc<Value>)>,
    /// Pages the client asked for that haven't opened yet.
    creating: usize,
    /// Whether the client asked to be attached to its pages.
    auto_attach: bool,
    /// The client's pages, which it is attached to once it asks.
    pages: HashSet<String>,
    /// Pages the client is attached to, or that it is being attached to.
    attached: HashSet<String>,
}

impl ProxyState {
    pub fn new(me: impl Into<String>, browser_session: impl Into<String>) -> Self {
        Self {
            me: me.into(),
            browser_session: browser_session.into(),
            sessions: HashSet::new(),
            announced: HashSet::new(),
            pending: HashMap::new(),
            held: VecDeque::new(),
            creating: 0,
            auto_attach: false,
            pages: HashSet::new(),
            attached: HashSet::new(),
        }
    }

    pub fn holding(&self) -> bool {
        !self.held.is_empty()
    }

    fn owns(&self, target: &str, owners: &Owners) -> bool {
        self.announced.contains(target)
            || owners.get(target) == Some(&Owner::Session(self.me.clone()))
    }

    pub fn client_message(&mut self, message: Value, owners: &Owners) -> FromClient {
        let client_id = message.get("id").cloned().unwrap_or(Value::Null);
        let method = message
            .get("method")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        let session = message
            .get("sessionId")
            .and_then(Value::as_str)
            .map(str::to_string);
        let reply_error = |text: String| {
            let mut reply = json!({
                "id": client_id,
                "error": { "code": -32000, "message": text },
            });
            if let Some(session) = &session {
                reply["sessionId"] = json!(session);
            }
            FromClient::Reply(reply)
        };
        let mut message = message.clone();
        let Some(object) = message.as_object_mut() else {
            return reply_error("Invalid message: expected a JSON object".into());
        };
        object.remove("id");
        if object
            .get("params")
            .is_some_and(|params| !params.is_object() && !params.is_null())
        {
            return reply_error("Invalid parameters: expected a JSON object".into());
        }
        if let Some(session) = &session {
            if !self.sessions.contains(session) {
                return reply_error("Session with given id not found.".into());
            }
            return FromClient::Forward {
                message,
                client_id,
                method,
            };
        }
        if BLOCKED.contains(&method.as_str()) {
            return reply_error(format!("Girard's browser doesn't allow {method}."));
        }
        let params = message.get("params").cloned().unwrap_or(json!({}));
        if method == "Target.createTarget" {
            let url = params
                .get("url")
                .and_then(Value::as_str)
                .filter(|url| !url.is_empty())
                .unwrap_or("about:blank")
                .to_string();
            self.creating += 1;
            return FromClient::CreatePage { client_id, url };
        }
        if TARGETED.contains(&method.as_str()) {
            if let Some(target) = params.get("targetId").and_then(Value::as_str)
                && !self.owns(target, owners)
            {
                return reply_error("No target with given id found".into());
            }
            if let Some(session) = params.get("sessionId").and_then(Value::as_str)
                && !self.sessions.contains(session)
            {
                return reply_error("No session with given id found".into());
            }
        }
        if method == "Target.setAutoAttach" {
            // Played here rather than in the browser; see the module docs.
            // `drain` attaches the client's pages.
            self.auto_attach = params.get("autoAttach") == Some(&json!(true));
            return FromClient::Reply(json!({ "id": client_id, "result": {} }));
        }
        message["sessionId"] = json!(self.browser_session);
        FromClient::Forward {
            message,
            client_id,
            method,
        }
    }

    /// A page the client asked for opened (or failed to).
    pub fn created(&mut self) {
        self.creating = self.creating.saturating_sub(1);
    }

    /// Records a command forwarded under `id`.
    pub fn forwarded(&mut self, id: u64, client_id: Value, method: String) {
        self.pending.insert(id, (client_id, method));
    }

    /// Takes a message from the browser and returns what is now ready.
    pub fn browser_message(
        &mut self,
        message: Arc<Value>,
        owners: &mut Owners,
        now: Instant,
    ) -> Vec<Action> {
        self.held.push_back((now, message));
        self.drain(owners, now)
    }

    /// Releases held messages whose pages are now known, or waited too long,
    /// and attaches the client to its pages it isn't attached to yet.
    pub fn drain(&mut self, owners: &mut Owners, now: Instant) -> Vec<Action> {
        let mut actions = Vec::new();
        while let Some((since, message)) = self.held.front().cloned() {
            match self.decide(&message, owners, now.duration_since(since)) {
                Some(mut more) => {
                    self.held.pop_front();
                    actions.append(&mut more);
                }
                None => break,
            }
        }
        if self.auto_attach {
            let mut pages: Vec<String> = self.pages.difference(&self.attached).cloned().collect();
            pages.sort();
            for page in pages {
                self.attached.insert(page.clone());
                actions.push(Action::ToBrowser {
                    method: "Target.attachToTarget",
                    params: json!({ "targetId": page, "flatten": true }),
                    session: self.browser_session.clone(),
                });
            }
        }
        actions
    }

    /// The actions for `message`, or `None` to keep holding it.
    fn decide(
        &mut self,
        message: &Value,
        owners: &mut Owners,
        age: Duration,
    ) -> Option<Vec<Action>> {
        if let Some(id) = message.get("id").and_then(Value::as_u64) {
            let Some((client_id, method)) = self.pending.remove(&id) else {
                return Some(Vec::new());
            };
            let mut reply = message.clone();
            reply["id"] = client_id;
            self.strip_browser_session(&mut reply);
            match method.as_str() {
                "Target.getTargets" => {
                    if let Some(infos) = reply
                        .pointer_mut("/result/targetInfos")
                        .and_then(Value::as_array_mut)
                    {
                        infos.retain(|info| {
                            self.classify(info, owners, HOLD_LIMIT) == Visibility::Visible
                        });
                    }
                }
                "Target.attachToTarget" => {
                    if let Some(session) =
                        reply.pointer("/result/sessionId").and_then(Value::as_str)
                    {
                        self.sessions.insert(session.to_string());
                    }
                }
                _ => {}
            }
            return Some(vec![Action::ToClient(reply)]);
        }
        let method = message
            .get("method")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let params = message.get("params").cloned().unwrap_or(json!({}));
        let session = message.get("sessionId").and_then(Value::as_str);
        if session != Some(self.browser_session.as_str()) {
            // Events of the client's own sessions pass; others' are dropped.
            if !session.is_some_and(|s| self.sessions.contains(s)) {
                return Some(Vec::new());
            }
            let child = params.get("sessionId").and_then(Value::as_str);
            match (method, child) {
                ("Target.attachedToTarget", Some(child)) => {
                    self.sessions.insert(child.to_string());
                }
                ("Target.detachedFromTarget", Some(child)) => {
                    self.sessions.remove(child);
                }
                _ => {}
            }
            return Some(vec![Action::ToClient(message.clone())]);
        }
        let mut event = message.clone();
        self.strip_browser_session(&mut event);
        let info = params.get("targetInfo").cloned().unwrap_or(Value::Null);
        let target = info
            .get("targetId")
            .or_else(|| params.get("targetId"))
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        Some(match method {
            "Target.targetCreated" | "Target.targetInfoChanged" => {
                match self.classify(&info, owners, age) {
                    Visibility::Unknown => return None,
                    Visibility::Hidden => Vec::new(),
                    Visibility::Visible => {
                        if matches!(
                            info.get("type").and_then(Value::as_str),
                            Some("page" | "other")
                        ) {
                            self.pages.insert(target.clone());
                        }
                        self.announced.insert(target);
                        as_page(&mut event);
                        vec![Action::ToClient(event)]
                    }
                }
            }
            "Target.targetDestroyed" | "Target.targetCrashed" => {
                let known = if method == "Target.targetDestroyed" {
                    self.pages.remove(&target);
                    self.attached.remove(&target);
                    self.announced.remove(&target)
                } else {
                    self.announced.contains(&target)
                };
                if known {
                    vec![Action::ToClient(event)]
                } else {
                    Vec::new()
                }
            }
            "Target.attachedToTarget" => {
                let child = params
                    .get("sessionId")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string();
                match self.classify(&info, owners, age) {
                    Visibility::Unknown => return None,
                    Visibility::Visible => {
                        self.sessions.insert(child);
                        self.attached.insert(target.clone());
                        self.announced.insert(target);
                        as_page(&mut event);
                        vec![Action::ToClient(event)]
                    }
                    Visibility::Hidden => {
                        let mut release = Vec::new();
                        if params.get("waitingForDebugger") == Some(&json!(true)) {
                            release.push(Action::ToBrowser {
                                method: "Runtime.runIfWaitingForDebugger",
                                params: json!({}),
                                session: child.clone(),
                            });
                        }
                        release.push(Action::ToBrowser {
                            method: "Target.detachFromTarget",
                            params: json!({ "sessionId": child }),
                            session: self.browser_session.clone(),
                        });
                        release
                    }
                }
            }
            "Target.detachedFromTarget" => {
                let child = params
                    .get("sessionId")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                if self.sessions.remove(child) {
                    vec![Action::ToClient(event)]
                } else {
                    Vec::new()
                }
            }
            _ => vec![Action::ToClient(event)],
        })
    }

    fn classify(&self, info: &Value, owners: &mut Owners, age: Duration) -> Visibility {
        let kind = info.get("type").and_then(Value::as_str).unwrap_or_default();
        let id = info
            .get("targetId")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let opener = info.get("openerId").and_then(Value::as_str);
        match kind {
            "browser" => Visibility::Visible,
            // An embedded page starts out as "other" and turns into a page;
            // a popup is its opener's from the start, so one whose opener
            // nobody has claimed yet waits like a page the client asked for.
            "other" => match owners.resolve(id, opener) {
                Some(Owner::Session(s)) if s == self.me => Visibility::Visible,
                Some(_) => Visibility::Hidden,
                None if (self.creating > 0 || opener.is_some()) && age < HOLD_LIMIT => {
                    Visibility::Unknown
                }
                None => Visibility::Hidden,
            },
            "page" => match owners.resolve(id, opener) {
                Some(Owner::Session(s)) if s == self.me => Visibility::Visible,
                Some(_) => Visibility::Hidden,
                None if age >= HOLD_LIMIT => Visibility::Hidden,
                None => Visibility::Unknown,
            },
            _ => Visibility::Hidden,
        }
    }

    fn strip_browser_session(&self, message: &mut Value) {
        if message.get("sessionId").and_then(Value::as_str) == Some(self.browser_session.as_str())
            && let Some(object) = message.as_object_mut()
        {
            object.remove("sessionId");
        }
    }
}

/// Shows a client's own page that Chromium still calls "other" as a page.
fn as_page(event: &mut Value) {
    if let Some(kind) = event.pointer_mut("/params/targetInfo/type")
        && kind == "other"
    {
        *kind = json!("page");
    }
}

/// Serves one client connection for agent session `me` until either side
/// closes: `incoming` are the client's messages, `outgoing` takes replies
/// and events for it. Runs on the tokio runtime.
pub async fn run(
    host: Arc<BrowserHost>,
    me: String,
    mut incoming: impl futures::Stream<Item = String> + Unpin,
    outgoing: mpsc::UnboundedSender<String>,
) {
    let _client = host.client();
    let cdp = host.cdp.clone();
    let (tx, mut from_browser) = mpsc::unbounded();
    cdp.subscribe_into(tx.clone());
    let browser_session = match cdp
        .call("Target.attachToBrowserTarget", json!({}), None)
        .await
    {
        Ok(result) => match result.get("sessionId").and_then(Value::as_str) {
            Some(session) => session.to_string(),
            None => return,
        },
        Err(err) => {
            tracing::warn!("browser proxy: {err}");
            return;
        }
    };
    let mut state = ProxyState::new(me.clone(), browser_session.clone());
    let (created_tx, mut created) = mpsc::unbounded::<()>();
    let mut tick = tokio::time::interval(Duration::from_millis(100));
    // `tx` keeps `from_browser` open past the browser's end.
    let mut closed = std::pin::pin!(cdp.closed());
    let send = |actions: Vec<Action>| {
        for action in actions {
            match action {
                Action::ToClient(message) => {
                    outgoing.unbounded_send(message.to_string()).ok();
                }
                Action::ToBrowser {
                    method,
                    params,
                    session,
                } => cdp.send(method, params, Some(&session)),
            }
        }
    };
    loop {
        tokio::select! {
            () = &mut closed => break,
            message = incoming.next() => {
                let Some(text) = message else { break };
                let Ok(message) = serde_json::from_str::<Value>(&text) else { continue };
                let outcome = state.client_message(message, &host.owners());
                match outcome {
                    FromClient::Reply(reply) => {
                        outgoing.unbounded_send(reply.to_string()).ok();
                        // Turning auto-attach on attaches the pages it has.
                        let actions = state.drain(&mut host.owners(), Instant::now());
                        send(actions);
                    }
                    FromClient::CreatePage { client_id, url } => {
                        let open = host.open_page(&me, &url);
                        let outgoing = outgoing.clone();
                        let created_tx = created_tx.clone();
                        tokio::spawn(async move {
                            let reply = match open.await {
                                Ok(target) => json!({ "id": client_id, "result": { "targetId": target } }),
                                Err(err) => json!({
                                    "id": client_id,
                                    "error": { "code": -32000, "message": format!("{err:#}") },
                                }),
                            };
                            outgoing.unbounded_send(reply.to_string()).ok();
                            created_tx.unbounded_send(()).ok();
                        });
                    }
                    FromClient::Forward { message, client_id, method } => {
                        match cdp.forward(message, &tx) {
                            Some(id) => state.forwarded(id, client_id, method),
                            None => break,
                        }
                    }
                }
            }
            message = from_browser.next() => {
                let Some(message) = message else { break };
                let actions = state.browser_message(message, &mut host.owners(), Instant::now());
                send(actions);
            }
            Some(()) = created.next() => {
                state.created();
                let actions = state.drain(&mut host.owners(), Instant::now());
                send(actions);
            }
            _ = tick.tick(), if state.holding() => {
                let actions = state.drain(&mut host.owners(), Instant::now());
                send(actions);
            }
        }
        if cdp.is_closed() {
            break;
        }
    }
    cdp.send(
        "Target.detachFromTarget",
        json!({ "sessionId": browser_session }),
        None,
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    const B: &str = "B";

    fn state() -> (ProxyState, Owners) {
        (ProxyState::new("me", B), Owners::default())
    }

    fn page(id: &str) -> Value {
        json!({ "targetId": id, "type": "page", "url": "about:blank" })
    }

    fn event(method: &str, params: Value) -> Arc<Value> {
        Arc::new(json!({ "method": method, "params": params, "sessionId": B }))
    }

    fn to_client(actions: &[Action]) -> Vec<&Value> {
        actions
            .iter()
            .filter_map(|a| match a {
                Action::ToClient(v) => Some(v),
                _ => None,
            })
            .collect()
    }

    /// Forwards `message` as if sent under `id`.
    fn forward(state: &mut ProxyState, owners: &Owners, message: Value, id: u64) -> Value {
        match state.client_message(message, owners) {
            FromClient::Forward {
                message,
                client_id,
                method,
            } => {
                state.forwarded(id, client_id, method);
                message
            }
            FromClient::Reply(reply) => panic!("refused: {reply}"),
            FromClient::CreatePage { .. } => panic!("not forwarded: a new page"),
        }
    }

    #[::core::prelude::v1::test]
    fn root_commands_go_to_the_clients_browser_session_and_replies_come_back() {
        let (mut state, mut owners) = state();
        let sent = forward(
            &mut state,
            &owners,
            json!({ "id": 7, "method": "Browser.getVersion", "params": {} }),
            100,
        );
        assert_eq!(
            sent,
            json!({ "method": "Browser.getVersion", "params": {}, "sessionId": B })
        );
        let actions = state.browser_message(
            Arc::new(json!({ "id": 100, "result": { "product": "X" }, "sessionId": B })),
            &mut owners,
            Instant::now(),
        );
        assert_eq!(
            actions,
            [Action::ToClient(
                json!({ "id": 7, "result": { "product": "X" } })
            )]
        );
    }

    #[::core::prelude::v1::test]
    fn malformed_messages_are_refused_rather_than_panicking() {
        let (mut state, owners) = state();
        for message in [
            json!([1, 2]),
            json!("Browser.getVersion"),
            json!(3),
            json!({ "id": 1, "method": "Target.setAutoAttach", "params": [] }),
            json!({ "id": 1, "method": "Target.setAutoAttach", "params": "x" }),
        ] {
            let outcome = state.client_message(message.clone(), &owners);
            assert!(
                matches!(&outcome, FromClient::Reply(r) if r["error"].is_object()),
                "{message}"
            );
        }
        // No params at all is fine.
        let outcome = state.client_message(
            json!({ "id": 2, "method": "Target.setAutoAttach" }),
            &owners,
        );
        assert_eq!(outcome, FromClient::Reply(json!({ "id": 2, "result": {} })));
    }

    #[::core::prelude::v1::test]
    fn closing_the_browser_and_other_sessions_are_refused() {
        let (mut state, owners) = state();
        for method in ["Browser.close", "Target.attachToBrowserTarget"] {
            let outcome = state.client_message(json!({ "id": 1, "method": method }), &owners);
            assert!(matches!(outcome, FromClient::Reply(r) if r["error"].is_object()));
        }
        let outcome = state.client_message(
            json!({ "id": 2, "method": "Runtime.evaluate", "sessionId": "theirs" }),
            &owners,
        );
        assert!(matches!(outcome, FromClient::Reply(r) if r["sessionId"] == "theirs"));
    }

    #[::core::prelude::v1::test]
    fn others_pages_are_hidden_and_cannot_be_attached() {
        let (mut state, mut owners) = state();
        owners.set("user", Owner::User);
        owners.set("other", Owner::Session("someone".into()));
        owners.set("mine", Owner::Session("me".into()));
        let now = Instant::now();
        for id in ["user", "other"] {
            let actions = state.browser_message(
                event("Target.targetCreated", json!({ "targetInfo": page(id) })),
                &mut owners,
                now,
            );
            assert!(actions.is_empty(), "{id} is hidden");
        }
        let actions = state.browser_message(
            event(
                "Target.targetCreated",
                json!({ "targetInfo": page("mine") }),
            ),
            &mut owners,
            now,
        );
        assert_eq!(
            to_client(&actions)[0]["params"]["targetInfo"]["targetId"],
            "mine"
        );
        assert!(to_client(&actions)[0].get("sessionId").is_none());

        let refused = state.client_message(
            json!({ "id": 3, "method": "Target.attachToTarget", "params": { "targetId": "user" } }),
            &owners,
        );
        assert!(
            matches!(refused, FromClient::Reply(r) if r["error"]["message"] == "No target with given id found")
        );
        let allowed = state.client_message(
            json!({ "id": 4, "method": "Target.attachToTarget", "params": { "targetId": "mine", "flatten": true } }),
            &owners,
        );
        assert!(matches!(allowed, FromClient::Forward { .. }));
    }

    #[::core::prelude::v1::test]
    fn target_lists_only_show_the_clients_pages() {
        let (mut state, mut owners) = state();
        owners.set("user", Owner::User);
        owners.set("mine", Owner::Session("me".into()));
        forward(
            &mut state,
            &owners,
            json!({ "id": 1, "method": "Target.getTargets" }),
            5,
        );
        let reply = json!({ "id": 5, "sessionId": B, "result": { "targetInfos": [
            page("user"), page("mine"), page("unknown"),
            { "targetId": "t", "type": "tab" },
            { "targetId": "b", "type": "browser" },
            { "targetId": "w", "type": "service_worker" },
        ] } });
        let actions = state.browser_message(Arc::new(reply), &mut owners, Instant::now());
        let ids: Vec<&str> = to_client(&actions)[0]["result"]["targetInfos"]
            .as_array()
            .unwrap()
            .iter()
            .map(|t| t["targetId"].as_str().unwrap())
            .collect();
        assert_eq!(ids, ["mine", "b"]);
    }

    #[::core::prelude::v1::test]
    fn foreign_pages_attached_automatically_are_released() {
        let (mut state, mut owners) = state();
        owners.set("user", Owner::User);
        let actions = state.browser_message(
            event(
                "Target.attachedToTarget",
                json!({ "sessionId": "S1", "targetInfo": page("user"), "waitingForDebugger": true }),
            ),
            &mut owners,
            Instant::now(),
        );
        assert_eq!(
            actions,
            [
                Action::ToBrowser {
                    method: "Runtime.runIfWaitingForDebugger",
                    params: json!({}),
                    session: "S1".into(),
                },
                Action::ToBrowser {
                    method: "Target.detachFromTarget",
                    params: json!({ "sessionId": "S1" }),
                    session: B.into(),
                },
            ]
        );
        // Its events don't reach the client either.
        let actions = state.browser_message(
            Arc::new(json!({ "method": "Page.loadEventFired", "params": {}, "sessionId": "S1" })),
            &mut owners,
            Instant::now(),
        );
        assert!(actions.is_empty());
    }

    #[::core::prelude::v1::test]
    fn new_pages_open_in_the_canvas_and_are_held_until_their_owner_is_known() {
        let (mut state, mut owners) = state();
        let outcome = state.client_message(
            json!({ "id": 9, "method": "Target.createTarget", "params": { "url": "https://example.com" } }),
            &owners,
        );
        assert_eq!(
            outcome,
            FromClient::CreatePage {
                client_id: json!(9),
                url: "https://example.com".into()
            }
        );
        let now = Instant::now();
        let held = state.browser_message(
            event(
                "Target.attachedToTarget",
                json!({ "sessionId": "S2", "targetInfo": page("new"), "waitingForDebugger": true }),
            ),
            &mut owners,
            now,
        );
        assert!(held.is_empty());
        assert!(state.holding());
        // The canvas opened the page for this client.
        owners.set("new", Owner::Session("me".into()));
        let actions = state.drain(&mut owners, now);
        let sent = to_client(&actions);
        assert_eq!(sent.len(), 1);
        assert_eq!(sent[0]["method"], "Target.attachedToTarget");
        assert!(!state.holding());
        // The page's own session now passes.
        let actions = state.browser_message(
            Arc::new(json!({ "method": "Page.loadEventFired", "params": {}, "sessionId": "S2" })),
            &mut owners,
            now,
        );
        assert_eq!(to_client(&actions).len(), 1);
    }

    #[::core::prelude::v1::test]
    fn browser_contexts_are_off_limits() {
        let (mut state, owners) = state();
        let outcome = state.client_message(
            json!({ "id": 3, "method": "Target.createBrowserContext", "params": {} }),
            &owners,
        );
        assert!(matches!(outcome, FromClient::Reply(reply) if reply["error"].is_object()));
    }

    #[::core::prelude::v1::test]
    fn unclaimed_pages_are_hidden_after_a_while() {
        let (mut state, mut owners) = state();
        let start = Instant::now();
        assert!(
            state
                .browser_message(
                    event(
                        "Target.targetCreated",
                        json!({ "targetInfo": page("stray") })
                    ),
                    &mut owners,
                    start
                )
                .is_empty()
        );
        assert!(state.holding());
        assert!(state.drain(&mut owners, start + HOLD_LIMIT).is_empty());
        assert!(!state.holding());
    }

    #[::core::prelude::v1::test]
    fn popups_of_the_clients_pages_are_its_own() {
        let (mut state, mut owners) = state();
        owners.set("mine", Owner::Session("me".into()));
        let mut popup = page("popup");
        popup["openerId"] = json!("mine");
        let actions = state.browser_message(
            event("Target.targetCreated", json!({ "targetInfo": popup })),
            &mut owners,
            Instant::now(),
        );
        assert_eq!(to_client(&actions).len(), 1);
        assert_eq!(owners.get("popup"), Some(&Owner::Session("me".into())));
    }

    /// The `Target.attachToTarget` calls in `actions`, by target.
    fn attaches(actions: &[Action]) -> Vec<&str> {
        actions
            .iter()
            .filter_map(|a| match a {
                Action::ToBrowser {
                    method: "Target.attachToTarget",
                    params,
                    session,
                } => {
                    assert_eq!(session, B);
                    assert_eq!(params["flatten"], json!(true));
                    params["targetId"].as_str()
                }
                _ => None,
            })
            .collect()
    }

    #[::core::prelude::v1::test]
    fn root_auto_attach_stays_in_the_proxy_but_the_clients_own_frames_may() {
        let (mut state, mut owners) = state();
        let outcome = state.client_message(
            json!({ "id": 1, "method": "Target.setAutoAttach", "params": {
                "autoAttach": true, "waitForDebuggerOnStart": true, "flatten": true
            } }),
            &owners,
        );
        assert_eq!(outcome, FromClient::Reply(json!({ "id": 1, "result": {} })));
        // On one of its own pages, the client's auto-attach reaches the
        // browser: it only covers that page's frames and workers.
        owners.set("mine", Owner::Session("me".into()));
        state.browser_message(
            event(
                "Target.attachedToTarget",
                json!({ "sessionId": "S1", "targetInfo": page("mine"), "waitingForDebugger": false }),
            ),
            &mut owners,
            Instant::now(),
        );
        let on_page = json!({ "id": 2, "method": "Target.setAutoAttach", "sessionId": "S1", "params": {
            "autoAttach": true, "waitForDebuggerOnStart": true, "flatten": true
        } });
        let sent = forward(&mut state, &owners, on_page.clone(), 2);
        let mut expected = on_page;
        expected.as_object_mut().unwrap().remove("id");
        assert_eq!(sent, expected);
    }

    #[::core::prelude::v1::test]
    fn the_client_is_attached_to_its_own_pages_and_their_popups_only() {
        let (mut state, mut owners) = state();
        owners.set("mine", Owner::Session("me".into()));
        owners.set("user", Owner::User);
        let now = Instant::now();
        let created = |info: Value| event("Target.targetCreated", json!({ "targetInfo": info }));
        // Known before auto-attach is on: attached once it is.
        assert_eq!(
            attaches(&state.browser_message(created(page("mine")), &mut owners, now)),
            Vec::<&str>::new()
        );
        state.browser_message(created(page("user")), &mut owners, now);
        state.client_message(
            json!({ "id": 1, "method": "Target.setAutoAttach", "params": { "autoAttach": true } }),
            &owners,
        );
        assert_eq!(attaches(&state.drain(&mut owners, now)), ["mine"]);
        // Not twice, even when the page changes.
        let changed = event(
            "Target.targetInfoChanged",
            json!({ "targetInfo": page("mine") }),
        );
        assert!(attaches(&state.browser_message(changed, &mut owners, now)).is_empty());
        // Popups: the client's, still "other", and the user's.
        let popup = |id: &str, opener: &str| json!({ "targetId": id, "type": "other", "url": "", "openerId": opener });
        assert_eq!(
            attaches(&state.browser_message(
                created(popup("mine-popup", "mine")),
                &mut owners,
                now
            )),
            ["mine-popup"]
        );
        assert!(
            attaches(&state.browser_message(
                created(popup("user-popup", "user")),
                &mut owners,
                now
            ))
            .is_empty()
        );
        // Its attachment is then the client's.
        let actions = state.browser_message(
            event(
                "Target.attachedToTarget",
                json!({ "sessionId": "S9", "targetInfo": popup("mine-popup", "mine"), "waitingForDebugger": false }),
            ),
            &mut owners,
            now,
        );
        assert_eq!(to_client(&actions).len(), 1);
        let destroyed = event(
            "Target.targetDestroyed",
            json!({ "targetId": "mine-popup" }),
        );
        state.browser_message(destroyed, &mut owners, now);
        assert!(attaches(&state.drain(&mut owners, now)).is_empty());
    }

    #[::core::prelude::v1::test]
    fn without_auto_attach_nothing_is_attached() {
        let (mut state, mut owners) = state();
        owners.set("mine", Owner::Session("me".into()));
        let actions = state.browser_message(
            event(
                "Target.targetCreated",
                json!({ "targetInfo": page("mine") }),
            ),
            &mut owners,
            Instant::now(),
        );
        assert!(attaches(&actions).is_empty());
    }

    #[::core::prelude::v1::test]
    fn popups_still_reported_as_other_are_their_openers() {
        let (mut state, mut owners) = state();
        owners.set("mine", Owner::Session("me".into()));
        owners.set("user", Owner::User);
        let popup = |id: &str, opener: &str| json!({ "targetId": id, "type": "other", "url": "about:blank", "openerId": opener });
        let now = Instant::now();
        let actions = state.browser_message(
            event(
                "Target.attachedToTarget",
                json!({ "sessionId": "S1", "targetInfo": popup("mine-popup", "mine"), "waitingForDebugger": false }),
            ),
            &mut owners,
            now,
        );
        let sent = to_client(&actions);
        assert_eq!(sent.len(), 1);
        assert_eq!(sent[0]["params"]["targetInfo"]["type"], "page");
        assert_eq!(owners.get("mine-popup"), Some(&Owner::Session("me".into())));
        let actions = state.browser_message(
            event(
                "Target.attachedToTarget",
                json!({ "sessionId": "S2", "targetInfo": popup("user-popup", "user"), "waitingForDebugger": false }),
            ),
            &mut owners,
            now,
        );
        assert!(to_client(&actions).is_empty());
        assert_eq!(owners.get("user-popup"), Some(&Owner::User));
    }

    #[::core::prelude::v1::test]
    fn popups_of_unclaimed_openers_wait_for_their_owner() {
        let (mut state, mut owners) = state();
        let popup = |id: &str| json!({ "targetId": id, "type": "other", "url": "about:blank", "openerId": "opener" });
        let start = Instant::now();
        let attached = |id: &str, session: &str| {
            event(
                "Target.attachedToTarget",
                json!({ "sessionId": session, "targetInfo": popup(id), "waitingForDebugger": false }),
            )
        };
        assert!(
            state
                .browser_message(attached("early", "S1"), &mut owners, start)
                .is_empty()
        );
        assert!(state.holding());
        // The opener turns out to be the client's: its popup is too.
        owners.set("opener", Owner::Session("me".into()));
        let sent = state.drain(&mut owners, start);
        assert_eq!(to_client(&sent).len(), 1);
        assert_eq!(owners.get("early"), Some(&Owner::Session("me".into())));
        assert!(!state.holding());

        // One whose opener stays unclaimed is let go after a while.
        let mut owners = Owners::default();
        state.browser_message(attached("stray", "S2"), &mut owners, start);
        assert!(state.holding());
        let released = state.drain(&mut owners, start + HOLD_LIMIT);
        assert!(to_client(&released).is_empty());
        assert!(released.contains(&Action::ToBrowser {
            method: "Target.detachFromTarget",
            params: json!({ "sessionId": "S2" }),
            session: B.into(),
        }));
        assert!(!state.holding());
    }

    #[::core::prelude::v1::test]
    fn destroyed_targets_are_reported_only_when_announced() {
        let (mut state, mut owners) = state();
        owners.set("mine", Owner::Session("me".into()));
        let now = Instant::now();
        state.browser_message(
            event(
                "Target.targetCreated",
                json!({ "targetInfo": page("mine") }),
            ),
            &mut owners,
            now,
        );
        let gone = |id: &str| event("Target.targetDestroyed", json!({ "targetId": id }));
        assert_eq!(state.browser_message(gone("other"), &mut owners, now), []);
        assert_eq!(
            to_client(&state.browser_message(gone("mine"), &mut owners, now)).len(),
            1
        );
    }
}
