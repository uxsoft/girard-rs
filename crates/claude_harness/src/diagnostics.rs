//! What to log when Claude Code's sign-in fails, to tell why: a sign-in it
//! was refreshing is lost when it is killed mid-way.

use std::{
    collections::VecDeque,
    sync::{Mutex, PoisonError},
    time::{Duration, SystemTime},
};

/// How long Claude Code's access tokens last.
const ACCESS_TOKEN_LIFETIME: Duration = Duration::from_secs(8 * 60 * 60);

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

/// Logs, without any secret, when Claude Code's access token expires
/// (`expires_at`, ms since the epoch, read by the caller from wherever the
/// sign-in is kept) and so when it was last refreshed, and how the latest
/// Claude processes ended: for a turn that failed for the sign-in.
pub fn log_auth_failure(expires_at: Option<i64>) {
    let now = SystemTime::now();
    let ago = |at: SystemTime| now.duration_since(at).unwrap_or(Duration::ZERO).as_secs();
    let expires_in = expires_at.map(|ms| {
        let now_ms = now
            .duration_since(SystemTime::UNIX_EPOCH)
            .map_or(0, |d| d.as_millis() as i64);
        (ms - now_ms) / 1000
    });
    let refreshed_ago = expires_in.map(|secs| ACCESS_TOKEN_LIFETIME.as_secs() as i64 - secs);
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
        "Claude Code's sign-in failed: access token expires in {expires_in:?}s (refreshed about {refreshed_ago:?}s ago); latest Claude exits: [{exits}]"
    );
}
