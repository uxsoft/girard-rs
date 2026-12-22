//! Global skills: `skills/<name>/SKILL.md` in Girard's data directory, with
//! any supporting files next to it, offered to sessions as an index in their
//! context. Which ones are switched off, and the Git remote the folder syncs
//! with, are kept in `skills.json`, so skills added later start on.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{Context as _, Result, bail, ensure};
use gpui_kit::*;
use serde::{Deserialize, Serialize};

use crate::store;

mod sync;

pub(crate) use sync::is_repo;

const DIR: &str = "skills";
const FILE: &str = "skills.json";
/// Longest skill name, in characters.
pub const MAX_NAME_CHARS: usize = 64;
/// Longest description, in characters.
pub const MAX_DESCRIPTION_CHARS: usize = 1024;
/// Largest SKILL.md, in bytes.
pub const MAX_FILE_BYTES: usize = 64 * 1024;
/// Largest supporting file, in bytes.
pub const MAX_SUPPORT_FILE_BYTES: usize = 1024 * 1024;
/// Most bytes of supporting files one save writes.
pub const MAX_SAVE_BYTES: usize = 4 * 1024 * 1024;
/// Most supporting files listed for a skill.
const MAX_SUPPORT_FILES: usize = 200;
/// Deepest folder of supporting files, counted from the skill's folder.
const MAX_SUPPORT_DEPTH: usize = 8;
const SKILL_FILE: &str = "SKILL.md";

#[derive(Clone, Debug, PartialEq)]
pub struct Skill {
    pub name: String,
    pub description: String,
    pub body: String,
    pub enabled: bool,
    pub path: PathBuf,
    /// Supporting files, relative to the skill's folder.
    pub files: Vec<String>,
}

#[derive(Debug, Default, Serialize, Deserialize)]
pub(crate) struct Saved {
    #[serde(default)]
    disabled: BTreeSet<String>,
    /// The Git remote the skills folder syncs with.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    remote: Option<String>,
    /// Skills installed from the marketplace, by marketplace entry id.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub(crate) marketplace: BTreeMap<String, MarketInstall>,
    /// The last version announced for each marketplace entry.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub(crate) notified: BTreeMap<String, String>,
}

/// What a marketplace entry installed, kept per computer: these skills
/// don't sync with the skills remote.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MarketInstall {
    pub source: String,
    /// The skill folders it wrote.
    pub skills: Vec<String>,
    /// The release tag, or for a branch the short commit.
    pub version: String,
    pub commit: String,
}

/// Whether `name` can name a skill folder: lowercase letters, digits and dashes.
pub fn validate_name(name: &str) -> Result<()> {
    ensure!(!name.is_empty(), "Give the skill a name.");
    ensure!(
        name.chars().count() <= MAX_NAME_CHARS,
        "Skill names are limited to {MAX_NAME_CHARS} characters."
    );
    ensure!(
        name.chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
            && !name.starts_with('-'),
        "Skill names use lowercase letters, digits and dashes, like `release-notes`."
    );
    Ok(())
}

/// Splits a SKILL.md into its front matter name and description, and body.
pub fn parse(text: &str) -> (Option<String>, Option<String>, String) {
    let Some(rest) = text
        .strip_prefix("---\n")
        .or_else(|| text.strip_prefix("---\r\n"))
    else {
        return (None, None, text.to_string());
    };
    let Some(end) = rest.find("\n---") else {
        return (None, None, text.to_string());
    };
    let (mut name, mut description) = (None, None);
    for line in rest[..end].lines() {
        let Some((key, value)) = line.split_once(':') else {
            continue;
        };
        let value = value.trim();
        let value = if value.starts_with('"') {
            serde_json::from_str::<String>(value).unwrap_or_else(|_| value.to_string())
        } else {
            value.trim_matches('\'').to_string()
        };
        match key.trim() {
            "name" => name = Some(value),
            "description" => description = Some(value),
            _ => {}
        }
    }
    let body = rest[end + 4..].trim_start_matches(['\r', '\n']).to_string();
    (name, description, body)
}

/// A SKILL.md with `name` and `description` in its front matter.
pub fn render(name: &str, description: &str, body: &str) -> String {
    let quote = |s: &str| serde_json::to_string(s).unwrap_or_default();
    format!(
        "---\nname: {}\ndescription: {}\n---\n\n{}\n",
        name,
        quote(description),
        body.trim_end()
    )
}

pub fn dir() -> PathBuf {
    store::data_dir().join(DIR)
}

pub(crate) fn saved() -> Saved {
    store::read_json::<Saved>(&store::data_dir().join(FILE)).unwrap_or_default()
}

pub(crate) fn write_saved(saved: &Saved) -> Result<()> {
    store::write_json(&store::data_dir().join(FILE), saved)
}

fn disabled() -> BTreeSet<String> {
    saved().disabled
}

/// The Git remote the skills folder syncs with, if any.
pub fn remote() -> Option<String> {
    saved().remote
}

pub(crate) fn set_remote(remote: Option<String>) -> Result<()> {
    let mut saved = saved();
    saved.remote = remote;
    write_saved(&saved)
}

/// `relative` under `root`, refusing absolute paths, `..` and symlinks.
pub(crate) fn safe_file(root: &Path, relative: &str) -> Result<PathBuf> {
    let relative = Path::new(relative);
    ensure!(!relative.as_os_str().is_empty(), "Choose a file name.");
    ensure!(
        relative
            .components()
            .all(|c| matches!(c, std::path::Component::Normal(_))),
        "Use a relative file path without '..'."
    );
    let mut path = root.to_path_buf();
    for component in relative.components() {
        path.push(component);
        if let Ok(meta) = std::fs::symlink_metadata(&path) {
            ensure!(
                !meta.file_type().is_symlink(),
                "Skill files cannot be symlinks: {}",
                path.display()
            );
        }
    }
    Ok(path)
}

fn skill_file(name: &str) -> Result<PathBuf> {
    validate_name(name)?;
    safe_file(&dir(), &format!("{name}/{SKILL_FILE}"))
}

/// Whether there is a skill named `name`.
pub fn exists(name: &str) -> bool {
    skill_file(name).is_ok_and(|path| path.is_file())
}

/// Skill `name` as on disk, if there is one.
pub fn get(name: &str) -> Option<Skill> {
    read_skill(name, &disabled())
}

fn read_skill(name: &str, disabled: &BTreeSet<String>) -> Option<Skill> {
    let path = skill_file(name).ok()?;
    let meta = std::fs::symlink_metadata(&path).ok()?;
    if !meta.is_file() || meta.len() as usize > MAX_FILE_BYTES {
        return None;
    }
    let text = std::fs::read_to_string(&path).ok()?;
    let (_, description, body) = parse(&text);
    let mut files = Vec::new();
    if let Some(folder) = path.parent() {
        collect_files(folder, Path::new(""), 1, &mut files);
    }
    if files.len() >= MAX_SUPPORT_FILES {
        tracing::warn!("Skill {name} lists only its first {MAX_SUPPORT_FILES} supporting files");
    }
    files.sort();
    Some(Skill {
        enabled: !disabled.contains(name),
        description: description.unwrap_or_default(),
        name: name.to_string(),
        body,
        path,
        files,
    })
}

/// Adds the files under `folder/relative` to `out`, skipping symlinks and
/// hidden entries, within [`MAX_SUPPORT_DEPTH`] and [`MAX_SUPPORT_FILES`].
fn collect_files(folder: &Path, relative: &Path, depth: usize, out: &mut Vec<String>) {
    let Ok(entries) = std::fs::read_dir(folder.join(relative)) else {
        return;
    };
    let mut entries: Vec<_> = entries.filter_map(|e| e.ok()).collect();
    entries.sort_by_key(|e| e.file_name());
    for entry in entries {
        if out.len() >= MAX_SUPPORT_FILES {
            return;
        }
        let name = entry.file_name();
        if name.to_string_lossy().starts_with('.') {
            continue;
        }
        let Ok(kind) = entry.file_type() else {
            continue;
        };
        let path = relative.join(&name);
        if kind.is_dir() {
            if depth < MAX_SUPPORT_DEPTH {
                collect_files(folder, &path, depth + 1, out);
            } else {
                tracing::warn!("Skipping deeply nested skill folder {}", path.display());
            }
        } else if kind.is_file() && !(depth == 1 && name == SKILL_FILE) {
            out.push(path.to_string_lossy().replace('\\', "/"));
        }
    }
}

/// Every global skill, by name.
pub fn load() -> Vec<Skill> {
    let disabled = disabled();
    let Ok(entries) = std::fs::read_dir(dir()) else {
        return Vec::new();
    };
    let mut skills: Vec<Skill> = entries
        .filter_map(|e| e.ok())
        .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
        .filter_map(|e| read_skill(&e.file_name().to_string_lossy(), &disabled))
        .collect();
    skills.sort_by(|a, b| a.name.cmp(&b.name));
    skills
}

/// Creates or replaces skill `name`; returns its file.
pub fn save(name: &str, description: &str, body: &str) -> Result<PathBuf> {
    let description = description.split_whitespace().collect::<Vec<_>>().join(" ");
    ensure!(!description.is_empty(), "Describe when to use the skill.");
    ensure!(
        description.chars().count() <= MAX_DESCRIPTION_CHARS,
        "Descriptions are limited to {MAX_DESCRIPTION_CHARS} characters."
    );
    ensure!(!body.trim().is_empty(), "Write the skill's instructions.");
    let text = render(name, &description, body);
    ensure!(
        text.len() <= MAX_FILE_BYTES,
        "Skills are limited to {} KiB.",
        MAX_FILE_BYTES / 1024
    );
    let path = skill_file(name)?;
    store::write_atomic(&path, text.as_bytes())?;
    Ok(path)
}

/// Writes (`Some`) or removes (`None`) supporting files of skill `name`,
/// by path relative to its folder; returns how many were written and removed.
pub fn save_files(name: &str, files: &BTreeMap<String, Option<String>>) -> Result<(usize, usize)> {
    let skill = skill_file(name)?;
    ensure!(skill.is_file(), "There is no skill named {name}.");
    let folder = skill.parent().context("Skill folder")?.to_path_buf();
    let mut total = 0;
    let mut targets = Vec::new();
    for (relative, text) in files {
        let relative = relative.trim().replace('\\', "/");
        ensure!(
            !relative.eq_ignore_ascii_case(SKILL_FILE),
            "Write SKILL.md through the skill's description and instructions."
        );
        ensure!(
            !relative.split('/').any(|part| part.starts_with('.')),
            "Supporting file paths can't have hidden parts: {relative}"
        );
        ensure!(
            Path::new(&relative).components().count() <= MAX_SUPPORT_DEPTH,
            "{relative} is nested too deeply."
        );
        let path = safe_file(&folder, &relative)?;
        if let Some(text) = text {
            ensure!(
                text.len() <= MAX_SUPPORT_FILE_BYTES,
                "{relative} is over {} KiB.",
                MAX_SUPPORT_FILE_BYTES / 1024
            );
            total += text.len();
        }
        targets.push((path, text));
    }
    ensure!(
        total <= MAX_SAVE_BYTES,
        "Supporting files are limited to {} MiB per save.",
        MAX_SAVE_BYTES / 1024 / 1024
    );
    let (mut written, mut removed) = (0, 0);
    for (path, text) in targets {
        match text {
            Some(text) => {
                store::write_atomic(&path, text.as_bytes())?;
                written += 1;
            }
            None if path.is_file() => {
                std::fs::remove_file(&path)
                    .with_context(|| format!("Removing {}", path.display()))?;
                removed += 1;
                // Folders the removal emptied go too, up to the skill's own.
                let mut parent = path.parent();
                while let Some(dir) = parent.filter(|d| *d != folder) {
                    if std::fs::remove_dir(dir).is_err() {
                        break;
                    }
                    parent = dir.parent();
                }
            }
            None => {}
        }
    }
    Ok((written, removed))
}

/// Renames skill `old` to `new` with its supporting files, then saves its
/// description and instructions; `new` keeps `old`'s on/off state.
pub fn rename(old: &str, new: &str, description: &str, body: &str) -> Result<PathBuf> {
    let from = skill_file(old)?;
    let to = skill_file(new)?;
    ensure!(from.is_file(), "There is no skill named {old}.");
    ensure!(!to.exists(), "A skill named {new} already exists.");
    let (from, to) = (
        from.parent().context("Skill folder")?.to_path_buf(),
        to.parent().context("Skill folder")?.to_path_buf(),
    );
    ensure!(
        !to.exists(),
        "A folder named {new} already exists in the skills folder."
    );
    // A marketplace skill stays one under its new name, out of the sync:
    // recorded before the folder moves, so no sync sees it unlisted.
    crate::skill_install::rename_skill(old, new)?;
    let undo_record = || {
        if let Err(error) = crate::skill_install::rename_skill(new, old) {
            tracing::warn!("Cannot restore the marketplace record of {old}: {error:#}");
        }
    };
    if let Err(error) = std::fs::rename(&from, &to) {
        undo_record();
        return Err(error).with_context(|| format!("Renaming skill {old}"));
    }
    match save(new, description, body) {
        Ok(path) => {
            let mut saved = saved();
            if saved.disabled.remove(old) {
                saved.disabled.insert(new.to_string());
                write_saved(&saved)?;
            }
            Ok(path)
        }
        Err(error) => {
            let _ = std::fs::rename(&to, &from);
            undo_record();
            Err(error)
        }
    }
}

pub fn delete(name: &str) -> Result<()> {
    let path = skill_file(name)?;
    let folder = path.parent().context("Skill folder")?;
    if !folder.exists() {
        bail!("There is no skill named {name}.");
    }
    std::fs::remove_dir_all(folder).with_context(|| format!("Deleting skill {name}"))?;
    set_enabled(name, true)?;
    crate::skill_install::forget_skill(name)
}

/// For each skill installed from the marketplace, its entry and version.
pub fn marketplace_origins() -> BTreeMap<String, (String, String)> {
    saved()
        .marketplace
        .into_iter()
        .flat_map(|(id, install)| {
            install
                .skills
                .into_iter()
                .map(move |skill| (skill, (id.clone(), install.version.clone())))
        })
        .collect()
}

pub fn set_enabled(name: &str, on: bool) -> Result<()> {
    let mut saved = saved();
    if on {
        saved.disabled.remove(name);
    } else {
        saved.disabled.insert(name.to_string());
    }
    write_saved(&saved)
}

/// The index of `skills` that are on, for a session's context; empty when none are.
pub fn context_block(skills: &[Skill]) -> String {
    let lines: Vec<String> = skills
        .iter()
        .filter(|s| s.enabled)
        .map(|s| format!("- {}: {} ({})", s.name, s.description, s.path.display()))
        .collect();
    if lines.is_empty() {
        return String::new();
    }
    format!(
        "[Girard global skills]\nThese skills are available in this conversation. When one fits the \
         task, read its SKILL.md file with your file-reading tool before using it. A skill's \
         folder may hold supporting files its SKILL.md refers to.\n{}\n[End Girard global skills]\n",
        lines.join("\n")
    )
}

/// `context` followed by the skills `block`, which may be empty.
pub fn with_context(context: Option<String>, block: &str) -> Option<String> {
    if block.is_empty() {
        return context;
    }
    Some(match context {
        Some(context) if !context.ends_with('\n') => format!("{context}\n{block}"),
        Some(context) => format!("{context}{block}"),
        None => block.to_string(),
    })
}

/// The skills as last read from disk, shared by settings, sessions and
/// tools, and the state of syncing them with a Git remote.
pub struct SkillHub {
    skills: Vec<Skill>,
    remote: Option<String>,
    status: String,
    syncing: bool,
    /// The branch to rebase, while local skills conflict with the remote's.
    conflict: Option<String>,
    worker: Arc<Mutex<sync::Worker>>,
    /// When a change asked for a sync; it runs once changes settle.
    requested: Option<Instant>,
    /// Fetch and sync on the next tick: Sync now, or the app just started.
    forced: bool,
    last_check: Option<Instant>,
    last_fetch: Option<Instant>,
    monitor: Option<Task<()>>,
}

/// Local skills conflict with the remote's; a chat should rebase `branch`.
/// `requested` when the user asked from Settings, not a sync on its own.
pub enum SkillSyncEvent {
    Conflict { branch: String, requested: bool },
}

impl EventEmitter<SkillSyncEvent> for SkillHub {}

/// How often the monitor looks at the skills folder.
const TICK: Duration = Duration::from_secs(5);
/// How long changes settle before they are synced.
const SETTLE: Duration = Duration::from_secs(5);
/// How often the folder is checked for edits made outside Girard.
const CHECK: Duration = Duration::from_secs(60);
/// How often the remote is fetched.
const FETCH: Duration = Duration::from_secs(300);

impl SkillHub {
    fn new(cx: &mut Context<Self>) -> Self {
        let remote = remote();
        let mut hub = Self {
            skills: load(),
            status: if remote.is_some() {
                "Fetching…".into()
            } else {
                String::new()
            },
            remote,
            syncing: false,
            conflict: None,
            worker: Arc::default(),
            requested: None,
            forced: true,
            last_check: None,
            last_fetch: None,
            monitor: None,
        };
        if hub.remote.is_some() {
            hub.start_monitor(cx);
        }
        hub
    }

    pub fn skills(&self) -> &[Skill] {
        &self.skills
    }

    pub fn reload(&mut self, cx: &mut Context<Self>) {
        let skills = load();
        if skills != self.skills {
            self.skills = skills;
            cx.notify();
        }
    }

    /// The Git remote the skills sync with.
    pub fn remote(&self) -> Option<&str> {
        self.remote.as_deref()
    }

    /// How the last sync went; empty without a remote.
    pub fn status(&self) -> &str {
        &self.status
    }

    pub fn syncing(&self) -> bool {
        self.syncing
    }

    /// The branch to rebase, while local skills conflict with the remote's.
    pub fn conflict(&self) -> Option<&str> {
        self.conflict.as_deref()
    }

    fn start_monitor(&mut self, cx: &mut Context<Self>) {
        self.monitor = Some(cx.spawn(async move |this, cx| {
            loop {
                if this.update(cx, |this, cx| this.tick(cx)).is_err() {
                    break;
                }
                cx.background_executor().timer(TICK).await;
            }
        }));
    }

    /// Syncs once changes settle, if there is a remote.
    pub fn request_sync(&mut self) {
        if self.remote.is_some() {
            self.requested = Some(Instant::now());
        }
    }

    /// Asks a chat to resolve the current conflict.
    pub fn resolve_in_chat(&mut self, cx: &mut Context<Self>) {
        if let Some(branch) = self.conflict.clone() {
            cx.emit(SkillSyncEvent::Conflict {
                branch,
                requested: true,
            });
        }
    }

    /// Fetches and syncs now, keeping a conflict already put to a chat.
    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        self.forced = true;
        self.tick(cx);
    }

    /// Fetches and syncs now; a conflict is put to a chat again.
    pub fn sync_now(&mut self, cx: &mut Context<Self>) {
        self.forced = true;
        if let Ok(mut worker) = self.worker.try_lock() {
            sync::reset_prompt(&mut worker);
        }
        self.tick(cx);
    }

    fn tick(&mut self, cx: &mut Context<Self>) {
        if self.remote.is_none() || self.syncing {
            return;
        }
        let due = |at: Option<Instant>, every: Duration| at.is_none_or(|at| at.elapsed() >= every);
        let (fetch, force) = if self.forced || due(self.last_fetch, FETCH) {
            (true, true)
        } else if self.requested.is_some_and(|at| at.elapsed() >= SETTLE)
            || due(self.last_check, CHECK)
        {
            (false, false)
        } else {
            return;
        };
        let now = Instant::now();
        self.forced = false;
        self.requested = None;
        self.last_check = Some(now);
        if fetch {
            self.last_fetch = Some(now);
        }
        self.syncing = true;
        if force {
            cx.notify();
        }
        let worker = self.worker.clone();
        // Resolved here: tests keep their data directory per thread.
        let folder = dir();
        cx.spawn(async move |this, cx| {
            let outcome = cx
                .background_executor()
                .spawn(async move {
                    let mut worker = worker.lock().unwrap_or_else(|e| e.into_inner());
                    sync::run(&folder, &mut worker, fetch, force)
                })
                .await;
            this.update(cx, |this, cx| this.finish(outcome, cx)).ok();
        })
        .detach();
    }

    fn finish(&mut self, outcome: sync::Outcome, cx: &mut Context<Self>) {
        self.syncing = false;
        let changed = self.status != outcome.status || self.conflict != outcome.conflict;
        self.status = outcome.status;
        self.conflict = outcome.conflict;
        if outcome.prompt
            && let Some(branch) = self.conflict.clone()
        {
            cx.emit(SkillSyncEvent::Conflict {
                branch,
                requested: false,
            });
        }
        self.reload(cx);
        if changed {
            cx.notify();
        }
    }

    /// Starts syncing the skills folder with `url`.
    pub fn connect(&mut self, url: String, cx: &mut Context<Self>) -> Task<Result<()>> {
        if self.syncing {
            return Task::ready(Err(anyhow::anyhow!("Wait for the running sync to finish.")));
        }
        self.syncing = true;
        self.status = "Connecting…".into();
        cx.notify();
        let worker = self.worker.clone();
        let url = url.trim().to_string();
        let folder = dir();
        cx.spawn(async move |this, cx| {
            let attempt = url.clone();
            let result = cx
                .background_executor()
                .spawn(async move {
                    let _worker = worker.lock().unwrap_or_else(|e| e.into_inner());
                    sync::connect(&folder, &attempt)
                })
                .await;
            this.update(cx, |this, cx| {
                this.syncing = false;
                // Conflicting skills still leave the folder connected, for a chat to rebase.
                let connected = match &result {
                    Ok(()) => true,
                    Err(error) => error
                        .downcast_ref::<crate::git_sync::SyncConflict>()
                        .is_some(),
                };
                if !connected {
                    this.status = if this.remote.is_some() {
                        "Couldn't switch remotes; still syncing with the previous one.".into()
                    } else {
                        String::new()
                    };
                    if let Err(error) = sync::restore_remote(&dir(), this.remote.as_deref()) {
                        tracing::warn!("Cannot restore the skills remote: {error:#}");
                    }
                    cx.notify();
                    return result;
                }
                set_remote(Some(url.clone()))?;
                this.remote = Some(url);
                this.forced = true;
                this.last_fetch = None;
                this.conflict = None;
                this.status = "Synced".into();
                if this.monitor.is_none() {
                    this.start_monitor(cx);
                } else {
                    this.tick(cx);
                }
                this.reload(cx);
                cx.notify();
                Ok(())
            })?
        })
    }

    /// Stops syncing, keeping the folder's history.
    pub fn disconnect(&mut self, cx: &mut Context<Self>) -> Result<()> {
        anyhow::ensure!(!self.syncing, "Wait for the running sync to finish.");
        sync::disconnect(&dir())?;
        set_remote(None)?;
        self.remote = None;
        self.monitor = None;
        self.status.clear();
        self.conflict = None;
        cx.notify();
        Ok(())
    }

    /// Pushes unsynced skills before the app exits, waiting at most `deadline`.
    pub fn sync_on_quit(&self, deadline: Duration) {
        if self.remote.is_none() {
            return;
        }
        let worker = self.worker.clone();
        let folder = dir();
        let (done, finished) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let mut worker = worker.lock().unwrap_or_else(|e| e.into_inner());
            if let Err(error) = sync::before_quit(&folder, &mut worker) {
                tracing::warn!("Cannot sync skills on quit: {error:#}");
            }
            let _ = done.send(());
        });
        if finished.recv_timeout(deadline).is_err() {
            tracing::warn!("Skills sync on quit timed out");
        }
    }
}

pub fn init(cx: &mut App) {
    let hub = cx.new(SkillHub::new);
    crate::hub::set(cx, hub);
}

/// The shared hub; created on first use when [`init`] wasn't called (tests).
pub fn hub(cx: &mut App) -> Entity<SkillHub> {
    crate::hub::get_or_init(cx, |cx| cx.new(SkillHub::new))
}

/// The context block for a new session, from the shared hub, limited to
/// the skills in `allowed` (`None` allows every skill).
/// `readable` narrows it further to the skills a session container mounts
/// (`None`: the session reads the whole skills folder).
pub fn context_for(
    cx: &App,
    allowed: Option<&BTreeSet<String>>,
    readable: Option<&[String]>,
) -> String {
    crate::hub::try_get::<SkillHub>(cx)
        .map(|hub| {
            let mut skills = allowed_skills(hub.read(cx).skills(), allowed);
            if let Some(readable) = readable {
                skills.retain(|s| readable.contains(&s.name));
            }
            context_block(&skills)
        })
        .unwrap_or_default()
}

/// The names of the skills that are on and `allowed` lets through (`None`
/// lets all through), for a session that reads them over MCP.
pub fn names_for(cx: &App, allowed: Option<&BTreeSet<String>>) -> Vec<String> {
    crate::hub::try_get::<SkillHub>(cx)
        .map(|hub| {
            allowed_skills(hub.read(cx).skills(), allowed)
                .into_iter()
                .filter(|s| s.enabled)
                .map(|s| s.name)
                .collect()
        })
        .unwrap_or_default()
}

/// The `skills` that `allowed` lets through (`None` lets all through).
fn allowed_skills(skills: &[Skill], allowed: Option<&BTreeSet<String>>) -> Vec<Skill> {
    skills
        .iter()
        .filter(|s| allowed.is_none_or(|a| a.contains(&s.name)))
        .cloned()
        .collect()
}

/// The names of the skills on disk that are on and that `allowed` lets
/// through: those a session container mounts. Reads only the folder
/// listing, not the skills.
pub fn mountable(allowed: Option<&BTreeSet<String>>) -> Vec<String> {
    let disabled = disabled();
    let Ok(entries) = std::fs::read_dir(dir()) else {
        return Vec::new();
    };
    let mut names: Vec<String> = entries
        .filter_map(|e| e.ok())
        .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
        .filter_map(|e| e.file_name().into_string().ok())
        .filter(|name| {
            !disabled.contains(name) && allowed.is_none_or(|a| a.contains(name)) && exists(name)
        })
        .collect();
    names.sort();
    names
}

/// Runs `change` and refreshes the hub, whatever the outcome; the change
/// syncs once changes settle.
pub fn change<T>(cx: &mut App, change: impl FnOnce() -> Result<T>) -> Result<T> {
    let result = change();
    hub(cx).update(cx, |hub, cx| {
        hub.reload(cx);
        hub.request_sync();
    });
    result
}

#[cfg(test)]
mod tests {
    use super::{
        BTreeMap, BTreeSet, allowed_skills, context_block, delete, dir, disabled, exists, get,
        load, mountable, parse, rename, render, safe_file, save, save_files, set_enabled, store,
        validate_name, with_context,
    };

    #[test]
    fn safe_file_stays_under_its_root() {
        let temp = tempfile::tempdir().unwrap();
        assert!(safe_file(temp.path(), "a/b.md").is_ok());
        assert!(safe_file(temp.path(), "../outside.md").is_err());
        assert!(safe_file(temp.path(), "/outside.md").is_err());
        assert!(safe_file(temp.path(), "").is_err());
        #[cfg(unix)]
        {
            let outside = temp.path().join("outside.md");
            std::fs::write(&outside, "untouched").unwrap();
            std::os::unix::fs::symlink(&outside, temp.path().join("linked.md")).unwrap();
            assert!(safe_file(temp.path(), "linked.md").is_err());
        }
    }

    #[test]
    fn front_matter_round_trips() {
        let text = render("notes", "Use: when \"writing\" notes", "Body\n");
        let (name, description, body) = parse(&text);
        assert_eq!(name.as_deref(), Some("notes"));
        assert_eq!(description.as_deref(), Some("Use: when \"writing\" notes"));
        assert_eq!(body, "Body\n");
        let (_, d, b) = parse("---\nname: x\ndescription: plain text\n---\nHi");
        assert_eq!((d.as_deref(), b.as_str()), (Some("plain text"), "Hi"));
        assert_eq!(parse("No front matter").2, "No front matter");
    }

    #[test]
    fn block_follows_other_context() {
        let plan = crate::kanban::PLAN_INSTRUCTIONS.to_string();
        assert_eq!(with_context(Some(plan.clone()), ""), Some(plan.clone()));
        assert_eq!(
            with_context(Some(plan.clone()), "[skills]\n"),
            Some(format!("{plan}\n[skills]\n"))
        );
        assert_eq!(with_context(Some("a\n".into()), "b"), Some("a\nb".into()));
        assert_eq!(with_context(None, "b"), Some("b".into()));
        assert_eq!(with_context(None, ""), None);
    }

    #[test]
    fn names_are_slugs() {
        assert!(validate_name("release-notes2").is_ok());
        for bad in ["", "../x", "a/b", "Upper", "-x", "a b", &"x".repeat(65)] {
            assert!(validate_name(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn saves_toggles_and_indexes() {
        let tmp = tempfile::tempdir().unwrap();
        let _dir = store::TestDataDir::new(tmp.path().into());
        save("alpha", "First\nskill", "Do A").unwrap();
        save("beta", "Second", "Do B").unwrap();
        assert!(save("gamma", " ", "x").is_err());
        let skills = load();
        assert_eq!(skills.len(), 2);
        assert_eq!(skills[0].description, "First skill");
        assert_eq!(skills[0].body, "Do A\n");
        set_enabled("beta", false).unwrap();
        let block = context_block(&load());
        assert!(block.contains("- alpha: First skill ("));
        assert!(!block.contains("beta"));
        set_enabled("alpha", false).unwrap();
        assert_eq!(context_block(&load()), "");
        delete("beta").unwrap();
        assert_eq!(load().len(), 1);
        assert!(!disabled().contains("beta"));
    }

    #[test]
    fn agents_see_only_allowed_skills() {
        let tmp = tempfile::tempdir().unwrap();
        let _dir = store::TestDataDir::new(tmp.path().into());
        save("alpha", "First", "Do A").unwrap();
        save("beta", "Second", "Do B").unwrap();
        save("gamma", "Third", "Do C").unwrap();
        set_enabled("gamma", false).unwrap();
        let skills = load();
        let allowed = BTreeSet::from(["beta".to_string(), "gamma".to_string()]);
        let block = context_block(&allowed_skills(&skills, Some(&allowed)));
        assert!(block.contains("- beta: Second ("));
        assert!(!block.contains("alpha"));
        // A skill switched off in settings stays off for every agent.
        assert!(!block.contains("gamma"));
        assert_eq!(allowed_skills(&skills, None).len(), 3);
        assert_eq!(
            context_block(&allowed_skills(&skills, Some(&BTreeSet::new()))),
            ""
        );
    }

    #[test]
    fn containers_mount_allowed_skills_that_are_on() {
        let tmp = tempfile::tempdir().unwrap();
        let _dir = store::TestDataDir::new(tmp.path().into());
        assert!(mountable(None).is_empty());
        save("alpha", "First", "Do A").unwrap();
        save("beta", "Second", "Do B").unwrap();
        save("gamma", "Third", "Do C").unwrap();
        set_enabled("gamma", false).unwrap();
        // Neither a Git folder nor a folder without a SKILL.md is a skill.
        std::fs::create_dir_all(dir().join(".git")).unwrap();
        std::fs::create_dir_all(dir().join("empty")).unwrap();
        assert_eq!(mountable(None), ["alpha", "beta"]);
        let allowed = BTreeSet::from(["beta".to_string(), "gamma".to_string()]);
        assert_eq!(mountable(Some(&allowed)), ["beta"]);
        assert!(mountable(Some(&BTreeSet::new())).is_empty());
    }

    #[test]
    fn supporting_files_are_written_listed_and_removed() {
        let tmp = tempfile::tempdir().unwrap();
        let _dir = store::TestDataDir::new(tmp.path().into());
        save("alpha", "First", "Do A").unwrap();
        let files = BTreeMap::from([
            ("scripts/run.sh".to_string(), Some("echo a".to_string())),
            ("reference.md".to_string(), Some("Ref".to_string())),
        ]);
        assert_eq!(save_files("alpha", &files).unwrap(), (2, 0));
        // Hidden entries, like a Git folder, aren't supporting files.
        std::fs::write(dir().join("alpha/.notes"), "x").unwrap();
        let skill = get("alpha").unwrap();
        assert_eq!(skill.files, ["reference.md", "scripts/run.sh"]);
        let remove = BTreeMap::from([
            ("scripts/run.sh".to_string(), None),
            ("missing.md".to_string(), None),
        ]);
        assert_eq!(save_files("alpha", &remove).unwrap(), (0, 1));
        assert!(!dir().join("alpha/scripts").exists());
        assert_eq!(get("alpha").unwrap().files, ["reference.md"]);
        for bad in ["SKILL.md", "../beta/x.md", ".hidden/x", "/abs.md", ""] {
            let files = BTreeMap::from([(bad.to_string(), Some("x".to_string()))]);
            assert!(save_files("alpha", &files).is_err(), "{bad}");
        }
        let big = BTreeMap::from([(
            "big.txt".to_string(),
            Some("x".repeat(super::MAX_SUPPORT_FILE_BYTES + 1)),
        )]);
        assert!(save_files("alpha", &big).is_err());
        assert!(save_files("missing", &BTreeMap::new()).is_err());
    }

    #[test]
    fn git_folder_is_not_a_skill() {
        let tmp = tempfile::tempdir().unwrap();
        let _dir = store::TestDataDir::new(tmp.path().into());
        save("alpha", "First", "Do A").unwrap();
        std::fs::create_dir_all(dir().join(".git")).unwrap();
        std::fs::write(dir().join(".git/SKILL.md"), "---\ndescription: x\n---\n").unwrap();
        let names: Vec<_> = load().into_iter().map(|s| s.name).collect();
        assert_eq!(names, ["alpha"]);
    }

    #[test]
    fn renaming_moves_supporting_files_and_state() {
        let tmp = tempfile::tempdir().unwrap();
        let _dir = store::TestDataDir::new(tmp.path().into());
        save("alpha", "First", "Do A").unwrap();
        save("taken", "Other", "Do T").unwrap();
        let files = BTreeMap::from([("ref.md".to_string(), Some("Ref".to_string()))]);
        save_files("alpha", &files).unwrap();
        set_enabled("alpha", false).unwrap();
        assert!(rename("alpha", "taken", "First", "Do A").is_err());
        rename("alpha", "beta", "Renamed", "Do B").unwrap();
        assert!(!exists("alpha"));
        let beta = get("beta").unwrap();
        assert_eq!(beta.files, ["ref.md"]);
        assert_eq!(beta.description, "Renamed");
        assert!(!beta.enabled);
        assert!(!disabled().contains("alpha"));
        // A failed save puts the folder back.
        assert!(rename("beta", "gamma", " ", "x").is_err());
        assert!(exists("beta") && !exists("gamma"));
    }
}
