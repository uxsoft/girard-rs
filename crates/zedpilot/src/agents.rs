//! Portable agent files, local registration, and serialized background Git sync.
use std::{
    collections::hash_map::DefaultHasher,
    hash::{Hash, Hasher},
    path::{Component, Path, PathBuf},
    process::{Command, Stdio},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use agent_core::HarnessKind;
use anyhow::{Context as _, Result, bail, ensure};
use gpui_kit::*;
use serde::{Deserialize, Serialize};

use crate::{
    mcp::{McpFile, McpHub},
    store,
};

const DEFAULT_INSTRUCTIONS: &str = "You are a persistent assistant. Maintain your identity, skills, and useful long-term memory in this repository.\n";
const DEFAULT_ICON: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" width="64" height="64" viewBox="0 0 64 64"><rect x="8" y="12" width="48" height="40" rx="14" fill="#9a5800"/><path d="M24 30v4m16-4v4M25 42h14M32 6v6" stroke="#fff2db" stroke-width="4" stroke-linecap="round"/></svg>"##;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AgentConfig {
    pub name: String,
    #[serde(default)]
    pub harness: HarnessKind,
    #[serde(default)]
    pub provider: Option<String>,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub mode: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AgentRecord {
    pub id: String,
    pub path: PathBuf,
    pub session_id: String,
    #[serde(default)]
    pub removed: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Snapshot {
    pub config: AgentConfig,
    pub instructions: String,
    pub mcp: McpFile,
    pub files: Vec<String>,
    /// Fully assembled repository context, shared by all harnesses.
    pub context: String,
    pub revision: u64,
    pub icon: Option<PathBuf>,
    pub icon_error: Option<String>,
}

pub struct AgentEntry {
    pub record: AgentRecord,
    pub snapshot: Option<Snapshot>,
    pub error: Option<String>,
    pub sync_status: String,
    pub syncing: bool,
    pub busy: bool,
    pub mcp: Entity<McpHub>,
    worker: Arc<Mutex<Worker>>,
    requested: bool,
    fetch: bool,
    _mcp_subscription: Subscription,
}

pub struct AgentHub {
    pub entries: Vec<AgentEntry>,
    _monitor: Task<()>,
}

#[derive(Default)]
struct Worker {
    dirty: Option<u64>,
    pending_push: bool,
    last_error: Option<String>,
}

struct Scan {
    snapshot: Result<Snapshot, String>,
    status: String,
}

impl AgentHub {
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

    fn entry(record: AgentRecord, cx: &mut Context<Self>) -> AgentEntry {
        let path = record.path.join("mcp.json");
        let namespace = format!("agent.{}", record.id);
        let mcp = cx.new(|cx| McpHub::scoped(path, namespace, cx));
        let id = record.id.clone();
        let subscription = cx.observe(&mcp, move |this, _, cx| this.request_sync(&id, false, cx));
        AgentEntry {
            snapshot: None,
            error: None,
            sync_status: "Fetching…".into(),
            syncing: false,
            busy: false,
            worker: Arc::new(Mutex::new(Worker::default())),
            requested: true,
            fetch: true,
            record,
            mcp,
            _mcp_subscription: subscription,
        }
    }

    pub fn entry_for(&self, id: &str) -> Option<&AgentEntry> {
        self.entries.iter().find(|e| e.record.id == id)
    }

    pub fn add(&mut self, record: AgentRecord, cx: &mut Context<Self>) -> Result<()> {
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
            if e.busy && !busy {
                e.requested = true;
            }
            e.busy = busy;
            cx.notify();
        }
    }

    pub fn request_sync(&mut self, id: &str, fetch: bool, cx: &mut Context<Self>) {
        if let Some(e) = self.entries.iter_mut().find(|e| e.record.id == id) {
            e.requested = true;
            e.fetch |= fetch;
        }
        self.tick(cx);
        cx.notify();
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
            return Task::ready(Err(anyhow::anyhow!("Agent no longer exists")));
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
                "Wait for the agent and repository sync to finish before saving."
            );
            let result = cx
                .background_executor()
                .spawn(async move {
                    let _guard = worker
                        .lock()
                        .map_err(|_| anyhow::anyhow!("Agent sync lock poisoned"))?;
                    if let Some(text) = &text {
                        validate_edit(&path, &relative, text)?;
                    } else {
                        ensure!(
                            (relative.starts_with("skills/") || relative.starts_with("memory/"))
                                && relative.ends_with(".md"),
                            "Only skill and memory Markdown files can be deleted from the editor."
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

    fn tick(&mut self, cx: &mut Context<Self>) {
        for entry in &mut self.entries {
            if entry.busy || entry.syncing {
                continue;
            }
            entry.syncing = true;
            let requested = std::mem::take(&mut entry.requested);
            let fetch = std::mem::take(&mut entry.fetch);
            let path = entry.record.path.clone();
            let id = entry.record.id.clone();
            let worker = entry.worker.clone();
            cx.spawn(async move |this, cx| {
                let scan = cx
                    .background_executor()
                    .spawn(async move {
                        let mut worker = worker.lock().unwrap_or_else(|e| e.into_inner());
                        scan(&path, &mut worker, requested, fetch)
                    })
                    .await;
                this.update(cx, |this, cx| {
                    let Some(entry) = this.entries.iter_mut().find(|e| e.record.id == id) else {
                        return;
                    };
                    entry.syncing = false;
                    entry.sync_status = scan.status;
                    match scan.snapshot {
                        Ok(snapshot) => {
                            entry.error = None;
                            if entry.snapshot.as_ref() != Some(&snapshot) {
                                entry
                                    .mcp
                                    .update(cx, |m, cx| m.reload(snapshot.mcp.clone(), cx));
                                entry.snapshot = Some(snapshot);
                            }
                        }
                        Err(error) => entry.error = Some(error),
                    }
                    cx.notify();
                })
                .ok();
            })
            .detach();
        }
    }
}

pub fn load_registry() -> Vec<AgentRecord> {
    read_registry().unwrap_or_else(|e| {
        tracing::error!("Cannot read agent registry: {e:#}");
        Vec::new()
    })
}

fn read_registry() -> Result<Vec<AgentRecord>> {
    match std::fs::read(store::data_dir().join("agents.json")) {
        Ok(bytes) => serde_json::from_slice(&bytes)
            .context("Invalid agents.json; restore the registry before registering agents"),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(e) => Err(e.into()),
    }
}

fn save_registry(records: &[AgentRecord]) -> Result<()> {
    store::write_atomic(
        &store::data_dir().join("agents.json"),
        &serde_json::to_vec_pretty(records)?,
    )
}

/// Clone initialization never replaces existing files or traverses symlinks.
pub fn initialize(path: &Path, config: &AgentConfig) -> Result<Snapshot> {
    initialize_files(path, config)?;
    read_snapshot(path)
}

fn initialize_files(path: &Path, config: &AgentConfig) -> Result<()> {
    git(path, &["rev-parse", "--show-toplevel"])?;
    for (name, contents) in [
        ("agent.json", serde_json::to_string_pretty(config)?),
        ("instructions.md", DEFAULT_INSTRUCTIONS.into()),
        ("icon.svg", DEFAULT_ICON.into()),
        ("mcp.json", "{\"servers\": []}\n".into()),
        ("memory/README.md", "# Memory\n\nKeep durable knowledge in Markdown files in this directory.\n".into()),
        ("skills/README.md", "# Skills\n\nEach skill lives in skills/<name>/SKILL.md, with name and description in YAML front matter.\n".into()),
    ] {
        let file = safe_file(path, name)?;
        if !file.exists() { store::write_atomic(&file, contents.as_bytes())?; }
    }
    Ok(())
}

pub fn safe_file(root: &Path, relative: &str) -> Result<PathBuf> {
    let relative = Path::new(relative);
    ensure!(!relative.as_os_str().is_empty(), "Choose a file name.");
    ensure!(
        relative
            .components()
            .all(|c| matches!(c, Component::Normal(_))),
        "Use a relative file path without '..'."
    );
    let mut path = root.to_path_buf();
    for component in relative.components() {
        path.push(component);
        if let Ok(meta) = std::fs::symlink_metadata(&path) {
            ensure!(
                !meta.file_type().is_symlink(),
                "Agent files cannot be symlinks: {}",
                path.display()
            );
        }
    }
    Ok(path)
}

fn read_text(root: &Path, relative: &str) -> Result<String> {
    let path = safe_file(root, relative)?;
    ensure!(
        std::fs::metadata(&path)?.len() <= 1024 * 1024,
        "{relative} exceeds 1 MiB."
    );
    std::fs::read_to_string(path).with_context(|| format!("Reading {relative}"))
}

pub fn validate_config(config: &AgentConfig) -> Result<()> {
    ensure!(
        !config.name.trim().is_empty(),
        "Agent name cannot be empty."
    );
    ensure!(
        config.name.chars().count() <= 120,
        "Agent name is limited to 120 characters."
    );
    if let Some(mode) = &config.mode {
        let harness = crate::harnesses::get(config.harness);
        ensure!(
            harness.modes().iter().any(|m| m.id == *mode),
            "Unknown mode for {}: {mode}",
            config.harness.label()
        );
    }
    Ok(())
}

pub fn validate_edit(root: &Path, relative: &str, text: &str) -> Result<()> {
    safe_file(root, relative)?;
    ensure!(
        text.len() <= 1024 * 1024,
        "Agent files are limited to 1 MiB."
    );
    match relative {
        "agent.json" => validate_config(&serde_json::from_str(text).context("Invalid agent.json")?),
        "mcp.json" => {
            crate::mcp::validate_file(&serde_json::from_str(text).context("Invalid mcp.json")?)
        }
        "icon.svg" => {
            render_icon(text.as_bytes())?;
            Ok(())
        }
        "instructions.md" => Ok(()),
        name if (name.starts_with("skills/") || name.starts_with("memory/"))
            && name.ends_with(".md") =>
        {
            Ok(())
        }
        _ => bail!(
            "Choose agent.json, instructions.md, icon.svg, mcp.json, or a Markdown file under skills/ or memory/."
        ),
    }
}

pub fn read_snapshot(root: &Path) -> Result<Snapshot> {
    read_snapshot_in(root, &store::data_dir().join("agent-icons"))
}

fn read_snapshot_in(root: &Path, cache: &Path) -> Result<Snapshot> {
    let config: AgentConfig =
        serde_json::from_str(&read_text(root, "agent.json")?).context("Invalid agent.json")?;
    validate_config(&config)?;
    let instructions = read_text(root, "instructions.md")?;
    ensure!(
        instructions.len() <= 64 * 1024,
        "instructions.md exceeds 64 KiB; keep instructions concise."
    );
    let mcp: McpFile =
        serde_json::from_str(&read_text(root, "mcp.json")?).context("Invalid mcp.json")?;
    crate::mcp::validate_file(&mcp)?;
    let mut files = vec![
        "agent.json".into(),
        "instructions.md".into(),
        "icon.svg".into(),
        "mcp.json".into(),
    ];
    collect_markdown(root, "skills", &mut files)?;
    collect_markdown(root, "memory", &mut files)?;
    files.sort();
    let skill_index = files
        .iter()
        .filter(|f| f.starts_with("skills/") && f.ends_with("/SKILL.md"))
        .cloned()
        .collect::<Vec<_>>()
        .join("\n");
    let memory_index = files
        .iter()
        .filter(|f| f.starts_with("memory/"))
        .cloned()
        .collect::<Vec<_>>()
        .join("\n");
    let index = if files.iter().any(|f| f == "memory/index.md") {
        read_text(root, "memory/index.md")?
    } else {
        String::new()
    };
    let context = format!(
        "[Wisp persistent agent context]\nYour name is {}. Your working folder is your dedicated agent repository. \
         agent.json stores your name and default harness/provider/model/mode; icon.svg is your self-contained SVG icon; \
         instructions.md stores your instructions; skills/<name>/SKILL.md stores skills; mcp.json stores MCP definitions \
         using the servers array with id, name, enabled, kind (stdio/http), command, args, url, value_names. \
         MCP secret values belong in the app keychain, never repository files. \
         Global MCP servers are inherited; matching IDs override them. \
         You may edit your own name, icon, instructions, skills, MCP definitions, and memory through file tools. \
         All non-ignored changes are automatically committed and pushed after your turn; do not run Git sync yourself. \
         Keep useful durable memory in memory/*.md and maintain memory/index.md as a concise index. \
         Read relevant skills and memory before working. Preserve memory before compacting.\n\nInstructions:\n{}\n\nAvailable skill files:\n{}\n\nMemory files:\n{}\n\nMemory index:\n{}\n[End Wisp context]\n",
        config.name, instructions, skill_index, memory_index, index,
    );
    ensure!(
        context.len() <= 128 * 1024,
        "Agent context exceeds 128 KiB; shorten instructions or memory/index.md."
    );
    let mut revision = DefaultHasher::new();
    instructions.hash(&mut revision);
    serde_json::to_vec(&config)?.hash(&mut revision);
    serde_json::to_vec(&mcp)?.hash(&mut revision);
    for file in files
        .iter()
        .filter(|f| f.starts_with("skills/") || f.starts_with("memory/"))
    {
        file.hash(&mut revision);
        read_text(root, file)?.hash(&mut revision);
    }
    let revision = revision.finish();
    let (icon, icon_error) =
        match read_text(root, "icon.svg").and_then(|svg| cache_icon(svg.as_bytes(), cache)) {
            Ok(icon) => (Some(icon), None),
            Err(e) => (None, Some(format!("Invalid icon.svg: {e:#}"))),
        };
    Ok(Snapshot {
        config,
        instructions,
        mcp,
        files,
        context,
        revision,
        icon,
        icon_error,
    })
}

fn collect_markdown(root: &Path, relative: &str, out: &mut Vec<String>) -> Result<()> {
    let path = safe_file(root, relative)?;
    if !path.exists() {
        return Ok(());
    }
    for entry in std::fs::read_dir(path)? {
        let entry = entry?;
        let kind = entry.file_type()?;
        ensure!(!kind.is_symlink(), "Agent files cannot be symlinks.");
        let name = format!("{relative}/{}", entry.file_name().to_string_lossy());
        if kind.is_dir() {
            ensure!(
                Path::new(&name).components().count() <= 12,
                "Agent directories are too deeply nested."
            );
            collect_markdown(root, &name, out)?;
        } else if name.ends_with(".md") {
            ensure!(out.len() < 2000, "Too many agent Markdown files.");
            out.push(name);
        }
    }
    Ok(())
}

/// No script execution, local-file loading, network resources, or embedded images.
pub fn render_icon(bytes: &[u8]) -> Result<Vec<u8>> {
    ensure!(
        bytes.len() <= 256 * 1024,
        "SVG icons are limited to 256 KiB."
    );
    let options = resvg::usvg::Options {
        image_href_resolver: resvg::usvg::ImageHrefResolver {
            resolve_string: Box::new(|_, _| None),
            resolve_data: Box::new(|_, _, _| None),
        },
        ..Default::default()
    };
    let tree = resvg::usvg::Tree::from_data(bytes, &options).context("Unreadable SVG")?;
    let size = tree.size();
    ensure!(
        size.width() <= 4096. && size.height() <= 4096.,
        "SVG dimensions exceed 4096 pixels."
    );
    let mut pixmap = resvg::tiny_skia::Pixmap::new(96, 96).context("Allocating icon")?;
    let scale = (96. / size.width()).min(96. / size.height());
    let transform = resvg::tiny_skia::Transform::from_translate(
        (96. - size.width() * scale) / 2.,
        (96. - size.height() * scale) / 2.,
    )
    .pre_scale(scale, scale);
    resvg::render(&tree, transform, &mut pixmap.as_mut());
    pixmap.encode_png().context("Encoding SVG preview")
}

fn cache_icon(bytes: &[u8], cache: &Path) -> Result<PathBuf> {
    let mut hash = DefaultHasher::new();
    bytes.hash(&mut hash);
    let path = cache.join(format!("{:016x}.png", hash.finish()));
    if !path.exists() {
        let png = render_icon(bytes)?;
        std::fs::create_dir_all(cache)?;
        let tmp = cache.join(format!("{}.tmp", uuid::Uuid::new_v4()));
        std::fs::write(&tmp, png)?;
        std::fs::rename(&tmp, &path)?;
    }
    Ok(path)
}

fn scan(path: &Path, worker: &mut Worker, requested: bool, fetch: bool) -> Scan {
    // Startup fetch must run even if local configuration is invalid. A remote
    // repair can recover a clean checkout without the user editing files.
    let fetch_error = if fetch {
        let result = git(path, &["fetch", "origin"]).and_then(|_| {
            if dirty_fingerprint(path)?.is_none() {
                fast_forward(path)?;
            }
            Ok(())
        });
        result.err()
    } else {
        None
    };
    let snapshot = read_snapshot(path).map_err(|e| format!("{e:#}"));
    if let Err(error) = &snapshot {
        return Scan {
            status: format!("Configuration error: {error}"),
            snapshot,
        };
    }
    let result = (|| -> Result<String> {
        let dirty = dirty_fingerprint(path)?;
        let stable = dirty.is_some() && worker.dirty == dirty;
        worker.dirty = dirty;
        if requested || fetch || stable {
            let result = synchronize(path, false);
            worker.pending_push = result.is_err();
            result?;
            worker.dirty = None;
            worker.last_error = None;
            if let Some(error) = fetch_error {
                worker.pending_push = true;
                return Err(error);
            }
            Ok("Synced".into())
        } else if dirty.is_some() {
            Ok("Changes pending".into())
        } else if worker.pending_push {
            Ok(worker
                .last_error
                .clone()
                .unwrap_or_else(|| "Push pending. Retry sync.".into()))
        } else {
            Ok("Synced".into())
        }
    })();
    let status = match result {
        Ok(status) => status,
        Err(error) => {
            let status = format!("Sync failed: {error:#}");
            worker.last_error = Some(status.clone());
            status
        }
    };
    // Fast-forward and commits may have changed files during this scan.
    Scan {
        snapshot: read_snapshot(path).map_err(|e| format!("{e:#}")),
        status,
    }
}

fn dirty_fingerprint(path: &Path) -> Result<Option<u64>> {
    let status = git(path, &["status", "--porcelain=v1", "-z"])?;
    if status.is_empty() {
        return Ok(None);
    }
    let mut hash = DefaultHasher::new();
    status.hash(&mut hash);
    let files = git(
        path,
        &[
            "ls-files",
            "--cached",
            "--others",
            "--exclude-standard",
            "-z",
        ],
    )?;
    for file in files.split(|b| *b == 0).filter(|f| !f.is_empty()) {
        file.hash(&mut hash);
        let file = path.join(String::from_utf8_lossy(file).as_ref());
        if let Ok(meta) = std::fs::symlink_metadata(&file) {
            meta.len().hash(&mut hash);
            meta.modified().ok().hash(&mut hash);
        }
    }
    Ok(Some(hash.finish()))
}

/// Fast-forward only. Dirty work is committed locally even when fetch/push fails.
pub fn synchronize(path: &Path, fetch: bool) -> Result<()> {
    let fetch_result = if fetch {
        git(path, &["fetch", "origin"]).map(|_| ())
    } else {
        Ok(())
    };
    let dirty = !git(path, &["status", "--porcelain=v1", "-z"])?.is_empty();
    if dirty {
        git(path, &["add", "--all"])?;
        git(
            path,
            &["commit", "-m", "Update agent configuration and memory"],
        )?;
    }
    fetch_result?;
    fast_forward(path)?;
    let branch = current_branch(path)?;
    let remote_ref = format!("refs/remotes/origin/{branch}");
    if git(path, &["show-ref", "--verify", &remote_ref]).is_ok() {
        let range = format!("{remote_ref}..HEAD");
        if String::from_utf8(git(path, &["rev-list", "--count", &range])?)?.trim() == "0" {
            return Ok(());
        }
    }
    git(path, &["push", "--set-upstream", "origin", &branch])?;
    Ok(())
}

fn current_branch(path: &Path) -> Result<String> {
    Ok(
        String::from_utf8(git(path, &["symbolic-ref", "--short", "HEAD"])?)?
            .trim()
            .to_string(),
    )
}

fn fast_forward(path: &Path) -> Result<()> {
    let remote_ref = format!("refs/remotes/origin/{}", current_branch(path)?);
    if git(path, &["show-ref", "--verify", &remote_ref]).is_ok() {
        git(path, &["merge", "--ff-only", &remote_ref])?;
    }
    Ok(())
}

/// Commands never prompt invisibly. Capture output to a temporary file to avoid
/// pipe-buffer deadlocks, and kill stalled credential helpers or remote operations.
pub(crate) fn git(path: &Path, args: &[&str]) -> Result<Vec<u8>> {
    let executable =
        claude_harness::find_tool("git", "ZEDPILOT_GIT_PATH").context("git not found")?;
    let output_path = std::env::temp_dir().join(format!("wisp-git-{}", uuid::Uuid::new_v4()));
    let output = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&output_path)?;
    let mut child = Command::new(executable)
        .current_dir(path)
        .args(args)
        .env("GIT_TERMINAL_PROMPT", "0")
        .stdin(Stdio::null())
        .stdout(Stdio::from(output.try_clone()?))
        .stderr(Stdio::from(output))
        .spawn()?;
    let deadline = Instant::now() + Duration::from_secs(45);
    let result = loop {
        if let Some(status) = child.try_wait()? {
            let bytes = std::fs::read(&output_path)?;
            break if status.success() {
                Ok(bytes)
            } else {
                Err(anyhow::anyhow!(
                    "git {}: {}",
                    args[0],
                    String::from_utf8_lossy(&bytes).trim()
                ))
            };
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            break Err(anyhow::anyhow!("git {} timed out", args[0]));
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    let _ = std::fs::remove_file(output_path);
    result
}

/// Isolated local fixture for opt-in native rendering checks.
#[cfg(test)]
pub(crate) fn seed_preview(data: &Path) -> Result<()> {
    std::fs::create_dir_all(data)?;
    let remote = data.join("remote.git");
    let checkout = data.join("checkout");
    if !remote.exists() {
        git(
            data,
            &[
                "init",
                "--bare",
                "--initial-branch=main",
                remote.to_str().context("UTF-8 fixture path")?,
            ],
        )?;
    }
    if !checkout.exists() {
        git(
            data,
            &[
                "clone",
                remote.to_str().context("UTF-8 fixture path")?,
                checkout.to_str().context("UTF-8 fixture path")?,
            ],
        )?;
    }
    git(&checkout, &["config", "user.name", "Wisp UI Test"])?;
    git(&checkout, &["config", "user.email", "ui@example.invalid"])?;
    let config = AgentConfig {
        name: "Archivist".into(),
        harness: HarnessKind::ClaudeCode,
        provider: None,
        model: None,
        mode: None,
    };
    initialize_files(&checkout, &config)?;
    store::write_atomic(
        &checkout.join("agent.json"),
        &serde_json::to_vec_pretty(&config)?,
    )?;
    store::write_atomic(&checkout.join("skills/research/SKILL.md"), b"---\nname: research\ndescription: Check primary sources and dates\n---\nRecord useful findings in memory.\n")?;
    store::write_atomic(
        &checkout.join("memory/index.md"),
        b"# Memory index\n\nKeep preferences in preferences.md.\n",
    )?;
    synchronize(&checkout, true)?;
    let project = store::ProjectRecord::new(config.name.clone(), checkout.clone());
    let mut session = store::SessionRecord::new(
        &project,
        store::SessionDefaults {
            effort: None,
            harness: config.harness,
            provider: providers::COPILOT_ID.into(),
            model: None,
            mode: crate::harnesses::get(config.harness).default_mode(),
        },
    );
    session.id = "preview-session".into();
    session.title = config.name;
    session.project_id = None;
    session.agent_id = Some("preview-agent".into());
    session.items = vec![
        store::ChatItem::User {
            presentation: None,
            text: "Remember that I prefer Rust and concise answers.".into(),
        },
        store::ChatItem::Assistant {
            presentation: None,
            text: "I’ll keep those preferences in my repository memory.".into(),
        },
    ];
    store::save_session(&session)?;
    save_registry(&[AgentRecord {
        id: "preview-agent".into(),
        path: checkout,
        session_id: session.id.clone(),
        removed: false,
    }])?;
    let mut settings = store::Settings::default();
    settings.active_session = Some(session.id);
    store::save_settings(&settings)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{
        AgentConfig, Snapshot, dirty_fingerprint, git, initialize_files, read_snapshot_in,
        render_icon, safe_file, synchronize, validate_edit,
    };
    use crate::store;
    use agent_core::HarnessKind;
    use std::path::{Path, PathBuf};

    struct Repos {
        _temp: tempfile::TempDir,
        root: PathBuf,
        remote: PathBuf,
        checkout: PathBuf,
    }
    impl Repos {
        fn new() -> Self {
            let temp = tempfile::tempdir().unwrap();
            let root = temp.path().to_path_buf();
            let remote = root.join("remote.git");
            git(
                &root,
                &[
                    "init",
                    "--bare",
                    "--initial-branch=main",
                    remote.to_str().unwrap(),
                ],
            )
            .unwrap();
            let checkout = root.join("agent");
            git(
                &root,
                &[
                    "clone",
                    remote.to_str().unwrap(),
                    checkout.to_str().unwrap(),
                ],
            )
            .unwrap();
            identity(&checkout);
            initialize_files(&checkout, &config()).unwrap();
            Self {
                _temp: temp,
                root,
                remote,
                checkout,
            }
        }
        fn other(&self) -> PathBuf {
            let other = self.root.join("other");
            git(
                &self.root,
                &[
                    "clone",
                    self.remote.to_str().unwrap(),
                    other.to_str().unwrap(),
                ],
            )
            .unwrap();
            identity(&other);
            other
        }
        fn snapshot(&self) -> Snapshot {
            read_snapshot_in(&self.checkout, &self.root.join("icons")).unwrap()
        }
    }
    fn identity(path: &Path) {
        git(path, &["config", "user.name", "Agent Test"]).unwrap();
        git(path, &["config", "user.email", "agent@example.invalid"]).unwrap();
    }
    fn config() -> AgentConfig {
        AgentConfig {
            name: "Researcher".into(),
            harness: HarnessKind::ClaudeCode,
            provider: None,
            model: None,
            mode: None,
        }
    }
    fn write(root: &Path, file: &str, text: &str) {
        store::write_atomic(&root.join(file), text.as_bytes()).unwrap();
    }

    #[gpui_kit::test]
    async fn editor_save_conflict_busy_guard_and_removal_preserve_local_work(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        use gpui_kit::AppContext as _;
        let repos = Repos::new();
        let data = repos.root.join("app-data");
        let _data = store::TestDataDir::new(data);
        let project = store::ProjectRecord::new("Researcher".into(), repos.checkout.clone());
        let mut session = store::SessionRecord::new(&project, store::SessionDefaults::default());
        session.project_id = None;
        session.agent_id = Some("test-agent".into());
        store::save_session(&session).unwrap();
        let record = super::AgentRecord {
            id: "test-agent".into(),
            path: repos.checkout.clone(),
            session_id: session.id.clone(),
            removed: false,
        };
        super::save_registry(&[record]).unwrap();
        let hub = cx.new(super::AgentHub::new);
        cx.run_until_parked();
        let original = std::fs::read_to_string(repos.checkout.join("instructions.md")).unwrap();
        hub.update(cx, |h, cx| h.set_busy("test-agent", true, cx));
        let task = hub.update(cx, |h, cx| {
            h.save_file(
                "test-agent",
                "instructions.md".into(),
                "Busy edit".into(),
                Some(original.clone()),
                cx,
            )
        });
        assert!(task.await.is_err());
        assert_eq!(
            std::fs::read_to_string(repos.checkout.join("instructions.md")).unwrap(),
            original
        );
        hub.update(cx, |h, cx| h.set_busy("test-agent", false, cx));
        write(&repos.checkout, "instructions.md", "External edit");
        let task = hub.update(cx, |h, cx| {
            h.save_file(
                "test-agent",
                "instructions.md".into(),
                "Stale edit".into(),
                Some(original),
                cx,
            )
        });
        assert!(task.await.is_err());
        assert_eq!(
            std::fs::read_to_string(repos.checkout.join("instructions.md")).unwrap(),
            "External edit"
        );
        let task = hub.update(cx, |h, cx| {
            h.save_file(
                "test-agent",
                "instructions.md".into(),
                "Saved edit".into(),
                Some("External edit".into()),
                cx,
            )
        });
        task.await.unwrap();
        cx.run_until_parked();
        cx.update(|cx| {
            let entry = hub.read(cx).entry_for("test-agent").unwrap();
            assert_eq!(entry.snapshot.as_ref().unwrap().instructions, "Saved edit");
            assert_eq!(entry.sync_status, "Synced");
        });
        assert!(dirty_fingerprint(&repos.checkout).unwrap().is_none());
        hub.update(cx, |h, cx| h.remove("test-agent", cx)).unwrap();
        assert!(super::load_registry()[0].removed);
        assert!(repos.checkout.join("instructions.md").exists());
        assert!(store::load_sessions().iter().any(|r| r.id == session.id));
    }

    #[test]
    fn initialization_preserves_existing_identity_and_instructions() {
        let r = Repos::new();
        write(&r.checkout, "instructions.md", "Remember my preferences.");
        let mut changed = config();
        changed.name = "Other".into();
        initialize_files(&r.checkout, &changed).unwrap();
        let snapshot = r.snapshot();
        assert_eq!(snapshot.config.name, "Researcher");
        assert_eq!(snapshot.instructions, "Remember my preferences.");
        assert!(snapshot.icon.is_some());
        assert!(snapshot.context.contains("memory/README.md"));
        assert!(snapshot.context.contains("Remember my preferences."));
    }

    #[test]
    fn commits_pushes_memory_deletions_and_skips_empty_commits() {
        let r = Repos::new();
        write(&r.checkout, "memory/notes.md", "I prefer Rust.");
        synchronize(&r.checkout, true).unwrap();
        let head = git(&r.checkout, &["rev-parse", "HEAD"]).unwrap();
        synchronize(&r.checkout, true).unwrap();
        assert_eq!(git(&r.checkout, &["rev-parse", "HEAD"]).unwrap(), head);
        let other = r.other();
        assert_eq!(
            std::fs::read_to_string(other.join("memory/notes.md")).unwrap(),
            "I prefer Rust."
        );
        std::fs::remove_file(r.checkout.join("memory/notes.md")).unwrap();
        synchronize(&r.checkout, false).unwrap();
        git(&other, &["pull", "--ff-only"]).unwrap();
        assert!(!other.join("memory/notes.md").exists());
        assert!(dirty_fingerprint(&r.checkout).unwrap().is_none());
    }

    #[test]
    fn clean_startup_fast_forwards_remote_configuration() {
        let r = Repos::new();
        synchronize(&r.checkout, true).unwrap();
        let other = r.other();
        let mut renamed = config();
        renamed.name = "Archivist".into();
        write(
            &other,
            "agent.json",
            &serde_json::to_string(&renamed).unwrap(),
        );
        synchronize(&other, false).unwrap();
        synchronize(&r.checkout, true).unwrap();
        assert_eq!(r.snapshot().config.name, "Archivist");
        assert_eq!(
            git(&other, &["rev-parse", "HEAD"]).unwrap(),
            git(&r.checkout, &["rev-parse", "HEAD"]).unwrap()
        );
    }

    #[test]
    fn divergence_never_merges_or_force_pushes() {
        let r = Repos::new();
        synchronize(&r.checkout, true).unwrap();
        let other = r.other();
        write(&other, "memory/remote.md", "Remote change");
        synchronize(&other, false).unwrap();
        let remote_head = git(&other, &["rev-parse", "HEAD"]).unwrap();
        write(&r.checkout, "memory/local.md", "Local change");
        assert!(synchronize(&r.checkout, true).is_err());
        assert!(r.checkout.join("memory/local.md").exists());
        assert!(
            dirty_fingerprint(&r.checkout).unwrap().is_none(),
            "local edits must still be committed"
        );
        assert_eq!(git(&r.remote, &["rev-parse", "main"]).unwrap(), remote_head);
        assert!(!r.checkout.join(".git/MERGE_HEAD").exists());
    }

    #[test]
    fn offline_sync_keeps_local_commit_and_retry_pushes_it() {
        let r = Repos::new();
        synchronize(&r.checkout, true).unwrap();
        git(
            &r.checkout,
            &[
                "remote",
                "set-url",
                "origin",
                "/nonexistent/wisp-test-remote",
            ],
        )
        .unwrap();
        write(&r.checkout, "memory/offline.md", "Offline memory");
        assert!(synchronize(&r.checkout, true).is_err());
        assert!(dirty_fingerprint(&r.checkout).unwrap().is_none());
        let local_head = git(&r.checkout, &["rev-parse", "HEAD"]).unwrap();
        git(
            &r.checkout,
            &["remote", "set-url", "origin", r.remote.to_str().unwrap()],
        )
        .unwrap();
        synchronize(&r.checkout, true).unwrap();
        assert_eq!(git(&r.remote, &["rev-parse", "main"]).unwrap(), local_head);
    }

    #[test]
    fn idle_scan_retains_actionable_sync_failure_until_retry() {
        let repos = Repos::new();
        let _data = store::TestDataDir::new(repos.root.join("app-data"));
        synchronize(&repos.checkout, true).unwrap();
        git(
            &repos.checkout,
            &[
                "remote",
                "set-url",
                "origin",
                "/nonexistent/wisp-test-remote",
            ],
        )
        .unwrap();
        write(&repos.checkout, "memory/offline.md", "Offline memory");
        let mut worker = super::Worker::default();
        let first = super::scan(&repos.checkout, &mut worker, true, true);
        assert!(first.status.starts_with("Sync failed:"));
        let idle = super::scan(&repos.checkout, &mut worker, false, false);
        assert_eq!(idle.status, first.status);
        git(
            &repos.checkout,
            &[
                "remote",
                "set-url",
                "origin",
                repos.remote.to_str().unwrap(),
            ],
        )
        .unwrap();
        assert_eq!(
            super::scan(&repos.checkout, &mut worker, true, true).status,
            "Synced"
        );
    }

    #[test]
    fn rejects_invalid_config_and_paths_and_falls_back_for_bad_svg() {
        let r = Repos::new();
        assert!(validate_edit(&r.checkout, "agent.json", "{}").is_err());
        assert!(
            validate_edit(
                &r.checkout,
                "mcp.json",
                r#"{"servers":[],"token":"secret"}"#
            )
            .is_err()
        );
        assert!(safe_file(&r.checkout, "../outside.md").is_err());
        assert!(safe_file(&r.checkout, "/outside.md").is_err());
        write(&r.checkout, "icon.svg", "broken");
        let s = r.snapshot();
        assert!(s.icon.is_none());
        assert!(s.icon_error.is_some());
        write(&r.checkout, "agent.json", "broken");
        assert!(read_snapshot_in(&r.checkout, &r.root.join("icons")).is_err());
    }

    #[test]
    fn skill_and_memory_edits_change_runtime_revision() {
        let r = Repos::new();
        write(
            &r.checkout,
            "skills/research/SKILL.md",
            "---\nname: research\ndescription: Research\n---\nCheck primary sources.",
        );
        write(&r.checkout, "memory/index.md", "Read preferences.md first.");
        let a = r.snapshot();
        assert!(a.context.contains("skills/research/SKILL.md"));
        assert!(a.context.contains("Read preferences.md first."));
        write(&r.checkout, "skills/research/SKILL.md", "Check dates too.");
        assert_ne!(a.revision, r.snapshot().revision);
    }

    #[test]
    fn svg_does_not_load_external_or_embedded_images() {
        let external = r#"<svg xmlns="http://www.w3.org/2000/svg" width="64" height="64"><image href="/etc/passwd" width="64" height="64"/></svg>"#;
        let empty = r#"<svg xmlns="http://www.w3.org/2000/svg" width="64" height="64"/>"#;
        assert_eq!(
            render_icon(external.as_bytes()).unwrap(),
            render_icon(empty.as_bytes()).unwrap()
        );
        assert!(render_icon(b"not SVG").is_err());
    }

    #[cfg(unix)]
    #[test]
    fn refuses_symlink_configuration() {
        let r = Repos::new();
        let outside = r.root.join("outside.md");
        std::fs::write(&outside, "untouched").unwrap();
        std::os::unix::fs::symlink(&outside, r.checkout.join("memory/linked.md")).unwrap();
        assert!(safe_file(&r.checkout, "memory/linked.md").is_err());
        assert!(read_snapshot_in(&r.checkout, &r.root.join("icons")).is_err());
        assert_eq!(std::fs::read_to_string(outside).unwrap(), "untouched");
    }
}
