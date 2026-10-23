//! Portable assistant files, local registration, and serialized background Git sync.
use std::{
    collections::hash_map::DefaultHasher,
    hash::{Hash, Hasher},
    path::{Component, Path, PathBuf},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use agent_core::HarnessKind;
use anyhow::{Context as _, Result, bail, ensure};
use gpui_kit::*;
use serde::{Deserialize, Serialize};

use crate::git::git;

use crate::{
    mcp::{McpFile, McpHub, McpSaved},
    store,
};

const DEFAULT_INSTRUCTIONS: &str = "You are a persistent assistant. Maintain your identity and useful long-term memory in this repository.\n";
const DEFAULT_ICON: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" width="64" height="64" viewBox="0 0 64 64"><rect x="8" y="12" width="48" height="40" rx="14" fill="#9a5800"/><path d="M24 30v4m16-4v4M25 42h14M32 6v6" stroke="#fff2db" stroke-width="4" stroke-linecap="round"/></svg>"##;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AssistantConfig {
    pub name: String,
    #[serde(default)]
    pub harness: HarnessKind,
    #[serde(default)]
    pub provider: Option<String>,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub mode: Option<String>,
    /// The global skills the assistant may use. Left out, it may use all of
    /// them, including ones added later; new assistants start with none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skills: Option<std::collections::BTreeSet<String>>,
}

impl AssistantConfig {
    /// Makes `setup` the repository defaults; effort stays per session.
    pub fn remember(&mut self, setup: &crate::store::AgentSetup) {
        self.harness = setup.harness;
        self.provider = Some(setup.provider.clone());
        self.model = setup.model.clone();
        self.mode = Some(setup.mode.clone());
    }

    /// Applies these defaults to a session's `setup`. True when the harness
    /// changed, so the session's harness conversation can't continue.
    pub fn apply(&self, setup: &mut crate::store::AgentSetup) -> bool {
        let new_harness = setup.harness != self.harness;
        if new_harness {
            setup.harness = self.harness;
            setup.mode = crate::harnesses::get(self.harness).default_mode();
        }
        if let Some(provider) = &self.provider {
            setup.provider = provider.clone();
        }
        if let Some(model) = &self.model {
            setup.model = Some(model.clone());
        }
        if let Some(mode) = &self.mode {
            setup.mode = mode.clone();
        }
        new_harness
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AssistantRecord {
    pub id: String,
    pub path: PathBuf,
    pub session_id: String,
    #[serde(default)]
    pub removed: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Snapshot {
    pub config: AssistantConfig,
    pub instructions: String,
    pub mcp: McpFile,
    pub files: Vec<String>,
    /// Fully assembled repository context, shared by all harnesses.
    pub context: String,
    pub revision: u64,
    pub icon: Option<PathBuf>,
    pub icon_error: Option<String>,
}

pub struct AssistantEntry {
    pub record: AssistantRecord,
    pub snapshot: Option<Snapshot>,
    pub error: Option<String>,
    pub sync_status: String,
    pub syncing: bool,
    /// The running scan fetches or pushes: startup and requested syncs, which
    /// the conversation shows, unlike routine idle scans.
    pub remote_sync: bool,
    pub busy: bool,
    pub mcp: Entity<McpHub>,
    worker: Arc<Mutex<Worker>>,
    requested: bool,
    fetch: bool,
    /// When the last turn started or finished; idle syncs wait from here.
    idle_since: Instant,
    /// When the repository was last scanned.
    last_scan: Option<Instant>,
    /// A turn ended since the last scan, so the assistant may have changed
    /// its files: scan on the next tick rather than after [`IDLE_SCAN`].
    rescan: bool,
    /// The hub notified while a scan ran; the workspace skips assistants that
    /// are syncing, so it must hear again once the scan ends.
    notify_after_scan: bool,
    _mcp_subscription: Subscription,
}

/// How often an untouched assistant's repository is scanned. Each scan
/// starts several Git processes, so idle assistants aren't scanned on every
/// tick; turns ending and syncs requested from the UI scan at once.
const IDLE_SCAN: Duration = Duration::from_secs(30);

/// Where new assistant checkouts go by default.
pub fn checkouts_dir() -> PathBuf {
    store::data_dir().join("assistants")
}

pub struct AssistantHub {
    pub entries: Vec<AssistantEntry>,
    _monitor: Task<()>,
}

pub enum AssistantEvent {
    /// Syncing hit rebase conflicts the assistant should resolve in its chat.
    Conflict { id: String, branch: String },
}

impl EventEmitter<AssistantEvent> for AssistantHub {}

#[derive(Default)]
struct Worker {
    dirty: Option<u64>,
    changed_at: Option<Instant>,
    last_attempt: Option<Instant>,
    pending_push: bool,
    last_error: Option<String>,
    /// The remote head the assistant was last asked to rebase onto.
    conflict_prompted: Option<String>,
}

struct Scan {
    snapshot: Result<Snapshot, String>,
    status: String,
    /// The branch to rebase, when the assistant should be asked to resolve conflicts.
    conflict: Option<String>,
}

impl AssistantHub {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let entries = load_registry()
            .into_iter()
            .filter(|r| !r.removed)
            .map(|record| Self::entry(record, cx))
            .collect();
        let monitor = cx.spawn(async move |this, cx| {
            loop {
                if this.update(cx, |this, cx| this.tick(cx)).is_err() {
                    break;
                }
                cx.background_executor().timer(Duration::from_secs(3)).await;
            }
        });
        Self {
            entries,
            _monitor: monitor,
        }
    }

    fn entry(record: AssistantRecord, cx: &mut Context<Self>) -> AssistantEntry {
        let path = record.path.join("mcp.json");
        let namespace = format!("assistant.{}", record.id);
        // Secrets were kept under `agent.<id>` before agents became assistants.
        let legacy = format!("agent.{}", record.id);
        let mcp = cx.new(|cx| McpHub::scoped(path, namespace, Some(legacy), cx));
        let id = record.id.clone();
        // Only saves from the MCP form push right away; reloads come from the repository.
        let subscription = cx.subscribe(&mcp, move |this, _, _: &McpSaved, cx| {
            this.request_sync(&id, false, cx)
        });
        AssistantEntry {
            snapshot: None,
            error: None,
            sync_status: "Fetching…".into(),
            syncing: false,
            remote_sync: false,
            busy: false,
            worker: Arc::new(Mutex::new(Worker::default())),
            requested: true,
            fetch: true,
            idle_since: Instant::now(),
            last_scan: None,
            rescan: false,
            notify_after_scan: false,
            record,
            mcp,
            _mcp_subscription: subscription,
        }
    }

    pub fn entry_for(&self, id: &str) -> Option<&AssistantEntry> {
        self.entries.iter().find(|e| e.record.id == id)
    }

    pub fn add(&mut self, record: AssistantRecord, cx: &mut Context<Self>) -> Result<()> {
        let mut registry = read_registry()?;
        registry.retain(|r| r.id != record.id);
        registry.push(record.clone());
        save_registry(&registry)?;
        self.entries.push(Self::entry(record, cx));
        self.tick(cx);
        cx.notify();
        Ok(())
    }

    pub fn remove(&mut self, id: &str, cx: &mut Context<Self>) -> Result<()> {
        let mut registry = read_registry()?;
        if let Some(record) = registry.iter_mut().find(|r| r.id == id) {
            record.removed = true;
        }
        save_registry(&registry)?;
        self.entries.retain(|e| e.record.id != id);
        cx.notify();
        Ok(())
    }

    pub fn set_busy(&mut self, id: &str, busy: bool, cx: &mut Context<Self>) {
        if let Some(e) = self.entries.iter_mut().find(|e| e.record.id == id) {
            if e.busy == busy {
                return;
            }
            e.busy = busy;
            e.idle_since = Instant::now();
            e.rescan |= !busy;
            e.notify_after_scan |= e.syncing;
            cx.notify();
        }
    }

    pub fn request_sync(&mut self, id: &str, fetch: bool, cx: &mut Context<Self>) {
        if let Some(e) = self.entries.iter_mut().find(|e| e.record.id == id) {
            e.requested = true;
            e.fetch |= fetch;
            e.notify_after_scan |= e.syncing;
        }
        self.tick(cx);
        cx.notify();
    }

    /// Notifies once the running scan ends, even if it changes nothing, so a
    /// message queued while the assistant syncs is sent then.
    pub fn notify_when_synced(&mut self, id: &str) {
        if let Some(e) = self.entries.iter_mut().find(|e| e.record.id == id) {
            e.notify_after_scan |= e.syncing;
        }
    }

    /// Pushes unsynced work before the app exits. Blocks for at most
    /// `deadline`; syncs still running then are abandoned.
    pub fn sync_on_quit(&self, deadline: Duration) {
        let (done, finished) = std::sync::mpsc::channel();
        let count = self.entries.len();
        for entry in &self.entries {
            let path = entry.record.path.clone();
            let worker = entry.worker.clone();
            let done = done.clone();
            std::thread::spawn(move || {
                let mut worker = worker.lock().unwrap_or_else(|e| e.into_inner());
                if let Err(error) = sync_before_quit(&path, &mut worker) {
                    tracing::warn!("Cannot sync {} on quit: {error:#}", path.display());
                }
                let _ = done.send(());
            });
        }
        let end = Instant::now() + deadline;
        for _ in 0..count {
            let left = end.saturating_duration_since(Instant::now());
            if finished.recv_timeout(left).is_err() {
                tracing::warn!("Assistant sync on quit timed out");
                break;
            }
        }
    }

    /// Save through the same lock as Git. Refuse saves during a running turn.
    pub fn save_file(
        &mut self,
        id: &str,
        relative: String,
        text: String,
        expected: Option<String>,
        cx: &mut Context<Self>,
    ) -> Task<Result<()>> {
        self.edit_file(id, relative, Some(text), expected, cx)
    }

    pub fn delete_file(
        &mut self,
        id: &str,
        relative: String,
        expected: Option<String>,
        cx: &mut Context<Self>,
    ) -> Task<Result<()>> {
        self.edit_file(id, relative, None, expected, cx)
    }

    fn edit_file(
        &mut self,
        id: &str,
        relative: String,
        text: Option<String>,
        expected: Option<String>,
        cx: &mut Context<Self>,
    ) -> Task<Result<()>> {
        let Some(entry) = self.entries.iter_mut().find(|e| e.record.id == id) else {
            return Task::ready(Err(anyhow::anyhow!("Assistant no longer exists")));
        };
        let path = entry.record.path.clone();
        let worker = entry.worker.clone();
        let id = id.to_string();
        let busy = entry.busy || entry.syncing;
        if !busy {
            entry.syncing = true;
        }
        cx.spawn(async move |this, cx| {
            ensure!(
                !busy,
                "Wait for the assistant and repository sync to finish before saving."
            );
            let result = cx
                .background_executor()
                .spawn(async move {
                    let _guard = worker
                        .lock()
                        .map_err(|_| anyhow::anyhow!("Assistant sync lock poisoned"))?;
                    if let Some(text) = &text {
                        validate_edit(&path, &relative, text)?;
                    } else {
                        ensure!(
                            relative.starts_with("memory/") && relative.ends_with(".md"),
                            "Only memory Markdown files can be deleted from the editor."
                        );
                    }
                    let destination = safe_file(&path, &relative)?;
                    if let Some(expected) = expected {
                        let current = std::fs::read_to_string(&destination).unwrap_or_default();
                        ensure!(
                            current == expected,
                            "This file changed since you opened it. Reload before saving."
                        );
                    }
                    match text {
                        Some(text) => store::write_atomic(&destination, text.as_bytes()),
                        None => std::fs::remove_file(destination).map_err(Into::into),
                    }
                })
                .await;
            this.update(cx, |this, cx| {
                if let Some(e) = this.entries.iter_mut().find(|e| e.record.id == id) {
                    e.syncing = false;
                }
                if result.is_ok() {
                    this.request_sync(&id, false, cx);
                }
                cx.notify();
            })?;
            result
        })
    }

    /// Lets assistant `id` use global skill `name` when its list of skills is
    /// narrowed. Unlike saves from the editor, this works during a turn: the
    /// assistant just created the skill.
    pub fn allow_skill(&mut self, id: &str, name: String, cx: &mut Context<Self>) {
        let Some(entry) = self.entries.iter().find(|e| e.record.id == id) else {
            return;
        };
        let path = entry.record.path.clone();
        let worker = entry.worker.clone();
        let id = id.to_string();
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    let _guard = worker.lock().unwrap_or_else(|e| e.into_inner());
                    files::allow_skill(&path, &name)
                })
                .await;
            match result {
                Ok(true) => {
                    this.update(cx, |this, cx| this.request_sync(&id, false, cx))
                        .ok();
                }
                Ok(false) => {}
                Err(error) => tracing::warn!("Cannot allow the new skill: {error:#}"),
            }
        })
        .detach();
    }

    fn tick(&mut self, cx: &mut Context<Self>) {
        for entry in &mut self.entries {
            if entry.busy || entry.syncing {
                continue;
            }
            let due = entry.requested
                || entry.fetch
                || entry.rescan
                || entry.last_scan.is_none_or(|at| at.elapsed() >= IDLE_SCAN);
            if !due {
                continue;
            }
            entry.syncing = true;
            entry.rescan = false;
            entry.last_scan = Some(Instant::now());
            let requested = std::mem::take(&mut entry.requested);
            let fetch = std::mem::take(&mut entry.fetch);
            entry.remote_sync = requested || fetch;
            let quiet_since = entry.idle_since;
            let path = entry.record.path.clone();
            let id = entry.record.id.clone();
            let worker = entry.worker.clone();
            cx.spawn(async move |this, cx| {
                let scan = cx
                    .background_executor()
                    .spawn(async move {
                        let mut worker = worker.lock().unwrap_or_else(|e| e.into_inner());
                        scan(
                            &path,
                            &mut worker,
                            requested,
                            fetch,
                            quiet_since,
                            Instant::now(),
                        )
                    })
                    .await;
                this.update(cx, |this, cx| {
                    let Some(entry) = this.entries.iter_mut().find(|e| e.record.id == id) else {
                        return;
                    };
                    entry.syncing = false;
                    let shown = std::mem::take(&mut entry.remote_sync);
                    // Most scans find nothing new; only redraw for a change.
                    let mut changed = std::mem::take(&mut entry.notify_after_scan)
                        || shown
                        || entry.sync_status != scan.status;
                    entry.sync_status = scan.status;
                    match scan.snapshot {
                        Ok(snapshot) => {
                            changed |= entry.error.take().is_some();
                            if entry.snapshot.as_ref() != Some(&snapshot) {
                                entry
                                    .mcp
                                    .update(cx, |m, cx| m.reload(snapshot.mcp.clone(), cx));
                                entry.snapshot = Some(snapshot);
                                changed = true;
                            }
                        }
                        Err(error) => {
                            changed |= entry.error.as_ref() != Some(&error);
                            entry.error = Some(error);
                        }
                    }
                    if let Some(branch) = scan.conflict {
                        cx.emit(AssistantEvent::Conflict { id, branch });
                    }
                    if changed {
                        cx.notify();
                    }
                })
                .ok();
            })
            .detach();
        }
    }
}

mod migration;
pub use migration::migrate_legacy;
mod registry;
pub use registry::load_registry;
use registry::read_registry;
use registry::save_registry;
mod files;
pub use files::initialize;
use files::migrate_repository;
pub use files::read_snapshot;
#[cfg(test)]
use files::read_snapshot_in;
pub use files::safe_file;
pub use files::validate_edit;
mod icons;
pub(crate) use icons::cache_icon;
pub use icons::render_icon;

/// A cached PNG preview of an SVG icon; errors if the SVG is invalid.
pub fn preview_icon(svg: &[u8]) -> Result<PathBuf> {
    cache_icon(svg, &store::data_dir().join("assistant-icons"))
}
mod sync;
#[cfg(test)]
pub use sync::synchronize;
#[cfg(test)]
use sync::{IDLE_SYNC, SyncConflict, has_unpushed, rebase_in_progress, sync_due};
use sync::{scan, sync_before_quit};
#[cfg(test)]
mod tests;

#[cfg(test)]
use files::initialize_files;
#[cfg(test)]
use sync::dirty_fingerprint;

#[cfg(test)]
mod preview;
#[cfg(test)]
pub(crate) use preview::seed_preview;
