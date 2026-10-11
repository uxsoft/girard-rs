//! The browser tab: a URL bar over the page, drawn from the frames the
//! browser streams while the tab is shown, with mouse, keys and the
//! clipboard passed through to the page.

use std::sync::Arc;
use std::time::{Duration, Instant};

use futures::StreamExt as _;
use gpui_kit::assets::IconName as Lucide;
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Sizable as _, StyledExt as _,
    button::ButtonVariants as _,
    h_flex,
    input::{self, Input, InputEvent, InputState},
    progress::Progress,
    v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use serde_json::{Value, json};

use super::host::BrowserHost;
use super::hub::{BrowserHub, Fetch};
use super::{
    BrowserBack, BrowserCopy, BrowserCut, BrowserFocusUrl, BrowserForward, BrowserPaste,
    BrowserReload, CONTEXT, Owner, PAGE_CONTEXT, keys,
};

/// How often the tab checks whether it is shown and how big it is.
const TICK: Duration = Duration::from_millis(250);
/// How recently the page must have been drawn to count as shown.
const SHOWN: Duration = Duration::from_millis(700);

/// Reads the selected text, in a text field or the page.
const SELECTION_JS: &str = "(() => { const e = document.activeElement; \
if (e && (e.tagName === 'INPUT' || e.tagName === 'TEXTAREA') && typeof e.selectionStart === 'number') \
return e.value.substring(e.selectionStart, e.selectionEnd); return String(getSelection()); })()";

pub enum BrowserViewEvent {
    /// The page's title or URL changed.
    Changed,
}

/// What the tab opens: a new page, or one already open.
pub enum Open {
    Url(String),
    Target(String),
}

enum State {
    Starting,
    /// No browser is installed.
    Missing,
    Failed(String),
    Ready(Page),
}

#[derive(Clone)]
struct Page {
    host: Arc<BrowserHost>,
    target: String,
    session: String,
}

impl Page {
    fn send(&self, method: &str, params: Value) {
        self.host.cdp.send(method, params, Some(&self.session));
    }

    fn call(
        &self,
        method: &str,
        params: Value,
    ) -> impl Future<Output = Result<Value, super::cdp::CdpError>> + Send + 'static {
        self.host.cdp.call(method, params, Some(&self.session))
    }
}

/// The latest frame and the viewport it shows, in CSS pixels.
struct Frame {
    image: Arc<RenderImage>,
    viewport: Size<f32>,
}

struct Dialog {
    message: String,
    kind: String,
    prompt: Option<Entity<InputState>>,
}

pub struct BrowserView {
    scope: String,
    owner: Option<String>,
    owner_label: Option<SharedString>,
    hub: Entity<BrowserHub>,
    state: State,
    url: String,
    title: Option<String>,
    url_input: Entity<InputState>,
    page_focus: FocusHandle,
    frame: Option<Frame>,
    /// The frame before the latest, released from the GPU next time.
    retired: Option<Arc<RenderImage>>,
    /// Where the page area was last laid out, and where the frame was drawn.
    page_bounds: Option<Bounds<Pixels>>,
    image_bounds: Option<Bounds<Pixels>>,
    drawn: Option<Instant>,
    /// The viewport size (CSS px) and scale the screencast runs at.
    casting: Option<(u32, u32, f32)>,
    applying: bool,
    loading: bool,
    can_back: bool,
    can_forward: bool,
    history: Vec<(i64, String)>,
    history_ix: usize,
    dialog: Option<Dialog>,
    crashed: bool,
    reading_title: bool,
    /// Where to go once the page has opened.
    pending_url: Option<String>,
    pressed: u8,
    _tasks: Vec<Task<()>>,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<BrowserViewEvent> for BrowserView {}

impl Focusable for BrowserView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.page_focus.clone()
    }
}

impl BrowserView {
    /// A tab of `scope`'s browser opening `open`, for `owner` (an agent
    /// session, or the user when `None`).
    pub fn new(
        scope: String,
        owner: Option<String>,
        owner_label: Option<SharedString>,
        open: Open,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let hub = super::hub::hub(cx);
        let url_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("Search or enter address"));
        let url = match &open {
            Open::Url(url) => url.clone(),
            Open::Target(_) => String::new(),
        };
        let subscriptions = vec![
            cx.subscribe_in(
                &url_input,
                window,
                |this, _, event: &InputEvent, window, cx| {
                    if let InputEvent::PressEnter { .. } = event {
                        this.submit_url(window, cx);
                    }
                },
            ),
            cx.observe(&hub, |_, _, cx| cx.notify()),
        ];
        let mut view = Self {
            scope,
            owner,
            owner_label,
            hub,
            state: State::Starting,
            url,
            title: None,
            url_input,
            page_focus: cx.focus_handle(),
            frame: None,
            retired: None,
            page_bounds: None,
            image_bounds: None,
            drawn: None,
            casting: None,
            applying: false,
            loading: false,
            can_back: false,
            can_forward: false,
            history: Vec::new(),
            history_ix: 0,
            dialog: None,
            crashed: false,
            reading_title: false,
            pending_url: None,
            pressed: 0,
            _tasks: Vec::new(),
            _subscriptions: subscriptions,
        };
        view.start(open, window, cx);
        view
    }

    /// The page's title, if it has one.
    pub fn title(&self) -> Option<&str> {
        self.title.as_deref().filter(|t| !t.trim().is_empty())
    }

    pub fn url(&self) -> &str {
        &self.url
    }

    /// Where the page's top-left corner is drawn in the window.
    #[cfg(test)]
    pub fn page_origin(&self) -> Option<Point<Pixels>> {
        self.image_bounds.map(|b| b.origin)
    }

    pub fn scope(&self) -> &str {
        &self.scope
    }

    /// The open page's target id, while its browser runs.
    pub fn target(&self) -> Option<&str> {
        match &self.state {
            State::Ready(page) if !page.host.exited() => Some(&page.target),
            _ => None,
        }
    }

    /// Whether the page is still being opened.
    pub fn is_opening(&self) -> bool {
        matches!(self.state, State::Starting)
    }

    pub fn focus_url(&self, window: &mut Window, cx: &mut Context<Self>) {
        self.url_input.update(cx, |input, cx| {
            input.focus(window, cx);
            input.select_all(window, cx);
        });
    }

    /// Starts the browser if needed and opens the page.
    fn start(&mut self, open: Open, window: &mut Window, cx: &mut Context<Self>) {
        self.state = State::Starting;
        self.frame = None;
        self.casting = None;
        self.crashed = false;
        self.hub
            .update(cx, |hub, _| hub.set_scale(window.scale_factor()));
        let host = self.hub.update(cx, |hub, cx| hub.ensure(&self.scope, cx));
        let owner = match &self.owner {
            Some(session) => Owner::Session(session.clone()),
            None => Owner::User,
        };
        let task = cx.spawn_in(window, async move |this, cx| {
            let host = match host.await {
                Ok(host) => host,
                Err(err) => {
                    this.update(cx, |this, cx| {
                        this.state = if this.hub.update(cx, |hub, _| hub.binary()).is_none() {
                            State::Missing
                        } else {
                            State::Failed(err)
                        };
                        cx.notify();
                    })
                    .ok();
                    return;
                }
            };
            let opened = async {
                let target = match open {
                    Open::Url(url) => host.create_target(&url, owner).await?,
                    Open::Target(target) => target,
                };
                let page = attach(host.clone(), &target).await?;
                anyhow::Ok(page)
            }
            .await;
            let page = match opened {
                Ok(page) => page,
                Err(err) => {
                    this.update(cx, |this, cx| {
                        this.state = State::Failed(format!("{err:#}"));
                        cx.notify();
                    })
                    .ok();
                    return;
                }
            };
            let events = page.host.cdp.subscribe();
            let Ok(()) = this.update_in(cx, |this, window, cx| {
                this.state = State::Ready(page.clone());
                if let Some(url) = this.pending_url.take() {
                    page.send("Page.navigate", json!({ "url": url }));
                }
                this.refresh_history(cx);
                this.pump(events, window, cx);
                cx.notify();
            }) else {
                page.host.close_target(&page.target);
                return;
            };
            if let Ok(info) = page
                .host
                .cdp
                .call(
                    "Target.getTargetInfo",
                    json!({ "targetId": page.target }),
                    None,
                )
                .await
            {
                this.update_in(cx, |this, window, cx| {
                    this.target_info(info.get("targetInfo").unwrap_or(&Value::Null), window, cx)
                })
                .ok();
            }
        });
        let ticker = cx.spawn_in(window, async move |this, cx| {
            loop {
                cx.background_executor().timer(TICK).await;
                if this
                    .update_in(cx, |this, window, cx| this.tick(window, cx))
                    .is_err()
                {
                    return;
                }
            }
        });
        self._tasks = vec![task, ticker];
        cx.notify();
    }

    /// Handles the page's events, and the browser's about this page.
    fn pump(
        &mut self,
        mut events: super::cdp::Messages,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let State::Ready(page) = &self.state else {
            return;
        };
        let session = page.session.clone();
        let target = page.target.clone();
        let task = cx.spawn_in(window, async move |this, cx| {
            while let Some(message) = events.next().await {
                let method = message
                    .get("method")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                let params = message.get("params").unwrap_or(&Value::Null);
                match message.get("sessionId").and_then(Value::as_str) {
                    Some(s) if s == session => {}
                    None if params
                        .pointer("/targetInfo/targetId")
                        .and_then(Value::as_str)
                        == Some(target.as_str()) => {}
                    _ => continue,
                }
                if method == "Page.screencastFrame" {
                    let frame = decode_frame(params.clone());
                    let ack = params.get("sessionId").cloned().unwrap_or(json!(0));
                    let frame = cx.background_spawn(frame).await;
                    let alive = this.update_in(cx, |this, window, cx| {
                        if let State::Ready(page) = &this.state {
                            page.send("Page.screencastFrameAck", json!({ "sessionId": ack }));
                        }
                        if let Some(frame) = frame {
                            this.show_frame(frame, window, cx);
                        }
                    });
                    if alive.is_err() {
                        return;
                    }
                    continue;
                }
                let alive = this.update_in(cx, |this, window, cx| {
                    this.page_event(method, params, window, cx)
                });
                if alive.is_err() {
                    return;
                }
            }
            // The browser quit or crashed.
            this.update(cx, |this, cx| {
                if matches!(this.state, State::Ready(_)) {
                    this.state = State::Failed("The browser quit.".into());
                    this.frame = None;
                    cx.notify();
                }
            })
            .ok();
        });
        self._tasks.push(task);
    }

    fn page_event(
        &mut self,
        method: &str,
        params: &Value,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let State::Ready(page) = &self.state else {
            return;
        };
        let main_frame =
            |key: &str| params.get(key).and_then(Value::as_str) == Some(page.target.as_str());
        match method {
            "Target.targetInfoChanged" => {
                self.target_info(params.get("targetInfo").unwrap_or(&Value::Null), window, cx)
            }
            "Page.frameStartedLoading" if main_frame("frameId") => {
                self.loading = true;
                cx.notify();
            }
            "Page.frameStoppedLoading" if main_frame("frameId") => {
                self.loading = false;
                self.refresh_title(cx);
                cx.notify();
            }
            "Page.domContentEventFired" => self.refresh_title(cx),
            "Page.frameNavigated" if params.pointer("/frame/parentId").is_none() => {
                self.crashed = false;
                self.refresh_history(cx);
            }
            "Page.navigatedWithinDocument" if main_frame("frameId") => self.refresh_history(cx),
            "Page.javascriptDialogOpening" => {
                let kind = params
                    .get("type")
                    .and_then(Value::as_str)
                    .unwrap_or("alert")
                    .to_string();
                let prompt = (kind == "prompt").then(|| {
                    let default = params
                        .get("defaultPrompt")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_string();
                    cx.new(|cx| {
                        let mut state = InputState::new(window, cx);
                        state.set_value(default, window, cx);
                        state
                    })
                });
                self.dialog = Some(Dialog {
                    message: params
                        .get("message")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_string(),
                    kind,
                    prompt,
                });
                cx.notify();
            }
            "Page.javascriptDialogClosed" => {
                self.dialog = None;
                cx.notify();
            }
            "Page.fileChooserOpened" => self.choose_files(params, cx),
            "Inspector.targetCrashed" => {
                self.crashed = true;
                cx.notify();
            }
            _ => {}
        }
    }

    fn target_info(&mut self, info: &Value, window: &mut Window, cx: &mut Context<Self>) {
        let mut changed = false;
        if let Some(url) = info.get("url").and_then(Value::as_str)
            && url != self.url
            && !url.is_empty()
        {
            self.url = url.to_string();
            changed = true;
            let editing = self.url_input.read(cx).focus_handle(cx).is_focused(window);
            if !editing {
                let shown = if url == "about:blank" {
                    String::new()
                } else {
                    url.to_string()
                };
                self.url_input
                    .update(cx, |input, cx| input.set_value(shown, window, cx));
            }
        }
        if changed {
            cx.emit(BrowserViewEvent::Changed);
            cx.notify();
        }
    }

    /// Reads the page's title; browsers don't report title changes.
    fn refresh_title(&mut self, cx: &mut Context<Self>) {
        let State::Ready(page) = &self.state else {
            return;
        };
        if self.reading_title {
            return;
        }
        self.reading_title = true;
        let call = page.call(
            "Runtime.evaluate",
            json!({ "expression": "document.title", "returnByValue": true }),
        );
        cx.spawn(async move |this, cx| {
            let title = call.await.ok().and_then(|result| {
                result
                    .pointer("/result/value")
                    .and_then(Value::as_str)
                    .map(str::to_string)
            });
            this.update(cx, |this, cx| {
                this.reading_title = false;
                if let Some(title) = title
                    && this.title.as_deref() != Some(title.as_str())
                {
                    this.title = Some(title);
                    cx.emit(BrowserViewEvent::Changed);
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    fn refresh_history(&mut self, cx: &mut Context<Self>) {
        let State::Ready(page) = &self.state else {
            return;
        };
        let call = page.call("Page.getNavigationHistory", json!({}));
        cx.spawn(async move |this, cx| {
            let Ok(history) = call.await else { return };
            let ix = history
                .get("currentIndex")
                .and_then(Value::as_u64)
                .unwrap_or(0) as usize;
            let entries: Vec<(i64, String)> = history
                .get("entries")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .map(|e| {
                    (
                        e.get("id").and_then(Value::as_i64).unwrap_or_default(),
                        e.get("url")
                            .and_then(Value::as_str)
                            .unwrap_or_default()
                            .to_string(),
                    )
                })
                .collect();
            this.update(cx, |this, cx| {
                this.can_back = ix > 0;
                this.can_forward = ix + 1 < entries.len();
                this.history = entries;
                this.history_ix = ix;
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn show_frame(&mut self, frame: Frame, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(old) = self.retired.take() {
            cx.drop_image(old, Some(window));
        }
        self.retired = self.frame.replace(frame).map(|f| f.image);
        cx.notify();
    }

    /// Starts or stops the screencast as the tab is shown or hidden, and
    /// fits the page to the tab.
    fn tick(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let shown = self.drawn.is_some_and(|at| at.elapsed() < SHOWN);
        if shown {
            self.refresh_title(cx);
        }
        let State::Ready(page) = &self.state else {
            return;
        };
        if self.applying {
            return;
        }
        let want = shown
            .then_some(self.page_bounds)
            .flatten()
            .map(|b| {
                (
                    f32::from(b.size.width).round().max(1.) as u32,
                    f32::from(b.size.height).round().max(1.) as u32,
                    window.scale_factor(),
                )
            })
            .filter(|(w, h, _)| *w > 8 && *h > 8);
        if want == self.casting {
            return;
        }
        let page = page.clone();
        let was_casting = self.casting.is_some();
        self.casting = want;
        self.applying = true;
        cx.spawn(async move |this, cx| {
            if was_casting {
                page.call("Page.stopScreencast", json!({})).await.ok();
            }
            if let Some((width, height, scale)) = want {
                let window = page
                    .host
                    .cdp
                    .call(
                        "Browser.getWindowForTarget",
                        json!({ "targetId": page.target }),
                        None,
                    )
                    .await;
                if let Ok(window) = window
                    && let Some(id) = window.get("windowId")
                {
                    page.host
                        .cdp
                        .call(
                            "Browser.setWindowBounds",
                            json!({ "windowId": id, "bounds": { "width": width, "height": height } }),
                            None,
                        )
                        .await
                        .ok();
                }
                page.call(
                    "Page.startScreencast",
                    json!({
                        "format": "jpeg",
                        "quality": 80,
                        "maxWidth": (width as f32 * scale).round() as u32,
                        "maxHeight": (height as f32 * scale).round() as u32,
                        "everyNthFrame": 1,
                    }),
                )
                .await
                .ok();
            }
            this.update(cx, |this, _| this.applying = false).ok();
        })
        .detach();
    }

    fn submit_url(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let text = self.url_input.read(cx).value().to_string();
        let Some(url) = super::url_for_input(&text) else {
            return;
        };
        self.navigate(url, window, cx);
    }

    /// Opens `url` in the page, restarting the browser if it isn't running.
    pub fn navigate(&mut self, url: String, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.page_focus, cx);
        match &self.state {
            State::Ready(page) if !page.host.exited() => {
                page.send("Page.navigate", json!({ "url": url }));
            }
            // Opened once the page is.
            State::Starting => self.pending_url = Some(url),
            _ => {
                self.url = url.clone();
                self.start(Open::Url(url), window, cx);
            }
        }
    }

    fn go(&mut self, delta: isize) {
        let State::Ready(page) = &self.state else {
            return;
        };
        let ix = self.history_ix as isize + delta;
        if let Some((id, _)) = usize::try_from(ix).ok().and_then(|ix| self.history.get(ix)) {
            page.send("Page.navigateToHistoryEntry", json!({ "entryId": id }));
        }
    }

    fn reload(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match &self.state {
            State::Ready(page) if !page.host.exited() => {
                page.send("Page.reload", json!({}));
                self.crashed = false;
            }
            State::Starting | State::Missing => {}
            _ => {
                let url = self.url.clone();
                self.start(Open::Url(url), window, cx);
            }
        }
    }

    fn stop(&mut self) {
        if let State::Ready(page) = &self.state {
            page.send("Page.stopLoading", json!({}));
        }
    }

    fn answer_dialog(&mut self, accept: bool, cx: &mut Context<Self>) {
        let (Some(dialog), State::Ready(page)) = (self.dialog.take(), &self.state) else {
            return;
        };
        let mut params = json!({ "accept": accept });
        if let Some(prompt) = &dialog.prompt {
            params["promptText"] = json!(prompt.read(cx).value().to_string());
        }
        page.send("Page.handleJavaScriptDialog", params);
        cx.notify();
    }

    fn choose_files(&mut self, params: &Value, cx: &mut Context<Self>) {
        let State::Ready(page) = &self.state else {
            return;
        };
        let Some(node) = params.get("backendNodeId").cloned() else {
            return;
        };
        let multiple = params.get("mode").and_then(Value::as_str) == Some("selectMultiple");
        let paths = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple,
            prompt: None,
        });
        let page = page.clone();
        cx.spawn(async move |_, _| {
            if let Ok(Ok(Some(paths))) = paths.await {
                page.send(
                    "DOM.setFileInputFiles",
                    json!({ "files": paths, "backendNodeId": node }),
                );
            }
        })
        .detach();
    }

    fn copy(&mut self, cut: bool, cx: &mut Context<Self>) {
        let State::Ready(page) = &self.state else {
            return;
        };
        let read = page.call(
            "Runtime.evaluate",
            json!({ "expression": SELECTION_JS, "returnByValue": true }),
        );
        let page = page.clone();
        cx.spawn(async move |_, cx| {
            let Ok(result) = read.await else { return };
            let Some(text) = result.pointer("/result/value").and_then(Value::as_str) else {
                return;
            };
            if text.is_empty() {
                return;
            }
            cx.update(|cx| cx.write_to_clipboard(ClipboardItem::new_string(text.to_string())));
            if cut {
                page.send(
                    "Runtime.evaluate",
                    json!({ "expression": "document.execCommand('delete')" }),
                );
            }
        })
        .detach();
    }

    fn paste(&mut self, cx: &mut Context<Self>) {
        if let State::Ready(page) = &self.state
            && let Some(text) = cx.read_from_clipboard().and_then(|item| item.text())
        {
            page.send("Input.insertText", json!({ "text": text }));
        }
    }

    /// Where `position` falls on the page, in CSS pixels.
    fn page_point(&self, position: Point<Pixels>) -> Option<(f32, f32)> {
        let bounds = self.image_bounds?;
        let frame = self.frame.as_ref()?;
        let x = f32::from(position.x - bounds.origin.x) / f32::from(bounds.size.width)
            * frame.viewport.width;
        let y = f32::from(position.y - bounds.origin.y) / f32::from(bounds.size.height)
            * frame.viewport.height;
        Some((x, y))
    }

    fn mouse(
        &mut self,
        kind: &str,
        position: Point<Pixels>,
        button: Option<MouseButton>,
        modifiers: &Modifiers,
        click_count: usize,
    ) {
        let (State::Ready(page), Some((x, y))) = (&self.state, self.page_point(position)) else {
            return;
        };
        let (name, bit) = match button {
            Some(MouseButton::Left) => ("left", 1),
            Some(MouseButton::Right) => ("right", 2),
            Some(MouseButton::Middle) => ("middle", 4),
            Some(MouseButton::Navigate(NavigationDirection::Back)) => ("back", 8),
            Some(MouseButton::Navigate(NavigationDirection::Forward)) => ("forward", 16),
            None => ("none", 0),
        };
        match kind {
            "mousePressed" => self.pressed |= bit,
            "mouseReleased" => self.pressed &= !bit,
            _ => {}
        }
        let mut params = json!({
            "type": kind,
            "x": x,
            "y": y,
            "modifiers": keys::modifier_bits(modifiers),
            "buttons": self.pressed,
            "button": name,
        });
        if kind != "mouseMoved" {
            params["clickCount"] = json!(click_count.max(1));
        }
        page.send("Input.dispatchMouseEvent", params);
    }

    fn mouse_down(&mut self, event: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.page_focus, cx);
        self.mouse(
            "mousePressed",
            event.position,
            Some(event.button),
            &event.modifiers,
            event.click_count,
        );
        cx.stop_propagation();
    }

    fn mouse_up(&mut self, event: &MouseUpEvent, _: &mut Window, _: &mut Context<Self>) {
        if self.pressed == 0 {
            return;
        }
        self.mouse(
            "mouseReleased",
            event.position,
            Some(event.button),
            &event.modifiers,
            event.click_count,
        );
    }

    fn mouse_move(&mut self, event: &MouseMoveEvent, _: &mut Window, _: &mut Context<Self>) {
        let inside = self
            .image_bounds
            .is_some_and(|b| b.contains(&event.position));
        if inside || self.pressed != 0 {
            self.mouse(
                "mouseMoved",
                event.position,
                event.pressed_button,
                &event.modifiers,
                0,
            );
        }
    }

    fn scroll(&mut self, event: &ScrollWheelEvent, _: &mut Window, cx: &mut Context<Self>) {
        let (State::Ready(page), Some((x, y))) = (&self.state, self.page_point(event.position))
        else {
            return;
        };
        let (dx, dy) = match event.delta {
            ScrollDelta::Pixels(delta) => (f32::from(delta.x), f32::from(delta.y)),
            ScrollDelta::Lines(delta) => (delta.x * 40., delta.y * 40.),
        };
        page.send(
            "Input.dispatchMouseEvent",
            json!({
                "type": "mouseWheel",
                "x": x,
                "y": y,
                "deltaX": -dx,
                "deltaY": -dy,
                "modifiers": keys::modifier_bits(&event.modifiers),
            }),
        );
        cx.stop_propagation();
    }

    fn key(&mut self, keystroke: &Keystroke, down: bool, held: bool, cx: &mut Context<Self>) {
        let State::Ready(page) = &self.state else {
            return;
        };
        if let Some(params) = keys::key_event(keystroke, down, held) {
            page.send("Input.dispatchKeyEvent", params);
            cx.stop_propagation();
        }
    }

    fn toolbar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let ready = matches!(self.state, State::Ready(_));
        let theme = cx.theme();
        h_flex()
            .gap_1()
            .px_2()
            .py_1p5()
            .border_b_1()
            .border_color(theme.border)
            .child(
                crate::design::compact_button("browser-back")
                    .icon(Lucide::ArrowLeft)
                    .ghost()
                    .disabled(!ready || !self.can_back)
                    .accessibility_label("Back")
                    .tooltip("Back")
                    .on_click(cx.listener(|this, _, _, _| this.go(-1))),
            )
            .child(
                crate::design::compact_button("browser-forward")
                    .icon(Lucide::ArrowRight)
                    .ghost()
                    .disabled(!ready || !self.can_forward)
                    .accessibility_label("Forward")
                    .tooltip("Forward")
                    .on_click(cx.listener(|this, _, _, _| this.go(1))),
            )
            .child(if self.loading {
                crate::design::compact_button("browser-stop")
                    .icon(Lucide::X)
                    .ghost()
                    .accessibility_label("Stop")
                    .tooltip("Stop")
                    .on_click(cx.listener(|this, _, _, _| this.stop()))
            } else {
                crate::design::compact_button("browser-reload")
                    .icon(Lucide::RotateCw)
                    .ghost()
                    .disabled(matches!(self.state, State::Starting | State::Missing))
                    .accessibility_label("Reload")
                    .tooltip("Reload")
                    .on_click(cx.listener(|this, _, window, cx| this.reload(window, cx)))
            })
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(Input::new(&self.url_input).small()),
            )
            .when_some(self.owner_label.clone(), |bar, label| {
                bar.child(
                    div()
                        .id("browser-owner")
                        .px_1()
                        .text_color(theme.muted_foreground)
                        .child(gpui_kit::component::Icon::new(Lucide::Bot).small())
                        .tooltip(move |window, cx| {
                            gpui_kit::component::tooltip::Tooltip::new(format!("Opened by {label}"))
                                .build(window, cx)
                        }),
                )
            })
    }

    fn dialog_bar(&self, dialog: &Dialog, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let cancellable = dialog.kind != "alert";
        v_flex()
            .gap_2()
            .px_3()
            .py_2()
            .border_b_1()
            .border_color(theme.border)
            .bg(theme.secondary)
            .child(div().text_sm().child(if dialog.message.is_empty() {
                "This page asks you to confirm.".to_string()
            } else {
                dialog.message.clone()
            }))
            .when_some(dialog.prompt.clone(), |bar, prompt| {
                bar.child(Input::new(&prompt).small())
            })
            .child(
                h_flex()
                    .gap_2()
                    .justify_end()
                    .when(cancellable, |row| {
                        row.child(
                            crate::design::button("browser-dialog-cancel")
                                .label("Cancel")
                                .ghost()
                                .on_click(
                                    cx.listener(|this, _, _, cx| this.answer_dialog(false, cx)),
                                ),
                        )
                    })
                    .child(
                        crate::design::button("browser-dialog-ok")
                            .label("OK")
                            .primary()
                            .on_click(cx.listener(|this, _, _, cx| this.answer_dialog(true, cx))),
                    ),
            )
    }

    /// The page area when there is no page to show.
    fn notice(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let body = v_flex()
            .flex_1()
            .items_center()
            .justify_center()
            .gap_3()
            .p_6()
            .text_sm()
            .text_color(theme.muted_foreground);
        match &self.state {
            State::Starting => body.into_any_element(),
            State::Ready(_) if !self.crashed => body.into_any_element(),
            State::Ready(_) => body
                .child(
                    div()
                        .font_semibold()
                        .text_color(theme.foreground)
                        .child("This page crashed"),
                )
                .child(
                    crate::design::button("browser-crashed-reload")
                        .label("Reload")
                        .secondary()
                        .on_click(cx.listener(|this, _, window, cx| this.reload(window, cx))),
                )
                .into_any_element(),
            State::Failed(err) => body
                .child(
                    div()
                        .font_semibold()
                        .text_color(theme.foreground)
                        .child("The browser isn't running"),
                )
                .child(div().text_xs().text_center().child(err.clone()))
                .child(
                    crate::design::button("browser-restart")
                        .label("Restart browser")
                        .secondary()
                        .on_click(cx.listener(|this, _, window, cx| this.reload(window, cx))),
                )
                .into_any_element(),
            State::Missing => {
                let fetch = self.hub.read(cx).fetch().clone();
                let body = body
                    .child(
                        div()
                            .font_semibold()
                            .text_color(theme.foreground)
                            .child("Wisp needs Chrome, Chromium, Brave or Edge"),
                    )
                    .child(div().text_xs().text_center().child(format!(
                        "Install one, or set {}, then reopen this tab.",
                        super::locate::ENV
                    )));
                match fetch {
                    Fetch::Running { received, total } => {
                        let mb = |b: u64| b as f64 / 1_000_000.;
                        let label = match total {
                            Some(total) => {
                                format!("Downloading… {:.0} of {:.0} MB", mb(received), mb(total))
                            }
                            None => format!("Downloading… {:.0} MB", mb(received)),
                        };
                        let percent = total
                            .filter(|t| *t > 0)
                            .map(|t| received as f32 / t as f32 * 100.)
                            .unwrap_or(0.);
                        body.child(
                            v_flex()
                                .w(px(240.))
                                .gap_1()
                                .child(
                                    Progress::new("browser-download")
                                        .value(percent)
                                        .loading(total.is_none()),
                                )
                                .child(div().text_xs().child(label)),
                        )
                        .into_any_element()
                    }
                    Fetch::Idle | Fetch::Failed(_) => {
                        let failed = match &fetch {
                            Fetch::Failed(err) => Some(err.clone()),
                            _ => None,
                        };
                        body.child(
                            crate::design::button("browser-download")
                                .icon(Lucide::Download)
                                .label("Download Chrome for Testing (about 150 MB)")
                                .secondary()
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.hub.update(cx, |hub, cx| hub.start_fetch(cx));
                                })),
                        )
                        .when_some(failed, |body, err| {
                            body.child(div().text_xs().text_center().child(err))
                        })
                        .into_any_element()
                    }
                }
            }
        }
    }

    fn page_area(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let entity = cx.entity();
        let frame = self.frame.as_ref().map(|f| (f.image.clone(), f.viewport));
        let background = cx.theme().background;
        canvas(
            move |bounds, _, cx| {
                entity.update(cx, |view, _| view.page_bounds = Some(bounds));
                entity.clone()
            },
            move |bounds, entity, window, cx| {
                window.paint_quad(fill(bounds, background));
                let Some((image, viewport)) = frame else {
                    entity.update(cx, |view, _| view.image_bounds = None);
                    return;
                };
                // The frame at its CSS size, shrunk to fit while the page
                // catches up with a smaller tab.
                let scale = (f32::from(bounds.size.width) / viewport.width)
                    .min(f32::from(bounds.size.height) / viewport.height)
                    .min(1.);
                let image_bounds = Bounds::new(
                    bounds.origin,
                    size(px(viewport.width * scale), px(viewport.height * scale)),
                );
                window
                    .paint_image(
                        image_bounds,
                        image_bounds,
                        Corners::default(),
                        image,
                        0,
                        false,
                    )
                    .ok();
                entity.update(cx, |view, _| view.image_bounds = Some(image_bounds));
            },
        )
        .size_full()
        .into_any_element()
    }
}

impl Render for BrowserView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.drawn = Some(Instant::now());
        self.hub
            .update(cx, |hub, _| hub.set_scale(window.scale_factor()));
        let showing_page = matches!(self.state, State::Ready(_)) && !self.crashed;
        let page = if showing_page {
            div()
                .id("browser-page")
                .key_context(PAGE_CONTEXT)
                .track_focus(&self.page_focus)
                .flex_1()
                .min_h_0()
                .overflow_hidden()
                .on_mouse_down(MouseButton::Left, cx.listener(Self::mouse_down))
                .on_mouse_down(MouseButton::Right, cx.listener(Self::mouse_down))
                .on_mouse_down(MouseButton::Middle, cx.listener(Self::mouse_down))
                .on_mouse_up(MouseButton::Left, cx.listener(Self::mouse_up))
                .on_mouse_up(MouseButton::Right, cx.listener(Self::mouse_up))
                .on_mouse_up(MouseButton::Middle, cx.listener(Self::mouse_up))
                .on_mouse_up_out(MouseButton::Left, cx.listener(Self::mouse_up))
                .on_mouse_move(cx.listener(Self::mouse_move))
                .on_scroll_wheel(cx.listener(Self::scroll))
                .on_key_down(cx.listener(|this, event: &KeyDownEvent, _, cx| {
                    this.key(&event.keystroke, true, event.is_held, cx)
                }))
                .on_key_up(cx.listener(|this, event: &KeyUpEvent, _, cx| {
                    this.key(&event.keystroke, false, false, cx)
                }))
                .on_action(cx.listener(|this, _: &BrowserCopy, _, cx| this.copy(false, cx)))
                .on_action(cx.listener(|this, _: &BrowserCut, _, cx| this.copy(true, cx)))
                .on_action(cx.listener(|this, _: &BrowserPaste, _, cx| this.paste(cx)))
                // The Edit menu's items, which macOS sends for Cmd+C/X/V.
                .on_action(cx.listener(|this, _: &input::Copy, _, cx| this.copy(false, cx)))
                .on_action(cx.listener(|this, _: &input::Cut, _, cx| this.copy(true, cx)))
                .on_action(cx.listener(|this, _: &input::Paste, _, cx| this.paste(cx)))
                .on_action(cx.listener(|this, _: &BrowserBack, _, _| this.go(-1)))
                .on_action(cx.listener(|this, _: &BrowserForward, _, _| this.go(1)))
                .child(self.page_area(cx))
                .into_any_element()
        } else {
            self.notice(cx)
        };
        let dialog = self
            .dialog
            .as_ref()
            .map(|d| self.dialog_bar(d, cx).into_any_element());
        v_flex()
            .id("browser")
            .key_context(CONTEXT)
            .flex_1()
            .size_full()
            .min_h_0()
            .bg(cx.theme().background)
            .on_action(
                cx.listener(|this, _: &BrowserFocusUrl, window, cx| this.focus_url(window, cx)),
            )
            .on_action(cx.listener(|this, _: &BrowserReload, window, cx| this.reload(window, cx)))
            .child(self.toolbar(cx))
            .children(dialog)
            .child(page)
    }
}

impl Drop for BrowserView {
    fn drop(&mut self) {
        if let State::Ready(page) = &self.state {
            page.host.close_target(&page.target);
        }
    }
}

/// Attaches to `target` and turns on the events the tab needs.
async fn attach(host: Arc<BrowserHost>, target: &str) -> anyhow::Result<Page> {
    let attached = host
        .cdp
        .call(
            "Target.attachToTarget",
            json!({ "targetId": target, "flatten": true }),
            None,
        )
        .await?;
    let session = attached
        .get("sessionId")
        .and_then(Value::as_str)
        .ok_or_else(|| anyhow::anyhow!("couldn't attach to the page"))?
        .to_string();
    let page = Page {
        host: host.clone(),
        target: target.to_string(),
        session,
    };
    page.call("Page.enable", json!({})).await?;
    page.call("Inspector.enable", json!({})).await.ok();
    page.call(
        "Page.setInterceptFileChooserDialog",
        json!({ "enabled": true }),
    )
    .await
    .ok();
    // A page an agent opened may be paused until a debugger lets it run.
    page.call("Runtime.runIfWaitingForDebugger", json!({}))
        .await
        .ok();
    Ok(page)
}

/// Decodes a screencast frame into a GPU-ready image.
async fn decode_frame(params: Value) -> Option<Frame> {
    use base64::Engine as _;
    let data = params.get("data").and_then(Value::as_str)?;
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(data)
        .ok()?;
    let mut rgba = image::load_from_memory_with_format(&bytes, image::ImageFormat::Jpeg)
        .ok()?
        .into_rgba8();
    // GPUI wants BGRA.
    for pixel in rgba.pixels_mut() {
        pixel.0.swap(0, 2);
    }
    let metadata = params.get("metadata")?;
    let width = metadata.get("deviceWidth").and_then(Value::as_f64)? as f32;
    let height = metadata.get("deviceHeight").and_then(Value::as_f64)? as f32;
    if width <= 0. || height <= 0. {
        return None;
    }
    Some(Frame {
        image: Arc::new(RenderImage::new(vec![image::Frame::new(rgba)])),
        viewport: size(width, height),
    })
}
