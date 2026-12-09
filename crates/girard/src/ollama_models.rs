//! Local models: what Ollama has installed, downloads one at a time with
//! their progress, deleting, and searching ollama.com for more. Settings ›
//! Local models shows it; the provider hub lists the same models to agents
//! and is refreshed whenever they change ([`OllamaEvent::ModelsChanged`]).

use std::{
    collections::{HashMap, HashSet},
    path::PathBuf,
    time::{Duration, Instant},
};

use futures::StreamExt as _;
use gpui_kit::*;
use providers::ollama::{
    LibraryModel, LocalModel, ModelDetails, OllamaClient, OllamaStatus, PullProgress,
};

use crate::runtime::{on_tokio, on_tokio_cancellable};

/// How often Girard looks for Ollama again while the section is open and
/// Ollama isn't running.
const WATCH_EVERY: Duration = Duration::from_secs(10);
/// How long the section counts as open after it was last drawn.
const WATCH_GRACE: Duration = Duration::from_secs(15);
/// Typing pauses this long before a search runs.
const SEARCH_DEBOUNCE: Duration = Duration::from_millis(300);
/// A model fits when its download, plus this share for its context, fits in
/// memory.
const MEMORY_HEADROOM: f64 = 1.2;

/// An installed model and what it can do.
#[derive(Clone, Debug, PartialEq)]
pub struct Installed {
    pub model: LocalModel,
    pub details: ModelDetails,
}

#[derive(Clone, Debug, PartialEq)]
pub enum PullState {
    Queued,
    Running,
    Failed(String),
}

/// A download, queued, running or failed.
#[derive(Clone, Debug)]
pub struct Pull {
    pub name: String,
    pub state: PullState,
    pub progress: PullProgress,
    /// Bytes a second, smoothed.
    rate: Option<f64>,
    last: Option<(Instant, u64)>,
}

impl Pull {
    fn new(name: &str) -> Self {
        Self {
            name: name.to_string(),
            state: PullState::Queued,
            progress: PullProgress::default(),
            rate: None,
            last: None,
        }
    }

    fn update(&mut self, progress: PullProgress) {
        let now = Instant::now();
        if let Some((at, done)) = self.last {
            let secs = now.duration_since(at).as_secs_f64();
            if secs >= 0.5 && progress.completed >= done {
                let rate = (progress.completed - done) as f64 / secs;
                self.rate = Some(match self.rate {
                    Some(r) => r * 0.7 + rate * 0.3,
                    None => rate,
                });
                self.last = Some((now, progress.completed));
            }
        } else {
            self.last = Some((now, progress.completed));
        }
        self.progress = progress;
    }

    /// Bytes a second, once known.
    pub fn rate(&self) -> Option<f64> {
        self.rate.filter(|r| *r > 0.)
    }

    /// Time left, once the rate is known.
    pub fn eta(&self) -> Option<Duration> {
        let rate = self.rate()?;
        let left = self.progress.total.saturating_sub(self.progress.completed);
        (self.progress.total > 0).then(|| Duration::from_secs_f64(left as f64 / rate))
    }
}

/// The Discover tab's search.
#[derive(Default)]
pub struct Search {
    pub query: String,
    pub results: Vec<LibraryModel>,
    /// The results are the bundled list: ollama.com couldn't be searched.
    pub offline: bool,
    pub searching: bool,
    /// A search has finished at least once.
    pub ran: bool,
    task: Option<Task<()>>,
    sizes_task: Option<Task<()>>,
}

/// Free and total bytes on the drive the models are on.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DiskSpace {
    pub free: u64,
    pub total: u64,
}

pub enum OllamaEvent {
    /// Ollama started or stopped, or its models changed: agents' model
    /// lists need reloading.
    ModelsChanged,
}

pub struct OllamaModels {
    host: String,
    status: Option<OllamaStatus>,
    checking: bool,
    installed: Vec<Installed>,
    pulls: Vec<Pull>,
    running: Option<Task<()>>,
    deleting: HashSet<String>,
    /// The last action that failed (a delete), until the next one.
    pub error: Option<String>,
    search: Search,
    /// Download sizes by `name:tag`, from the registry.
    sizes: HashMap<String, u64>,
    total_ram: u64,
    disk: Option<DiskSpace>,
    refresh_task: Option<Task<()>>,
    watch_until: Option<Instant>,
    watch_task: Option<Task<()>>,
}

impl EventEmitter<OllamaEvent> for OllamaModels {}

impl OllamaModels {
    pub fn new(host: &str) -> Self {
        Self {
            host: host.to_string(),
            status: None,
            checking: false,
            installed: Vec::new(),
            pulls: Vec::new(),
            running: None,
            deleting: HashSet::new(),
            error: None,
            search: Search::default(),
            sizes: HashMap::new(),
            total_ram: total_ram(),
            disk: None,
            refresh_task: None,
            watch_until: None,
            watch_task: None,
        }
    }

    /// A preview's state: `status`, and `installed` models.
    #[cfg(test)]
    pub(crate) fn preview(status: OllamaStatus, installed: Vec<Installed>) -> Self {
        let mut this = Self::new(providers::ollama::DEFAULT_HOST);
        this.status = Some(status);
        this.installed = installed;
        this.total_ram = 64_000_000_000;
        this.disk = Some(DiskSpace {
            free: 412_000_000_000,
            total: 1_000_000_000_000,
        });
        this
    }

    #[cfg(test)]
    pub(crate) fn preview_pull(&mut self, name: &str, state: PullState, progress: PullProgress) {
        let mut pull = Pull::new(name);
        pull.state = state;
        pull.progress = progress;
        pull.rate = Some(42_000_000.);
        self.pulls.push(pull);
    }

    #[cfg(test)]
    pub(crate) fn preview_search(
        &mut self,
        query: &str,
        results: Vec<LibraryModel>,
        offline: bool,
    ) {
        self.search.query = query.into();
        self.search.results = results;
        self.search.offline = offline;
        self.search.ran = true;
    }

    pub fn host(&self) -> &str {
        &self.host
    }

    /// `None` until the first check finishes.
    pub fn status(&self) -> Option<&OllamaStatus> {
        self.status.as_ref()
    }

    pub fn checking(&self) -> bool {
        self.checking
    }

    pub fn running(&self) -> bool {
        self.status.as_ref().is_some_and(OllamaStatus::is_running)
    }

    pub fn installed(&self) -> &[Installed] {
        &self.installed
    }

    pub fn find(&self, name: &str) -> Option<&Installed> {
        self.installed.iter().find(|m| m.model.name == name)
    }

    pub fn pulls(&self) -> &[Pull] {
        &self.pulls
    }

    pub fn pull_of(&self, name: &str) -> Option<&Pull> {
        self.pulls.iter().find(|p| p.name == name)
    }

    pub fn deleting(&self, name: &str) -> bool {
        self.deleting.contains(name)
    }

    pub fn search_state(&self) -> &Search {
        &self.search
    }

    pub fn total_ram(&self) -> u64 {
        self.total_ram
    }

    pub fn disk(&self) -> Option<DiskSpace> {
        self.disk
    }

    /// Bytes all installed models take.
    pub fn used(&self) -> u64 {
        self.installed.iter().map(|m| m.model.size).sum()
    }

    /// Whether a model of `size` bytes fits in this computer's memory.
    pub fn fits(&self, size: u64) -> bool {
        self.total_ram == 0 || size as f64 * MEMORY_HEADROOM <= self.total_ram as f64
    }

    /// The download size of `name:tag`, once known.
    pub fn size_of(&self, name: &str, tag: &str) -> Option<u64> {
        let full = format!("{name}:{tag}");
        self.sizes.get(&full).copied().or_else(|| {
            self.search
                .results
                .iter()
                .find(|m| m.name == name)
                .and_then(|m| m.tags.iter().find(|t| t.tag == tag))
                .and_then(|t| t.size)
        })
    }

    /// Points at another server and checks it.
    pub fn set_host(&mut self, host: &str, cx: &mut Context<Self>) {
        if self.host == host {
            return;
        }
        self.host = host.to_string();
        self.status = None;
        self.installed.clear();
        self.refresh(cx);
    }

    fn client(&self) -> OllamaClient {
        OllamaClient::new(&self.host)
    }

    /// Checks Ollama and reloads its models.
    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        let client = self.client();
        let local = providers::ollama::is_local(&self.host);
        self.checking = true;
        cx.notify();
        self.refresh_task = Some(cx.spawn(async move |this, cx| {
            let result = on_tokio(async move {
                let status = client.probe().await;
                if !status.is_running() {
                    return Ok((status, Vec::new()));
                }
                let models = client.tags().await?;
                let details =
                    futures::future::join_all(models.iter().map(|m| client.show(&m.name))).await;
                let installed = models
                    .into_iter()
                    .zip(details)
                    .map(|(model, details)| Installed {
                        model,
                        details: details.unwrap_or_default(),
                    })
                    .collect();
                Ok((status, installed))
            })
            .await;
            let disk = if local {
                cx.background_executor()
                    .spawn(async { disk_space(&models_dir()) })
                    .await
            } else {
                None
            };
            this.update(cx, |this, cx| {
                this.checking = false;
                this.refresh_task = None;
                this.disk = disk;
                let (status, installed) = match result {
                    Ok(found) => found,
                    Err(error) => (OllamaStatus::Unreachable(format!("{error:#}")), Vec::new()),
                };
                let changed = this.status.as_ref() != Some(&status) || this.installed != installed;
                this.status = Some(status);
                this.installed = installed;
                if changed {
                    cx.emit(OllamaEvent::ModelsChanged);
                }
                cx.notify();
            })
            .ok();
        }));
    }

    /// Keeps looking for Ollama while the section shows it isn't running;
    /// call on every draw of the section.
    pub fn watch(&mut self, cx: &mut Context<Self>) {
        self.watch_until = Some(Instant::now() + WATCH_GRACE);
        if self.status.is_none() && self.refresh_task.is_none() {
            self.refresh(cx);
        }
        if self.watch_task.is_some() {
            return;
        }
        self.watch_task = Some(cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(WATCH_EVERY).await;
                let go_on = this
                    .update(cx, |this, cx| {
                        let watching = this.watch_until.is_some_and(|t| Instant::now() < t);
                        if watching && !this.running() && this.refresh_task.is_none() {
                            this.refresh(cx);
                        }
                        if !watching {
                            this.watch_task = None;
                        }
                        watching
                    })
                    .unwrap_or(false);
                if !go_on {
                    break;
                }
            }
        }));
    }

    /// Queues a download of `name` (`model:tag`).
    pub fn pull(&mut self, name: &str, cx: &mut Context<Self>) {
        let name = name.trim();
        if name.is_empty() {
            return;
        }
        match self.pulls.iter_mut().find(|p| p.name == name) {
            Some(pull) if matches!(pull.state, PullState::Failed(_)) => {
                *pull = Pull::new(name);
            }
            Some(_) => return,
            None => self.pulls.push(Pull::new(name)),
        }
        self.start_next(cx);
        cx.notify();
    }

    /// Stops a download, or takes it out of the queue.
    pub fn cancel(&mut self, name: &str, cx: &mut Context<Self>) {
        let was_running = self
            .pulls
            .iter()
            .any(|p| p.name == name && p.state == PullState::Running);
        self.pulls.retain(|p| p.name != name);
        if was_running {
            // Dropping the task drops the download's stream.
            self.running = None;
            self.start_next(cx);
        }
        cx.notify();
    }

    /// Forgets a failed download.
    pub fn dismiss(&mut self, name: &str, cx: &mut Context<Self>) {
        self.pulls
            .retain(|p| !(p.name == name && matches!(p.state, PullState::Failed(_))));
        cx.notify();
    }

    fn start_next(&mut self, cx: &mut Context<Self>) {
        if self.running.is_some() {
            return;
        }
        let Some(pull) = self.pulls.iter_mut().find(|p| p.state == PullState::Queued) else {
            return;
        };
        pull.state = PullState::Running;
        let name = pull.name.clone();
        let client = self.client();
        self.running = Some(cx.spawn(async move |this, cx| {
            let (tx, mut rx) = futures::channel::mpsc::unbounded::<PullProgress>();
            let pulling = name.clone();
            let work = on_tokio_cancellable(async move {
                let mut stream = std::pin::pin!(client.pull(&pulling));
                while let Some(progress) = stream.next().await {
                    let _ = tx.unbounded_send(progress?);
                }
                Ok(())
            });
            let forward = async {
                while let Some(progress) = rx.next().await {
                    let alive = this.update(cx, |this, cx| {
                        if let Some(pull) = this.pulls.iter_mut().find(|p| p.name == name) {
                            pull.update(progress);
                            cx.notify();
                        }
                    });
                    if alive.is_err() {
                        break;
                    }
                }
            };
            let (result, ()) = futures::join!(work, forward);
            this.update(cx, |this, cx| {
                this.running = None;
                match result {
                    Ok(()) => this.pulls.retain(|p| p.name != name),
                    Err(error) => {
                        if let Some(pull) = this.pulls.iter_mut().find(|p| p.name == name) {
                            pull.state = PullState::Failed(friendly_pull_error(&error));
                        }
                    }
                }
                this.start_next(cx);
                this.refresh(cx);
            })
            .ok();
        }));
    }

    /// Deletes an installed model.
    pub fn delete(&mut self, name: &str, cx: &mut Context<Self>) {
        if !self.deleting.insert(name.to_string()) {
            return;
        }
        self.error = None;
        let client = self.client();
        let name = name.to_string();
        cx.notify();
        cx.spawn(async move |this, cx| {
            let target = name.clone();
            let result = on_tokio(async move { client.delete(&target).await }).await;
            this.update(cx, |this, cx| {
                this.deleting.remove(&name);
                if let Err(error) = result {
                    this.error = Some(format!("Couldn't delete {name}: {error:#}"));
                }
                this.refresh(cx);
            })
            .ok();
        })
        .detach();
    }

    /// Searches ollama.com for `query` after a pause in typing; an empty
    /// query shows the bundled picks.
    pub fn search(&mut self, query: &str, cx: &mut Context<Self>) {
        let query = query.trim().to_string();
        if query == self.search.query && (self.search.ran || self.search.searching) {
            return;
        }
        self.search.query = query.clone();
        self.search.searching = true;
        cx.notify();
        self.search.task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(SEARCH_DEBOUNCE).await;
            let results = if query.is_empty() {
                providers::ollama::SearchResults {
                    models: providers::ollama::search::catalog(),
                    offline: false,
                }
            } else {
                let q = query.clone();
                on_tokio(async move { Ok(providers::ollama::search(&q).await) })
                    .await
                    .unwrap_or_default()
            };
            this.update(cx, |this, cx| {
                if this.search.query != query {
                    return;
                }
                this.search.results = results.models;
                this.search.offline = results.offline;
                this.search.searching = false;
                this.search.ran = true;
                this.load_sizes(cx);
                cx.notify();
            })
            .ok();
        }));
    }

    /// Looks up the sizes the results don't carry, a few at a time.
    fn load_sizes(&mut self, cx: &mut Context<Self>) {
        let wanted: Vec<(String, String)> = self
            .search
            .results
            .iter()
            .filter(|m| !m.name.contains('/'))
            .flat_map(|m| {
                m.tags
                    .iter()
                    .filter(|t| t.size.is_none())
                    .map(|t| (m.name.clone(), t.tag.clone()))
            })
            .filter(|(n, t)| !self.sizes.contains_key(&format!("{n}:{t}")))
            .collect();
        if wanted.is_empty() {
            return;
        }
        self.search.sizes_task = Some(cx.spawn(async move |this, cx| {
            let (tx, mut rx) = futures::channel::mpsc::unbounded::<(String, u64)>();
            let work = on_tokio_cancellable(async move {
                futures::stream::iter(wanted)
                    .for_each_concurrent(4, |(name, tag)| {
                        let tx = tx.clone();
                        async move {
                            match providers::ollama::tag_size(&name, &tag).await {
                                Ok(size) => {
                                    let _ = tx.unbounded_send((format!("{name}:{tag}"), size));
                                }
                                Err(error) => {
                                    tracing::debug!("size of {name}:{tag}: {error:#}");
                                }
                            }
                        }
                    })
                    .await;
                Ok(())
            });
            let forward = async {
                while let Some((full, size)) = rx.next().await {
                    if this
                        .update(cx, |this, cx| {
                            this.sizes.insert(full, size);
                            cx.notify();
                        })
                        .is_err()
                    {
                        break;
                    }
                }
            };
            let _ = futures::join!(work, forward);
        }));
    }
}

/// What to say when a download fails.
fn friendly_pull_error(error: &anyhow::Error) -> String {
    let text = format!("{error:#}");
    let lower = text.to_lowercase();
    if lower.contains("file does not exist") || lower.contains("not found") {
        "Ollama's library has no model by that name and tag.".into()
    } else if lower.contains("no space left") {
        "Not enough disk space.".into()
    } else if lower.contains("connect") {
        "Couldn't reach Ollama. Is it still running?".into()
    } else {
        text
    }
}

/// Where Ollama keeps its models on this computer.
fn models_dir() -> PathBuf {
    if let Some(dir) = std::env::var_os("OLLAMA_MODELS").filter(|d| !d.is_empty()) {
        return PathBuf::from(dir);
    }
    let home = std::env::home_dir().unwrap_or_default();
    let user = home.join(".ollama/models");
    // Linux's system service keeps them in its own home.
    let service = PathBuf::from("/usr/share/ollama/.ollama/models");
    if !user.exists() && service.exists() {
        service
    } else {
        user
    }
}

/// Free space on the drive holding `dir` (or the nearest folder above it
/// that exists).
fn disk_space(dir: &std::path::Path) -> Option<DiskSpace> {
    let mut dir = dir.to_path_buf();
    while !dir.exists() {
        dir = dir.parent()?.to_path_buf();
    }
    let dir = dir.canonicalize().ok()?;
    let disks = sysinfo::Disks::new_with_refreshed_list();
    disks
        .list()
        .iter()
        .filter(|d| dir.starts_with(d.mount_point()))
        .max_by_key(|d| d.mount_point().as_os_str().len())
        .map(|d| DiskSpace {
            free: d.available_space(),
            total: d.total_space(),
        })
}

fn total_ram() -> u64 {
    let sys = sysinfo::System::new_with_specifics(
        sysinfo::RefreshKind::new().with_memory(sysinfo::MemoryRefreshKind::new().with_ram()),
    );
    sys.total_memory()
}

/// The shared model manager, made on first use, pointed at `host`.
pub fn models(cx: &mut App, host: &str) -> Entity<OllamaModels> {
    let entity = crate::hub::get_or_init(cx, |cx| cx.new(|_| OllamaModels::new(host)));
    entity.update(cx, |m, cx| m.set_host(host, cx));
    entity
}

#[cfg(test)]
mod tests {
    use super::*;

    #[::core::prelude::v1::test]
    fn measures_download_speed_and_time_left() {
        let mut pull = Pull::new("qwen3:8b");
        let start = Instant::now() - Duration::from_secs(2);
        pull.last = Some((start, 0));
        pull.update(PullProgress {
            status: "pulling".into(),
            total: 1000,
            completed: 400,
        });
        let rate = pull.rate().unwrap();
        assert!((150. ..250.).contains(&rate), "{rate}");
        let eta = pull.eta().unwrap().as_secs_f64();
        assert!((2.0..4.5).contains(&eta), "{eta}");
    }

    #[::core::prelude::v1::test]
    fn says_why_a_download_failed() {
        assert_eq!(
            friendly_pull_error(&anyhow::anyhow!("pull model manifest: file does not exist")),
            "Ollama's library has no model by that name and tag."
        );
        assert_eq!(
            friendly_pull_error(&anyhow::anyhow!("write: no space left on device")),
            "Not enough disk space."
        );
    }

    #[::core::prelude::v1::test]
    fn fits_by_memory() {
        let mut m = OllamaModels::new("http://localhost:11434");
        m.total_ram = 64_000_000_000;
        assert!(m.fits(20_000_000_000));
        assert!(!m.fits(65_000_000_000));
        m.total_ram = 0;
        assert!(m.fits(u64::MAX / 2));
    }

    #[::core::prelude::v1::test]
    fn finds_the_drive_of_a_folder() {
        let dir = tempfile::tempdir().unwrap();
        let space = disk_space(&dir.path().join("not/yet/there"));
        if let Some(space) = space {
            assert!(space.total >= space.free);
        }
    }
}
