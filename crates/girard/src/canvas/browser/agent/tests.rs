use std::sync::atomic::{AtomicBool, Ordering};

use futures::channel::mpsc;

use super::snapshot::{Document, render};
use super::state::Element;
use super::*;
use crate::local_server::{BrowserCall, Destination};

/// A browser that answers commands with `reply(command)`, or stays quiet for
/// `None`, and sends what `events` is given.
fn fake(
    reply: impl Fn(&Value) -> Option<Value> + Send + 'static,
) -> (Arc<AgentBrowser>, mpsc::UnboundedSender<String>) {
    let (cdp, mut commands, answers) = Cdp::in_process();
    let events = answers.clone();
    tokio::spawn(async move {
        while let Some(text) = commands.next().await {
            let command: Value = serde_json::from_str(&text).unwrap();
            if let Some(mut answer) = reply(&command) {
                answer["id"] = command["id"].clone();
                answers.unbounded_send(answer.to_string()).ok();
            }
        }
    });
    (AgentBrowser::drive(cdp), events)
}

fn send(events: &mpsc::UnboundedSender<String>, event: Value) {
    events.unbounded_send(event.to_string()).unwrap();
}

/// Attaches page `target` under session `S-<target>`.
fn attach(events: &mpsc::UnboundedSender<String>, target: &str) {
    send(
        events,
        json!({ "method": "Target.attachedToTarget", "params": {
            "sessionId": format!("S-{target}"),
            "targetInfo": { "targetId": target, "type": "page", "url": "http://x/", "title": "X" },
        } }),
    );
}

fn of_page(method: &str, params: Value) -> Value {
    json!({ "method": method, "params": params, "sessionId": "S-P" })
}

fn text(result: Result<Value, String>) -> String {
    let value = result.unwrap();
    let blocks = value.as_object().unwrap().values().next().unwrap();
    blocks[0]["text"].as_str().unwrap().to_string()
}

fn ok(result: Value) -> Option<Value> {
    Some(json!({ "result": result }))
}

/// Answers what a click on the page's only button, node 7, takes.
fn button_page(command: &Value) -> Option<Value> {
    match command["method"].as_str().unwrap() {
        "Page.getFrameTree" => ok(json!({ "frameTree": { "frame": { "id": "P" } } })),
        "Accessibility.getFullAXTree" => ok(json!({ "nodes": [
            { "nodeId": "1", "role": { "value": "RootWebArea" }, "name": { "value": "X" },
              "childIds": ["2"] },
            { "nodeId": "2", "role": { "value": "button" }, "name": { "value": "Go" },
              "backendDOMNodeId": 7 },
        ] })),
        "DOM.getContentQuads" => ok(json!({ "quads": [[10, 10, 30, 10, 30, 20, 10, 20]] })),
        "Page.getLayoutMetrics" => ok(json!({ "cssVisualViewport": {
            "pageX": 0, "pageY": 0, "clientWidth": 800, "clientHeight": 600 } })),
        _ => ok(json!({})),
    }
}

const SNAPSHOT: BrowserCall = BrowserCall::Snapshot {
    page: None,
    element: None,
};
const CLICK: BrowserCall = BrowserCall::Click {
    element: 1,
    double: false,
};

#[tokio::test]
async fn a_dialog_a_click_opens_is_told_and_blocks_the_page() {
    let (to_events, events_rx) = std::sync::mpsc::channel::<mpsc::UnboundedSender<String>>();
    let events_rx = std::sync::Mutex::new(events_rx);
    let (browser, events) = fake(move |command| {
        if command["method"] == "Input.dispatchMouseEvent"
            && command["params"]["type"] == "mouseReleased"
        {
            // The release is answered only once the dialog is.
            let events = events_rx.lock().unwrap().recv().unwrap();
            send(
                &events,
                of_page(
                    "Page.javascriptDialogOpening",
                    json!({ "type": "confirm", "message": "Sure?" }),
                ),
            );
            return None;
        }
        button_page(command)
    });
    to_events.send(events.clone()).unwrap();
    attach(&events, "P");
    browser.attached(&["P".into()]).await;
    assert_eq!(
        text(browser.run(SNAPSHOT, None, false).await),
        "- document \"X\"\n  - button \"Go\" [ref=e1]\n"
    );
    let clicked = text(browser.run(CLICK, None, false).await);
    assert!(clicked.contains("\"Sure?\""), "{clicked}");
    let stuck = browser.run(SNAPSHOT, None, false).await.unwrap_err();
    assert!(stuck.contains("browser_dialog"), "{stuck}");
    // The list still works, and says so.
    let pages = text(browser.run(BrowserCall::Pages, None, false).await);
    assert!(pages.contains("shows a dialog"), "{pages}");
}

#[tokio::test]
async fn refs_end_with_their_page_and_are_not_reused() {
    let (browser, events) = fake(button_page);
    attach(&events, "P");
    browser.attached(&["P".into()]).await;
    browser.run(SNAPSHOT, None, false).await.unwrap();
    // The same element keeps its ref.
    assert!(text(browser.run(SNAPSHOT, None, false).await).contains("[ref=e1]"));
    send(
        &events,
        of_page(
            "Page.frameNavigated",
            json!({ "frame": { "id": "P", "loaderId": "L2", "url": "http://x/2" } }),
        ),
    );
    let there = browser
        .wait_until(Duration::from_secs(5), |state| {
            state.pages[0].navigations == 1
        })
        .await;
    assert!(there);
    let error = browser.run(CLICK, None, false).await.unwrap_err();
    assert!(error.contains("browser_snapshot"), "{error}");
    assert!(text(browser.run(SNAPSHOT, None, false).await).contains("[ref=e2]"));
}

#[tokio::test]
async fn elements_that_went_or_hide_say_so() {
    let gone = Arc::new(AtomicBool::new(false));
    let seen = gone.clone();
    let (browser, events) = fake(move |command| match command["method"].as_str() {
        Some("DOM.scrollIntoViewIfNeeded") if seen.load(Ordering::Relaxed) => Some(
            json!({ "error": { "code": -32000, "message": "No node found for given backend id" } }),
        ),
        Some("DOM.getContentQuads") => ok(json!({ "quads": [] })),
        _ => button_page(command),
    });
    attach(&events, "P");
    browser.attached(&["P".into()]).await;
    browser.run(SNAPSHOT, None, false).await.unwrap();
    let hidden = browser.run(CLICK, None, false).await.unwrap_err();
    assert!(hidden.contains("isn't visible"), "{hidden}");
    gone.store(true, Ordering::Relaxed);
    let stale = browser.run(CLICK, None, false).await.unwrap_err();
    assert!(stale.contains("browser_snapshot"), "{stale}");
}

#[tokio::test(start_paused = true)]
async fn a_page_that_hangs_times_out() {
    let (browser, events) = fake(|_| None);
    attach(&events, "P");
    browser.attached(&["P".into()]).await;
    let error = browser.run(SNAPSHOT, None, false).await.unwrap_err();
    assert!(error.contains("didn't answer"), "{error}");
}

#[tokio::test]
async fn a_closed_browser_ends_calls_and_the_connection_its_last_user() {
    let (browser, events) = fake(|_| None);
    attach(&events, "P");
    browser.attached(&["P".into()]).await;
    let weak = Arc::downgrade(&browser);
    drop(browser);
    tokio::task::yield_now().await;
    assert!(weak.upgrade().is_none());

    let (cdp, commands, answers) = Cdp::in_process();
    let browser = AgentBrowser::drive(cdp);
    attach(&answers, "P");
    browser.attached(&["P".into()]).await;
    let closed = browser.cdp.closed();
    drop((commands, answers));
    closed.await;
    let error = browser.run(SNAPSHOT, None, false).await.unwrap_err();
    assert!(error.contains("closed"), "{error}");
    assert!(browser.is_closed());
}

/// A browser that answers `Page.navigate` with `answer`, and then sends the
/// page's `events`.
async fn opens(answer: Value, events: Vec<Value>) -> Result<Value, String> {
    let (to_events, events_rx) = std::sync::mpsc::channel::<mpsc::UnboundedSender<String>>();
    let events_rx = std::sync::Mutex::new(events_rx);
    let (browser, sender) = fake(move |command| match command["method"].as_str() {
        Some("Page.navigate") => {
            let sender = events_rx.lock().unwrap().recv().unwrap();
            for event in &events {
                send(&sender, event.clone());
            }
            ok(answer.clone())
        }
        Some("Runtime.evaluate") => ok(json!({ "result": { "value": "There" } })),
        _ => ok(json!({})),
    });
    to_events.send(sender.clone()).unwrap();
    attach(&sender, "P");
    browser.attached(&["P".into()]).await;
    let to = Destination::Url("http://x/go".into());
    let call = BrowserCall::Navigate { page: None, to };
    tokio::time::timeout(Duration::from_secs(5), browser.run(call, None, false))
        .await
        .expect("no waiting for what won't come")
}

fn started(loader: &str) -> Value {
    of_page(
        "Page.frameStartedNavigating",
        json!({ "frameId": "P", "loaderId": loader, "url": "http://x/go" }),
    )
}

fn navigated(loader: &str, url: &str) -> Value {
    of_page(
        "Page.frameNavigated",
        json!({ "frame": { "id": "P", "loaderId": loader, "url": url } }),
    )
}

#[tokio::test]
async fn a_navigation_begun_anew_is_followed() {
    let aborted = json!({ "loaderId": "L1", "errorText": "net::ERR_ABORTED" });
    let events = vec![started("L1"), started("L2"), navigated("L2", "http://x/go")];
    let report = text(opens(aborted.clone(), events).await);
    assert!(report.contains("Loaded http://x/go"), "{report}");
    // Aborted for good.
    let error = opens(aborted, vec![started("L1")]).await.unwrap_err();
    assert!(error.contains("didn't load"), "{error}");
    let download = json!({
        "loaderId": "L1", "errorText": "net::ERR_ABORTED", "isDownload": true,
    });
    let error = opens(download, Vec::new()).await.unwrap_err();
    assert!(error.contains("download"), "{error}");
}

#[tokio::test]
async fn going_to_a_place_in_the_page_needs_no_load() {
    let moved = of_page(
        "Page.navigatedWithinDocument",
        json!({ "frameId": "P", "url": "http://x/go#there" }),
    );
    let report = text(opens(json!({ "frameId": "P" }), vec![moved]).await);
    assert!(report.contains("Loaded http://x/go#there"), "{report}");
}

#[tokio::test]
async fn a_page_that_redirects_itself_while_loading_has_loaded() {
    let events = vec![
        started("L1"),
        navigated("L1", "http://x/go"),
        navigated("L2", "http://x/login"),
    ];
    let report = text(opens(json!({ "loaderId": "L1" }), events).await);
    assert!(report.contains("Loaded http://x/login"), "{report}");
}

fn attached_state() -> State {
    let mut state = State::default();
    let commands = state.apply(&json!({
        "method": "Target.attachedToTarget",
        "params": { "sessionId": "S-P",
            "targetInfo": { "targetId": "P", "type": "page", "url": "about:blank" } },
    }));
    assert!(commands.iter().any(|c| c.method == "Network.enable"));
    state
}

#[::core::prelude::v1::test]
fn a_navigation_starts_the_console_and_requests_over() {
    let mut state = attached_state();
    let request = |id: &str, loader: &str| {
        of_page(
            "Network.requestWillBeSent",
            json!({ "requestId": id, "loaderId": loader, "type": "Document",
                "request": { "method": "GET", "url": format!("http://x/{id}") } }),
        )
    };
    state.apply(&request("old", "L1"));
    state.apply(&of_page(
        "Runtime.consoleAPICalled",
        json!({ "type": "log", "args": [{ "type": "string", "value": "before" }] }),
    ));
    // The next document is asked for before the page is at it.
    state.apply(&request("new", "L2"));
    state.apply(&of_page(
        "Page.frameNavigated",
        json!({ "frame": { "id": "P", "loaderId": "L2", "url": "http://x/new" } }),
    ));
    let page = &state.pages[0];
    assert!(page.console.is_empty());
    let urls: Vec<&str> = page.requests.iter().map(|r| r.url.as_str()).collect();
    assert_eq!(urls, ["http://x/new"]);
    // A frame's navigation leaves them.
    state.apply(&of_page(
        "Page.frameNavigated",
        json!({ "frame": { "id": "inner", "parentId": "P", "loaderId": "L3" } }),
    ));
    assert_eq!(state.pages[0].requests.len(), 1);
}

#[::core::prelude::v1::test]
fn the_console_is_bounded_and_shows_objects() {
    let mut state = attached_state();
    for n in 0..600 {
        state.apply(&of_page(
            "Runtime.consoleAPICalled",
            json!({ "type": "log", "args": [{ "type": "number", "value": n }] }),
        ));
    }
    let console = &state.pages[0].console;
    assert_eq!(console.len(), 500);
    assert_eq!(console.back().unwrap().text, "599");
    state.apply(&of_page(
        "Runtime.consoleAPICalled",
        json!({ "type": "log", "args": [
            { "type": "string", "value": "got" },
            { "type": "object", "preview": { "overflow": true,
                "properties": [{ "name": "a", "value": "1" }] } },
            { "type": "undefined" },
        ] }),
    ));
    state.apply(&of_page(
        "Runtime.exceptionThrown",
        json!({ "exceptionDetails": { "text": "Uncaught",
            "exception": { "description": "Error: no" } } }),
    ));
    let console = &state.pages[0].console;
    assert_eq!(console[498].text, "got {a: 1, …} undefined");
    assert_eq!(console[499].text, "Error: no");
    assert_eq!(console[499].level, "error");
}

#[::core::prelude::v1::test]
fn frames_in_other_processes_belong_to_their_page_and_workers_to_none() {
    let mut state = attached_state();
    let child = |session: &str, kind: &str| {
        json!({ "method": "Target.attachedToTarget", "sessionId": "S-P", "params": {
            "sessionId": session, "targetInfo": { "targetId": "F", "type": kind } } })
    };
    assert!(state.apply(&child("W", "worker")).is_empty());
    assert!(!state.apply(&child("S-F", "iframe")).is_empty());
    assert_eq!(state.pages.len(), 1);
    let element = Element {
        session: "S-F".into(),
        node: 3,
    };
    let reference = state.reference(element.clone());
    assert_eq!(state.element(reference), Some((element, 1)));
    state.apply(
        &json!({ "method": "Target.detachedFromTarget", "sessionId": "S-P",
        "params": { "sessionId": "S-F" } }),
    );
    assert_eq!(state.element(reference), None);
    assert_eq!(state.pages.len(), 1);
    state.apply(&json!({ "method": "Target.targetDestroyed", "params": { "targetId": "P" } }));
    assert!(state.pages.is_empty() && state.sessions.is_empty());
}

fn node(id: &str, role: &str, name: &str, children: &[&str]) -> Value {
    json!({ "nodeId": id, "role": { "value": role }, "name": { "value": name },
        "childIds": children, "backendDOMNodeId": id.parse::<i64>().unwrap() })
}

#[::core::prelude::v1::test]
fn snapshots_leave_out_what_says_nothing_and_include_frames() {
    let mut field = node("5", "textbox", "Name", &[]);
    field["value"] = json!({ "value": "Ada" });
    field["properties"] = json!([
        { "name": "focused", "value": { "value": true } },
        { "name": "required", "value": { "value": false } },
    ]);
    let mut ignored = node("3", "generic", "", &["4", "5", "7"]);
    ignored["ignored"] = json!(true);
    let page = Document {
        session: "S".into(),
        nodes: vec![
            node("1", "RootWebArea", "Home", &["2"]),
            node("2", "generic", "", &["3"]),
            ignored,
            node("4", "button", "Save \"now\"", &["6"]),
            node("6", "StaticText", "Save \"now\"", &[]),
            field,
            node("7", "Iframe", "", &[]),
        ],
        owner: None,
    };
    let frame = Document {
        session: "S".into(),
        nodes: vec![
            node("11", "RootWebArea", "", &["12"]),
            node("12", "StaticText", "Inside", &[]),
        ],
        owner: Some(Element {
            session: "S".into(),
            node: 7,
        }),
    };
    let documents = [frame, page];
    let render = |only: Option<&Element>| render(&documents, only, |element| element.node as u64);
    assert_eq!(
        render(None).unwrap(),
        "- document \"Home\" [ref=e1]
  - button \"Save \\\"now\\\"\" [ref=e4]
  - textbox \"Name\" [ref=e5] value=\"Ada\" focused
  - Iframe [ref=e7]
    - document [ref=e11]
      - text \"Inside\"
"
    );
    let element = |node| Element {
        session: "S".into(),
        node,
    };
    assert_eq!(
        render(Some(&element(5))).unwrap(),
        "- textbox \"Name\" [ref=e5] value=\"Ada\" focused\n"
    );
    assert_eq!(render(Some(&element(99))), None);
}

#[::core::prelude::v1::test]
fn long_snapshots_are_cut_with_a_note() {
    let ids: Vec<String> = (2..5000).map(|n| n.to_string()).collect();
    let children: Vec<&str> = ids.iter().map(String::as_str).collect();
    let mut nodes = vec![node("1", "RootWebArea", "", &children)];
    nodes.extend(ids.iter().map(|id| node(id, "button", "A button", &[])));
    let documents = [Document {
        session: "S".into(),
        nodes,
        owner: None,
    }];
    let text = render(&documents, None, |element| element.node as u64).unwrap();
    assert!(text.chars().count() < 51_000);
    assert!(text.contains("was cut"));
}

#[::core::prelude::v1::test]
fn sandboxed_agents_get_no_urls_of_this_computers_files() {
    for url in [
        "file:///etc/passwd",
        "FILE:///etc/passwd",
        " file:/etc/passwd",
        "fi\nle:///etc/passwd",
        "view-source:file:///etc/passwd",
        "chrome://settings",
        "devtools://devtools",
        "about:version",
    ] {
        assert!(destination(url, true).is_err(), "{url:?}");
    }
    assert!(destination("file:///tmp/a.html", false).is_ok());
    for (url, want) in [
        ("http://localhost:3000", "http://localhost:3000/"),
        ("localhost:3000/app", "http://localhost:3000/app"),
        ("example.com", "https://example.com/"),
        ("about:blank", "about:blank"),
        ("data:text/html,<p>a b</p>", "data:text/html,<p>a b</p>"),
    ] {
        assert_eq!(destination(url, true).as_deref(), Ok(want));
    }
    for url in ["javascript:alert(1)", "two words", "nothing"] {
        assert!(destination(url, false).is_err(), "{url}");
    }
}

/// Commands a fake browser was sent.
type Noted = Arc<std::sync::Mutex<Vec<Value>>>;

/// Notes the commands it passes on to `reply`.
fn noting(
    reply: impl Fn(&Value) -> Option<Value> + Send + 'static,
) -> (Noted, impl Fn(&Value) -> Option<Value> + Send + 'static) {
    let noted = Arc::new(std::sync::Mutex::new(Vec::new()));
    let notes = noted.clone();
    let reply = move |command: &Value| {
        notes.lock().unwrap().push(command.clone());
        reply(command)
    };
    (noted, reply)
}

/// Waits for a command `wanted` holds of.
async fn sent(noted: &std::sync::Mutex<Vec<Value>>, wanted: impl Fn(&Value) -> bool) {
    let look = async {
        while !noted.lock().unwrap().iter().any(&wanted) {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    };
    tokio::time::timeout(Duration::from_secs(5), look)
        .await
        .unwrap_or_else(|_| panic!("not sent; only {:#?}", noted.lock().unwrap()));
}

fn alert() -> Value {
    of_page(
        "Page.javascriptDialogOpening",
        json!({ "type": "alert", "message": "Hi" }),
    )
}

#[tokio::test]
async fn opening_uses_only_the_page_made_for_it() {
    let made = std::sync::Mutex::new(0);
    let (to_events, events_rx) = std::sync::mpsc::channel::<mpsc::UnboundedSender<String>>();
    let events_rx = std::sync::Mutex::new(events_rx);
    let (noted, reply) = noting(move |command| match command["method"].as_str() {
        Some("Target.createTarget") => {
            let events = events_rx.lock().unwrap().recv().unwrap();
            let mut made = made.lock().unwrap();
            *made += 1;
            attach(&events, &format!("New{made}"));
            ok(json!({ "targetId": format!("New{made}") }))
        }
        Some("Page.navigate") => Some(json!({ "error": { "code": 1, "message": "enough" } })),
        _ => ok(json!({})),
    });
    let (browser, events) = fake(reply);
    to_events.send(events.clone()).unwrap();
    to_events.send(events.clone()).unwrap();
    for target in ["Popup", "Spare"] {
        send(
            &events,
            json!({ "method": "Target.attachedToTarget", "params": {
                "sessionId": format!("S-{target}"),
                "targetInfo": { "targetId": target, "type": "page", "url": "about:blank" },
            } }),
        );
    }
    browser.attached(&["Popup".into(), "Spare".into()]).await;
    let open = || BrowserCall::Open {
        url: "http://x/".into(),
    };
    let (first, second, third) = tokio::join!(
        browser.run(open(), Some("Spare"), false),
        browser.run(open(), None, false),
        browser.run(open(), None, false),
    );
    for error in [first, second, third] {
        assert!(error.unwrap_err().contains("enough"));
    }
    let mut went: Vec<String> = noted
        .lock()
        .unwrap()
        .iter()
        .filter(|command| command["method"] == "Page.navigate")
        .map(|command| command["sessionId"].as_str().unwrap().to_string())
        .collect();
    went.sort();
    assert_eq!(went, ["S-New1", "S-New2", "S-Spare"]);
}

#[tokio::test]
async fn a_drag_cut_short_lets_go() {
    let (to_events, events_rx) = std::sync::mpsc::channel::<mpsc::UnboundedSender<String>>();
    let events_rx = std::sync::Mutex::new(events_rx);
    let (noted, reply) = noting(move |command| {
        let params = &command["params"];
        match command["method"].as_str() {
            Some("Input.dispatchMouseEvent") if params["type"] == "mousePressed" => {
                let events = events_rx.lock().unwrap().recv().unwrap();
                let data = json!({ "data": { "items": [] } });
                send(&events, of_page("Input.dragIntercepted", data));
                events_rx.lock().unwrap().recv().unwrap();
                ok(json!({}))
            }
            Some("Input.dispatchDragEvent") if params["type"] == "drop" => {
                let events = events_rx.lock().unwrap().recv().unwrap();
                send(&events, alert());
                None
            }
            _ => button_page(command),
        }
    });
    let (browser, events) = fake(reply);
    for _ in 0..3 {
        to_events.send(events.clone()).unwrap();
    }
    attach(&events, "P");
    browser.attached(&["P".into()]).await;
    browser.run(SNAPSHOT, None, false).await.unwrap();
    let drag = BrowserCall::Drag { from: 1, to: 1 };
    let dragged = text(browser.run(drag, None, false).await);
    assert!(dragged.contains("\"Hi\""), "{dragged}");
    let off = |command: &Value| {
        command["method"] == "Input.setInterceptDrags" && command["params"]["enabled"] == false
    };
    sent(&noted, off).await;
    let noted = noted.lock().unwrap();
    let released = |command: &&Value| command["params"]["type"] == "mouseReleased";
    assert_eq!(noted.iter().filter(released).count(), 1);
    assert_eq!(noted.iter().filter(|command| off(command)).count(), 1);
    let at = |wanted: &dyn Fn(&Value) -> bool| noted.iter().position(wanted).unwrap();
    assert!(at(&|command| released(&command)) < at(&off));
}

#[tokio::test]
async fn a_dialog_right_after_loading_is_told_at_once() {
    let (to_events, events_rx) = std::sync::mpsc::channel::<mpsc::UnboundedSender<String>>();
    let events_rx = std::sync::Mutex::new(events_rx);
    let (browser, events) = fake(move |command| match command["method"].as_str() {
        Some("Page.navigate") => {
            let events = events_rx.lock().unwrap().recv().unwrap();
            send(&events, navigated("L1", "http://x/go"));
            ok(json!({ "loaderId": "L1" }))
        }
        // The page alerts before it says its title.
        Some("Runtime.evaluate") => {
            let events = events_rx.lock().unwrap().recv().unwrap();
            send(&events, alert());
            None
        }
        _ => ok(json!({})),
    });
    to_events.send(events.clone()).unwrap();
    to_events.send(events.clone()).unwrap();
    attach(&events, "P");
    browser.attached(&["P".into()]).await;
    let to = Destination::Url("http://x/go".into());
    let call = BrowserCall::Navigate { page: None, to };
    let report = tokio::time::timeout(Duration::from_secs(5), browser.run(call, None, false))
        .await
        .expect("no waiting for the title");
    let report = text(report);
    assert!(report.contains("\"Hi\""), "{report}");
}

#[tokio::test(start_paused = true)]
async fn a_busy_page_is_loaded_without_its_title() {
    let (to_events, events_rx) = std::sync::mpsc::channel::<mpsc::UnboundedSender<String>>();
    let events_rx = std::sync::Mutex::new(events_rx);
    let (browser, events) = fake(move |command| match command["method"].as_str() {
        Some("Page.navigate") => {
            let events = events_rx.lock().unwrap().recv().unwrap();
            send(&events, navigated("L1", "http://x/go"));
            ok(json!({ "loaderId": "L1" }))
        }
        Some("Runtime.evaluate") => None,
        _ => ok(json!({})),
    });
    to_events.send(events.clone()).unwrap();
    attach(&events, "P");
    browser.attached(&["P".into()]).await;
    let start = tokio::time::Instant::now();
    let to = Destination::Url("http://x/go".into());
    let call = BrowserCall::Navigate { page: None, to };
    let report = text(browser.run(call, None, false).await);
    assert!(report.contains("Loaded http://x/go"), "{report}");
    assert!(start.elapsed() < Duration::from_secs(3));
}

/// A button page that goes to another document as its tree is read, for the
/// first `times`; `frame` is the frame that does.
fn restless(times: usize, frame: Value) -> (Arc<AgentBrowser>, mpsc::UnboundedSender<String>) {
    let (to_events, events_rx) = std::sync::mpsc::channel::<mpsc::UnboundedSender<String>>();
    let events_rx = std::sync::Mutex::new((events_rx, 0));
    let (browser, events) = fake(move |command| {
        let on_page = command["sessionId"] == "S-P";
        if command["method"] == "Accessibility.getFullAXTree" && on_page {
            let mut events_rx = events_rx.lock().unwrap();
            if events_rx.1 < times {
                events_rx.1 += 1;
                send(&events_rx.0.recv().unwrap(), frame.clone());
            }
        }
        button_page(command)
    });
    for _ in 0..times {
        to_events.send(events.clone()).unwrap();
    }
    attach(&events, "P");
    (browser, events)
}

#[tokio::test]
async fn a_snapshot_gives_no_refs_to_a_document_that_went() {
    let (browser, _events) = restless(1, navigated("L2", "http://x/2"));
    browser.attached(&["P".into()]).await;
    let read = text(browser.run(SNAPSHOT, None, false).await);
    // Read anew, and its refs are good.
    assert!(read.contains("[ref=e1]"), "{read}");
    assert_eq!(browser.state.locked().pages[0].navigations, 1);
    browser.run(CLICK, None, false).await.unwrap();

    let (browser, _events) = restless(10, navigated("L2", "http://x/2"));
    browser.attached(&["P".into()]).await;
    let error = browser.run(SNAPSHOT, None, false).await.unwrap_err();
    assert!(error.contains("other documents"), "{error}");
    assert!(browser.state.locked().element(1).is_none());
}

#[tokio::test]
async fn a_frame_that_never_rests_leaves_its_page_readable() {
    let mut moved = navigated("L9", "http://ad/");
    moved["sessionId"] = json!("S-F");
    moved["params"]["frame"]["id"] = json!("F");
    let (browser, events) = restless(10, moved);
    send(
        &events,
        json!({ "method": "Target.attachedToTarget", "sessionId": "S-P", "params": {
            "sessionId": "S-F", "targetInfo": { "targetId": "F", "type": "iframe" } } }),
    );
    browser.attached(&["P".into()]).await;
    browser
        .wait_until(Duration::from_secs(5), |state| state.sessions.len() == 2)
        .await;
    let read = text(browser.run(SNAPSHOT, None, false).await);
    assert!(read.contains("button \"Go\""), "{read}");
}

#[tokio::test(start_paused = true)]
async fn a_viewport_the_browser_did_not_confirm_is_undone() {
    let (noted, reply) = noting(|command| match command["method"].as_str() {
        Some("Emulation.setDeviceMetricsOverride") if command["params"]["width"] == 500 => None,
        Some("Runtime.evaluate") => {
            ok(json!({ "result": { "type": "object", "value": [800, 600] } }))
        }
        Some("Page.getLayoutMetrics") => {
            ok(json!({ "cssVisualViewport": { "zoom": 2, "clientWidth": 800 } }))
        }
        _ => ok(json!({})),
    });
    let (browser, events) = fake(reply);
    attach(&events, "P");
    browser.attached(&["P".into()]).await;
    let phone = |width| BrowserCall::Emulate {
        page: None,
        viewport: Some(crate::local_server::BrowserViewport::Size {
            width,
            height: 800,
            mobile: true,
        }),
        color_scheme: None,
    };
    browser.run(phone(390), None, false).await.unwrap();
    assert!(browser.state.locked().pages[0].emulated.unwrap().mobile);
    let error = browser.run(phone(500), None, false).await.unwrap_err();
    assert!(error.contains("didn't answer"), "{error}");
    assert!(browser.state.locked().pages[0].emulated.is_none());
    sent(&noted, |command| {
        command["method"] == "Emulation.clearDeviceMetricsOverride"
    })
    .await;
}
