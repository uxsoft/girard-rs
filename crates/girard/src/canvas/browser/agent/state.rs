//! What an agent's pages are doing, as the browser's events tell it.

use std::collections::{HashMap, VecDeque};

use serde_json::{Value, json};

/// Most console messages and requests kept of one page.
const MAX_CONSOLE: usize = 500;
/// How many document loads are remembered.
const MAX_LOADERS: usize = 50;
const MAX_REQUESTS: usize = 500;
/// Longest console message kept, in characters.
const MAX_MESSAGE_CHARS: usize = 2000;

/// A command an event calls for.
#[derive(Debug, PartialEq)]
pub struct Command {
    pub method: &'static str,
    pub params: Value,
    pub session: Option<String>,
}

#[derive(Debug, PartialEq)]
pub struct Dialog {
    /// `alert`, `confirm`, `prompt` or `beforeunload`.
    pub kind: String,
    pub message: String,
    /// The DevTools session to answer it in.
    pub session: String,
}

#[derive(Debug, PartialEq)]
pub struct ConsoleMessage {
    pub level: String,
    pub text: String,
}

#[derive(Debug)]
pub struct Request {
    /// As the tools number it.
    pub number: u64,
    pub id: String,
    pub session: String,
    /// The document load it belongs to.
    loader: String,
    pub kind: String,
    pub method: String,
    pub url: String,
    pub headers: Value,
    pub body: Option<String>,
    pub status: Option<u64>,
    pub response_headers: Value,
    pub mime: String,
    pub failed: Option<String>,
    pub finished: bool,
}

#[derive(Debug)]
pub struct Page {
    /// As the tools number it.
    pub id: u32,
    pub target: String,
    pub session: String,
    pub url: String,
    pub title: String,
    pub loading: bool,
    /// The latest document loads, the one shown last.
    pub loaders: VecDeque<String>,
    /// The latest navigation to have started.
    pub started: Option<Started>,
    /// Navigations seen, within a document too.
    pub navigations: u64,
    pub dialog: Option<Dialog>,
    pub console: VecDeque<ConsoleMessage>,
    pub requests: VecDeque<Request>,
    /// What a drag in progress carries, held back from the system.
    pub drag: Option<Value>,
    pub emulated: Option<Emulated>,
}

/// A navigation on its way to another document.
#[derive(Clone, Debug)]
pub struct Started {
    pub url: String,
    pub loader: String,
}

/// An emulated viewport, and the canvas view it stands in for.
#[derive(Clone, Copy, Debug)]
pub struct Emulated {
    pub mobile: bool,
    pub view: View,
}

/// The canvas view a page is drawn in.
#[derive(Clone, Copy, Debug)]
pub struct View {
    /// The screen's scale, which the canvas applies as the page's zoom.
    pub zoom: f64,
    /// Its size, in device pixels.
    pub width: f64,
    pub height: f64,
}

/// A DevTools session: a page's, or a frame's that runs in another process.
#[derive(Clone, Debug)]
pub struct Frame {
    pub page: u32,
    /// The session of the frame around it, and its frame id there.
    pub parent: Option<(String, String)>,
    /// Documents shown: elements read while this changed may be gone.
    pub documents: u64,
}

/// An element of a snapshot.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Element {
    pub session: String,
    /// Its `BackendNodeId`.
    pub node: i64,
}

#[derive(Default)]
pub struct State {
    pub pages: Vec<Page>,
    pub sessions: HashMap<String, Frame>,
    /// The page used last.
    pub current: Option<u32>,
    elements: HashMap<u64, Element>,
    refs: HashMap<Element, u64>,
    last_page: u32,
    last_ref: u64,
    last_request: u64,
}

fn text(value: &Value) -> String {
    value.as_str().unwrap_or_default().to_string()
}

fn push<T>(list: &mut VecDeque<T>, item: T, max: usize) {
    if list.len() >= max {
        list.pop_front();
    }
    list.push_back(item);
}

impl State {
    pub fn page(&self, id: u32) -> Option<&Page> {
        self.pages.iter().find(|page| page.id == id)
    }

    pub fn page_mut(&mut self, id: u32) -> Option<&mut Page> {
        self.pages.iter_mut().find(|page| page.id == id)
    }

    /// The ref of `element`, which stays the same between snapshots. Refs
    /// are never given out twice, so an old one can't name another element.
    pub fn reference(&mut self, element: Element) -> u64 {
        if let Some(reference) = self.refs.get(&element) {
            return *reference;
        }
        self.last_ref += 1;
        self.refs.insert(element.clone(), self.last_ref);
        self.elements.insert(self.last_ref, element);
        self.last_ref
    }

    /// The element with this ref, and its page.
    pub fn element(&self, reference: u64) -> Option<(Element, u32)> {
        let element = self.elements.get(&reference)?;
        let page = self.sessions.get(&element.session)?.page;
        Some((element.clone(), page))
    }

    /// Whether `element` is still one that a ref names.
    pub fn knows(&self, element: &Element) -> bool {
        self.refs.contains_key(element)
    }

    /// How many documents each of page `id`'s sessions has shown.
    pub fn documents(&self, id: u32) -> HashMap<String, u64> {
        self.sessions
            .iter()
            .filter(|(_, frame)| frame.page == id)
            .map(|(session, frame)| (session.clone(), frame.documents))
            .collect()
    }

    fn next_document(&mut self, session: &str) {
        if let Some(frame) = self.sessions.get_mut(session) {
            frame.documents += 1;
        }
    }

    fn forget_elements(&mut self, gone: impl Fn(&str) -> bool) {
        self.elements.retain(|_, element| !gone(&element.session));
        self.refs.retain(|element, _| !gone(&element.session));
    }

    fn forget_page(&mut self, id: u32) {
        self.pages.retain(|page| page.id != id);
        self.sessions.retain(|_, frame| frame.page != id);
        let sessions: Vec<String> = self.sessions.keys().cloned().collect();
        self.forget_elements(|session| !sessions.iter().any(|s| s == session));
        if self.current == Some(id) {
            self.current = None;
        }
    }

    /// Takes in an event; what to send because of it.
    pub fn apply(&mut self, event: &Value) -> Vec<Command> {
        let method = event["method"].as_str().unwrap_or_default();
        let params = &event["params"];
        let session = event["sessionId"].as_str();
        match method {
            "Target.attachedToTarget" => return self.attached(params, session),
            "Target.detachedFromTarget" => {
                let gone = text(&params["sessionId"]);
                if let Some(page) = self.pages.iter().find(|page| page.session == gone) {
                    self.forget_page(page.id);
                } else if self.sessions.remove(&gone).is_some() {
                    self.forget_elements(|session| session == gone);
                }
                return Vec::new();
            }
            "Target.targetInfoChanged" => {
                let info = &params["targetInfo"];
                if let Some(page) = self
                    .pages
                    .iter_mut()
                    .find(|page| info["targetId"] == page.target.as_str())
                {
                    page.url = text(&info["url"]);
                    page.title = text(&info["title"]);
                }
                return Vec::new();
            }
            "Target.targetDestroyed" => {
                let gone = self
                    .pages
                    .iter()
                    .find(|page| params["targetId"] == page.target.as_str())
                    .map(|page| page.id);
                if let Some(id) = gone {
                    self.forget_page(id);
                }
                return Vec::new();
            }
            _ => {}
        }
        let Some(session) = session else {
            return Vec::new();
        };
        let Some(frame) = self.sessions.get(session).cloned() else {
            return Vec::new();
        };
        // Another document's elements may reuse the numbers of this one's.
        if method == "Page.frameNavigated"
            && frame
                .parent
                .as_ref()
                .is_some_and(|(_, id)| params["frame"]["id"] == id.as_str())
        {
            self.forget_elements(|s| s == session);
            self.next_document(session);
            return Vec::new();
        }
        let id = frame.page;
        let number = self.last_request + 1;
        let Some(page) = self.page_mut(id) else {
            return Vec::new();
        };
        // A page's main frame has its target's id.
        let main = |frame: &Value| frame.as_str() == Some(page.target.as_str());
        match method {
            "Page.frameStartedLoading" if main(&params["frameId"]) => page.loading = true,
            "Page.frameStartedNavigating" if main(&params["frameId"]) => {
                page.started = Some(Started {
                    url: text(&params["url"]),
                    loader: text(&params["loaderId"]),
                });
            }
            "Page.frameStoppedLoading" if main(&params["frameId"]) => page.loading = false,
            "Page.frameNavigated" if main(&params["frame"]["id"]) => {
                let frame = &params["frame"];
                page.navigations += 1;
                let loader = text(&frame["loaderId"]);
                push(&mut page.loaders, loader.clone(), MAX_LOADERS);
                page.url = format!("{}{}", text(&frame["url"]), text(&frame["urlFragment"]));
                page.console.clear();
                page.requests.retain(|request| request.loader == loader);
                let session = page.session.clone();
                self.forget_elements(|s| s == session);
                self.next_document(&session);
            }
            "Page.navigatedWithinDocument" if main(&params["frameId"]) => {
                page.navigations += 1;
                page.url = text(&params["url"]);
            }
            "Page.javascriptDialogOpening" => {
                page.dialog = Some(Dialog {
                    kind: text(&params["type"]),
                    message: text(&params["message"]),
                    session: session.to_string(),
                });
            }
            "Page.javascriptDialogClosed" => page.dialog = None,
            "Input.dragIntercepted" => page.drag = Some(params["data"].clone()),
            "Runtime.consoleAPICalled" => {
                let args = params["args"].as_array().map(Vec::as_slice).unwrap_or(&[]);
                let parts: Vec<String> = args.iter().map(remote_object).collect();
                page.log(&text(&params["type"]), &parts.join(" "));
            }
            "Runtime.exceptionThrown" => {
                page.log("error", &exception(&params["exceptionDetails"]));
            }
            "Log.entryAdded" => {
                let entry = &params["entry"];
                let mut message = text(&entry["text"]);
                if let Some(url) = entry["url"].as_str() {
                    message.push_str(&format!(" ({url})"));
                }
                page.log(&text(&entry["level"]), &message);
            }
            "Network.requestWillBeSent" => {
                let sent = &params["request"];
                let request_id = text(&params["requestId"]);
                let url = text(&sent["url"]);
                if url.starts_with("data:") {
                    return Vec::new();
                }
                // A redirect goes on under the same id.
                page.requests.retain(|request| request.id != request_id);
                let request = Request {
                    number,
                    id: request_id,
                    session: session.to_string(),
                    loader: text(&params["loaderId"]),
                    kind: text(&params["type"]).to_lowercase(),
                    method: text(&sent["method"]),
                    url,
                    headers: sent["headers"].clone(),
                    body: sent["postData"].as_str().map(str::to_string),
                    status: None,
                    response_headers: Value::Null,
                    mime: String::new(),
                    failed: None,
                    finished: false,
                };
                push(&mut page.requests, request, MAX_REQUESTS);
                self.last_request = number;
            }
            "Network.responseReceived" | "Network.loadingFinished" | "Network.loadingFailed" => {
                let Some(request) = page
                    .requests
                    .iter_mut()
                    .find(|request| params["requestId"] == request.id.as_str())
                else {
                    return Vec::new();
                };
                match method {
                    "Network.responseReceived" => {
                        let response = &params["response"];
                        request.status = response["status"].as_u64();
                        request.response_headers = response["headers"].clone();
                        request.mime = text(&response["mimeType"]);
                    }
                    "Network.loadingFinished" => request.finished = true,
                    _ => request.failed = Some(text(&params["errorText"])),
                }
            }
            _ => {}
        }
        Vec::new()
    }

    /// A page, or a frame in another process, is there to drive.
    fn attached(&mut self, params: &Value, from: Option<&str>) -> Vec<Command> {
        let session = text(&params["sessionId"]);
        let info = &params["targetInfo"];
        let target = text(&info["targetId"]);
        let command = |method, params| Command {
            method,
            params,
            session: Some(session.clone()),
        };
        // Pages and frames report the same things. Only frames come attached
        // through a page; its workers stay out.
        let mut commands = vec![
            command("Page.enable", json!({})),
            command("DOM.enable", json!({})),
            command("Runtime.enable", json!({})),
            command("Log.enable", json!({})),
            command("Network.enable", json!({})),
            command(
                "Target.setAutoAttach",
                json!({
                    "autoAttach": true,
                    "waitForDebuggerOnStart": false,
                    "flatten": true,
                    "filter": [{ "type": "iframe" }, { "exclude": true }],
                }),
            ),
        ];
        match from {
            Some(parent) => {
                let Some(page) = self.sessions.get(parent).map(|frame| frame.page) else {
                    return Vec::new();
                };
                if info["type"] != "iframe" {
                    return Vec::new();
                }
                let parent = Some((parent.to_string(), target));
                self.sessions.insert(
                    session,
                    Frame {
                        page,
                        parent,
                        documents: 0,
                    },
                );
            }
            None => {
                if self.pages.iter().any(|page| page.target == target) {
                    return Vec::new();
                }
                // Pages behave as if in front, whichever tab the user has open.
                commands.push(command(
                    "Emulation.setFocusEmulationEnabled",
                    json!({ "enabled": true }),
                ));
                self.last_page += 1;
                let id = self.last_page;
                self.sessions.insert(
                    session.clone(),
                    Frame {
                        page: id,
                        parent: None,
                        documents: 0,
                    },
                );
                self.pages.push(Page {
                    id,
                    target,
                    session,
                    url: text(&info["url"]),
                    title: text(&info["title"]),
                    loading: false,
                    loaders: VecDeque::new(),
                    started: None,
                    navigations: 0,
                    dialog: None,
                    console: VecDeque::new(),
                    requests: VecDeque::new(),
                    drag: None,
                    emulated: None,
                });
            }
        }
        commands
    }
}

impl Page {
    fn log(&mut self, level: &str, message: &str) {
        let message = ConsoleMessage {
            level: level.to_string(),
            text: super::snapshot::shorten(message, MAX_MESSAGE_CHARS),
        };
        push(&mut self.console, message, MAX_CONSOLE);
    }
}

/// A console argument as the console shows it.
fn remote_object(object: &Value) -> String {
    if let Some(text) = object["value"].as_str() {
        return text.to_string();
    }
    if !object["value"].is_null() {
        return object["value"].to_string();
    }
    if let Some(properties) = object["preview"]["properties"].as_array() {
        let list = object["subtype"] == "array";
        let shown: Vec<String> = properties
            .iter()
            .map(|property| {
                let value = property["value"].as_str().unwrap_or("…");
                if list {
                    value.to_string()
                } else {
                    format!("{}: {value}", property["name"].as_str().unwrap_or_default())
                }
            })
            .collect();
        let more = if object["preview"]["overflow"] == true {
            ", …"
        } else {
            ""
        };
        let (open, close) = if list { ('[', ']') } else { ('{', '}') };
        return format!("{open}{}{more}{close}", shown.join(", "));
    }
    ["description", "unserializableValue", "subtype", "type"]
        .iter()
        .find_map(|key| object[*key].as_str())
        .unwrap_or_default()
        .to_string()
}

/// What an `ExceptionDetails` says.
pub fn exception(details: &Value) -> String {
    let thrown = &details["exception"];
    thrown["description"]
        .as_str()
        .map(str::to_string)
        .or_else(|| (!thrown["value"].is_null()).then(|| remote_object(thrown)))
        .unwrap_or_else(|| text(&details["text"]))
}
