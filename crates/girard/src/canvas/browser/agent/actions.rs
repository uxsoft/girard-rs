//! The browser tools' calls, carried out.

use agent_core::Locked as _;
use std::future::Future;
use std::time::Duration;

use base64::Engine as _;
use serde_json::{Value, json};

use super::snapshot::{self, Document, shorten};
use super::state::{Element, Emulated, State, View, exception};
use super::{AgentBrowser, destination};
use crate::computer_use::keys::{Combo, Key, Modifier};
use crate::local_server::{
    BrowserCall, BrowserViewport, ColorScheme, Destination, mcp_content, text_block,
};

/// How long a page may take to load before the tools go on without it.
const LOAD_TIMEOUT: Duration = Duration::from_secs(30);
/// How long an action's effects, such as a navigation, get to start.
const SETTLE: Duration = Duration::from_millis(150);
/// How long a navigation that replaced an aborted one gets to show up.
const TAKE_OVER: Duration = Duration::from_millis(500);
/// How long a page gets to tell its title for the list of pages.
const TITLE_TIMEOUT: Duration = Duration::from_secs(1);
/// How often a snapshot is taken anew when the page goes on meanwhile.
const SNAPSHOT_TRIES: u32 = 3;
/// How long the page may take to load before each of those.
const SNAPSHOT_SETTLE: Duration = Duration::from_secs(5);
/// How often `browser_wait_for` looks.
const WAIT_POLL: Duration = Duration::from_millis(250);
/// How long the page gets to start a drag once the pointer moves.
const DRAG_START: Duration = Duration::from_millis(500);
/// Longest script result and request body shown, in characters.
const MAX_RESULT_CHARS: usize = 50_000;
const MAX_BODY_CHARS: usize = 10_000;
/// Smallest piece a screenshot is cut into, in pixels, for views that have no
/// size yet.
const MIN_TILE: f64 = 200.;
/// Screenshots longer than this, in pixels, are taken at the page's own
/// resolution rather than a sharper screen's.
const SHARP_SHOT_SIDE: f64 = 1600.;
/// Longest side of a screenshot, in pixels: models take no more than 8000.
const MAX_SHOT_SIDE: f64 = 7900.;
/// Largest PNG sent, in base64 bytes; a page over it goes as a JPEG.
const MAX_PNG_BYTES: usize = 3_000_000;

/// Sets a field that typing doesn't suit, or selects what it has, to be
/// typed over. Returns `"type"`, `"done"`, or what is wrong.
const FILL: &str = r#"function (value) {
  const el = this;
  if (el.disabled) return 'The field is disabled.';
  const tell = () => {
    el.dispatchEvent(new Event('input', { bubbles: true }));
    el.dispatchEvent(new Event('change', { bubbles: true }));
  };
  if (el instanceof HTMLSelectElement) {
    const options = [...el.options];
    const option = options.find(o => o.value === value)
      ?? options.find(o => o.label.trim() === value.trim());
    if (!option) {
      return 'No such option. It has: ' + options.slice(0, 50).map(o => o.label.trim()).join(', ');
    }
    if (el.multiple) option.selected = true;
    else el.value = option.value;
    tell();
    return 'done';
  }
  if (el instanceof HTMLInputElement) {
    if (el.type === 'checkbox' || el.type === 'radio') {
      if (value !== 'true' && value !== 'false') return 'Give "true" or "false" for this field.';
      if (el.checked !== (value === 'true')) el.click();
      return el.checked === (value === 'true') ? 'done' : 'The field did not change.';
    }
    if (el.type === 'file') return "Files can't be chosen with this tool.";
    if (['date', 'time', 'datetime-local', 'month', 'week', 'color', 'range'].includes(el.type)) {
      Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value').set.call(el, value);
      if (el.value !== value && value !== '') {
        return 'The field took "' + el.value + '" instead; give a value for type=' + el.type + '.';
      }
      tell();
      return 'done';
    }
  }
  if (el instanceof HTMLInputElement || el instanceof HTMLTextAreaElement) {
    if (el.readOnly) return 'The field is read-only.';
    el.focus();
    el.select();
    return 'type';
  }
  if (el.isContentEditable) {
    el.focus();
    const range = document.createRange();
    range.selectNodeContents(el);
    const selection = getSelection();
    selection.removeAllRanges();
    selection.addRange(range);
    return 'type';
  }
  return "This element isn't a form field.";
}"#;

/// Whether the page shows `text`, in frames it can read too.
const SHOWS: &str = r#"((text) => {
  const shows = (doc) => {
    if ((doc.body?.innerText ?? '').includes(text) || doc.title.includes(text)) return true;
    return [...doc.querySelectorAll('iframe, frame')].some(frame => {
      try { return !!frame.contentDocument && shows(frame.contentDocument); } catch { return false; }
    });
  };
  return shows(document);
})"#;

/// A page as a call found it.
#[derive(Clone)]
struct Target {
    id: u32,
    target: String,
    session: String,
    navigations: u64,
    /// The pages there were.
    pages: Vec<u32>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct Rect {
    x: f64,
    y: f64,
    width: f64,
    height: f64,
}

/// The part of the page in view, from `Page.getLayoutMetrics`.
fn visible(metrics: &Value) -> Rect {
    let view = &metrics["cssVisualViewport"];
    let side = |key: &str| view[key].as_f64().unwrap_or_default();
    Rect {
        x: side("pageX"),
        y: side("pageY"),
        width: side("clientWidth"),
        height: side("clientHeight"),
    }
}

/// How much to scale a screenshot whose longest side is `side` zoomed pixels,
/// of a page at `zoom` that a phone's viewport shrinks by `page_scale`.
fn shot_scale(side: f64, zoom: f64, page_scale: f64) -> f64 {
    let scale = page_scale.min(1.);
    let sharp = (SHARP_SHOT_SIDE / (side * scale)).max(1. / zoom).min(1.);
    (scale * sharp).min(MAX_SHOT_SIDE / side)
}

/// A piece of a screenshot.
#[derive(Debug, PartialEq)]
struct Tile {
    /// The part of the page it shows.
    clip: Rect,
    /// Where it goes in the picture, in pixels.
    at: (u32, u32),
}

/// Cuts `clip` into pieces whose pictures fit in `surface`, in pixels: the
/// canvas view draws no more at once, and repeats itself beyond that.
fn tiles(clip: Rect, scale: f64, surface: (f64, f64)) -> Vec<Tile> {
    let steps = |length: f64, surface: f64| {
        let step = surface.floor().max(MIN_TILE);
        // A pixel's fraction more isn't worth a piece.
        let count = ((length * scale - 0.5) / step).ceil().max(1.) as u32;
        (0..count).map(move |n| {
            let at = f64::from(n) * step;
            (at, (length - at / scale).min(step / scale))
        })
    };
    steps(clip.height, surface.1)
        .flat_map(|(y, height)| {
            steps(clip.width, surface.0).map(move |(x, width)| Tile {
                clip: Rect {
                    x: clip.x + x / scale,
                    y: clip.y + y / scale,
                    width,
                    height,
                },
                at: (x as u32, y as u32),
            })
        })
        .collect()
}

/// Puts the pieces of a screenshot together, as base64 with its type.
fn stitch(
    (width, height): (u32, u32),
    pieces: &[((u32, u32), String)],
) -> Result<(String, &'static str), String> {
    use image::{DynamicImage, ImageFormat, RgbImage, codecs::jpeg::JpegEncoder};
    let base64 = base64::engine::general_purpose::STANDARD;
    let failed = |e: &dyn std::fmt::Display| format!("The screenshot failed: {e}.");
    let mut picture = RgbImage::new(width, height);
    for ((x, y), data) in pieces {
        let png = base64.decode(data).map_err(|e| failed(&e))?;
        let piece =
            image::load_from_memory_with_format(&png, ImageFormat::Png).map_err(|e| failed(&e))?;
        image::imageops::replace(&mut picture, &piece.to_rgb8(), (*x).into(), (*y).into());
    }
    let picture = DynamicImage::from(picture);
    let mut png = std::io::Cursor::new(Vec::new());
    picture
        .write_to(&mut png, ImageFormat::Png)
        .map_err(|e| failed(&e))?;
    let png = base64.encode(png.into_inner());
    if png.len() <= MAX_PNG_BYTES {
        return Ok((png, "image/png"));
    }
    let mut jpeg = Vec::new();
    picture
        .write_with_encoder(JpegEncoder::new_with_quality(&mut jpeg, 80))
        .map_err(|e| failed(&e))?;
    Ok((base64.encode(jpeg), "image/jpeg"))
}

impl Rect {
    fn of_quad(quad: &Value) -> Option<Self> {
        let at: Vec<f64> = quad.as_array()?.iter().filter_map(Value::as_f64).collect();
        let [x1, y1, x2, y2, x3, y3, x4, y4] = at[..] else {
            return None;
        };
        let x = x1.min(x2).min(x3).min(x4);
        let y = y1.min(y2).min(y3).min(y4);
        Some(Self {
            x,
            y,
            width: x1.max(x2).max(x3).max(x4) - x,
            height: y1.max(y2).max(y3).max(y4) - y,
        })
    }

    fn within(self, other: Rect) -> Option<Rect> {
        let x = self.x.max(other.x);
        let y = self.y.max(other.y);
        let width = (self.x + self.width).min(other.x + other.width) - x;
        let height = (self.y + self.height).min(other.y + other.height) - y;
        (width > 0. && height > 0.).then_some(Rect {
            x,
            y,
            width,
            height,
        })
    }

    fn center(self) -> (f64, f64) {
        (self.x + self.width / 2., self.y + self.height / 2.)
    }
}

fn words(text: impl Into<String>) -> Result<Value, String> {
    Ok(mcp_content(vec![text_block(text)]))
}

impl AgentBrowser {
    /// Carries out `call`, for a session that runs in a sandbox when
    /// `sandboxed`. Runs on the tokio runtime.
    /// `spare` is the DevTools target of a blank page opened for this call.
    pub async fn run(
        &self,
        call: BrowserCall,
        spare: Option<&str>,
        sandboxed: bool,
    ) -> Result<Value, String> {
        match call {
            BrowserCall::Open { url } => words(self.open(&url, spare, sandboxed).await?),
            BrowserCall::Pages => words(self.list_pages().await),
            BrowserCall::Close { page } => {
                let page = self.target(page)?;
                self.command(
                    None,
                    "Target.closeTarget",
                    json!({ "targetId": page.target }),
                )
                .await?;
                self.wait_until(Duration::from_secs(5), |state| {
                    state.page(page.id).is_none_or(|page| page.dialog.is_some())
                })
                .await;
                match self.dialog(page.id) {
                    Some(dialog) => words(dialog),
                    None => words(format!("Closed page {}.", page.id)),
                }
            }
            BrowserCall::Navigate { page, to } => {
                let page = self.free_page(page)?;
                words(self.navigate(&page, to, sandboxed).await?)
            }
            BrowserCall::Snapshot { page, element } => {
                let (page, element) = self.page_or_element(page, element)?;
                let text = self.guarded(&page, self.snapshot(&page, element)).await?;
                words(text)
            }
            BrowserCall::Screenshot {
                page,
                element,
                full_page,
            } => {
                let (page, element) = self.page_or_element(page, element)?;
                let shot = self.screenshot(&page, element, full_page);
                let (data, mime) = self.guarded(&page, shot).await?;
                Ok(mcp_content(vec![json!({
                    "type": "image",
                    "data": data,
                    "mimeType": mime,
                })]))
            }
            BrowserCall::Click { element, double } => {
                let (page, at) = self.element(element)?;
                let click = async {
                    let point = self.point(element, &page, &at).await?;
                    self.click(&page, point, if double { 2 } else { 1 }).await
                };
                words(self.act(&page, "Clicked.", click).await?)
            }
            BrowserCall::Hover { element } => {
                let (page, at) = self.element(element)?;
                let hover = async {
                    let point = self.point(element, &page, &at).await?;
                    self.mouse(&page, "mouseMoved", point, 0, false).await
                };
                words(self.act(&page, "The pointer is over it.", hover).await?)
            }
            BrowserCall::Drag { from, to } => {
                let (page, source) = self.element(from)?;
                let (other, goal) = self.element(to)?;
                if page.id != other.id {
                    return Err("Both elements have to be on the same page.".into());
                }
                let drag = self.drag(&page, (from, &source), (to, &goal));
                words(self.act(&page, "Dragged it.", drag).await?)
            }
            BrowserCall::Fill { element, value } => {
                let (page, at) = self.element(element)?;
                let fill = self.fill(element, &page, &at, &value);
                words(self.act(&page, "Filled it in.", fill).await?)
            }
            BrowserCall::PressKey {
                page,
                element,
                combo,
            } => {
                let reference = element;
                let (page, element) = self.page_or_element(page, element)?;
                let press = async {
                    if let Some(at) = &element {
                        self.command(
                            Some(&at.session),
                            "DOM.focus",
                            json!({ "backendNodeId": at.node }),
                        )
                        .await
                        .map_err(|e| gone(reference.unwrap_or_default(), &e))?;
                    }
                    let session = element.as_ref().map_or(&page.session, |at| &at.session);
                    self.press(session, &combo).await
                };
                words(self.act(&page, "Pressed it.", press).await?)
            }
            BrowserCall::Evaluate {
                page,
                function,
                elements,
            } => {
                let mut at = Vec::new();
                let mut page = page;
                for element in elements {
                    let (on, found) = self.element(element)?;
                    if page.is_some_and(|page| page != on.id) {
                        return Err("The elements have to be on that same page.".into());
                    }
                    page = Some(on.id);
                    at.push((element, found));
                }
                let page = self.free_page(page)?;
                let result = self
                    .guarded(&page, self.evaluate(&page, &function, &at))
                    .await?;
                words(result)
            }
            BrowserCall::WaitFor {
                page,
                text,
                timeout,
            } => {
                let page = self.free_page(page)?;
                self.guarded(&page, self.wait_for(&page, &text, timeout))
                    .await?;
                words("The page shows it.")
            }
            BrowserCall::Console { page, errors_only } => {
                let page = self.target(page)?;
                words(self.console(page.id, errors_only))
            }
            BrowserCall::Network { page, request } => {
                let page = self.target(page)?;
                match request {
                    None => words(self.requests(page.id)),
                    Some(number) => words(self.request(page.id, number).await?),
                }
            }
            BrowserCall::Emulate {
                page,
                viewport,
                color_scheme,
            } => {
                let page = self.free_page(page)?;
                self.emulate(&page, viewport, color_scheme).await?;
                words("Done. Take a screenshot to see it.")
            }
            BrowserCall::Dialog { page, accept, text } => {
                let page = self.target(page)?;
                let session = self
                    .state
                    .locked()
                    .page(page.id)
                    .and_then(|page| page.dialog.as_ref())
                    .map(|dialog| dialog.session.clone())
                    .ok_or("That page shows no dialog.")?;
                let mut params = json!({ "accept": accept });
                if let Some(text) = text {
                    params["promptText"] = json!(text);
                }
                self.command(Some(&session), "Page.handleJavaScriptDialog", params)
                    .await?;
                self.wait_until(Duration::from_secs(2), |state| {
                    state.page(page.id).is_none_or(|p| p.dialog.is_none())
                })
                .await;
                words(format!("Answered.{}", self.report(&page).await))
            }
        }
    }

    /// The page with id `page`, or the one used last, which it now is.
    fn target(&self, page: Option<u32>) -> Result<Target, String> {
        let mut state = self.state.locked();
        let id = match page.or(state.current) {
            Some(id) => id,
            None => state
                .pages
                .last()
                .map(|page| page.id)
                .ok_or("You have no page open. Open one with browser_open.")?,
        };
        let pages = state.pages.iter().map(|page| page.id).collect();
        let found = state
            .page(id)
            .map(|page| Target {
                id,
                target: page.target.clone(),
                session: page.session.clone(),
                navigations: page.navigations,
                pages,
            })
            .ok_or_else(|| format!("There is no page {id}. browser_pages lists yours."))?;
        state.current = Some(id);
        Ok(found)
    }

    /// [`Self::target`], unless a dialog has it stuck.
    fn free_page(&self, page: Option<u32>) -> Result<Target, String> {
        let page = self.target(page)?;
        match self.dialog(page.id) {
            Some(dialog) => Err(dialog),
            None => Ok(page),
        }
    }

    /// The element with this ref, and its page.
    fn element(&self, reference: u64) -> Result<(Target, Element), String> {
        let found = self.state.locked().element(reference);
        let (element, page) = found.ok_or_else(|| stale(reference))?;
        Ok((self.free_page(Some(page))?, element))
    }

    fn page_or_element(
        &self,
        page: Option<u32>,
        reference: Option<u64>,
    ) -> Result<(Target, Option<Element>), String> {
        match reference {
            None => Ok((self.free_page(page)?, None)),
            Some(reference) => {
                let (on, element) = self.element(reference)?;
                if page.is_some_and(|page| page != on.id) {
                    return Err(format!("e{reference} is on page {}.", on.id));
                }
                Ok((on, Some(element)))
            }
        }
    }

    /// What the dialog `page` shows says, and how to go on.
    fn dialog(&self, page: u32) -> Option<String> {
        let state = self.state.locked();
        let dialog = state.page(page)?.dialog.as_ref()?;
        Some(format!(
            "Page {page} shows a dialog ({}): {}. Answer it with browser_dialog.",
            dialog.kind,
            Value::from(dialog.message.as_str())
        ))
    }

    async fn dialog_opens(&self, page: u32) {
        let opened = |state: &super::state::State| {
            state.page(page).is_some_and(|page| page.dialog.is_some())
        };
        while !self.wait_until(Duration::from_secs(3600), opened).await {
            if self.is_closed() {
                // The command it runs beside ends with that.
                std::future::pending::<()>().await;
            }
        }
    }

    /// `work` on `page`, unless a dialog gets in its way.
    async fn guarded<T>(
        &self,
        page: &Target,
        work: impl Future<Output = Result<T, String>>,
    ) -> Result<T, String> {
        tokio::select! {
            biased;
            result = work => result,
            () = self.dialog_opens(page.id) => {
                Err(self.dialog(page.id).unwrap_or_else(|| "A dialog opened.".into()))
            }
        }
    }

    /// Uses `page`, then says `done` and what came of it. A dialog that opens
    /// meanwhile is part of that, not a failure.
    async fn act(
        &self,
        page: &Target,
        done: &str,
        work: impl Future<Output = Result<(), String>>,
    ) -> Result<String, String> {
        tokio::select! {
            biased;
            result = work => result?,
            () = self.dialog_opens(page.id) => {}
        }
        Ok(format!("{done}{}", self.report(page).await))
    }

    /// What changed since `before` was looked up, once the page settled.
    async fn report(&self, before: &Target) -> String {
        tokio::time::sleep(SETTLE).await;
        let loaded = self
            .wait_until(LOAD_TIMEOUT, |state| {
                state
                    .page(before.id)
                    .is_none_or(|page| !page.loading || page.dialog.is_some())
            })
            .await;
        let mut report = String::new();
        {
            let state = self.state.locked();
            match state.page(before.id) {
                None => report.push_str(" The page closed."),
                Some(page) if page.navigations != before.navigations => {
                    report.push_str(&format!(" The page is now at {}.", address(&page.url)));
                }
                Some(_) => {}
            }
            for page in state.pages.iter().filter(|p| !before.pages.contains(&p.id)) {
                report.push_str(&format!(
                    " It opened page {}: {}.",
                    page.id,
                    address(&page.url)
                ));
            }
        }
        if !loaded {
            report.push_str(" It is still loading.");
        }
        if let Some(dialog) = self.dialog(before.id) {
            report.push_str(&format!(" {dialog}"));
        }
        report
    }

    async fn list_pages(&self) -> String {
        // Chromium tells of a new title late, so ask the pages that can
        // answer.
        let pages: Vec<(u32, String)> = self
            .state
            .locked()
            .pages
            .iter()
            .filter(|page| page.dialog.is_none())
            .map(|page| (page.id, page.session.clone()))
            .collect();
        let titles = futures::future::join_all(pages.iter().map(|(_, session)| {
            tokio::time::timeout(TITLE_TIMEOUT, self.value(session, "document.title"))
        }))
        .await;
        for ((id, _), title) in pages.iter().zip(titles) {
            if let Ok(Ok(Value::String(title))) = title
                && let Some(page) = self.state.locked().pages.iter_mut().find(|p| p.id == *id)
            {
                page.title = title;
            }
        }
        let state = self.state.locked();
        if state.pages.is_empty() {
            return NO_PAGES.into();
        }
        let current = state.current.or(state.pages.last().map(|page| page.id));
        state
            .pages
            .iter()
            .map(|page| {
                let title = Value::from(page.title.as_str());
                let mut line = format!("{}: {title} {}", page.id, address(&page.url));
                if current == Some(page.id) {
                    line.push_str(" (used last)");
                }
                if page.dialog.is_some() {
                    line.push_str(" (shows a dialog)");
                }
                line
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    async fn open(
        &self,
        url: &str,
        spare: Option<&str>,
        sandboxed: bool,
    ) -> Result<String, String> {
        let url = destination(url, sandboxed)?;
        // Only the page opened for this call: another blank one may be a
        // popup, or about to be used by a call made at the same time.
        let spare = self
            .state
            .locked()
            .pages
            .iter()
            .find(|page| Some(page.target.as_str()) == spare && page.url == "about:blank")
            .map(|page| page.id);
        let id = match spare {
            Some(id) => id,
            None => {
                // Opened blank, so the page's own requests are seen.
                let opened = self
                    .command(None, "Target.createTarget", json!({ "url": "about:blank" }))
                    .await?;
                let target = opened["targetId"].as_str().unwrap_or_default().to_string();
                self.attached(std::slice::from_ref(&target)).await;
                self.state
                    .locked()
                    .pages
                    .iter()
                    .find(|page| page.target == target)
                    .map(|page| page.id)
                    .ok_or("The page opened, but can't be used yet. Look at browser_pages.")?
            }
        };
        let page = self.target(Some(id))?;
        if url == "about:blank" {
            return Ok(format!("Opened page {id}."));
        }
        let report = self
            .navigate(&page, Destination::Url(url), sandboxed)
            .await
            .map_err(|e| format!("Page {id} is open, but: {e}"))?;
        Ok(format!("Opened page {id}. {report}"))
    }

    async fn navigate(
        &self,
        page: &Target,
        to: Destination,
        sandboxed: bool,
    ) -> Result<String, String> {
        let session = Some(page.session.as_str());
        let mut loader = None;
        let go = async {
            match to {
                Destination::Url(url) => {
                    let url = destination(&url, sandboxed)?;
                    let answer = self
                        .command(session, "Page.navigate", json!({ "url": url }))
                        .await?;
                    let asked = answer["loaderId"].as_str().unwrap_or_default();
                    // None for a place in the document that is open.
                    loader = (!asked.is_empty()).then(|| asked.to_string());
                    if answer["isDownload"] == true {
                        return Err(format!("{} is a download, not a page.", address(&url)));
                    }
                    if let Some(error) = answer["errorText"].as_str().filter(|e| !e.is_empty()) {
                        // A browser that has just started may begin a
                        // navigation anew, which aborts the first one.
                        let again = |state: &State| {
                            let started = state.page(page.id)?.started.as_ref()?;
                            (started.url == url && started.loader != asked)
                                .then(|| started.loader.clone())
                        };
                        if error == "net::ERR_ABORTED" {
                            self.wait_until(TAKE_OVER, |state| again(state).is_some())
                                .await;
                            loader = again(&self.state.locked());
                        } else {
                            loader = None;
                        }
                        if loader.is_none() {
                            return Err(format!("{} didn't load: {error}", address(&url)));
                        }
                    }
                }
                Destination::Reload { ignore_cache } => {
                    self.command(
                        session,
                        "Page.reload",
                        json!({ "ignoreCache": ignore_cache }),
                    )
                    .await?;
                }
                Destination::Back | Destination::Forward => {
                    let history = self
                        .command(session, "Page.getNavigationHistory", json!({}))
                        .await?;
                    let at = history["currentIndex"].as_u64().unwrap_or_default() as usize;
                    let at = match to {
                        Destination::Back => at.checked_sub(1),
                        _ => Some(at + 1),
                    };
                    let entry = at
                        .and_then(|at| history["entries"].get(at))
                        .ok_or("There is no page to go to in its history.")?;
                    if let Some(url) = entry["url"].as_str() {
                        destination(url, sandboxed)?;
                    }
                    self.command(
                        session,
                        "Page.navigateToHistoryEntry",
                        json!({ "entryId": entry["id"] }),
                    )
                    .await?;
                }
            }
            Ok(())
        };
        tokio::select! {
            biased;
            result = go => result?,
            () = self.dialog_opens(page.id) => {}
        }
        let there = self
            .wait_until(LOAD_TIMEOUT, |state| {
                state.page(page.id).is_none_or(|now| {
                    let arrived = match &loader {
                        // The page may have gone on by itself since.
                        Some(loader) => now.loaders.contains(loader),
                        None => now.navigations != page.navigations,
                    };
                    now.dialog.is_some() || (arrived && !now.loading)
                })
            })
            .await;
        if let Some(dialog) = self.dialog(page.id) {
            return Ok(dialog);
        }
        let (url, title) = {
            let state = self.state.locked();
            let now = state.page(page.id).ok_or("The page closed.")?;
            (now.url.clone(), now.title.clone())
        };
        // The title comes a moment after the document. A busy page, or one
        // that shows a dialog by now, doesn't say it.
        let asked = tokio::time::timeout(
            TITLE_TIMEOUT,
            self.guarded(page, self.value(&page.session, "document.title")),
        )
        .await;
        if let Some(dialog) = self.dialog(page.id) {
            return Ok(dialog);
        }
        let title = match asked {
            Ok(Ok(Value::String(title))) => title,
            _ => title,
        };
        Ok(format!(
            "{} {} ({}).",
            if there { "Loaded" } else { "Still loading" },
            address(&url),
            Value::from(title)
        ))
    }

    /// What the expression `source` gives in the page of `session`.
    async fn value(&self, session: &str, source: &str) -> Result<Value, String> {
        let result = self
            .command(
                Some(session),
                "Runtime.evaluate",
                json!({
                    "expression": source,
                    "returnByValue": true,
                    "awaitPromise": true,
                    "userGesture": true,
                }),
            )
            .await?;
        returned(result)
    }

    /// Calls `function` on `element` with `arguments`.
    async fn call_on(
        &self,
        reference: u64,
        element: &Element,
        function: &str,
        arguments: Vec<Value>,
    ) -> Result<Value, String> {
        let object = self.object(reference, element).await?;
        let result = self
            .command(
                Some(&element.session),
                "Runtime.callFunctionOn",
                json!({
                    "functionDeclaration": function,
                    "objectId": object,
                    "arguments": arguments,
                    "returnByValue": true,
                    "awaitPromise": true,
                    "userGesture": true,
                }),
            )
            .await?;
        returned(result)
    }

    /// `element` as a script object.
    async fn object(&self, reference: u64, element: &Element) -> Result<Value, String> {
        let resolved = self
            .command(
                Some(&element.session),
                "DOM.resolveNode",
                json!({ "backendNodeId": element.node }),
            )
            .await
            .map_err(|e| gone(reference, &e))?;
        Ok(resolved["object"]["objectId"].clone())
    }

    async fn evaluate(
        &self,
        page: &Target,
        function: &str,
        elements: &[(u64, Element)],
    ) -> Result<String, String> {
        let value = match elements {
            [] => {
                // A plain expression does too.
                let source = format!(
                    "(async () => {{ const f = ({function}\n); return typeof f === 'function' \
? await f() : f; }})()"
                );
                self.value(&page.session, &source).await?
            }
            [(reference, first), rest @ ..] => {
                let mut arguments = vec![json!({
                    "objectId": self.object(*reference, first).await?
                })];
                for (reference, element) in rest {
                    if element.session != first.session {
                        return Err("The elements have to be in the same frame.".into());
                    }
                    arguments.push(json!({
                        "objectId": self.object(*reference, element).await?
                    }));
                }
                self.call_on(
                    *reference,
                    first,
                    &format!("function (...args) {{ return ({function}\n)(...args); }}"),
                    arguments,
                )
                .await?
            }
        };
        let text = match &value {
            Value::Null => "null".into(),
            value => serde_json::to_string_pretty(value).unwrap_or_default(),
        };
        Ok(shorten(&text, MAX_RESULT_CHARS))
    }

    async fn wait_for(&self, page: &Target, text: &str, limit: Duration) -> Result<(), String> {
        let source = format!("{SHOWS}({})", Value::from(text));
        let look = async {
            loop {
                // Frames in other processes are asked one by one.
                let sessions: Vec<String> = self
                    .state
                    .locked()
                    .sessions
                    .iter()
                    .filter(|(_, frame)| frame.page == page.id)
                    .map(|(session, _)| session.clone())
                    .collect();
                if sessions.is_empty() {
                    return Err("The page closed.".to_string());
                }
                for session in sessions {
                    // A page between documents can't answer; it will.
                    if self.value(&session, &source).await == Ok(Value::Bool(true)) {
                        return Ok(());
                    }
                }
                if self.is_closed() {
                    return Err("The browser closed.".into());
                }
                tokio::time::sleep(WAIT_POLL).await;
            }
        };
        tokio::time::timeout(limit, look).await.unwrap_or_else(|_| {
            Err(format!(
                "The page didn't show {} within {} seconds.",
                Value::from(text),
                limit.as_secs()
            ))
        })
    }

    async fn snapshot(&self, page: &Target, only: Option<Element>) -> Result<String, String> {
        let lost = "That element is no longer on the page, or has nothing to read. Take a new \
browser_snapshot of the page.";
        for attempt in 1..=SNAPSHOT_TRIES {
            let before = self.state.locked().documents(page.id);
            let documents = self.documents(page).await;
            {
                let mut state = self.state.locked();
                if state.page(page.id).is_none() {
                    return Err("The page closed.".into());
                }
                if only.as_ref().is_some_and(|element| !state.knows(element)) {
                    return Err(lost.into());
                }
                // Where another document took the place of the one read, refs
                // to what was read could come to name its elements.
                let now = state.documents(page.id);
                let same = |session: &str| {
                    before.contains_key(session) && before.get(session) == now.get(session)
                };
                // A frame that never rests is left out in the end.
                let settled = before.keys().all(|session| same(session));
                if settled || (attempt == SNAPSHOT_TRIES && same(&page.session)) {
                    let mut documents = documents?;
                    documents.retain(|document| same(&document.session));
                    let text = snapshot::render(&documents, only.as_ref(), |element| {
                        state.reference(element)
                    });
                    return match text {
                        Some(text) if !text.is_empty() => Ok(text),
                        Some(_) => Ok("The page is empty.".into()),
                        None => Err(lost.into()),
                    };
                }
            }
            self.wait_until(SNAPSHOT_SETTLE, |state| {
                state.page(page.id).is_none_or(|page| !page.loading)
            })
            .await;
        }
        Err(
            "The page kept going to other documents while it was read. Take a new \
browser_snapshot once it has settled."
                .into(),
        )
    }

    /// The accessibility trees of `page`'s document and its frames'.
    async fn documents(&self, page: &Target) -> Result<Vec<Document>, String> {
        let mut sessions: Vec<(String, Option<(String, String)>)> = self
            .state
            .locked()
            .sessions
            .iter()
            .filter(|(_, frame)| frame.page == page.id)
            .map(|(session, frame)| (session.clone(), frame.parent.clone()))
            .collect();
        sessions.sort_by_key(|(_, parent)| parent.is_some());
        let mut documents = Vec::new();
        for (session, parent) in sessions {
            let tree = match self
                .command(Some(&session), "Page.getFrameTree", json!({}))
                .await
            {
                Ok(tree) => tree,
                // A frame may go while its page is read.
                Err(_) if parent.is_some() => continue,
                Err(err) => return Err(err),
            };
            let mut frames = Vec::new();
            frame_ids(&tree["frameTree"], &mut frames);
            for (ix, frame) in frames.into_iter().enumerate() {
                // Who embeds it: an element of this process's documents, or,
                // for the first, of the process around it.
                let owner = match (ix, &parent) {
                    (0, None) => None,
                    (0, Some((around, id))) => Some((around.clone(), id.clone())),
                    _ => Some((session.clone(), frame.clone())),
                };
                let owner = match owner {
                    None => None,
                    Some((session, frame)) => match self.frame_owner(&session, &frame).await {
                        Ok(owner) => Some(owner),
                        Err(_) => continue,
                    },
                };
                let nodes = self
                    .command(
                        Some(&session),
                        "Accessibility.getFullAXTree",
                        json!({ "frameId": frame }),
                    )
                    .await;
                match nodes {
                    Ok(mut answer) => documents.push(Document {
                        session: session.clone(),
                        nodes: match answer["nodes"].take() {
                            Value::Array(nodes) => nodes,
                            _ => Vec::new(),
                        },
                        owner,
                    }),
                    Err(err) if owner.is_none() => return Err(err),
                    Err(_) => {}
                }
            }
        }
        Ok(documents)
    }

    /// The element of `session` that embeds `frame`.
    async fn frame_owner(&self, session: &str, frame: &str) -> Result<Element, String> {
        let owner = self
            .command(
                Some(session),
                "DOM.getFrameOwner",
                json!({ "frameId": frame }),
            )
            .await?;
        Ok(Element {
            session: session.to_string(),
            node: owner["backendNodeId"].as_i64().unwrap_or_default(),
        })
    }

    /// Where `session`'s frame starts in its page's viewport.
    async fn offset(&self, session: &str) -> Result<(f64, f64), String> {
        let (mut x, mut y) = (0., 0.);
        let mut session = session.to_string();
        loop {
            let parent = self
                .state
                .locked()
                .sessions
                .get(&session)
                .and_then(|frame| frame.parent.clone());
            let Some((around, frame)) = parent else {
                return Ok((x, y));
            };
            let owner = self.frame_owner(&around, &frame).await?;
            let model = self
                .command(
                    Some(&around),
                    "DOM.getBoxModel",
                    json!({ "backendNodeId": owner.node }),
                )
                .await?;
            if let Some(content) = Rect::of_quad(&model["model"]["content"]) {
                x += content.x;
                y += content.y;
            }
            session = around;
        }
    }

    /// The boxes `element` is drawn in, in its frame's viewport, once it is
    /// scrolled into view.
    async fn boxes(&self, reference: u64, element: &Element) -> Result<Vec<Rect>, String> {
        let node = json!({ "backendNodeId": element.node });
        let session = Some(element.session.as_str());
        self.command(session, "DOM.scrollIntoViewIfNeeded", node.clone())
            .await
            .map_err(|e| gone(reference, &e))?;
        let quads = self
            .command(session, "DOM.getContentQuads", node)
            .await
            .map_err(|e| gone(reference, &e))?;
        let boxes: Vec<Rect> = quads["quads"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Rect::of_quad)
            .filter(|rect| rect.width > 0. && rect.height > 0.)
            .collect();
        if boxes.is_empty() {
            return Err(hidden(reference));
        }
        Ok(boxes)
    }

    /// A point of `element` in its page's viewport, to point the mouse at.
    async fn point(
        &self,
        reference: u64,
        page: &Target,
        element: &Element,
    ) -> Result<(f64, f64), String> {
        let boxes = self.boxes(reference, element).await?;
        let (x, y) = self.offset(&element.session).await?;
        let view = self.viewport(&page.session).await?;
        let view = Rect {
            x: 0.,
            y: 0.,
            ..view
        };
        boxes
            .into_iter()
            .find_map(|rect| {
                Rect {
                    x: rect.x + x,
                    y: rect.y + y,
                    ..rect
                }
                .within(view)
            })
            .map(Rect::center)
            .ok_or_else(|| hidden(reference))
    }

    /// The part of the page in view, in the page's coordinates.
    async fn viewport(&self, session: &str) -> Result<Rect, String> {
        let metrics = self
            .command(Some(session), "Page.getLayoutMetrics", json!({}))
            .await?;
        Ok(visible(&metrics))
    }

    /// Where input at `at`, in the page's pixels, goes. Input counts in the
    /// view's zoom, which a page shown as on a phone doesn't have.
    fn input_point(&self, page: &Target, (x, y): (f64, f64)) -> (f64, f64) {
        let zoom = self
            .state
            .locked()
            .page(page.id)
            .and_then(|page| page.emulated)
            .filter(|emulated| emulated.mobile)
            .map_or(1., |emulated| emulated.view.zoom);
        (x / zoom, y / zoom)
    }

    async fn mouse(
        &self,
        page: &Target,
        kind: &str,
        at: (f64, f64),
        clicks: u32,
        held: bool,
    ) -> Result<(), String> {
        let event = mouse_event(kind, self.input_point(page, at), clicks, held);
        self.command(Some(&page.session), "Input.dispatchMouseEvent", event)
            .await
            .map(drop)
    }

    async fn click(&self, page: &Target, at: (f64, f64), clicks: u32) -> Result<(), String> {
        self.mouse(page, "mouseMoved", at, 0, false).await?;
        for n in 1..=clicks {
            let held = Held::new(self, page, at);
            self.mouse(page, "mousePressed", at, n, true).await?;
            held.let_go();
            self.mouse(page, "mouseReleased", at, n, false).await?;
        }
        Ok(())
    }

    async fn drag(
        &self,
        page: &Target,
        (from_ref, from): (u64, &Element),
        (to_ref, to): (u64, &Element),
    ) -> Result<(), String> {
        let session = Some(page.session.as_str());
        // Pages that use the browser's own drag and drop would start the
        // system's; it is held back and played through here.
        if let Some(page) = self.state.locked().page_mut(page.id) {
            page.drag = None;
        }
        // Dropped after `held`, so the release still counts as intercepted.
        let _intercepting = Intercepting {
            cdp: &self.cdp,
            session: &page.session,
        };
        self.command(
            session,
            "Input.setInterceptDrags",
            json!({ "enabled": true }),
        )
        .await?;
        let start = self.point(from_ref, page, from).await?;
        self.mouse(page, "mouseMoved", start, 0, false).await?;
        let mut held = Held::new(self, page, start);
        self.mouse(page, "mousePressed", start, 1, true).await?;
        // Scrolling to the goal after the press moves the source along.
        let end = self.point(to_ref, page, to).await?;
        held.at = end;
        let step = |n: f64| {
            (
                start.0 + (end.0 - start.0) * n / 5.,
                start.1 + (end.1 - start.1) * n / 5.,
            )
        };
        self.mouse(page, "mouseMoved", step(1.), 0, true).await?;
        self.mouse(page, "mouseMoved", step(2.), 0, true).await?;
        let native = self
            .wait_until(DRAG_START, |state| {
                state.page(page.id).is_some_and(|page| page.drag.is_some())
            })
            .await;
        let data = self
            .state
            .locked()
            .page_mut(page.id)
            .and_then(|page| page.drag.take())
            .filter(|_| native);
        match data {
            Some(data) => {
                let end = self.input_point(page, end);
                for kind in ["dragEnter", "dragOver", "drop"] {
                    self.command(
                        session,
                        "Input.dispatchDragEvent",
                        json!({ "type": kind, "x": end.0, "y": end.1, "data": data }),
                    )
                    .await?;
                }
            }
            None => {
                for n in 3..=5 {
                    self.mouse(page, "mouseMoved", step(f64::from(n)), 0, true)
                        .await?;
                }
            }
        }
        held.let_go();
        self.mouse(page, "mouseReleased", end, 1, false).await
    }

    async fn fill(
        &self,
        reference: u64,
        page: &Target,
        element: &Element,
        value: &str,
    ) -> Result<(), String> {
        let outcome = self
            .call_on(reference, element, FILL, vec![json!({ "value": value })])
            .await?;
        match outcome.as_str() {
            Some("done") => Ok(()),
            Some("type") if value.is_empty() => {
                let delete = Combo {
                    modifiers: Vec::new(),
                    key: Key::Delete,
                };
                self.press(&page.session, &delete).await
            }
            Some("type") => self
                .command(
                    Some(&page.session),
                    "Input.insertText",
                    json!({ "text": value }),
                )
                .await
                .map(drop),
            Some(problem) => Err(problem.to_string()),
            None => Err("The field couldn't be filled in.".into()),
        }
    }

    async fn press(&self, session: &str, combo: &Combo) -> Result<(), String> {
        let (down, up) = key_events(combo);
        self.command(Some(session), "Input.dispatchKeyEvent", down)
            .await?;
        self.command(Some(session), "Input.dispatchKeyEvent", up)
            .await
            .map(drop)
    }

    /// A picture of `page`, as base64, and its type.
    async fn screenshot(
        &self,
        page: &Target,
        element: Option<Element>,
        full_page: bool,
    ) -> Result<(String, &'static str), String> {
        let session = page.session.as_str();
        let whole_view = element.is_none() && !full_page;
        let boxes = match element {
            Some(element) => {
                let reference = self.state.locked().reference(element.clone());
                let boxes = self.boxes(reference, &element).await?;
                Some((boxes, self.offset(&element.session).await?))
            }
            None => None,
        };
        // Scrolling to an element may have moved the view, so look now.
        let metrics = self
            .command(Some(session), "Page.getLayoutMetrics", json!({}))
            .await?;
        let view = visible(&metrics);
        // The scroll bars count: larger captures lay the page out over them.
        let window = self.value(session, "[innerWidth, innerHeight]").await?;
        let window = |side: usize, visible: f64| window[side].as_f64().unwrap_or(0.).max(visible);
        let clip = if let Some((boxes, (x, y))) = boxes {
            let left = boxes.iter().map(|b| b.x).fold(f64::INFINITY, f64::min);
            let top = boxes.iter().map(|b| b.y).fold(f64::INFINITY, f64::min);
            let right = boxes.iter().map(|b| b.x + b.width).fold(0., f64::max);
            let bottom = boxes.iter().map(|b| b.y + b.height).fold(0., f64::max);
            Rect {
                x: left + x + view.x,
                y: top + y + view.y,
                width: right - left,
                height: bottom - top,
            }
        } else if full_page {
            let size = &metrics["cssContentSize"];
            Rect {
                x: 0.,
                y: 0.,
                width: window(0, size["width"].as_f64().unwrap_or(view.width)),
                height: size["height"].as_f64().unwrap_or(view.height),
            }
        } else {
            Rect {
                width: window(0, view.width),
                height: window(1, view.height),
                ..view
            }
        };
        if clip.width < 1. || clip.height < 1. {
            return Err("There is nothing to take a screenshot of.".into());
        }
        let number = |key: &str| metrics["cssVisualViewport"][key].as_f64().unwrap_or(1.);
        // Clips are in zoomed pixels.
        let zoom = number("zoom");
        let clip = Rect {
            x: clip.x * zoom,
            y: clip.y * zoom,
            width: clip.width * zoom,
            height: clip.height * zoom,
        };
        let scale = shot_scale(clip.width.max(clip.height), zoom, number("scale"));
        let surface = self.view(page).await?;
        let tiles = tiles(clip, scale, (surface.width, surface.height));
        let mut pieces = Vec::with_capacity(tiles.len());
        for tile in &tiles {
            let shot = self
                .command(
                    Some(session),
                    "Page.captureScreenshot",
                    json!({
                        "format": "png",
                        "captureBeyondViewport": !whole_view || tiles.len() > 1,
                        "clip": {
                            "x": tile.clip.x,
                            "y": tile.clip.y,
                            "width": tile.clip.width,
                            "height": tile.clip.height,
                            "scale": scale,
                        },
                    }),
                )
                .await?;
            let data = shot["data"].as_str().unwrap_or_default().to_string();
            pieces.push((tile.at, data));
        }
        if let [(_, png)] = pieces.as_slice()
            && png.len() <= MAX_PNG_BYTES
        {
            return Ok((pieces.remove(0).1, "image/png"));
        }
        let size = (
            (clip.width * scale).round().max(1.) as u32,
            (clip.height * scale).round().max(1.) as u32,
        );
        tokio::task::spawn_blocking(move || stitch(size, &pieces))
            .await
            .map_err(|e| e.to_string())?
    }

    /// The canvas view `page` is drawn in.
    async fn view(&self, page: &Target) -> Result<View, String> {
        let emulated = self
            .state
            .locked()
            .page(page.id)
            .and_then(|page| page.emulated);
        if let Some(emulated) = emulated {
            return Ok(emulated.view);
        }
        let metrics = self
            .command(Some(&page.session), "Page.getLayoutMetrics", json!({}))
            .await?;
        let zoom = metrics["cssVisualViewport"]["zoom"].as_f64().unwrap_or(1.);
        // With the scroll bars, unlike the metrics.
        let size = self
            .value(&page.session, "[innerWidth, innerHeight]")
            .await?;
        let side = |n: usize| (size[n].as_f64().unwrap_or_default() * zoom).round();
        Ok(View {
            zoom,
            width: side(0),
            height: side(1),
        })
    }

    fn console(&self, page: u32, errors_only: bool) -> String {
        let state = self.state.locked();
        let lines: Vec<String> = state
            .page(page)
            .into_iter()
            .flat_map(|page| &page.console)
            .filter(|message| !errors_only || matches!(message.level.as_str(), "error" | "assert"))
            .map(|message| format!("[{}] {}", message.level, message.text))
            .collect();
        if lines.is_empty() {
            return "Nothing since the page last navigated.".into();
        }
        newest(&lines)
    }

    fn requests(&self, page: u32) -> String {
        let state = self.state.locked();
        let lines: Vec<String> = state
            .page(page)
            .into_iter()
            .flat_map(|page| &page.requests)
            .map(|request| {
                let status = match (&request.failed, request.status) {
                    (Some(error), _) => format!("failed ({error})"),
                    (None, Some(status)) => status.to_string(),
                    (None, None) => "waiting".into(),
                };
                format!(
                    "{}: {} {} {status} {}",
                    request.number,
                    request.method,
                    request.kind,
                    address(&request.url)
                )
            })
            .collect();
        if lines.is_empty() {
            return "No requests since the page last navigated.".into();
        }
        newest(&lines)
    }

    async fn request(&self, page: u32, number: u64) -> Result<String, String> {
        let (mut text, session, id, finished) = {
            let state = self.state.locked();
            let request = state
                .page(page)
                .and_then(|page| page.requests.iter().find(|r| r.number == number))
                .ok_or_else(|| {
                    format!("There is no request {number}. browser_network lists them.")
                })?;
            let mut text = format!("{} {}\n", request.method, request.url);
            match (&request.failed, request.status) {
                (Some(error), _) => text.push_str(&format!("Failed: {error}\n")),
                (None, Some(status)) => {
                    text.push_str(&format!("Status: {status} ({})\n", request.mime))
                }
                (None, None) => text.push_str("Waiting for an answer\n"),
            }
            text.push_str(&format!(
                "\nRequest headers:\n{}",
                headers(&request.headers)
            ));
            if let Some(body) = &request.body {
                text.push_str(&format!(
                    "\nRequest body:\n{}\n",
                    shorten(body, MAX_BODY_CHARS)
                ));
            }
            if !request.response_headers.is_null() {
                text.push_str(&format!(
                    "\nResponse headers:\n{}",
                    headers(&request.response_headers)
                ));
            }
            (
                text,
                request.session.clone(),
                request.id.clone(),
                request.finished,
            )
        };
        if finished {
            let body = self
                .command(
                    Some(&session),
                    "Network.getResponseBody",
                    json!({ "requestId": id }),
                )
                .await;
            text.push_str("\nResponse body:\n");
            match body {
                Ok(answer) => {
                    let body = answer["body"].as_str().unwrap_or_default();
                    if answer["base64Encoded"] == true {
                        let bytes = base64::engine::general_purpose::STANDARD
                            .decode(body)
                            .map_or(0, |bytes| bytes.len());
                        text.push_str(&format!("({bytes} bytes, not text)"));
                    } else {
                        text.push_str(&shorten(body, MAX_BODY_CHARS));
                    }
                }
                Err(err) => text.push_str(&format!("(not available: {err})")),
            }
        }
        Ok(text)
    }

    fn set_emulated(&self, page: &Target, emulated: Option<Emulated>) {
        if let Some(page) = self.state.locked().page_mut(page.id) {
            page.emulated = emulated;
        }
    }

    async fn emulate(
        &self,
        page: &Target,
        viewport: Option<BrowserViewport>,
        color_scheme: Option<ColorScheme>,
    ) -> Result<(), String> {
        let session = Some(page.session.as_str());
        if let Some(viewport) = viewport {
            let view = self.view(page).await?;
            let unsettled = UnsettledViewport {
                browser: self,
                page,
            };
            let (mobile, emulated) = match viewport {
                BrowserViewport::Reset => {
                    self.command(session, "Emulation.clearDeviceMetricsOverride", json!({}))
                        .await?;
                    (false, None)
                }
                BrowserViewport::Size {
                    width,
                    height,
                    mobile,
                } => {
                    // The canvas zooms pages to the screen's scale, other
                    // than those shown as on a phone.
                    let zoom = if mobile { 1. } else { view.zoom };
                    let side = |side: u32| (f64::from(side) * zoom).round() as u32;
                    self.command(
                        session,
                        "Emulation.setDeviceMetricsOverride",
                        json!({
                            "width": side(width),
                            "height": side(height),
                            // The screen's own.
                            "deviceScaleFactor": 0,
                            "mobile": mobile,
                        }),
                    )
                    .await?;
                    (mobile, Some(Emulated { mobile, view }))
                }
            };
            self.command(
                session,
                "Emulation.setTouchEmulationEnabled",
                json!({ "enabled": mobile }),
            )
            .await?;
            std::mem::forget(unsettled);
            self.set_emulated(page, emulated);
        }
        if let Some(scheme) = color_scheme {
            let value = match scheme {
                ColorScheme::Auto => "",
                ColorScheme::Light => "light",
                ColorScheme::Dark => "dark",
            };
            self.command(
                session,
                "Emulation.setEmulatedMedia",
                json!({ "features": [{ "name": "prefers-color-scheme", "value": value }] }),
            )
            .await?;
        }
        Ok(())
    }
}

fn mouse_event(kind: &str, (x, y): (f64, f64), clicks: u32, held: bool) -> Value {
    json!({
        "type": kind,
        "x": x,
        "y": y,
        "button": if clicks > 0 || held { "left" } else { "none" },
        "buttons": u32::from(held),
        "clickCount": clicks,
    })
}

/// The mouse button, pressed on a page. Lets go of it when dropped, as when a
/// dialog or the end of the call cuts short what it was pressed for.
struct Held<'a> {
    browser: &'a AgentBrowser,
    page: &'a Target,
    at: (f64, f64),
}

impl<'a> Held<'a> {
    fn new(browser: &'a AgentBrowser, page: &'a Target, at: (f64, f64)) -> Self {
        Self { browser, page, at }
    }

    /// The caller releases the button itself.
    fn let_go(self) {
        std::mem::forget(self);
    }
}

impl Drop for Held<'_> {
    fn drop(&mut self) {
        let at = self.browser.input_point(self.page, self.at);
        self.browser.cdp.send(
            "Input.dispatchMouseEvent",
            mouse_event("mouseReleased", at, 1, false),
            Some(&self.page.session),
        );
    }
}

/// Keeps a page's drags from the system until dropped.
struct Intercepting<'a> {
    cdp: &'a super::Cdp,
    session: &'a str,
}

impl Drop for Intercepting<'_> {
    fn drop(&mut self) {
        self.cdp.send(
            "Input.setInterceptDrags",
            json!({ "enabled": false }),
            Some(self.session),
        );
    }
}

/// A change of viewport the browser hasn't confirmed. It may or may not have
/// happened, so when dropped the page goes back to the canvas's own viewport:
/// input would miss its elements if Girard were wrong about it.
struct UnsettledViewport<'a> {
    browser: &'a AgentBrowser,
    page: &'a Target,
}

impl Drop for UnsettledViewport<'_> {
    fn drop(&mut self) {
        let Self { browser, page } = self;
        let session = Some(page.session.as_str());
        browser
            .cdp
            .send("Emulation.clearDeviceMetricsOverride", json!({}), session);
        browser.cdp.send(
            "Emulation.setTouchEmulationEnabled",
            json!({ "enabled": false }),
            session,
        );
        browser.set_emulated(page, None);
    }
}

/// What a session without pages hears from `browser_pages`.
pub const NO_PAGES: &str = "You have no page open. Open one with browser_open.";

/// `url` short enough to list: data: URLs hold whole documents.
fn address(url: &str) -> String {
    shorten(url, 300)
}

/// `lines` joined, without the oldest when they are too many.
fn newest(lines: &[String]) -> String {
    let mut chars = 0;
    let kept = lines
        .iter()
        .rev()
        .take_while(|line| {
            chars += line.chars().count() + 1;
            chars <= MAX_RESULT_CHARS
        })
        .count();
    let left_out = lines.len() - kept;
    let text = lines[left_out..].join("\n");
    if left_out == 0 {
        text
    } else {
        format!("({left_out} older ones left out)\n{text}")
    }
}

fn headers(headers: &Value) -> String {
    headers
        .as_object()
        .into_iter()
        .flatten()
        .map(|(name, value)| format!("{name}: {}\n", value.as_str().unwrap_or_default()))
        .collect()
}

/// The ids of a `FrameTree`'s frames, the outermost first.
fn frame_ids(tree: &Value, ids: &mut Vec<String>) {
    if let Some(id) = tree["frame"]["id"].as_str() {
        ids.push(id.to_string());
    }
    for child in tree["childFrames"].as_array().into_iter().flatten() {
        frame_ids(child, ids);
    }
}

/// What a script returned, or threw.
fn returned(mut answer: Value) -> Result<Value, String> {
    if answer["exceptionDetails"].is_object() {
        return Err(format!(
            "The script failed: {}",
            exception(&answer["exceptionDetails"])
        ));
    }
    let result = &mut answer["result"];
    if let Some(special) = result["unserializableValue"].as_str() {
        return Ok(special.into());
    }
    Ok(match result["type"].as_str() {
        Some("undefined") => "undefined".into(),
        _ => result["value"].take(),
    })
}

fn stale(reference: u64) -> String {
    format!("e{reference} isn't on a page any more. Take a new browser_snapshot for current refs.")
}

fn hidden(reference: u64) -> String {
    format!("e{reference} isn't visible on the page.")
}

/// Why a command about the element `reference` failed.
fn gone(reference: u64, error: &str) -> String {
    let lower = error.to_lowercase();
    if lower.contains("layout object") || lower.contains("quads") || lower.contains("focusable") {
        hidden(reference)
    } else if lower.contains("node") {
        stale(reference)
    } else {
        error.to_string()
    }
}

/// What the keys of a US keyboard type, without and with Shift, next to
/// their code and number. Letters are left to [`key_events`].
const KEYS: [(char, char, &str, u32); 21] = [
    ('1', '!', "Digit1", 49),
    ('2', '@', "Digit2", 50),
    ('3', '#', "Digit3", 51),
    ('4', '$', "Digit4", 52),
    ('5', '%', "Digit5", 53),
    ('6', '^', "Digit6", 54),
    ('7', '&', "Digit7", 55),
    ('8', '*', "Digit8", 56),
    ('9', '(', "Digit9", 57),
    ('0', ')', "Digit0", 48),
    ('-', '_', "Minus", 189),
    ('=', '+', "Equal", 187),
    ('[', '{', "BracketLeft", 219),
    (']', '}', "BracketRight", 221),
    ('\\', '|', "Backslash", 220),
    (';', ':', "Semicolon", 186),
    ('\'', '"', "Quote", 222),
    (',', '<', "Comma", 188),
    ('.', '>', "Period", 190),
    ('/', '?', "Slash", 191),
    ('`', '~', "Backquote", 192),
];

/// The events of pressing `combo` and letting go.
fn key_events(combo: &Combo) -> (Value, Value) {
    let has = |modifier| combo.modifiers.contains(&modifier);
    let shift = has(Modifier::Shift);
    let modifiers = u32::from(has(Modifier::Alt))
        | u32::from(has(Modifier::Ctrl)) << 1
        | u32::from(has(Modifier::Meta)) << 2
        | u32::from(shift) << 3;
    let named = |key: &str, code: u32| (key.to_string(), key.to_string(), code, None);
    let (key, code, number, text) = match combo.key {
        Key::Char(c) => {
            let key = KEYS.iter().find(|key| key.0 == c || key.1 == c);
            let shown = match key {
                Some((_, shifted, ..)) if shift => shifted.to_string(),
                None if shift => c.to_uppercase().collect(),
                _ => c.to_string(),
            };
            let (code, number) = match (c, key) {
                ('a'..='z', _) => {
                    let upper = c.to_ascii_uppercase();
                    (format!("Key{upper}"), upper as u32)
                }
                (_, Some((.., code, number))) => (code.to_string(), *number),
                _ => (String::new(), 0),
            };
            (shown.clone(), code, number, Some(shown))
        }
        Key::Enter => ("Enter".into(), "Enter".into(), 13, Some("\r".into())),
        Key::Space => (" ".into(), "Space".into(), 32, Some(" ".into())),
        Key::Tab => named("Tab", 9),
        Key::Escape => named("Escape", 27),
        Key::Backspace => named("Backspace", 8),
        Key::Delete => named("Delete", 46),
        Key::Up => named("ArrowUp", 38),
        Key::Down => named("ArrowDown", 40),
        Key::Left => named("ArrowLeft", 37),
        Key::Right => named("ArrowRight", 39),
        Key::Home => named("Home", 36),
        Key::End => named("End", 35),
        Key::PageUp => named("PageUp", 33),
        Key::PageDown => named("PageDown", 34),
        Key::F(n) => named(&format!("F{n}"), 111 + u32::from(n)),
    };
    // A shortcut types nothing.
    let text = text.filter(|_| !has(Modifier::Ctrl) && !has(Modifier::Alt) && !has(Modifier::Meta));
    let up = json!({
        "type": "keyUp",
        "modifiers": modifiers,
        "key": key,
        "code": code,
        "windowsVirtualKeyCode": number,
    });
    let mut down = up.clone();
    down["type"] = json!(if text.is_some() {
        "keyDown"
    } else {
        "rawKeyDown"
    });
    if let Some(text) = text {
        down["text"] = json!(text);
    }
    // macOS does these through menus, which a page's keys don't reach.
    if cfg!(target_os = "macos") && has(Modifier::Meta) {
        let command = match combo.key {
            Key::Char('a') => Some("selectAll"),
            Key::Char('c') => Some("copy"),
            Key::Char('x') => Some("cut"),
            Key::Char('v') => Some("paste"),
            Key::Char('z') if shift => Some("redo"),
            Key::Char('z') => Some("undo"),
            _ => None,
        };
        if let Some(command) = command {
            down["commands"] = json!([command]);
        }
    }
    (down, up)
}

#[cfg(test)]
mod shot_tests {
    use super::*;

    #[::core::prelude::v1::test]
    fn screenshots_are_cut_to_the_view_and_cover_everything() {
        let clip = Rect {
            x: 10.,
            y: 20.,
            width: 825.,
            height: 6164.,
        };
        let scale = shot_scale(6164., 2., 1.);
        assert_eq!(scale, 0.5);
        let cut = tiles(clip, scale, (840., 1470.));
        let at: Vec<_> = cut.iter().map(|t| t.at).collect();
        assert_eq!(at, [(0, 0), (0, 1470), (0, 2940)]);
        assert_eq!(cut[2].clip.y, 20. + 5880.);
        assert_eq!(cut[2].clip.height, 284.);
        assert!(cut.iter().all(|t| t.clip.width == 825.));
        // Wider than the view, too.
        assert_eq!(tiles(clip, 1., (400., 7000.)).len(), 3);
    }

    #[::core::prelude::v1::test]
    fn screenshots_stay_sharp_while_small_and_within_what_models_take() {
        assert_eq!(shot_scale(1470., 2., 1.), 1.);
        assert_eq!(shot_scale(2560., 2., 1.), 0.625);
        assert_eq!(shot_scale(2121., 1., 0.4), 0.4);
        assert_eq!(shot_scale(100_000., 1., 1.), 0.079);
    }
}

#[cfg(test)]
mod key_tests {
    use super::*;
    use crate::computer_use::keys::parse_combo;

    #[::core::prelude::v1::test]
    fn shift_types_what_a_us_keyboard_has_there() {
        for (keys, text, code) in [
            ("shift+1", "!", "Digit1"),
            ("shift+/", "?", "Slash"),
            ("shift+?", "?", "Slash"),
            ("shift+=", "+", "Equal"),
            ("shift+;", ":", "Semicolon"),
            ("?", "?", "Slash"),
            ("7", "7", "Digit7"),
            ("shift+é", "É", ""),
        ] {
            let (down, _) = key_events(&parse_combo(keys).unwrap());
            assert_eq!(down["text"], text, "{keys}");
            assert_eq!(down["key"], text, "{keys}");
            assert_eq!(down["code"], code, "{keys}");
        }
    }

    #[::core::prelude::v1::test]
    fn keys_type_their_text_and_shortcuts_none() {
        let (down, up) = key_events(&parse_combo("shift+a").unwrap());
        assert_eq!(down["type"], "keyDown");
        assert_eq!(down["text"], "A");
        assert_eq!(down["code"], "KeyA");
        assert_eq!(down["windowsVirtualKeyCode"], 65);
        assert_eq!(down["modifiers"], 8);
        assert_eq!(up["type"], "keyUp");
        assert!(up["text"].is_null());

        let (down, _) = key_events(&parse_combo("ctrl+a").unwrap());
        assert_eq!(down["type"], "rawKeyDown");
        assert!(down["text"].is_null());
        assert_eq!(down["modifiers"], 2);

        let (down, _) = key_events(&parse_combo("enter").unwrap());
        assert_eq!(down["text"], "\r");
        let (down, _) = key_events(&parse_combo("f12").unwrap());
        assert_eq!(down["windowsVirtualKeyCode"], 123);
    }
}
