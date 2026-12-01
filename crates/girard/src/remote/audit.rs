//! What paired devices did, for Settings › Remote access › Activity: one
//! JSON line per entry in `~/.girard/remote/activity.jsonl`, kept 30 days.

use std::io::Write as _;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::store;

const KEEP_SECS: i64 = 30 * 24 * 60 * 60;
/// Entries kept in memory for the tab.
const SHOWN: usize = 200;

/// Keeps pruning and appending from interleaving.
static FILE: std::sync::Mutex<()> = std::sync::Mutex::new(());

pub fn path() -> PathBuf {
    store::data_dir().join("remote").join("activity.jsonl")
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ActivityEntry {
    /// Unix seconds.
    pub at: i64,
    pub device_id: String,
    pub device_name: String,
    /// "Paired", "Revoked", "Allowed Bash", …
    pub what: String,
    /// The session, ticket or role it concerns.
    #[serde(default)]
    pub detail: String,
    /// The session a remote action was on.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    /// The ticket a remote action moved.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ticket_id: Option<String>,
}

/// The entries of the last 30 days, newest first. Older ones are dropped
/// from the file.
pub fn load(path: &Path, now: i64) -> Vec<ActivityEntry> {
    let _file = FILE.lock().unwrap_or_else(|e| e.into_inner());
    let Ok(text) = std::fs::read_to_string(path) else {
        return Vec::new();
    };
    let all: Vec<ActivityEntry> = text
        .lines()
        .filter_map(|line| serde_json::from_str(line).ok())
        .collect();
    let kept: Vec<ActivityEntry> = all
        .iter()
        .filter(|e| now - e.at < KEEP_SECS)
        .cloned()
        .collect();
    if kept.len() != all.len() {
        let mut bytes = Vec::new();
        for entry in &kept {
            if let Ok(line) = serde_json::to_string(entry) {
                bytes.extend_from_slice(line.as_bytes());
                bytes.push(b'\n');
            }
        }
        if let Err(err) = store::write_atomic(path, &bytes) {
            tracing::warn!("pruning the remote activity: {err:#}");
        }
    }
    let mut kept = kept;
    kept.reverse();
    kept.truncate(SHOWN);
    kept
}

/// Appends `entry` to the file at `path`.
pub fn append(path: &Path, entry: &ActivityEntry) {
    let _file = FILE.lock().unwrap_or_else(|e| e.into_inner());
    let result = (|| -> anyhow::Result<()> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let mut file = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)?;
        let mut line = serde_json::to_vec(entry)?;
        line.push(b'\n');
        file.write_all(&line)?;
        Ok(())
    })();
    if let Err(err) = result {
        tracing::warn!("saving the remote activity: {err:#}");
    }
}

/// Keeps the in-memory list as [`load`] would read it back.
pub fn push(list: &mut Vec<ActivityEntry>, entry: ActivityEntry) {
    list.insert(0, entry);
    list.truncate(SHOWN);
}
