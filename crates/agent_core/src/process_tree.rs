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

/// The soft memory limit of each agent's scope: past it the kernel reclaims
/// and throttles the agent rather than letting it starve the computer.
pub const AGENT_MEMORY_HIGH: &str = "8G";

/// Runs `cmd` in a systemd user scope of its own (Linux), so an
/// out-of-memory kill takes that agent and what it started, not Girard
/// with every session. `systemd-run --scope` execs the command in place,
/// so the pid, pipes and process group stay as they were. Returns `cmd`
/// unchanged where systemd's user manager isn't reachable.
pub fn isolate(cmd: tokio::process::Command) -> tokio::process::Command {
    #[cfg(target_os = "linux")]
    {
        let std = cmd.as_std();
        // A program that isn't there fails to spawn with its own error.
        if !scopes_available() || !findable(std) {
            return cmd;
        }
        let unit = format!("girard-agent-{}", uuid::Uuid::new_v4().simple());
        let mut scoped = tokio::process::Command::new("systemd-run");
        scoped.args(scope_args(&unit, std.get_program(), std.get_args()));
        if let Some(dir) = std.get_current_dir() {
            scoped.current_dir(dir);
        }
        for (key, value) in std.get_envs() {
            match value {
                Some(value) => scoped.env(key, value),
                None => scoped.env_remove(key),
            };
        }
        tracing::info!("agent runs in systemd scope {unit}.scope");
        scoped
    }
    #[cfg(not(target_os = "linux"))]
    cmd
}

/// Whether `cmd`'s program exists, on its `PATH` when it is a bare name.
#[cfg(target_os = "linux")]
fn findable(cmd: &std::process::Command) -> bool {
    use std::os::unix::fs::PermissionsExt as _;
    let executable = |path: &std::path::Path| {
        std::fs::metadata(path).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
    };
    let program = std::path::Path::new(cmd.get_program());
    if program.components().count() > 1 {
        let path = match cmd.get_current_dir() {
            Some(dir) if program.is_relative() => dir.join(program),
            _ => program.to_path_buf(),
        };
        return executable(&path);
    }
    let path = cmd
        .get_envs()
        .find(|(key, _)| *key == "PATH")
        .map(|(_, value)| value.map(ToOwned::to_owned))
        .unwrap_or_else(|| std::env::var_os("PATH"));
    path.is_some_and(|path| std::env::split_paths(&path).any(|dir| executable(&dir.join(program))))
}

/// `systemd-run`'s arguments for running `program` with `args` in `unit`.
#[cfg(target_os = "linux")]
fn scope_args<'a>(
    unit: &str,
    program: &'a std::ffi::OsStr,
    args: impl IntoIterator<Item = &'a std::ffi::OsStr>,
) -> Vec<std::ffi::OsString> {
    let mut out: Vec<std::ffi::OsString> = [
        "--user",
        "--scope",
        "--quiet",
        "--collect",
        &format!("--unit={unit}"),
        "-p",
        &format!("MemoryHigh={AGENT_MEMORY_HIGH}"),
        "--",
    ]
    .into_iter()
    .map(Into::into)
    .collect();
    out.push(program.to_owned());
    out.extend(args.into_iter().map(ToOwned::to_owned));
    out
}

/// Whether `systemd-run --user --scope` works here; checked once by running
/// `true` in a scope. Call [`warm_up`] early so no spawn waits for it.
#[cfg(target_os = "linux")]
fn scopes_available() -> bool {
    static AVAILABLE: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *AVAILABLE.get_or_init(|| {
        let ok = std::process::Command::new("systemd-run")
            .args(["--user", "--scope", "--quiet", "--collect", "true"])
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .is_ok_and(|s| s.success());
        if !ok {
            tracing::info!("systemd user scopes unavailable; agents share Girard's cgroup");
        }
        ok
    })
}

/// Checks for systemd scopes off the calling thread, ahead of the first
/// agent.
pub fn warm_up() {
    #[cfg(target_os = "linux")]
    std::thread::spawn(scopes_available);
}

/// The signal that ended a process, if one did (Unix).
pub fn exit_signal(status: &std::process::ExitStatus) -> Option<i32> {
    #[cfg(unix)]
    {
        std::os::unix::process::ExitStatusExt::signal(status)
    }
    #[cfg(not(unix))]
    {
        let _ = status;
        None
    }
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

    #[cfg(target_os = "linux")]
    #[test]
    fn scope_args_run_the_command_with_a_memory_cap() {
        use std::ffi::OsStr;
        let args = scope_args(
            "girard-agent-1",
            OsStr::new("claude"),
            [OsStr::new("--verbose"), OsStr::new("-p")],
        );
        assert_eq!(
            args,
            [
                "--user",
                "--scope",
                "--quiet",
                "--collect",
                "--unit=girard-agent-1",
                "-p",
                "MemoryHigh=8G",
                "--",
                "claude",
                "--verbose",
                "-p"
            ]
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn only_programs_that_exist_are_scoped() {
        let mut cmd = std::process::Command::new("sh");
        assert!(findable(&cmd));
        cmd.env("PATH", "/nonexistent");
        assert!(!findable(&cmd));
        assert!(findable(&std::process::Command::new("/bin/sh")));
        assert!(!findable(&std::process::Command::new(
            "girard-no-such-command"
        )));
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
