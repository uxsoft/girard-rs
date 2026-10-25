//! Agents: named presets of a harness, model and effort that also limit the
//! Girard tools, MCP servers and skills a session gets, and can isolate it in
//! a [sandbox](crate::sandboxes). Each one is a folder `agents/<id>/` in
//! Girard's data directory holding `config.json` and an optional `icon.svg` or
//! `icon.png`. The folder name is a slug of the name the agent was created
//! with and never changes, so sessions stay linked through renames.

use std::{
    collections::{BTreeSet, hash_map::DefaultHasher},
    hash::{Hash, Hasher},
    path::{Path, PathBuf},
};

use agent_core::HarnessKind;
use anyhow::{Context as _, Result, bail, ensure};
use gpui_kit::*;
use serde::{Deserialize, Serialize};

use crate::sandboxes::Sandbox;
use crate::store::{self, AgentSetup};

const DIR: &str = "agents";
const CONFIG: &str = "config.json";
/// Not `agent-icons`, which older versions used for another icon cache.
const ICON_CACHE: &str = "agent-preset-icons";
/// Longest agent name, in characters.
pub const MAX_NAME_CHARS: usize = 64;
/// Largest PNG icon, in bytes.
pub const MAX_PNG_BYTES: usize = 1024 * 1024;
const PNG_MAGIC: &[u8] = b"\x89PNG\r\n\x1a\n";

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AgentConfig {
    pub name: String,
    #[serde(default)]
    pub harness: HarnessKind,
    pub provider: String,
    pub model: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
    /// Tool names of [`crate::local_server::TOOL_GROUPS`], plus the ids of
    /// groups without tools of their own (the browser). `None` allows every
    /// tool, including ones added later; this applies to all three lists.
    #[serde(default, alias = "wisp_tools", skip_serializing_if = "Option::is_none")]
    pub girard_tools: Option<BTreeSet<String>>,
    /// Global MCP server ids.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mcp_servers: Option<BTreeSet<String>>,
    /// Global skill names.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skills: Option<BTreeSet<String>>,
    /// The id of the sandbox whose image the agent's sessions each run a
    /// container of; `None` runs them on this computer.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sandbox: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Agent {
    /// The folder name, which sessions refer to.
    pub id: String,
    /// The config, or why it can't be read.
    pub config: Result<AgentConfig, String>,
    /// A PNG to show, cached outside the folder.
    pub icon: Option<PathBuf>,
    pub icon_error: Option<String>,
}

impl Agent {
    /// The name to show: the config's, or the folder's when it is broken.
    pub fn name(&self) -> &str {
        self.config.as_ref().map_or(&self.id, |c| &c.name)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IconKind {
    Svg,
    Png,
}

impl IconKind {
    fn file(self) -> &'static str {
        match self {
            Self::Svg => "icon.svg",
            Self::Png => "icon.png",
        }
    }
}

/// A validated icon, ready to be written to an agent's folder.
#[derive(Clone, Debug, PartialEq)]
pub struct Icon {
    pub kind: IconKind,
    pub bytes: Vec<u8>,
}

impl Icon {
    /// Reads and validates the SVG or PNG at `path`.
    pub fn read(path: &Path) -> Result<Self> {
        let meta = std::fs::metadata(path).context("Can't read the image")?;
        ensure!(meta.is_file(), "Choose an SVG or PNG file.");
        ensure!(
            meta.len() as usize <= MAX_PNG_BYTES,
            "Icons are limited to {} KiB.",
            MAX_PNG_BYTES / 1024
        );
        Self::from_bytes(std::fs::read(path).context("Can't read the image")?)
    }

    pub fn from_bytes(bytes: Vec<u8>) -> Result<Self> {
        let icon = if bytes.starts_with(PNG_MAGIC) {
            Self {
                kind: IconKind::Png,
                bytes,
            }
        } else {
            Self {
                kind: IconKind::Svg,
                bytes,
            }
        };
        icon.preview()?;
        Ok(icon)
    }

    /// A cached PNG of the icon; errors if it is invalid.
    pub fn preview(&self) -> Result<PathBuf> {
        let cache = store::data_dir().join(ICON_CACHE);
        match self.kind {
            IconKind::Svg => icons::cache_icon(&self.bytes, &cache),
            IconKind::Png => cache_png(&self.bytes, &cache),
        }
    }
}

/// Copies a valid PNG under `cache`, named by its content, so a replaced
/// icon never shows a stale image.
fn cache_png(bytes: &[u8], cache: &Path) -> Result<PathBuf> {
    ensure!(
        bytes.len() <= MAX_PNG_BYTES,
        "PNG icons are limited to {} KiB.",
        MAX_PNG_BYTES / 1024
    );
    ensure!(bytes.starts_with(PNG_MAGIC), "Not a PNG image.");
    let size = imagesize::blob_size(bytes).context("Unreadable PNG")?;
    ensure!(
        size.width > 0 && size.height > 0 && size.width <= 4096 && size.height <= 4096,
        "PNG dimensions must be between 1 and 4096 pixels."
    );
    let mut hash = DefaultHasher::new();
    bytes.hash(&mut hash);
    let path = cache.join(format!("{:016x}.png", hash.finish()));
    if !path.exists() {
        std::fs::create_dir_all(cache)?;
        let tmp = cache.join(format!("{}.tmp", uuid::Uuid::new_v4()));
        std::fs::write(&tmp, bytes)?;
        std::fs::rename(&tmp, &path)?;
    }
    Ok(path)
}

/// What saving an agent does to its icon.
#[derive(Clone, Debug, PartialEq)]
pub enum IconChange {
    Keep,
    Set(Icon),
    Remove,
}

pub fn dir() -> PathBuf {
    store::data_dir().join(DIR)
}

/// A folder name for `name`: lowercase letters and digits, other runs of
/// characters turned into single dashes.
pub fn slug(name: &str) -> String {
    slug_or(name, "agent")
}

/// [`slug`], with `fallback` for names without letters or digits.
pub fn slug_or(name: &str, fallback: &str) -> String {
    let mut slug = String::new();
    for c in name.chars() {
        if c.is_ascii_alphanumeric() {
            slug.push(c.to_ascii_lowercase());
        } else if !slug.is_empty() && !slug.ends_with('-') {
            slug.push('-');
        }
    }
    let slug = slug.trim_end_matches('-');
    if slug.is_empty() {
        fallback.into()
    } else {
        slug.into()
    }
}

/// Whether `id` can be an agent or sandbox folder: what [`slug`] makes,
/// possibly with a suffix.
pub fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && !id.starts_with('-')
        && id
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
}

fn folder(id: &str) -> Result<PathBuf> {
    ensure!(valid_id(id), "Invalid agent id {id}");
    Ok(dir().join(id))
}

fn read_agent(id: String, path: &Path) -> Agent {
    let config = std::fs::read(path.join(CONFIG))
        .map_err(|e| format!("Can't read {CONFIG}: {e}"))
        .and_then(|bytes| {
            serde_json::from_slice::<AgentConfig>(&bytes)
                .map_err(|e| format!("Invalid {CONFIG}: {e}"))
        });
    let (mut icon, mut icon_error) = (None, None);
    for kind in [IconKind::Svg, IconKind::Png] {
        let file = path.join(kind.file());
        if !file.is_file() {
            continue;
        }
        match Icon::read(&file).and_then(|i| {
            ensure!(i.kind == kind, "{} has the wrong format", kind.file());
            i.preview()
        }) {
            Ok(path) => icon = Some(path),
            Err(err) => icon_error = Some(format!("{err:#}")),
        }
        break;
    }
    Agent {
        id,
        config,
        icon,
        icon_error,
    }
}

/// Every agent, by name.
pub fn load() -> Vec<Agent> {
    let Ok(entries) = std::fs::read_dir(dir()) else {
        return Vec::new();
    };
    let mut agents: Vec<Agent> = entries
        .filter_map(|e| e.ok())
        .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
        .filter_map(|e| {
            let id = e.file_name().to_string_lossy().into_owned();
            // Folders without a config aren't agents: older versions kept
            // other checkouts in `agents/`.
            (valid_id(&id) && e.path().join(CONFIG).exists()).then(|| read_agent(id, &e.path()))
        })
        .collect();
    agents.sort_by(|a, b| {
        a.name()
            .to_lowercase()
            .cmp(&b.name().to_lowercase())
            .then_with(|| a.id.cmp(&b.id))
    });
    agents
}

/// Trims the name and checks it and the model; `id` is the agent being
/// edited, whose own name doesn't count as taken.
fn validate(config: &mut AgentConfig, id: Option<&str>) -> Result<()> {
    config.name = config.name.trim().to_string();
    let name = &config.name;
    ensure!(!name.is_empty(), "Give the agent a name.");
    ensure!(
        name.chars().count() <= MAX_NAME_CHARS,
        "Agent names are limited to {MAX_NAME_CHARS} characters."
    );
    ensure!(!config.model.is_empty(), "Choose a model.");
    let taken = load()
        .iter()
        .any(|a| Some(a.id.as_str()) != id && a.name().to_lowercase() == name.to_lowercase());
    ensure!(!taken, "An agent named {name} already exists.");
    Ok(())
}

fn write_icon(folder: &Path, icon: &IconChange) -> Result<()> {
    if *icon == IconChange::Keep {
        return Ok(());
    }
    for kind in [IconKind::Svg, IconKind::Png] {
        let file = folder.join(kind.file());
        if file.exists() {
            std::fs::remove_file(&file).with_context(|| format!("Removing {}", kind.file()))?;
        }
    }
    if let IconChange::Set(icon) = icon {
        store::write_atomic(&folder.join(icon.kind.file()), &icon.bytes)?;
    }
    Ok(())
}

/// Creates an agent in a new folder named after it; returns its id.
pub fn create(mut config: AgentConfig, icon: Option<Icon>) -> Result<String> {
    validate(&mut config, None)?;
    let base = slug(&config.name);
    std::fs::create_dir_all(dir())?;
    let mut n = 1;
    let (id, folder) = loop {
        let id = if n == 1 {
            base.clone()
        } else {
            format!("{base}-{n}")
        };
        let folder = dir().join(&id);
        match std::fs::create_dir(&folder) {
            Ok(()) => break (id, folder),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => n += 1,
            Err(e) => return Err(e).context("Creating the agent folder"),
        }
    };
    let written = store::write_json(&folder.join(CONFIG), &config)
        .and_then(|()| write_icon(&folder, &icon.map_or(IconChange::Keep, IconChange::Set)));
    if let Err(err) = written {
        std::fs::remove_dir_all(&folder).ok();
        return Err(err);
    }
    Ok(id)
}

/// Saves agent `id`'s config and icon; its folder keeps its name.
pub fn update(id: &str, mut config: AgentConfig, icon: IconChange) -> Result<()> {
    let folder = folder(id)?;
    if !folder.is_dir() {
        bail!("The agent {id} no longer exists.");
    }
    validate(&mut config, Some(id))?;
    store::write_json(&folder.join(CONFIG), &config)?;
    write_icon(&folder, &icon)
}

/// Lets agent `id` use skill `name`, when its list of skills is narrowed;
/// true when the list changed.
pub fn allow_skill(id: &str, name: &str) -> Result<bool> {
    let path = folder(id)?.join(CONFIG);
    let mut config: AgentConfig = serde_json::from_slice(
        &std::fs::read(&path).with_context(|| format!("Reading agent {id}"))?,
    )
    .with_context(|| format!("Reading agent {id}"))?;
    let Some(skills) = &mut config.skills else {
        return Ok(false);
    };
    if !skills.insert(name.to_string()) {
        return Ok(false);
    }
    store::write_json(&path, &config)?;
    Ok(true)
}

pub fn delete(id: &str) -> Result<()> {
    let folder = folder(id)?;
    if !folder.exists() {
        bail!("The agent {id} no longer exists.");
    }
    std::fs::remove_dir_all(&folder).with_context(|| format!("Deleting agent {id}"))
}

/// Puts `config`'s harness, provider, model and effort into `setup` and
/// selects agent `id`. With `harness_locked` (a started session), an agent of
/// another harness is refused.
pub fn apply(
    id: &str,
    config: &AgentConfig,
    setup: &mut AgentSetup,
    harness_locked: bool,
) -> Result<(), String> {
    if setup.harness != config.harness {
        if harness_locked {
            return Err(harness_mismatch(config, setup.harness));
        }
        setup.harness = config.harness;
        setup.mode = crate::harnesses::get(config.harness).default_mode();
    }
    setup.provider = config.provider.clone();
    setup.model = Some(config.model.clone());
    setup.effort = config.effort.clone();
    setup.agent = Some(id.to_string());
    Ok(())
}

/// The container session `session_id`, in folder `cwd`, runs `harness` in
/// for agent `agent`: one of its own, from the image of the agent's
/// sandbox. `None` when the agent has no sandbox.
pub fn container_spec(
    agent: &Agent,
    sandboxes: &[Sandbox],
    harness: HarnessKind,
    session_id: &str,
    cwd: &Path,
) -> Option<Result<crate::containers::ContainerSpec, String>> {
    let sandbox_id = agent.config.as_ref().ok()?.sandbox.as_deref()?;
    Some(sandbox_spec(
        agent, sandbox_id, sandboxes, harness, session_id, cwd,
    ))
}

fn sandbox_spec(
    agent: &Agent,
    sandbox_id: &str,
    sandboxes: &[Sandbox],
    harness: HarnessKind,
    session_id: &str,
    cwd: &Path,
) -> Result<crate::containers::ContainerSpec, String> {
    if let Some(reason) = crate::containers::unsupported_reason() {
        return Err(format!("“{}” runs in a sandbox. {reason}", agent.name()));
    }
    let sandbox = sandboxes.iter().find(|s| s.id == sandbox_id);
    let Some((sandbox, config)) =
        sandbox.and_then(|s| s.config.as_ref().ok().map(|config| (s, config)))
    else {
        return Err(format!(
            "“{}” runs in the sandbox “{sandbox_id}”, which no longer exists. Pick another in \
             Settings → Agents.",
            agent.name()
        ));
    };
    let dockerfile = sandbox
        .dockerfile
        .clone()
        .filter(|d| !d.trim().is_empty())
        .ok_or_else(|| {
            format!(
                "The sandbox “{}” has no Dockerfile. Add one in Settings → Sandboxes.",
                config.name
            )
        })?;
    Ok(crate::containers::ContainerSpec {
        agent_id: agent.id.clone(),
        sandbox_id: sandbox.id.clone(),
        sandbox_name: config.name.clone(),
        dockerfile,
        runtime: config.runtime,
        harness,
        session_id: session_id.to_string(),
        cwd: cwd.to_path_buf(),
        mounts: config.mounts,
    })
}

/// The container ticket `ticket`'s session runs in, read from disk for work
/// off the UI thread; `None` when its agent has no sandbox.
pub fn ticket_container(
    ticket: &crate::kanban::Ticket,
) -> Option<Result<crate::containers::ContainerSpec, String>> {
    let id = ticket.setup.agent.as_deref()?;
    let agent = load().into_iter().find(|a| a.id == id)?;
    container_spec(
        &agent,
        &crate::sandboxes::load(),
        ticket.setup.harness,
        &ticket.session_id,
        &ticket.worktree,
    )
}

pub fn harness_mismatch(config: &AgentConfig, session: HarnessKind) -> String {
    format!(
        "“{}” now runs {}, but this session runs {}. Pick another agent or none.",
        config.name,
        config.harness.label(),
        session.label()
    )
}

pub fn missing(id: &str) -> String {
    format!("The agent “{id}” no longer exists. Pick another agent or none.")
}

/// The agents as last read from disk, shared by settings and sessions.
pub struct AgentHub {
    agents: Vec<Agent>,
}

/// Agents whose config, icon or existence changed.
pub struct AgentsChanged {
    pub ids: Vec<String>,
}

impl EventEmitter<AgentsChanged> for AgentHub {}

struct GlobalAgents(Entity<AgentHub>);
impl Global for GlobalAgents {}

impl AgentHub {
    pub fn agents(&self) -> &[Agent] {
        &self.agents
    }

    pub fn get(&self, id: &str) -> Option<&Agent> {
        self.agents.iter().find(|a| a.id == id)
    }

    /// The config of agent `id` when it exists and is readable.
    pub fn config(&self, id: &str) -> Option<&AgentConfig> {
        self.get(id).and_then(|a| a.config.as_ref().ok())
    }

    pub fn reload(&mut self, cx: &mut Context<Self>) {
        let agents = load();
        if agents == self.agents {
            return;
        }
        let mut ids: BTreeSet<String> = BTreeSet::new();
        for agent in &agents {
            if self.get(&agent.id) != Some(agent) {
                ids.insert(agent.id.clone());
            }
        }
        for old in &self.agents {
            if !agents.iter().any(|a| a.id == old.id) {
                ids.insert(old.id.clone());
            }
        }
        self.agents = agents;
        cx.emit(AgentsChanged {
            ids: ids.into_iter().collect(),
        });
        cx.notify();
    }
}

pub fn init(cx: &mut App) {
    let hub = cx.new(|_| AgentHub { agents: load() });
    cx.set_global(GlobalAgents(hub));
}

/// The shared hub; created on first use when [`init`] wasn't called (tests).
pub fn hub(cx: &mut App) -> Entity<AgentHub> {
    if let Some(hub) = cx.try_global::<GlobalAgents>() {
        return hub.0.clone();
    }
    init(cx);
    cx.global::<GlobalAgents>().0.clone()
}

/// The shared hub when it exists, for code that only reads.
pub fn try_hub(cx: &App) -> Option<Entity<AgentHub>> {
    cx.try_global::<GlobalAgents>().map(|h| h.0.clone())
}

/// Runs `change` and refreshes the hub, whatever the outcome.
pub fn change<T>(cx: &mut App, change: impl FnOnce() -> Result<T>) -> Result<T> {
    let result = change();
    hub(cx).update(cx, |hub, cx| hub.reload(cx));
    result
}

pub(crate) mod icons;
#[cfg(test)]
mod tests;
