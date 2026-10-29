//! Ending a harness process together with everything it started: shells,
//! dev servers and MCP servers would otherwise be adopted by init and keep
//! running after the session stops.

/// Puts `cmd` in a process group of its own (Unix), which [`kill_tree`]
/// then ends as a whole.
pub fn own_group(cmd: &mut tokio::process::Command) {
    #[cfg(unix)]
    cmd.process_group(0);
    #[cfg(not(unix))]
    let _ = cmd;
}

/// SIGKILLs the process group led by `pid`, then every descendant of `pid`
/// that left it (a `setsid` daemon, say), deepest first. The tree is read
/// before anything is killed, so adopted children are still found. Cheap
/// enough for the UI thread: it reads only `pid`'s own subtree. Does
/// nothing outside Unix.
pub fn kill_tree(pid: u32) {
    #[cfg(unix)]
    {
        let tree = descendants(pid);
        let Ok(raw) = i32::try_from(pid) else {
            return;
        };
        // SAFETY: kill(2) takes no pointers.
        unsafe {
            libc::kill(-raw, libc::SIGKILL);
            libc::kill(raw, libc::SIGKILL);
        }
        for child in tree.into_iter().rev() {
            if let Ok(child) = i32::try_from(child) {
                // SAFETY: as above.
                unsafe {
                    libc::kill(child, libc::SIGKILL);
                }
            }
        }
    }
    #[cfg(not(unix))]
    let _ = pid;
}

/// The processes `pid` started, and theirs in turn, parents before their
/// children.
pub fn descendants(pid: u32) -> Vec<u32> {
    let mut found = Vec::new();
    let mut next = vec![pid];
    while let Some(parent) = next.pop() {
        for child in children(parent) {
            // A pid seen twice would mean the table changed under us.
            if child != pid && !found.contains(&child) {
                found.push(child);
                next.push(child);
            }
        }
    }
    found
}

#[cfg(target_os = "linux")]
fn children(pid: u32) -> Vec<u32> {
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

#[cfg(target_os = "macos")]
fn children(pid: u32) -> Vec<u32> {
    let Ok(pid) = i32::try_from(pid) else {
        return Vec::new();
    };
    let mut pids = vec![0i32; 256];
    loop {
        let bytes = i32::try_from(pids.len() * std::mem::size_of::<i32>()).unwrap_or(i32::MAX);
        // SAFETY: the buffer holds `bytes` bytes.
        let n = unsafe { libc::proc_listchildpids(pid, pids.as_mut_ptr().cast(), bytes) };
        let Ok(n) = usize::try_from(n) else {
            return Vec::new();
        };
        // proc_listchildpids counts pids, and fills at most the buffer.
        if n < pids.len() {
            return pids[..n]
                .iter()
                .filter_map(|p| u32::try_from(*p).ok())
                .collect();
        }
        pids.resize(pids.len() * 2, 0);
    }
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
fn children(_pid: u32) -> Vec<u32> {
    Vec::new()
}

#[cfg(all(test, any(target_os = "linux", target_os = "macos")))]
mod tests {
    use std::time::{Duration, Instant};

    use super::*;

    fn alive(pid: u32) -> bool {
        // SAFETY: signal 0 only checks the pid.
        let exists = unsafe { libc::kill(pid as i32, 0) } == 0;
        exists && !zombie(pid)
    }

    #[cfg(target_os = "linux")]
    fn zombie(pid: u32) -> bool {
        std::fs::read_to_string(format!("/proc/{pid}/stat"))
            .map(|stat| {
                stat.rsplit(')')
                    .next()
                    .unwrap_or("")
                    .trim_start()
                    .starts_with('Z')
            })
            .unwrap_or(true)
    }

    #[cfg(target_os = "macos")]
    fn zombie(_pid: u32) -> bool {
        false
    }

    #[tokio::test]
    async fn kills_the_children_a_process_started() {
        let mut cmd = tokio::process::Command::new("sh");
        // Left in the test's own group, so only walking the tree finds the
        // grandchild, as it would a daemon that left the group.
        cmd.args(["-c", "sleep 300 & sh -c 'sleep 300 & wait' & wait"]);
        let mut child = cmd.spawn().unwrap();
        let pid = child.id().unwrap();
        let start = Instant::now();
        let tree = loop {
            let tree = descendants(pid);
            if tree.len() >= 3 || start.elapsed() > Duration::from_secs(5) {
                break tree;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        };
        assert_eq!(tree.len(), 3, "{tree:?}");

        kill_tree(pid);
        child.wait().await.unwrap();
        let start = Instant::now();
        while tree.iter().any(|p| alive(*p)) && start.elapsed() < Duration::from_secs(5) {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert!(!tree.iter().any(|p| alive(*p)), "{tree:?} still running");
    }
}
