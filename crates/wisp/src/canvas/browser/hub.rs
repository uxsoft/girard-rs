//! The browsers of every canvas scope, started on demand, and the pages that
//! appear in them without a tab: opened by an agent, or as popups.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures::FutureExt as _;
use futures::future::Shared;
use gpui_kit::*;
use serde_json::Value;

use super::host::BrowserHost;
use super::{Owner, download, locate, profile_dir};

/// When to look again for the owner of a page nobody has claimed yet; after
/// the last check it is the user's.
const OWNER_CHECKS: [u64; 6] = [0, 100, 250, 500, 1000, 1500];

pub type HostTask = Shared<Task<Result<Arc<BrowserHost>, String>>>;

pub enum HubEvent {
    /// A page appeared that no tab shows yet; `owner` is the agent session
    /// that opened it, if any.
    Opened {
        scope: String,
        target: String,
        owner: Option<String>,
    },
    /// A page closed, by itself or through an agent.
    Closed { scope: String, target: String },
    /// A file finished downloading into the Downloads folder.
    Downloaded { name: String },
}

/// Fetching Chrome for Testing.
#[derive(Clone, Debug, PartialEq)]
pub enum Fetch {
    Idle,
    Running { received: u64, total: Option<u64> },
    Failed(String),
}

enum Slot {
    Starting(HostTask),
    Running {
        host: Arc<BrowserHost>,
        /// Page info by target id, as the browser last reported it.
        infos: HashMap<String, Value>,
        _events: Task<()>,
    },
}

pub struct BrowserHub {
    hosts: HashMap<String, Slot>,
    /// The display scale new browsers render at.
    scale: f32,
    /// The browser to run; looked up again after a download.
    binary: Option<Option<PathBuf>>,
    fetch: Fetch,
    _fetch: Option<Task<()>>,
}

impl EventEmitter<HubEvent> for BrowserHub {}

struct GlobalHub(Entity<BrowserHub>);
impl Global for GlobalHub {}

/// The app's hub.
pub fn hub(cx: &mut App) -> Entity<BrowserHub> {
    if let Some(hub) = cx.try_global::<GlobalHub>() {
        return hub.0.clone();
    }
    let hub = cx.new(|_| BrowserHub {
        hosts: HashMap::new(),
        scale: 1.,
        binary: None,
        fetch: Fetch::Idle,
        _fetch: None,
    });
    cx.set_global(GlobalHub(hub.clone()));
    hub
}

impl BrowserHub {
    pub fn set_scale(&mut self, scale: f32) {
        if scale > 0. {
            self.scale = scale;
        }
    }

    /// The browser Wisp would run.
    pub fn binary(&mut self) -> Option<PathBuf> {
        self.binary.get_or_insert_with(locate::find).clone()
    }

    pub fn fetch(&self) -> &Fetch {
        &self.fetch
    }

    /// The running browser of `scope`.
    pub fn host(&self, scope: &str) -> Option<Arc<BrowserHost>> {
        match self.hosts.get(scope)? {
            Slot::Running { host, .. } if !host.exited() => Some(host.clone()),
            _ => None,
        }
    }

    /// The page's title and URL as the browser last reported them.
    pub fn info(&self, scope: &str, target: &str) -> Option<&Value> {
        match self.hosts.get(scope)? {
            Slot::Running { infos, .. } => infos.get(target),
            Slot::Starting(_) => None,
        }
    }

    /// The browser of `scope`, started when it isn't running.
    pub fn ensure(&mut self, scope: &str, cx: &mut Context<Self>) -> HostTask {
        match self.hosts.get(scope) {
            Some(Slot::Running { host, .. }) if !host.exited() => {
                return Task::ready(Ok(host.clone())).shared();
            }
            Some(Slot::Starting(task)) => return task.clone(),
            _ => {}
        }
        let binary = self.binary();
        let profile = profile_dir(scope);
        let scale = self.scale;
        let scope = scope.to_string();
        let start = cx.background_spawn(async move {
            let binary = binary.ok_or_else(|| {
                "No Chrome, Chromium, Brave or Edge found. Open a Browser tab in the canvas to \
                 download Chrome for Testing."
                    .to_string()
            })?;
            let host =
                BrowserHost::launch(&binary, &profile, scale).map_err(|e| format!("{e:#}"))?;
            host.init().await.map_err(|e| format!("{e:#}"))?;
            Ok(Arc::new(host))
        });
        let task = cx
            .spawn({
                let scope = scope.clone();
                async move |this, cx| {
                    let result = start.await;
                    this.update(cx, |this, cx| match &result {
                        Ok(host) => this.running(scope, host.clone(), cx),
                        Err(err) => {
                            tracing::warn!("canvas browser for {scope}: {err}");
                            this.hosts.remove(&scope);
                        }
                    })
                    .ok();
                    result
                }
            })
            .shared();
        self.hosts.insert(scope, Slot::Starting(task.clone()));
        task
    }

    fn running(&mut self, scope: String, host: Arc<BrowserHost>, cx: &mut Context<Self>) {
        let mut events = host.cdp.subscribe();
        let events = cx.spawn({
            let scope = scope.clone();
            async move |this, cx| {
                use futures::StreamExt as _;
                // Downloads in progress: their file names by guid.
                let mut downloads: HashMap<String, String> = HashMap::new();
                while let Some(message) = events.next().await {
                    // Only the browser's own events; pages' go to their tabs.
                    if message.get("sessionId").is_some() {
                        continue;
                    }
                    let method = message.get("method").and_then(Value::as_str).unwrap_or_default();
                    let params = message.get("params").cloned().unwrap_or(Value::Null);
                    let result = this.update(cx, |this, cx| match method {
                        "Target.targetCreated" | "Target.targetInfoChanged" => {
                            let info = params.get("targetInfo").cloned().unwrap_or_default();
                            this.target_info(&scope, info, method == "Target.targetCreated", cx)
                        }
                        "Target.targetDestroyed" => {
                            let target = params
                                .get("targetId")
                                .and_then(Value::as_str)
                                .unwrap_or_default()
                                .to_string();
                            this.target_destroyed(&scope, target, cx)
                        }
                        "Browser.downloadWillBegin" => {
                            if let (Some(guid), Some(name)) = (
                                params.get("guid").and_then(Value::as_str),
                                params.get("suggestedFilename").and_then(Value::as_str),
                            ) {
                                downloads.insert(guid.to_string(), name.to_string());
                            }
                        }
                        "Browser.downloadProgress" => {
                            let guid = params.get("guid").and_then(Value::as_str).unwrap_or_default();
                            match params.get("state").and_then(Value::as_str) {
                                Some("completed") => {
                                    if let Some(name) = downloads.remove(guid) {
                                        cx.emit(HubEvent::Downloaded { name });
                                    }
                                }
                                Some("canceled") => {
                                    downloads.remove(guid);
                                }
                                _ => {}
                            }
                        }
                        _ => {}
                    });
                    if result.is_err() {
                        return;
                    }
                }
                // The browser quit or crashed; tabs show it and can restart it.
                this.update(cx, |this, cx| {
                    if matches!(this.hosts.get(&scope), Some(Slot::Running { host, .. }) if host.exited())
                    {
                        this.hosts.remove(&scope);
                    }
                    cx.notify();
                })
                .ok();
            }
        });
        self.hosts.insert(
            scope,
            Slot::Running {
                host,
                infos: HashMap::new(),
                _events: events,
            },
        );
        cx.notify();
    }

    fn target_info(&mut self, scope: &str, info: Value, created: bool, cx: &mut Context<Self>) {
        let Some(Slot::Running { infos, .. }) = self.hosts.get_mut(scope) else {
            return;
        };
        if info.get("type").and_then(Value::as_str) != Some("page") {
            return;
        }
        let Some(target) = info
            .get("targetId")
            .and_then(Value::as_str)
            .map(str::to_string)
        else {
            return;
        };
        infos.insert(target.clone(), info);
        cx.notify();
        if created {
            self.find_owner(scope.to_string(), target, cx);
        }
    }

    /// Waits for whoever opened `target` to claim it or name its owner; a
    /// page left unclaimed gets a tab of its own.
    fn find_owner(&mut self, scope: String, target: String, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            for (ix, delay) in OWNER_CHECKS.iter().enumerate() {
                if *delay > 0 {
                    cx.background_executor()
                        .timer(Duration::from_millis(*delay))
                        .await;
                }
                let last = ix + 1 == OWNER_CHECKS.len();
                let done = this.update(cx, |this, cx| {
                    let Some(Slot::Running { host, infos, .. }) = this.hosts.get(&scope) else {
                        return true;
                    };
                    let Some(info) = infos.get(&target) else {
                        return true;
                    };
                    let opener = info.get("openerId").and_then(Value::as_str);
                    let mut owners = host.owners();
                    if owners.is_claimed(&target) {
                        return true;
                    }
                    let owner = match owners.resolve(&target, opener) {
                        Some(owner) => owner,
                        None if last => {
                            owners.set(target.clone(), Owner::User);
                            Owner::User
                        }
                        None => return false,
                    };
                    owners.claim(target.clone());
                    drop(owners);
                    cx.emit(HubEvent::Opened {
                        scope: scope.clone(),
                        target: target.clone(),
                        owner: match owner {
                            Owner::Session(session) => Some(session),
                            Owner::User => None,
                        },
                    });
                    true
                });
                if done.unwrap_or(true) {
                    return;
                }
            }
        })
        .detach();
    }

    fn target_destroyed(&mut self, scope: &str, target: String, cx: &mut Context<Self>) {
        let Some(Slot::Running { host, infos, .. }) = self.hosts.get_mut(scope) else {
            return;
        };
        if infos.remove(&target).is_none() {
            return;
        }
        host.owners().remove(&target);
        cx.emit(HubEvent::Closed {
            scope: scope.to_string(),
            target,
        });
        cx.notify();
    }

    /// Stops the browser of `scope` when it shows no pages and no agent is
    /// connected.
    pub fn stop_if_idle(&mut self, scope: &str, open_tabs: usize) {
        if open_tabs > 0 {
            return;
        }
        if let Some(Slot::Running { host, .. }) = self.hosts.get(scope)
            && host.clients() == 0
        {
            self.hosts.remove(scope);
        }
    }

    /// Stops the browser of a removed scope and deletes its profile.
    pub fn forget(&mut self, scope: &str) {
        let host = match self.hosts.remove(scope) {
            Some(Slot::Running { host, .. }) => Some(host),
            _ => None,
        };
        let profile = profile_dir(scope);
        std::thread::spawn(move || {
            if let Some(host) = host {
                host.shutdown(Duration::from_secs(5));
            }
            if profile.exists()
                && let Err(err) = std::fs::remove_dir_all(&profile)
            {
                tracing::warn!("removing {}: {err}", profile.display());
            }
        });
    }

    /// Stops every browser, letting each save its cookies; blocks for up
    /// to `timeout`.
    pub fn shutdown_all(&mut self, timeout: Duration) {
        let hosts: Vec<Arc<BrowserHost>> = self
            .hosts
            .drain()
            .filter_map(|(_, slot)| match slot {
                Slot::Running { host, .. } => Some(host),
                Slot::Starting(_) => None,
            })
            .collect();
        let threads: Vec<_> = hosts
            .into_iter()
            .map(|host| std::thread::spawn(move || host.shutdown(timeout)))
            .collect();
        for thread in threads {
            thread.join().ok();
        }
    }

    /// Downloads Chrome for Testing, for when no browser is installed.
    pub fn start_fetch(&mut self, cx: &mut Context<Self>) {
        if matches!(self.fetch, Fetch::Running { .. }) {
            return;
        }
        self.fetch = Fetch::Running {
            received: 0,
            total: None,
        };
        cx.notify();
        let progress = Arc::new(Mutex::new((0u64, None::<u64>)));
        let download = crate::runtime::on_tokio({
            let progress = progress.clone();
            download::download(super::browser_dir(), move |received, total| {
                *progress.lock().unwrap_or_else(|e| e.into_inner()) = (received, total);
            })
        });
        self._fetch = Some(cx.spawn(async move |this, cx| {
            let mut download = std::pin::pin!(download.fuse());
            let result = loop {
                let mut tick = std::pin::pin!(
                    cx.background_executor()
                        .timer(Duration::from_millis(200))
                        .fuse()
                );
                futures::select! {
                    result = download => break result,
                    _ = tick => {
                        let (received, total) =
                            *progress.lock().unwrap_or_else(|e| e.into_inner());
                        let open = this.update(cx, |this, cx| {
                            this.fetch = Fetch::Running { received, total };
                            cx.notify();
                        });
                        if open.is_err() {
                            return;
                        }
                    }
                }
            };
            this.update(cx, |this, cx| {
                match result {
                    Ok(path) => {
                        tracing::info!("downloaded Chrome for Testing: {}", path.display());
                        this.fetch = Fetch::Idle;
                        this.binary = None;
                    }
                    Err(err) => this.fetch = Fetch::Failed(format!("{err:#}")),
                }
                cx.notify();
            })
            .ok();
        }));
    }
}
