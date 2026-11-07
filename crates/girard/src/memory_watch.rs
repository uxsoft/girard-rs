//! Logs Girard's memory, and the sessions using the most, every few
//! minutes (Linux). When the computer runs short the log names the
//! sessions to blame, so a run the system ended for memory can be
//! explained afterwards.

#[cfg(target_os = "linux")]
use std::collections::HashMap;

#[cfg(target_os = "linux")]
use crate::processes::{ProcessInfo, Scanner};

#[cfg(target_os = "linux")]
const INTERVAL: std::time::Duration = std::time::Duration::from_secs(5 * 60);
/// Below this share of memory available, the biggest sessions are named.
#[cfg(target_os = "linux")]
const LOW_AVAILABLE_PERCENT: u64 = 10;

/// Starts the watch on the IO runtime.
pub fn start() {
    #[cfg(target_os = "linux")]
    crate::runtime::rt().spawn(async {
        let scanner = std::sync::Arc::new(std::sync::Mutex::new(Scanner::default()));
        loop {
            tokio::time::sleep(INTERVAL).await;
            let scanner = scanner.clone();
            let scan = tokio::task::spawn_blocking(move || {
                report(&mut scanner.lock().unwrap_or_else(|e| e.into_inner()))
            });
            if let Err(err) = scan.await {
                tracing::warn!("memory watch failed: {err}");
            }
        }
    });
}

#[cfg(target_os = "linux")]
fn report(scanner: &mut Scanner) {
    let usage = Usage::of(&scanner.scan());
    let own = crate::perf::rss_bytes().unwrap_or(0);
    let Some((available, total)) = meminfo() else {
        return;
    };
    tracing::info!(
        "memory: girard {}MB, {} sessions' processes {}MB, its other processes {}MB; {}MB of {}MB available",
        own >> 20,
        usage.sessions.len(),
        usage.sessions.values().sum::<u64>() >> 20,
        usage.other >> 20,
        available >> 20,
        total >> 20
    );
    if available.saturating_mul(100) < total.saturating_mul(LOW_AVAILABLE_PERCENT) {
        let mut largest = usage.largest(3);
        largest.extend(containers());
        tracing::warn!("memory is low; largest sessions: {}", largest.join(", "));
    }
}

/// The memory of the processes Girard's sessions started on this computer,
/// by the session their environment names.
#[cfg(target_os = "linux")]
#[derive(Debug, Default, PartialEq)]
struct Usage {
    sessions: HashMap<String, u64>,
    /// Girard's other processes: terminals, scripts, MCP checks.
    other: u64,
}

#[cfg(target_os = "linux")]
impl Usage {
    fn of(processes: &[ProcessInfo]) -> Self {
        let mut usage = Self::default();
        for p in processes.iter().filter(|p| p.girard_child) {
            match &p.session {
                Some(session) => *usage.sessions.entry(session.clone()).or_default() += p.memory,
                None => usage.other += p.memory,
            }
        }
        usage
    }

    /// The `count` sessions using the most, described for the log.
    fn largest(&self, count: usize) -> Vec<String> {
        let mut sessions: Vec<_> = self.sessions.iter().collect();
        sessions.sort_by_key(|(_, bytes)| std::cmp::Reverse(**bytes));
        sessions
            .into_iter()
            .take(count)
            .map(|(session, bytes)| format!("session {session} {}MB", bytes >> 20))
            .collect()
    }
}

/// The memory of session containers, which run outside Girard's process
/// tree, as podman reports it.
#[cfg(target_os = "linux")]
fn containers() -> Vec<String> {
    let Some(podman) = crate::containers::podman_path() else {
        return Vec::new();
    };
    let filter = format!("label={}", crate::containers::SESSION_LABEL);
    let Ok(names) = std::process::Command::new(&podman)
        .args(["ps", "--filter", &filter, "--format", "{{.Names}}"])
        .output()
    else {
        return Vec::new();
    };
    let names: Vec<String> = String::from_utf8_lossy(&names.stdout)
        .lines()
        .map(str::to_string)
        .collect();
    if names.is_empty() {
        return Vec::new();
    }
    let Ok(stats) = std::process::Command::new(&podman)
        .args([
            "stats",
            "--no-stream",
            "--format",
            "{{.Name}}\t{{.MemUsage}}",
        ])
        .args(&names)
        .output()
    else {
        return Vec::new();
    };
    String::from_utf8_lossy(&stats.stdout)
        .lines()
        .filter_map(|line| {
            let (name, usage) = line.split_once('\t')?;
            let session = name.strip_prefix("girard-").unwrap_or(name);
            Some(format!("container of session {session} {usage}"))
        })
        .collect()
}

/// Available and total memory, in bytes.
#[cfg(target_os = "linux")]
fn meminfo() -> Option<(u64, u64)> {
    parse_meminfo(&std::fs::read_to_string("/proc/meminfo").ok()?)
}

#[cfg(target_os = "linux")]
fn parse_meminfo(text: &str) -> Option<(u64, u64)> {
    let field = |name: &str| -> Option<u64> {
        let line = text.lines().find(|l| l.starts_with(name))?;
        let kb: u64 = line.split_whitespace().nth(1)?.parse().ok()?;
        Some(kb * 1024)
    };
    Some((field("MemAvailable:")?, field("MemTotal:")?))
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;

    #[test]
    fn reads_meminfo() {
        assert_eq!(
            parse_meminfo("MemTotal:  2048 kB\nMemFree: 1 kB\nMemAvailable: 1024 kB\n"),
            Some((1024 * 1024, 2048 * 1024))
        );
        assert_eq!(parse_meminfo("MemTotal: 1 kB\n"), None);
    }

    #[test]
    fn counts_only_girards_processes_by_session() {
        let process = |pid, session: Option<&str>, memory, girard_child| ProcessInfo {
            pid,
            parent: None,
            name: "claude".into(),
            command: String::new(),
            cwd: None,
            exe: None,
            started: 0,
            memory,
            session: session.map(str::to_string),
            ticket: None,
            girard_child,
        };
        let usage = Usage::of(&[
            process(1, Some("a"), 1 << 20, true),
            process(2, Some("a"), 2 << 20, true),
            process(3, Some("b"), 5 << 20, true),
            process(4, None, 7 << 20, true),
            // Not Girard's: another app, or a session of another Girard.
            process(5, None, 100 << 20, false),
            process(6, Some("c"), 100 << 20, false),
        ]);
        assert_eq!(usage.sessions.len(), 2);
        assert_eq!(usage.other, 7 << 20);
        assert_eq!(usage.largest(1), ["session b 5MB"]);
        assert_eq!(usage.largest(5), ["session b 5MB", "session a 3MB"]);
    }
}
