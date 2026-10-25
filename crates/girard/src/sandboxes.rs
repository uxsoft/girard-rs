//! Sandboxes: named container images agents run their sessions in. Each one
//! is a folder `sandboxes/<id>/` in Girard's data directory holding
//! `config.json` (its name and runtime) and the `Dockerfile` of its image.
//! Agents refer to a sandbox by its folder name, so any number of them can
//! share one image; every session still gets a container of its own.

use std::{collections::BTreeSet, path::PathBuf};

use anyhow::{Context as _, Result, bail, ensure};
use gpui_kit::*;
use serde::{Deserialize, Serialize};

use crate::containers::{ContainerRuntime, SandboxMounts, templates};
use crate::store;

const DIR: &str = "sandboxes";
const CONFIG: &str = "config.json";
const DOCKERFILE: &str = "Dockerfile";
/// Largest Dockerfile, in bytes.
pub const MAX_DOCKERFILE_BYTES: usize = 256 * 1024;
/// Longest sandbox name, in characters.
pub const MAX_NAME_CHARS: usize = 64;

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SandboxConfig {
    pub name: String,
    #[serde(default)]
    pub runtime: ContainerRuntime,
    /// The optional mounts its containers get.
    #[serde(default)]
    pub mounts: SandboxMounts,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Sandbox {
    /// The folder name, which agents refer to.
    pub id: String,
    /// The config, or why it can't be read.
    pub config: Result<SandboxConfig, String>,
    pub dockerfile: Option<String>,
}

impl Sandbox {
    /// The name to show: the config's, or the folder's when it is broken.
    pub fn name(&self) -> &str {
        self.config.as_ref().map_or(&self.id, |c| &c.name)
    }
}

pub fn dir() -> PathBuf {
    store::data_dir().join(DIR)
}

fn folder(id: &str) -> Result<PathBuf> {
    ensure!(crate::agents::valid_id(id), "Invalid sandbox id {id}");
    Ok(dir().join(id))
}

fn read_sandbox(id: String) -> Sandbox {
    let path = dir().join(&id);
    let config = std::fs::read(path.join(CONFIG))
        .map_err(|e| format!("Can't read {CONFIG}: {e}"))
        .and_then(|bytes| {
            serde_json::from_slice::<SandboxConfig>(&bytes)
                .map_err(|e| format!("Invalid {CONFIG}: {e}"))
        });
    let dockerfile = std::fs::read_to_string(path.join(DOCKERFILE)).ok();
    Sandbox {
        id,
        config,
        dockerfile,
    }
}

/// Every sandbox, by name.
pub fn load() -> Vec<Sandbox> {
    let Ok(entries) = std::fs::read_dir(dir()) else {
        return Vec::new();
    };
    let mut sandboxes: Vec<Sandbox> = entries
        .filter_map(|e| e.ok())
        .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
        .filter_map(|e| {
            let id = e.file_name().to_string_lossy().into_owned();
            (crate::agents::valid_id(&id) && e.path().join(CONFIG).exists())
                .then(|| read_sandbox(id))
        })
        .collect();
    sandboxes.sort_by(|a, b| {
        a.name()
            .to_lowercase()
            .cmp(&b.name().to_lowercase())
            .then_with(|| a.id.cmp(&b.id))
    });
    sandboxes
}

/// Trims the name and checks it and the Dockerfile; `id` is the sandbox
/// being edited, whose own name doesn't count as taken.
fn validate(config: &mut SandboxConfig, dockerfile: &str, id: Option<&str>) -> Result<()> {
    config.name = config.name.trim().to_string();
    let name = &config.name;
    ensure!(!name.is_empty(), "Give the sandbox a name.");
    ensure!(
        name.chars().count() <= MAX_NAME_CHARS,
        "Sandbox names are limited to {MAX_NAME_CHARS} characters."
    );
    let taken = load()
        .iter()
        .any(|s| Some(s.id.as_str()) != id && s.name().to_lowercase() == name.to_lowercase());
    ensure!(!taken, "A sandbox named {name} already exists.");
    ensure!(
        !dockerfile.trim().is_empty(),
        "Write a Dockerfile for the sandbox."
    );
    ensure!(
        dockerfile.len() <= MAX_DOCKERFILE_BYTES,
        "Dockerfiles are limited to {} KiB.",
        MAX_DOCKERFILE_BYTES / 1024
    );
    Ok(())
}

/// Creates a sandbox in a new folder named after it; returns its id.
pub fn create(mut config: SandboxConfig, dockerfile: &str) -> Result<String> {
    validate(&mut config, dockerfile, None)?;
    let base = crate::agents::slug_or(&config.name, "sandbox");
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
            Err(e) => return Err(e).context("Creating the sandbox folder"),
        }
    };
    let written = store::write_atomic(&folder.join(DOCKERFILE), dockerfile.as_bytes())
        .and_then(|()| store::write_json(&folder.join(CONFIG), &config));
    if let Err(err) = written {
        std::fs::remove_dir_all(&folder).ok();
        return Err(err);
    }
    Ok(id)
}

/// Saves sandbox `id`'s config and Dockerfile; its folder keeps its name.
pub fn update(id: &str, mut config: SandboxConfig, dockerfile: &str) -> Result<()> {
    let folder = folder(id)?;
    if !folder.is_dir() {
        bail!("The sandbox {id} no longer exists.");
    }
    validate(&mut config, dockerfile, Some(id))?;
    store::write_atomic(&folder.join(DOCKERFILE), dockerfile.as_bytes())?;
    store::write_json(&folder.join(CONFIG), &config)
}

/// The names of the agents that run in sandbox `id`.
pub fn users(id: &str, agents: &[crate::agents::Agent]) -> Vec<String> {
    agents
        .iter()
        .filter(|a| {
            a.config
                .as_ref()
                .is_ok_and(|c| c.sandbox.as_deref() == Some(id))
        })
        .map(|a| a.name().to_string())
        .collect()
}

/// Deletes sandbox `id`, unless an agent still runs in it: taking an
/// agent out of its sandbox is for the user to do.
pub fn delete(id: &str) -> Result<()> {
    let folder = folder(id)?;
    if !folder.exists() {
        bail!("The sandbox {id} no longer exists.");
    }
    let users = users(id, &crate::agents::load());
    ensure!(
        users.is_empty(),
        "Used by {}. Pick another sandbox for them first.",
        users.join(", ")
    );
    std::fs::remove_dir_all(&folder).with_context(|| format!("Deleting sandbox {id}"))
}

/// Gives every agent of older versions that ran in a container of its own
/// a sandbox instead: agents with the same Dockerfile and runtime share
/// one, named after the first of them. Runs at every start, before the
/// agents are read; an agent that fails is left for the next start.
pub fn migrate() {
    let agents_dir = crate::agents::dir();
    let Ok(entries) = std::fs::read_dir(&agents_dir) else {
        return;
    };
    let mut pending: Vec<(String, String, serde_json::Map<String, serde_json::Value>)> = entries
        .filter_map(|e| e.ok())
        .filter_map(|e| {
            let id = e.file_name().to_string_lossy().into_owned();
            let bytes = std::fs::read(e.path().join(CONFIG)).ok()?;
            let serde_json::Value::Object(config) = serde_json::from_slice(&bytes).ok()? else {
                return None;
            };
            if !crate::agents::valid_id(&id) || !config.contains_key("container") {
                return None;
            }
            let name = config
                .get("name")
                .and_then(|n| n.as_str())
                .unwrap_or(&id)
                .to_string();
            Some((id, name, config))
        })
        .collect();
    pending.sort_by(|a, b| {
        a.1.to_lowercase()
            .cmp(&b.1.to_lowercase())
            .then_with(|| a.0.cmp(&b.0))
    });
    for (id, name, config) in pending {
        if let Err(err) = migrate_agent(&id, &name, config) {
            tracing::error!("Cannot give agent {id} a sandbox: {err:#}");
        }
    }
}

fn migrate_agent(
    id: &str,
    name: &str,
    mut config: serde_json::Map<String, serde_json::Value>,
) -> Result<()> {
    let folder = crate::agents::dir().join(id);
    let runtime: ContainerRuntime = config
        .get("container")
        .and_then(|c| c.get("runtime"))
        .and_then(|r| serde_json::from_value(r.clone()).ok())
        .unwrap_or_default();
    let dockerfile = std::fs::read_to_string(folder.join(DOCKERFILE))
        .ok()
        .filter(|d| !d.trim().is_empty())
        .unwrap_or_else(templates::default_dockerfile);
    let existing = load().into_iter().find(|s| {
        s.dockerfile.as_deref() == Some(dockerfile.as_str())
            && s.config.as_ref().is_ok_and(|c| c.runtime == runtime)
    });
    let sandbox = match existing {
        Some(sandbox) => sandbox.id,
        None => {
            let taken: BTreeSet<String> = load().iter().map(|s| s.name().to_lowercase()).collect();
            let base: String = name.trim().chars().take(MAX_NAME_CHARS - 4).collect();
            let base = if base.is_empty() {
                id.to_string()
            } else {
                base
            };
            let mut n = 1;
            let name = loop {
                let name = if n == 1 {
                    base.clone()
                } else {
                    format!("{base} {n}")
                };
                if !taken.contains(&name.to_lowercase()) {
                    break name;
                }
                n += 1;
            };
            create(
                SandboxConfig {
                    name,
                    runtime,
                    ..Default::default()
                },
                &dockerfile,
            )?
        }
    };
    config.remove("container");
    config.insert("sandbox".into(), sandbox.clone().into());
    store::write_json(&folder.join(CONFIG), &config)?;
    let old = folder.join(DOCKERFILE);
    if old.exists() {
        std::fs::remove_file(&old).with_context(|| format!("Removing {}", old.display()))?;
    }
    tracing::info!("Agent {id} now runs in sandbox {sandbox}");
    Ok(())
}

/// The sandboxes as last read from disk, shared by settings and sessions.
pub struct SandboxHub {
    sandboxes: Vec<Sandbox>,
}

/// Sandboxes whose config, Dockerfile or existence changed.
pub struct SandboxesChanged;

impl EventEmitter<SandboxesChanged> for SandboxHub {}

struct GlobalSandboxes(Entity<SandboxHub>);
impl Global for GlobalSandboxes {}

impl SandboxHub {
    pub fn sandboxes(&self) -> &[Sandbox] {
        &self.sandboxes
    }

    pub fn get(&self, id: &str) -> Option<&Sandbox> {
        self.sandboxes.iter().find(|s| s.id == id)
    }

    pub fn reload(&mut self, cx: &mut Context<Self>) {
        let sandboxes = load();
        if sandboxes == self.sandboxes {
            return;
        }
        self.sandboxes = sandboxes;
        cx.emit(SandboxesChanged);
        cx.notify();
    }
}

pub fn init(cx: &mut App) {
    let hub = cx.new(|_| SandboxHub { sandboxes: load() });
    cx.set_global(GlobalSandboxes(hub));
}

/// The shared hub; created on first use when [`init`] wasn't called (tests).
pub fn hub(cx: &mut App) -> Entity<SandboxHub> {
    if let Some(hub) = cx.try_global::<GlobalSandboxes>() {
        return hub.0.clone();
    }
    init(cx);
    cx.global::<GlobalSandboxes>().0.clone()
}

/// The shared hub when it exists, for code that only reads.
pub fn try_hub(cx: &App) -> Option<Entity<SandboxHub>> {
    cx.try_global::<GlobalSandboxes>().map(|h| h.0.clone())
}

/// The sandboxes the hub knows, or those on disk when there is no hub.
pub fn current(cx: &App) -> Vec<Sandbox> {
    match try_hub(cx) {
        Some(hub) => hub.read(cx).sandboxes().to_vec(),
        None => load(),
    }
}

/// Runs `change` and refreshes the hub, whatever the outcome.
pub fn change<T>(cx: &mut App, change: impl FnOnce() -> Result<T>) -> Result<T> {
    let result = change();
    hub(cx).update(cx, |hub, cx| hub.reload(cx));
    result
}

#[cfg(test)]
mod tests;
