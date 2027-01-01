//! Every page of every canvas scope, each scope in a profile of its own, and
//! the DevTools connection agents reach them through.

use agent_core::Locked as _;
use std::cell::RefCell;
use std::collections::HashMap;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures::FutureExt as _;
use futures::channel::mpsc;
use futures::future::Shared;
use gpui_kit::*;
use gpui_web::{Profile, WebView, WebViewEvent};

use super::cdp::Cdp;
use super::host::{BrowserHost, OpenPage};
use super::{Owner, Owners, profile_dir};

/// How long a new page may take to report its DevTools target.
const READY_TIMEOUT: Duration = Duration::from_secs(15);

pub type HostTask = Shared<Task<Result<Arc<BrowserHost>, String>>>;

pub enum HubEvent {
    /// A page appeared that no tab shows yet (a popup); `owner` is the agent
    /// session whose page opened it, if any.
    Opened {
        scope: String,
        page: Entity<WebView>,
        url: String,
        owner: Option<String>,
    },
    /// A page closed, by itself or through an agent.
    Closed { page: EntityId },
    /// A file finished downloading into the Downloads folder.
    Downloaded { name: String },
    /// An agent asks for a new page; take the request out to answer it.
    AgentOpen(Rc<RefCell<Option<OpenPage>>>),
}

struct Entry {
    page: Entity<WebView>,
    scope: String,
    owner: Owner,
    _events: Subscription,
}

pub struct BrowserHub {
    profiles: HashMap<String, Profile>,
    pages: Vec<Entry>,
    owners: Arc<Mutex<Owners>>,
    host: Option<HostTask>,
    open_tx: mpsc::UnboundedSender<OpenPage>,
    _open_requests: Task<()>,
}

impl EventEmitter<HubEvent> for BrowserHub {}

struct GlobalHub(Entity<BrowserHub>);
impl Global for GlobalHub {}

/// The app's hub.
pub fn hub(cx: &mut App) -> Entity<BrowserHub> {
    if let Some(hub) = cx.try_global::<GlobalHub>() {
        return hub.0.clone();
    }
    let hub = cx.new(|cx: &mut Context<BrowserHub>| {
        let (open_tx, mut open_rx) = mpsc::unbounded::<OpenPage>();
        let open_requests = cx.spawn(async move |this, cx| {
            use futures::StreamExt as _;
            while let Some(request) = open_rx.next().await {
                let request = Rc::new(RefCell::new(Some(request)));
                if this
                    .update(cx, |_, cx| cx.emit(HubEvent::AgentOpen(request)))
                    .is_err()
                {
                    return;
                }
            }
        });
        BrowserHub {
            profiles: HashMap::new(),
            pages: Vec::new(),
            owners: Arc::default(),
            host: None,
            open_tx,
            _open_requests: open_requests,
        }
    });
    cx.set_global(GlobalHub(hub.clone()));
    hub
}

impl BrowserHub {
    fn profile(&mut self, scope: &str) -> Profile {
        self.profiles
            .entry(scope.to_string())
            .or_insert_with(|| Profile::new(profile_dir(scope)))
            .clone()
    }

    /// Opens a page at `url` in `scope`'s profile, for `owner`.
    pub fn open(
        &mut self,
        scope: &str,
        url: &str,
        owner: Owner,
        cx: &mut Context<Self>,
    ) -> Entity<WebView> {
        let profile = self.profile(scope);
        let page = cx.new(|cx| WebView::new(&profile, url, cx));
        // The first page starts the engine, which mustn't have replaced the
        // crash handlers.
        crate::crash::reinstall_native();
        self.adopt(scope.to_string(), page.clone(), owner, cx);
        page
    }

    fn adopt(
        &mut self,
        scope: String,
        page: Entity<WebView>,
        owner: Owner,
        cx: &mut Context<Self>,
    ) {
        // Agents drive their pages over DevTools; the user's pages aren't
        // automated, and bot checks would turn the user away if they said so.
        // The page keeps the flag until its browser exists and holds its
        // navigations until Chromium has it; popups take their opener's
        // before they open (browser_automation_flag checks all of it).
        page.read(cx)
            .set_automated(matches!(owner, Owner::Session(_)));
        let events = cx.subscribe(&page, Self::page_event);
        self.pages.push(Entry {
            page,
            scope,
            owner,
            _events: events,
        });
        cx.notify();
    }

    fn entry(&self, page: EntityId) -> Option<&Entry> {
        self.pages.iter().find(|e| e.page.entity_id() == page)
    }

    fn page_event(&mut self, page: Entity<WebView>, event: &WebViewEvent, cx: &mut Context<Self>) {
        let id = page.entity_id();
        match event {
            WebViewEvent::Ready => {
                let Some(owner) = self.entry(id).map(|e| e.owner.clone()) else {
                    return;
                };
                if let Some(target) = page.read(cx).target_id() {
                    let mut owners = self.owners.locked();
                    owners.set(target.clone(), owner);
                }
            }
            WebViewEvent::NewWindow { popup, url, .. } => {
                // Popups belong to whoever owns the page that opened them.
                let Some((scope, owner)) =
                    self.entry(id).map(|e| (e.scope.clone(), e.owner.clone()))
                else {
                    return;
                };
                self.adopt(scope.clone(), popup.clone(), owner.clone(), cx);
                cx.emit(HubEvent::Opened {
                    scope,
                    page: popup.clone(),
                    url: url.clone(),
                    owner: match owner {
                        Owner::Session(session) => Some(session),
                        Owner::User => None,
                    },
                });
            }
            WebViewEvent::Closed => {
                if let Some(target) = page.read(cx).target_id() {
                    self.owners.locked().remove(&target);
                }
                self.pages.retain(|e| e.page.entity_id() != id);
                cx.emit(HubEvent::Closed { page: id });
                cx.notify();
            }
            WebViewEvent::DownloadFinished { name, ok: true, .. } => {
                cx.emit(HubEvent::Downloaded { name: name.clone() });
            }
            _ => {}
        }
    }

    /// The open pages `session` owns in `scope`.
    pub fn pages_of(&self, scope: &str, session: &str) -> Vec<Entity<WebView>> {
        self.pages
            .iter()
            .filter(|e| e.scope == scope && matches!(&e.owner, Owner::Session(s) if s == session))
            .map(|e| e.page.clone())
            .collect()
    }

    /// Resolves to `page`'s DevTools target once it has one.
    pub fn ready(
        &self,
        page: &Entity<WebView>,
        cx: &mut Context<Self>,
    ) -> Task<Result<String, String>> {
        let page = page.downgrade();
        cx.spawn(async move |_, cx| {
            let deadline = std::time::Instant::now() + READY_TIMEOUT;
            loop {
                let state = page.read_with(cx, |page, _| {
                    (page.target_id(), page.error().map(str::to_string))
                });
                match state {
                    Ok((Some(target), _)) => return Ok(target),
                    Ok((None, Some(error))) => return Err(error),
                    Ok((None, None)) if std::time::Instant::now() < deadline => {}
                    Ok(_) => return Err("The page didn't open in time.".into()),
                    Err(_) => return Err("The page closed.".into()),
                }
                cx.background_executor()
                    .timer(Duration::from_millis(50))
                    .await;
            }
        })
    }

    /// Closes `page`. One that never opened goes at once: it has no browser
    /// to report it closed.
    pub fn close(&mut self, page: &Entity<WebView>, cx: &mut Context<Self>) {
        page.read(cx).close();
        if page.read(cx).error().is_some() {
            let id = page.entity_id();
            self.pages.retain(|e| e.page.entity_id() != id);
            cx.notify();
        }
    }

    /// Lets the browser engine start again after it failed, and reopens
    /// every page that couldn't open. False when only restarting Girard can
    /// help: Chromium's own start failed.
    pub fn retry(&mut self, cx: &mut Context<Self>) -> bool {
        if !gpui_web::retry_engine() {
            return false;
        }
        let failed: Vec<_> = self
            .pages
            .iter()
            .filter(|e| e.page.read(cx).error().is_some())
            .map(|e| e.page.clone())
            .collect();
        for page in failed {
            page.update(cx, |page, cx| page.retry(cx));
        }
        cx.notify();
        true
    }

    /// The DevTools connection to the browser, made on first use. The
    /// browser engine answers once the first page has started it. A failed
    /// connection is made again on the next call.
    pub fn host(&mut self, cx: &mut Context<Self>) -> HostTask {
        if let Some(host) = &self.host
            && !matches!(host.peek(), Some(Err(_)))
        {
            return host.clone();
        }
        let owners = self.owners.clone();
        let open_tx = self.open_tx.clone();
        let task = cx
            .spawn(async move |_, cx| {
                // The pipe would wait forever for a Chromium that never ran.
                if let Some(error) = gpui_web::engine_error() {
                    return Err(format!("The browser couldn't start: {error}"));
                }
                let cdp = connect(cx).await?;
                let host = Arc::new(BrowserHost::new(cdp, owners, open_tx));
                Ok(host)
            })
            .shared();
        self.host = Some(task.clone());
        task
    }

    /// Ends the browser tools' connection of `session`, which is gone.
    pub fn forget_agent(&self, session: &str) {
        if let Some(Ok(host)) = self.host.as_ref().and_then(|host| host.peek()) {
            host.forget_agent(session);
        }
    }

    /// Closes a removed scope's pages and deletes its profile.
    pub fn forget(&mut self, scope: &str, cx: &mut Context<Self>) {
        let pages: Vec<_> = self
            .pages
            .iter()
            .filter(|e| e.scope == scope)
            .map(|e| e.page.clone())
            .collect();
        for page in &pages {
            self.close(page, cx);
        }
        self.profiles.remove(scope);
        let dir = profile_dir(scope);
        // Chromium lets go of the profile's files once its pages have closed.
        cx.background_spawn(async move {
            std::thread::sleep(Duration::from_secs(5));
            remove_profile(&dir);
        })
        .detach();
    }

    /// Closes every page, letting each save its state, and stops the
    /// browser engine; blocks for up to `timeout`.
    pub fn shutdown(&mut self, timeout: Duration) {
        self.pages.clear();
        self.host = None;
        gpui_web::shutdown(timeout);
        // Profiles hold Chromium objects; they mustn't outlive it.
        self.profiles.clear();
    }
}

/// Deletes a profile, or leaves a note to delete it at the next start.
fn remove_profile(dir: &std::path::Path) {
    if !dir.exists() {
        return;
    }
    if let Err(err) = std::fs::remove_dir_all(dir) {
        tracing::warn!("removing {}: {err}; trying again next time", dir.display());
        let list = super::cef_dir().join("forgotten-profiles");
        let mut text = std::fs::read_to_string(&list).unwrap_or_default();
        text.push_str(&format!("{}\n", dir.display()));
        std::fs::write(list, text).ok();
    }
}

/// Deletes profiles that couldn't be deleted while the browser ran.
pub fn remove_forgotten_profiles() {
    let list = super::cef_dir().join("forgotten-profiles");
    let Ok(text) = std::fs::read_to_string(&list) else {
        return;
    };
    // Moving a profile out of the way is quick and leaves Chromium nothing
    // half-deleted; deleting it can take a while, so that happens on its own
    // thread.
    let trash = super::cef_dir().join("trash");
    let mut moved = Vec::new();
    for line in text.lines().filter(|l| !l.trim().is_empty()) {
        let profile = PathBuf::from(line);
        let target = trash.join(uuid::Uuid::new_v4().to_string());
        let renamed = std::fs::create_dir_all(&trash)
            .and_then(|_| std::fs::rename(&profile, &target))
            .is_ok();
        moved.push(if renamed { target } else { profile });
    }
    std::fs::remove_file(list).ok();
    std::thread::spawn(move || {
        for dir in moved {
            std::fs::remove_dir_all(dir).ok();
        }
        // Left over from a launch that quit before it finished deleting.
        std::fs::remove_dir_all(trash).ok();
    });
}

/// Chromium's DevTools: the pipe Girard reserved at start, else the port
/// Chromium writes into its directory once it runs.
async fn connect(cx: &mut AsyncApp) -> Result<Cdp, String> {
    if let Some((read, write)) = gpui_web::take_devtools_pipe() {
        return Cdp::from_pipes(read, write).map_err(|err| format!("{err:#}"));
    }
    let deadline = std::time::Instant::now() + Duration::from_secs(30);
    let url = loop {
        if let Some(url) = gpui_web::devtools_url(&super::cef_dir()) {
            break url;
        }
        if std::time::Instant::now() > deadline {
            return Err("The browser didn't start its DevTools server.".into());
        }
        cx.background_executor()
            .timer(Duration::from_millis(100))
            .await;
    };
    crate::runtime::on_tokio(async move { Cdp::connect_websocket(&url).await })
        .await
        .map_err(|e| format!("{e:#}"))
}

#[cfg(test)]
mod tests {
    use super::{Owner, hub};
    use gpui_kit::TestAppContext;

    /// Without `gpui_web::init` no page opens, as when the engine fails.
    #[gpui_kit::test]
    fn pages_that_never_opened_leave_with_their_tab_or_scope(cx: &mut TestAppContext) {
        let hub = cx.update(hub);
        let (a1, _a2, b) = hub.update(cx, |hub, cx| {
            (
                hub.open("a", "about:blank", Owner::User, cx),
                hub.open("a", "about:blank", Owner::User, cx),
                hub.open("b", "about:blank", Owner::User, cx),
            )
        });
        hub.read_with(cx, |hub, cx| {
            assert!(a1.read(cx).error().is_some());
            assert_eq!(hub.pages.len(), 3);
        });
        hub.update(cx, |hub, cx| hub.close(&b, cx));
        hub.update(cx, |hub, cx| hub.forget("a", cx));
        hub.read_with(cx, |hub, _| assert!(hub.pages.is_empty()));
    }
}
