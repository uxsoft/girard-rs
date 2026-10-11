//! Lets an agent's DevTools client (chrome-devtools-mcp) drive Wisp's
//! browser while seeing only the pages it opened, and popups those open.
//!
//! Each client gets a browser session of its own (`Target.attachToBrowserTarget`):
//! its root commands go there, so its target discovery and auto-attach are
//! its own. [`ProxyState`] translates between the two, filtering targets by
//! [`Owners`]. A page nobody has claimed yet (the browser announces new pages
//! before `Target.createTarget` answers) holds the client's messages back
//! until its owner is known.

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
const BLOCKED: [&str; 6] = [
    "Browser.close",
    "Browser.crash",
    "Browser.crashGpuProcess",
    "Target.attachToBrowserTarget",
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
        if let Some(object) = message.as_object_mut() {
            object.remove("id");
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
            return reply_error(format!("Wisp's browser doesn't allow {method}."));
        }
        let params = message.get("params").cloned().unwrap_or(json!({}));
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
            // Pages attach directly rather than through their tab targets,
            // whose ids say nothing about the page inside.
            message["params"]["filter"] = json!([
                { "type": "browser", "exclude": true },
                { "type": "tab", "exclude": true },
                {}
            ]);
            message["params"]["flatten"] = json!(true);
        }
        message["sessionId"] = json!(self.browser_session);
        FromClient::Forward {
            message,
            client_id,
            method,
        }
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
        // Ownership is recorded right away: an announcement of the page may
        // be waiting ahead of this reply.
        if let Some(id) = message.get("id").and_then(Value::as_u64)
            && let Some((_, method)) = self.pending.get(&id)
            && method == "Target.createTarget"
            && let Some(target) = message.pointer("/result/targetId").and_then(Value::as_str)
        {
            owners.set(target, Owner::Session(self.me.clone()));
        }
        self.held.push_back((now, message));
        self.drain(owners, now)
    }

    /// Releases held messages whose pages are now known, or waited too long.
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
                        self.announced.insert(target);
                        vec![Action::ToClient(event)]
                    }
                }
            }
            "Target.targetDestroyed" | "Target.targetCrashed" => {
                let known = if method == "Target.targetDestroyed" {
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
                        self.announced.insert(target);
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
        match kind {
            "browser" => Visibility::Visible,
            "page" => {
                let opener = info.get("openerId").and_then(Value::as_str);
                match owners.resolve(id, opener) {
                    Some(Owner::Session(s)) if s == self.me => Visibility::Visible,
                    Some(_) => Visibility::Hidden,
                    None if age >= HOLD_LIMIT => Visibility::Hidden,
                    None => Visibility::Unknown,
                }
            }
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
    let mut state = ProxyState::new(me, browser_session.clone());
    let mut tick = tokio::time::interval(Duration::from_millis(100));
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
            message = incoming.next() => {
                let Some(text) = message else { break };
                let Ok(message) = serde_json::from_str::<Value>(&text) else { continue };
                let outcome = state.client_message(message, &host.owners());
                match outcome {
                    FromClient::Reply(reply) => {
                        outgoing.unbounded_send(reply.to_string()).ok();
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
    fn created_pages_are_held_until_the_reply_names_their_owner() {
        let (mut state, mut owners) = state();
        forward(
            &mut state,
            &owners,
            json!({ "id": 9, "method": "Target.createTarget", "params": { "url": "about:blank" } }),
            50,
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
        let actions = state.browser_message(
            Arc::new(json!({ "id": 50, "sessionId": B, "result": { "targetId": "new" } })),
            &mut owners,
            now,
        );
        let sent = to_client(&actions);
        assert_eq!(sent.len(), 2);
        assert_eq!(sent[0]["method"], "Target.attachedToTarget");
        assert_eq!(sent[1]["id"], 9);
        assert_eq!(owners.get("new"), Some(&Owner::Session("me".into())));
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

    #[::core::prelude::v1::test]
    fn auto_attach_skips_tab_targets() {
        let (mut state, owners) = state();
        let sent = forward(
            &mut state,
            &owners,
            json!({ "id": 1, "method": "Target.setAutoAttach", "params": {
                "autoAttach": true, "waitForDebuggerOnStart": true, "flatten": true,
                "filter": [{ "type": "page", "exclude": true }, {}]
            } }),
            1,
        );
        assert_eq!(
            sent["params"]["filter"],
            json!([{ "type": "browser", "exclude": true }, { "type": "tab", "exclude": true }, {}])
        );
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

    /// Two agents on a real browser, next to the user's page; skipped when
    /// no browser is installed.
    #[::core::prelude::v1::test]
    #[ignore]
    fn real_clients_see_only_their_own_pages() {
        let Some(binary) = super::super::locate::find() else {
            eprintln!("no browser installed");
            return;
        };
        let profile = tempfile::tempdir().unwrap();
        let host = Arc::new(BrowserHost::launch(&binary, profile.path(), 1.).unwrap());
        futures::executor::block_on(host.init()).unwrap();
        let user =
            futures::executor::block_on(host.create_target("about:blank", Owner::User)).unwrap();

        struct Client {
            to: mpsc::UnboundedSender<String>,
            from: mpsc::UnboundedReceiver<String>,
            seen: Vec<Value>,
            next: u64,
        }
        impl Client {
            async fn call(&mut self, method: &str, params: Value) -> Value {
                self.next += 1;
                let id = self.next;
                self.to
                    .unbounded_send(
                        json!({ "id": id, "method": method, "params": params }).to_string(),
                    )
                    .unwrap();
                loop {
                    let text = tokio::time::timeout(Duration::from_secs(10), self.from.next())
                        .await
                        .expect("a reply in time")
                        .expect("the proxy is running");
                    let message: Value = serde_json::from_str(&text).unwrap();
                    if message["id"] == json!(id) {
                        return message;
                    }
                    self.seen.push(message);
                }
            }
            fn page_ids(reply: &Value) -> Vec<String> {
                reply["result"]["targetInfos"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .filter(|t| t["type"] == "page")
                    .map(|t| t["targetId"].as_str().unwrap().to_string())
                    .collect()
            }
        }
        let connect = |me: &str| {
            let (to, incoming) = mpsc::unbounded::<String>();
            let (outgoing, from) = mpsc::unbounded::<String>();
            crate::runtime::rt().spawn(run(host.clone(), me.to_string(), incoming, outgoing));
            Client {
                to,
                from,
                seen: Vec::new(),
                next: 0,
            }
        };
        let (mut a, mut b) = (connect("a"), connect("b"));
        crate::runtime::rt().block_on(async {
            let created = a
                .call("Target.createTarget", json!({ "url": "about:blank" }))
                .await;
            let mine = created["result"]["targetId"].as_str().unwrap().to_string();
            assert_eq!(host.owners().get(&mine), Some(&Owner::Session("a".into())));

            let listed = a.call("Target.getTargets", json!({})).await;
            assert_eq!(Client::page_ids(&listed), std::slice::from_ref(&mine));
            let listed = b.call("Target.getTargets", json!({})).await;
            assert!(Client::page_ids(&listed).is_empty(), "{listed}");

            let refused = b
                .call(
                    "Target.attachToTarget",
                    json!({ "targetId": mine, "flatten": true }),
                )
                .await;
            assert!(refused["error"].is_object());
            let refused = a
                .call(
                    "Target.attachToTarget",
                    json!({ "targetId": user, "flatten": true }),
                )
                .await;
            assert!(refused["error"].is_object());

            a.call(
                "Target.setAutoAttach",
                json!({ "autoAttach": true, "waitForDebuggerOnStart": false, "flatten": true }),
            )
            .await;
            // A round trip lets the attach events arrive.
            a.call("Browser.getVersion", json!({})).await;
            let attached: Vec<&str> = a
                .seen
                .iter()
                .filter(|m| m["method"] == "Target.attachedToTarget")
                .filter_map(|m| m["params"]["targetInfo"]["targetId"].as_str())
                .collect();
            assert_eq!(attached, [mine.as_str()]);
            let session = a
                .seen
                .iter()
                .find(|m| m["method"] == "Target.attachedToTarget")
                .and_then(|m| m["params"]["sessionId"].as_str())
                .unwrap()
                .to_string();
            a.next += 1;
            let id = a.next;
            a.to.unbounded_send(
                json!({
                    "id": id,
                    "sessionId": session,
                    "method": "Runtime.evaluate",
                    "params": { "expression": "1 + 1", "returnByValue": true },
                })
                .to_string(),
            )
            .unwrap();
            loop {
                let text = tokio::time::timeout(Duration::from_secs(10), a.from.next())
                    .await
                    .unwrap()
                    .unwrap();
                let message: Value = serde_json::from_str(&text).unwrap();
                if message["id"] == json!(id) {
                    assert_eq!(message["result"]["result"]["value"], 2);
                    assert_eq!(message["sessionId"], json!(session));
                    break;
                }
            }
            let closed = b.call("Browser.close", json!({})).await;
            assert!(closed["error"].is_object());
        });
        assert!(!host.exited());
        host.shutdown(Duration::from_secs(5));
    }
}
