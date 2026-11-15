//! What to log when Claude Code's sign-in fails, to tell why: a sign-in it
//! was refreshing is lost when it is killed mid-way.

use std::{
    collections::VecDeque,
    sync::{Mutex, PoisonError},
    time::{Duration, SystemTime},
};

use serde_json::Value;

/// How many of the latest exits are kept.
const KEPT: usize = 5;

struct Exit {
    pid: Option<u32>,
    code: Option<i32>,
    signal: Option<i32>,
    at: SystemTime,
}

static EXITS: Mutex<VecDeque<Exit>> = Mutex::new(VecDeque::new());

/// Notes that a Claude process ended.
pub(crate) fn record_exit(pid: Option<u32>, code: Option<i32>, signal: Option<i32>) {
    let mut exits = EXITS.lock().unwrap_or_else(PoisonError::into_inner);
    if exits.len() == KEPT {
        exits.pop_front();
    }
    exits.push_back(Exit {
        pid,
        code,
        signal,
        at: SystemTime::now(),
    });
}

/// Logs, without any secret, when Claude Code's sign-in was last written
/// and when its access token expires, and how the latest Claude processes
/// ended: for a turn that failed for the sign-in.
pub fn log_auth_failure() {
    let now = SystemTime::now();
    let ago = |at: SystemTime| now.duration_since(at).unwrap_or(Duration::ZERO).as_secs();
    let file = agent_core::HarnessKind::ClaudeCode
        .spec()
        .config_dir()
        .map(|dir| dir.join(".credentials.json"));
    let written = file
        .as_ref()
        .and_then(|f| std::fs::metadata(f).ok())
        .and_then(|m| m.modified().ok())
        .map(ago);
    let expires_in = file
        .as_ref()
        .and_then(|f| std::fs::read(f).ok())
        .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
        .and_then(|v| v["claudeAiOauth"]["expiresAt"].as_i64())
        .map(|ms| {
            let now_ms = now
                .duration_since(SystemTime::UNIX_EPOCH)
                .map_or(0, |d| d.as_millis() as i64);
            (ms - now_ms) / 1000
        });
    let exits = EXITS
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .iter()
        .map(|e| {
            format!(
                "pid={:?} code={:?} signal={:?} {}s ago",
                e.pid,
                e.code,
                e.signal,
                ago(e.at)
            )
        })
        .collect::<Vec<_>>()
        .join("; ");
    tracing::warn!(
        "Claude Code's sign-in failed: credentials written {written:?}s ago, access token expires in {expires_in:?}s; latest Claude exits: [{exits}]"
    );
}
