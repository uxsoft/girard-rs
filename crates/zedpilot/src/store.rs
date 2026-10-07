//! On-disk persistence for sessions and app settings (JSON files under the
//! platform data directory).

use std::path::{Path, PathBuf};

use anyhow::{Context as _, Result};
use chrono::{DateTime, Utc};
use claude_harness::{PermissionMode, SlashCommand};
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Decision {
    Pending,
    Allowed,
    AllowedAlways,
    Denied,
    Cancelled,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum NoticeKind {
    Info,
    Error,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub enum ChatItem {
    User {
        text: String,
    },
    Assistant {
        text: String,
    },
    Thinking {
        text: String,
    },
    Tool {
        id: String,
        name: String,
        input: Value,
        result: Option<String>,
        is_error: bool,
        nested: bool,
    },
    Permission {
        request_id: String,
        tool_name: String,
        input: Value,
        reason: Option<String>,
        suggestions: Value,
        decision: Decision,
    },
    Plan {
        request_id: String,
        input: Value,
        decision: Decision,
    },
    Question {
        request_id: String,
        input: Value,
        answers: Vec<Option<String>>,
        decision: Decision,
    },
    Result {
        is_error: bool,
        duration_ms: u64,
        num_turns: u64,
        input_tokens: u64,
        output_tokens: u64,
    },
    Notice {
        kind: NoticeKind,
        text: String,
    },
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SessionRecord {
    pub id: String,
    pub title: String,
    pub cwd: PathBuf,
    pub model: Option<String>,
    pub mode: PermissionMode,
    /// Claude Code's own session id, used with `--resume`.
    pub claude_session_id: Option<String>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    #[serde(default)]
    pub items: Vec<ChatItem>,
}

impl SessionRecord {
    pub fn new(cwd: PathBuf, model: Option<String>, mode: PermissionMode) -> Self {
        let title = folder_name(&cwd);
        let now = Utc::now();
        Self {
            id: uuid::Uuid::new_v4().to_string(),
            title,
            cwd,
            model,
            mode,
            claude_session_id: None,
            created_at: now,
            updated_at: now,
            items: Vec::new(),
        }
    }
}

pub fn folder_name(path: &Path) -> String {
    path.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.display().to_string())
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Settings {
    pub last_model: Option<String>,
    pub last_mode: Option<PermissionMode>,
    pub active_session: Option<String>,
    /// The most recent slash-command list from any session, shown until the
    /// active session's own process reports one.
    #[serde(default)]
    pub last_commands: Vec<SlashCommand>,
}

pub fn data_dir() -> PathBuf {
    std::env::var_os("ZEDPILOT_DATA_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            dirs::data_dir()
                .unwrap_or_else(std::env::temp_dir)
                .join("zedpilot")
        })
}

/// Private directory for per-process Claude settings files (contain the proxy secret).
pub fn runtime_dir() -> PathBuf {
    data_dir().join("run")
}

fn sessions_dir() -> PathBuf {
    data_dir().join("sessions")
}

fn write_atomic(path: &Path, bytes: &[u8]) -> Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, bytes)?;
    std::fs::rename(&tmp, path)?;
    Ok(())
}

pub fn save_session(record: &SessionRecord) -> Result<()> {
    let path = sessions_dir().join(format!("{}.json", record.id));
    write_atomic(&path, &serde_json::to_vec_pretty(record)?)
        .with_context(|| format!("saving {}", path.display()))
}

pub fn delete_session(id: &str) -> Result<()> {
    let path = sessions_dir().join(format!("{id}.json"));
    if path.exists() {
        std::fs::remove_file(path)?;
    }
    Ok(())
}

pub fn load_sessions() -> Vec<SessionRecord> {
    let Ok(entries) = std::fs::read_dir(sessions_dir()) else {
        return Vec::new();
    };
    let mut out: Vec<SessionRecord> = entries
        .flatten()
        .filter(|e| e.path().extension().is_some_and(|x| x == "json"))
        .filter_map(|e| {
            let bytes = std::fs::read(e.path()).ok()?;
            match serde_json::from_slice::<SessionRecord>(&bytes) {
                Ok(mut r) => {
                    // Requests that were pending when the app quit can no longer be answered.
                    for item in &mut r.items {
                        match item {
                            ChatItem::Permission { decision, .. }
                            | ChatItem::Plan { decision, .. }
                            | ChatItem::Question { decision, .. }
                                if *decision == Decision::Pending =>
                            {
                                *decision = Decision::Cancelled
                            }
                            _ => {}
                        }
                    }
                    Some(r)
                }
                Err(err) => {
                    tracing::warn!("skipping {}: {err}", e.path().display());
                    None
                }
            }
        })
        .collect();
    out.sort_by_key(|r| std::cmp::Reverse(r.updated_at));
    out
}

pub fn load_settings() -> Settings {
    std::fs::read(data_dir().join("settings.json"))
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default()
}

pub fn save_settings(settings: &Settings) -> Result<()> {
    write_atomic(
        &data_dir().join("settings.json"),
        &serde_json::to_vec_pretty(settings)?,
    )
}
