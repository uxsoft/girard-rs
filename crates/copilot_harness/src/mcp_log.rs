//! Copilot CLI tells ACP clients nothing about MCP servers it can't start
//! (as of 1.0.105); it only logs them:
//!
//! ```text
//! … [WARNING] [rust:copilot_runtime::mcp::native_connector] MCP server connection failed {"server_name":"docs","raw_error":"failed to spawn MCP server process: …","stderr_detail":""}
//! ```
//!
//! So each process logs to a folder of its own, which is watched for them.
//! A stdio server whose command doesn't exist isn't logged at all (CLI
//! 1.0.105); Girard looks for those as it starts the process
//! (`agent_core::missing_commands`).

use std::{
    collections::{HashMap, HashSet},
    io::{Read, Seek, SeekFrom},
    path::{Path, PathBuf},
    time::Duration,
};

use serde_json::Value;
use tokio::sync::mpsc;

use super::Command;

const FAILED: &str = "MCP server connection failed ";
const POLL: Duration = if cfg!(test) {
    Duration::from_millis(50)
} else {
    Duration::from_millis(500)
};

/// The server and why, from a log line reporting a failed MCP server.
pub(super) fn failure(line: &str) -> Option<(String, String)> {
    let (_, fields) = line.split_once(FAILED)?;
    let fields: Value = serde_json::from_str(fields.trim()).ok()?;
    let name = fields["server_name"].as_str()?.to_string();
    let error = fields["raw_error"]
        .as_str()
        .map(str::trim)
        .filter(|e| !e.is_empty())
        .unwrap_or("failed to connect");
    let why = match fields["stderr_detail"].as_str().map(str::trim) {
        Some(detail) if !detail.is_empty() => format!("{error}: {detail}"),
        _ => error.to_string(),
    };
    Some((name, why))
}

/// Watches the logs in `dir` for failures of `servers` (Girard's keys; the
/// CLI's built-in servers aren't the user's to fix), reporting each server
/// once, until the driver is gone.
pub(super) async fn watch(dir: PathBuf, servers: Vec<String>, tx: mpsc::UnboundedSender<Command>) {
    let mut logs = Logs::default();
    let mut reported = HashSet::new();
    while !tx.is_closed() {
        for line in logs.new_lines(&dir) {
            if let Some((name, why)) = failure(&line)
                && servers.contains(&name)
                && reported.insert(name.clone())
            {
                let _ = tx.send(Command::McpProblem(name, why));
            }
        }
        tokio::time::sleep(POLL).await;
    }
}

/// A log folder being watched: the watch stops and the folder goes when
/// this is dropped.
pub(super) struct Watched {
    pub dir: PathBuf,
    pub watching: tokio::task::JoinHandle<()>,
}

impl Drop for Watched {
    fn drop(&mut self) {
        self.watching.abort();
        std::fs::remove_dir_all(&self.dir).ok();
    }
}

/// How far each log file has been read.
#[derive(Default)]
pub(super) struct Logs {
    read: HashMap<PathBuf, u64>,
}

impl Logs {
    /// Lines completed in `dir`'s files since the last call.
    pub(super) fn new_lines(&mut self, dir: &Path) -> Vec<String> {
        let mut lines = Vec::new();
        let Ok(entries) = std::fs::read_dir(dir) else {
            return lines;
        };
        for path in entries.flatten().map(|e| e.path()) {
            let offset = self.read.entry(path.clone()).or_default();
            let Ok(mut file) = std::fs::File::open(&path) else {
                continue;
            };
            let mut new = Vec::new();
            if file.seek(SeekFrom::Start(*offset)).is_err() || file.read_to_end(&mut new).is_err() {
                continue;
            }
            // A line still being written waits for the next call.
            let Some(end) = new.iter().rposition(|&b| b == b'\n') else {
                continue;
            };
            *offset += end as u64 + 1;
            lines.extend(
                String::from_utf8_lossy(&new[..end])
                    .lines()
                    .map(str::to_string),
            );
        }
        lines
    }
}
