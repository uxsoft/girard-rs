//! On-disk persistence for sessions and app settings (JSON files under the
//! user’s ~/.girard directory, unless overridden by GIRARD_DATA_DIR).

use std::{
    collections::{BTreeMap, HashMap},
    path::{Path, PathBuf},
};

use agent_core::{HarnessKind, ImageData, SlashCommand};

use crate::session::TicketPhase;
use crate::token_usage::TicketSessionUsage;
use anyhow::{Context as _, Result};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;

mod copilot_tally;
mod images;
mod json;
mod sessions;
mod types;

pub use copilot_tally::*;
pub use images::*;
pub(crate) use json::*;
pub use sessions::*;
pub use types::*;

#[cfg(test)]
thread_local! {
    static TEST_DATA_DIR: std::cell::RefCell<Option<PathBuf>> = const { std::cell::RefCell::new(None) };
}

#[cfg(test)]
pub(crate) struct TestDataDir(Option<PathBuf>);

#[cfg(test)]
impl TestDataDir {
    pub fn new(path: PathBuf) -> Self {
        Self(TEST_DATA_DIR.with(|current| current.replace(Some(path))))
    }
}

#[cfg(test)]
impl Drop for TestDataDir {
    fn drop(&mut self) {
        TEST_DATA_DIR.with(|current| current.replace(self.0.take()));
    }
}

pub fn data_dir() -> PathBuf {
    // Tests never touch the user's data: one without its own directory (or
    // a thread it starts) shares a throwaway one for the test process.
    #[cfg(test)]
    {
        if let Some(path) = TEST_DATA_DIR.with(|current| current.borrow().clone()) {
            return path;
        }
        std::env::var_os(DATA_DIR_VAR)
            .map(PathBuf::from)
            .unwrap_or_else(|| {
                std::env::temp_dir().join(format!("girard-test-data-{}", std::process::id()))
            })
    }
    #[cfg(not(test))]
    resolve_data_dir(std::env::var_os(DATA_DIR_VAR), dirs::home_dir())
}

/// The variable choosing the data folder.
pub const DATA_DIR_VAR: &str = "GIRARD_DATA_DIR";

/// The data folder's name in the home folder.
const DATA_DIR_NAME: &str = ".girard";

fn resolve_data_dir(override_dir: Option<std::ffi::OsString>, home: Option<PathBuf>) -> PathBuf {
    override_dir
        .map(PathBuf::from)
        .unwrap_or_else(|| home.unwrap_or_else(std::env::temp_dir).join(DATA_DIR_NAME))
}

/// Private directory for per-process Claude settings files (contain the gateway secret).
pub fn runtime_dir() -> PathBuf {
    data_dir().join("run")
}

impl Settings {
    /// The last harness, provider and model used, for sessions and tickets
    /// whose own setup is missing.
    pub fn fallback_setup(&self) -> AgentSetup {
        let harness = self.last_harness.unwrap_or_default();
        AgentSetup {
            agent: None,
            effort: None,
            harness,
            provider: self
                .last_provider
                .clone()
                .unwrap_or_else(|| providers::COPILOT_ID.into()),
            model: self.last_model.clone(),
            mode: crate::harnesses::get(harness).default_mode(),
        }
    }
}

pub fn load_settings() -> Settings {
    read_json::<Settings>(&data_dir().join("settings.json")).unwrap_or_default()
}

pub fn save_settings(settings: &Settings) -> Result<()> {
    write_json(&data_dir().join("settings.json"), settings)
}

pub fn load_projects() -> Vec<ProjectRecord> {
    read_json(&data_dir().join("projects.json")).unwrap_or_default()
}

pub fn save_projects(projects: &[ProjectRecord]) -> Result<()> {
    write_json(&data_dir().join("projects.json"), &projects)
}

/// The folder of project `id`'s own files: its icon.
pub fn project_dir(id: &str) -> PathBuf {
    data_dir().join("projects").join(id)
}

#[cfg(test)]
mod tests;
