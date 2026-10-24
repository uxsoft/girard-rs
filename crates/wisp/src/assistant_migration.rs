//! Turns the assistants of older versions into projects, once. Each
//! registered checkout becomes a project whose Orchestrator is the
//! assistant's chat, and `assistant.json` becomes an agent preset. Chats of
//! removed assistants are archived. The checkouts, their files and keychain
//! entries stay as they are.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use agent_core::HarnessKind;
use anyhow::{Context as _, Result};
use serde::Deserialize;

use crate::agents::{self, AgentConfig, Icon};
use crate::store::{self, AgentSetup, ProjectRecord, SessionRecord, Settings};

/// The registry of assistants, moved to [`BACKUP`] once converted.
const REGISTRY: &str = "assistants.json";
const BACKUP: &str = "backups/assistants.json";
/// Where chats of removed assistants go.
const ARCHIVE: &str = "backups/assistant-sessions";

#[derive(Deserialize)]
struct AssistantRecord {
    id: String,
    path: PathBuf,
    session_id: String,
    #[serde(default)]
    removed: bool,
}

/// The parts of a checkout's `assistant.json` an agent preset keeps.
#[derive(Deserialize)]
struct AssistantConfig {
    name: String,
    #[serde(default)]
    harness: HarnessKind,
    #[serde(default)]
    provider: Option<String>,
    #[serde(default)]
    model: Option<String>,
    #[serde(default)]
    skills: Option<BTreeSet<String>>,
}

/// What [`migrate`] changed, for the caller to save.
#[derive(Debug, Default, PartialEq)]
pub struct Migrated {
    /// Ids of the sessions that changed.
    pub sessions: Vec<String>,
    pub projects: bool,
    pub settings: bool,
}

/// Runs before projects are assigned to sessions. Does nothing once the
/// registry is gone; an unreadable registry is left for the next start.
pub fn migrate(
    settings: &mut Settings,
    projects: &mut Vec<ProjectRecord>,
    records: &mut Vec<SessionRecord>,
) -> Migrated {
    let mut migrated = Migrated::default();
    let data = store::data_dir();
    let registry = data.join(REGISTRY);
    let assistants: Vec<AssistantRecord> = match std::fs::read(&registry) {
        Ok(bytes) => match serde_json::from_slice(&bytes) {
            Ok(assistants) => assistants,
            Err(err) => {
                tracing::error!("Cannot convert assistants, {REGISTRY} is invalid: {err}");
                return migrated;
            }
        },
        Err(err) => {
            if err.kind() != std::io::ErrorKind::NotFound {
                tracing::error!("Cannot read {REGISTRY}: {err}");
            }
            return migrated;
        }
    };
    for assistant in assistants.iter().filter(|a| !a.removed) {
        convert(assistant, settings, projects, records, &mut migrated);
    }
    // Removed assistants, and chats whose assistant is gone from the registry.
    let archive = data.join(ARCHIVE);
    records.retain(|r| {
        if r.legacy_assistant_id.is_none() {
            return true;
        }
        if let Err(err) = store::archive_session(&r.id, &archive) {
            tracing::warn!("Cannot archive assistant chat {}: {err:#}", r.id);
        }
        migrated.sessions.retain(|id| *id != r.id);
        false
    });
    let backup = data.join(BACKUP);
    if let Err(err) = backup
        .parent()
        .map_or(Ok(()), std::fs::create_dir_all)
        .and_then(|()| std::fs::rename(&registry, &backup))
    {
        tracing::error!("Cannot move {REGISTRY} to {BACKUP}: {err}");
    }
    migrated
}

fn convert(
    assistant: &AssistantRecord,
    settings: &mut Settings,
    projects: &mut Vec<ProjectRecord>,
    records: &mut Vec<SessionRecord>,
    migrated: &mut Migrated,
) {
    let config = read_config(&assistant.path)
        .inspect_err(|err| {
            tracing::warn!(
                "Converting the assistant in {} without its settings: {err:#}",
                assistant.path.display()
            )
        })
        .ok();
    let project_ix = match projects.iter().position(|p| p.path == assistant.path) {
        Some(ix) => ix,
        None => {
            let name = config
                .as_ref()
                .map(|c| c.name.trim().to_string())
                .filter(|n| !n.is_empty())
                .unwrap_or_else(|| store::folder_name(&assistant.path));
            projects.push(ProjectRecord::new(name, assistant.path.clone()));
            projects.len() - 1
        }
    };
    migrated.projects = true;
    let project = projects[project_ix].clone();
    let has_orchestrator = project
        .orchestrator_session_id
        .as_ref()
        .is_some_and(|id| *id != assistant.session_id && records.iter().any(|r| r.id == *id));
    if has_orchestrator {
        // Archived with the chats of removed assistants.
        tracing::warn!(
            "{} already has an Orchestrator; archiving the assistant's chat",
            project.path.display()
        );
        return;
    }
    let ix = match records.iter().position(|r| r.id == assistant.session_id) {
        Some(ix) => ix,
        None => {
            records.push(recovered(&project, &assistant.session_id, settings));
            records.len() - 1
        }
    };
    let session = &mut records[ix];
    session.legacy_assistant_id = None;
    session.project_id = Some(project.id.clone());
    session.project_orchestrator = true;
    session.cwd = project.path.clone();
    session.title = "Orchestrator".into();
    if let Some(config) = &config
        && let Some(agent) = create_agent(config, &assistant.path, &session.setup)
        && config.harness == session.setup.harness
    {
        session.setup.agent = Some(agent);
    }
    migrated.sessions.push(session.id.clone());
    projects[project_ix].orchestrator_session_id = Some(assistant.session_id.clone());

    let old_scope = format!("assistant:{}", assistant.id);
    if let Some(tabs) = settings.canvas_tabs.remove(&old_scope) {
        settings
            .canvas_tabs
            .entry(project.id.clone())
            .or_insert(tabs);
        migrated.settings = true;
    }
    let old_profile = crate::canvas::browser::profile_dir(&old_scope);
    let new_profile = crate::canvas::browser::profile_dir(&project.id);
    if old_profile.is_dir()
        && !new_profile.exists()
        && let Err(err) = std::fs::rename(&old_profile, &new_profile)
    {
        tracing::warn!("Cannot move {}: {err}", old_profile.display());
    }
}

fn read_config(path: &Path) -> Result<AssistantConfig> {
    let file = path.join("assistant.json");
    let bytes = std::fs::read(&file).with_context(|| format!("reading {}", file.display()))?;
    serde_json::from_slice(&bytes).with_context(|| format!("parsing {}", file.display()))
}

/// The chat of an assistant whose session file is missing.
fn recovered(project: &ProjectRecord, id: &str, settings: &Settings) -> SessionRecord {
    let harness = settings.last_harness.unwrap_or_default();
    let mut record = SessionRecord::new(
        project,
        AgentSetup {
            agent: None,
            effort: None,
            harness,
            provider: settings
                .last_provider
                .clone()
                .unwrap_or_else(|| providers::COPILOT_ID.into()),
            model: settings.last_model.clone(),
            mode: crate::harnesses::get(harness).default_mode(),
        },
    );
    record.id = id.to_string();
    record
}

/// Creates an agent preset from `config`, named after it (with a number
/// when the name is taken). `None` when there is no model to give it.
fn create_agent(config: &AssistantConfig, checkout: &Path, setup: &AgentSetup) -> Option<String> {
    let model = config.model.clone().or_else(|| setup.model.clone())?;
    let icon = std::fs::read(checkout.join("icon.svg"))
        .ok()
        .and_then(|svg| Icon::from_bytes(svg).ok());
    let taken: Vec<String> = agents::load()
        .iter()
        .map(|a| a.name().to_lowercase())
        .collect();
    let base = config.name.trim();
    let name = (1..)
        .map(|n| {
            if n == 1 {
                base.to_string()
            } else {
                format!("{base} {n}")
            }
        })
        .find(|name| !taken.contains(&name.to_lowercase()))?;
    let agent = AgentConfig {
        name,
        harness: config.harness,
        provider: config
            .provider
            .clone()
            .unwrap_or_else(|| setup.provider.clone()),
        model,
        effort: setup.effort.clone(),
        wisp_tools: None,
        mcp_servers: None,
        skills: config.skills.clone(),
        container: None,
    };
    agents::create(agent, icon)
        .inspect_err(|err| tracing::warn!("Cannot create an agent for an assistant: {err:#}"))
        .ok()
}

#[cfg(test)]
mod tests;
