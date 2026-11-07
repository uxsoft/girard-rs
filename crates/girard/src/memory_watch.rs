//! Logs Girard's memory, and the agents using the most, every few minutes
//! (Linux). When the computer runs short the log names the sessions to
//! blame, so a run the system ended for memory can be explained afterwards.

#[cfg(target_os = "linux")]
const INTERVAL: std::time::Duration = std::time::Duration::from_secs(5 * 60);
/// Below this share of memory available, the biggest agents are named.
#[cfg(target_os = "linux")]
const LOW_AVAILABLE_PERCENT: u64 = 10;

/// Starts the watch on the IO runtime.
pub fn start() {
    #[cfg(target_os = "linux")]
    crate::runtime::rt().spawn(async {
        loop {
            tokio::time::sleep(INTERVAL).await;
            if let Err(err) = tokio::task::spawn_blocking(report).await {
                tracing::warn!("memory watch failed: {err}");
            }
        }
    });
}

#[cfg(target_os = "linux")]
fn report() {
    let own = std::process::id();
    let agents: Vec<Tree> = linux::children(own)
        .into_iter()
        .map(|pid| Tree {
            pid,
            rss: linux::tree_rss(pid),
            label: linux::label(pid),
        })
        .collect();
    let total = linux::rss(own).unwrap_or(0) + agents.iter().map(|a| a.rss).sum::<u64>();
    let Some((available, all)) = linux::meminfo() else {
        tracing::info!("memory: girard tree {}MB", total >> 20);
        return;
    };
    tracing::info!(
        "memory: girard tree {}MB across {} agent processes; {}MB of {}MB available",
        total >> 20,
        agents.len(),
        available >> 20,
        all >> 20
    );
    if available.saturating_mul(100) < all.saturating_mul(LOW_AVAILABLE_PERCENT) {
        tracing::warn!(
            "memory is low; largest agents: {}",
            largest(agents, 3).join(", ")
        );
    }
}

#[cfg(target_os = "linux")]
struct Tree {
    pid: u32,
    rss: u64,
    label: String,
}

/// The `count` largest of `trees`, described for the log.
#[cfg(target_os = "linux")]
fn largest(mut trees: Vec<Tree>, count: usize) -> Vec<String> {
    trees.sort_by_key(|t| std::cmp::Reverse(t.rss));
    trees
        .into_iter()
        .take(count)
        .map(|t| format!("{} (pid {}) {}MB", t.label, t.pid, t.rss >> 20))
        .collect()
}

#[cfg(target_os = "linux")]
mod linux {
    /// The processes `pid` started directly.
    pub fn children(pid: u32) -> Vec<u32> {
        let Ok(tasks) = std::fs::read_dir(format!("/proc/{pid}/task")) else {
            return Vec::new();
        };
        tasks
            .flatten()
            .filter_map(|task| std::fs::read_to_string(task.path().join("children")).ok())
            .flat_map(|list| {
                list.split_whitespace()
                    .filter_map(|p| p.parse().ok())
                    .collect::<Vec<u32>>()
            })
            .collect()
    }

    pub fn rss(pid: u32) -> Option<u64> {
        let statm = std::fs::read_to_string(format!("/proc/{pid}/statm")).ok()?;
        let pages: u64 = statm.split(' ').nth(1)?.parse().ok()?;
        // SAFETY: sysconf only reads a constant.
        let page = unsafe { libc::sysconf(libc::_SC_PAGESIZE) };
        Some(pages * page.max(0) as u64)
    }

    /// The resident memory of `pid` and everything it started.
    pub fn tree_rss(pid: u32) -> u64 {
        std::iter::once(pid)
            .chain(agent_core::process_tree::descendants(pid))
            .filter_map(rss)
            .sum()
    }

    /// The process's name, and the session it runs for when it says.
    pub fn label(pid: u32) -> String {
        let name = std::fs::read_to_string(format!("/proc/{pid}/comm"))
            .map(|n| n.trim().to_string())
            .unwrap_or_else(|_| "?".into());
        let session = std::fs::read(format!("/proc/{pid}/environ"))
            .ok()
            .and_then(|env| session_id(&env));
        match session {
            Some(session) => format!("{name} session {session}"),
            None => name,
        }
    }

    /// `GIRARD_SESSION_ID` in a `/proc/<pid>/environ` block.
    pub fn session_id(environ: &[u8]) -> Option<String> {
        environ
            .split(|b| *b == 0)
            .find_map(|var| var.strip_prefix(b"GIRARD_SESSION_ID="))
            .map(|id| String::from_utf8_lossy(id).into_owned())
    }

    /// Available and total memory, in bytes.
    pub fn meminfo() -> Option<(u64, u64)> {
        parse_meminfo(&std::fs::read_to_string("/proc/meminfo").ok()?)
    }

    pub fn parse_meminfo(text: &str) -> Option<(u64, u64)> {
        let field = |name: &str| -> Option<u64> {
            let line = text.lines().find(|l| l.starts_with(name))?;
            let kb: u64 = line.split_whitespace().nth(1)?.parse().ok()?;
            Some(kb * 1024)
        };
        Some((field("MemAvailable:")?, field("MemTotal:")?))
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;

    #[test]
    fn reads_meminfo_and_session_ids() {
        assert_eq!(
            linux::parse_meminfo("MemTotal:  2048 kB\nMemFree: 1 kB\nMemAvailable: 1024 kB\n"),
            Some((1024 * 1024, 2048 * 1024))
        );
        assert_eq!(linux::parse_meminfo("MemTotal: 1 kB\n"), None);
        assert_eq!(
            linux::session_id(b"PATH=/bin\0GIRARD_SESSION_ID=abc\0X=1\0").as_deref(),
            Some("abc")
        );
        assert_eq!(linux::session_id(b"PATH=/bin\0"), None);
        let tree = |pid, rss| Tree {
            pid,
            rss,
            label: "claude".into(),
        };
        assert_eq!(
            largest(
                vec![tree(1, 1 << 20), tree(2, 3 << 20), tree(3, 2 << 20)],
                2
            ),
            ["claude (pid 2) 3MB", "claude (pid 3) 2MB"]
        );
        assert!(linux::tree_rss(std::process::id()) > 0);
    }
}
