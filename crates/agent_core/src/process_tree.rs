//! Ending a harness process together with everything it started: shells,
//! dev servers and MCP servers would otherwise be adopted by init and keep
//! running after the session stops.

/// How [`local`] starts a process.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Isolation {
    /// A helper (an MCP probe, a sign-in): runs in Girard's own cgroup.
    Shared,
    /// An agent: gets a systemd scope of its own where it can, see
    /// [`AGENT_MEMORY_HIGH`].
    Agent,
}

/// Prepares `cmd` to run on this computer: in a systemd scope of its own
/// for an [`Isolation::Agent`] (Linux), and in a process group of its own
/// (Unix), which [`kill_tree`] then ends as a whole.
pub fn local(cmd: tokio::process::Command, isolation: Isolation) -> tokio::process::Command {
    #[cfg_attr(not(unix), allow(unused_mut))]
    let mut cmd = match isolation {
        Isolation::Agent => isolate(cmd),
        Isolation::Shared => cmd,
    };
    #[cfg(unix)]
    cmd.process_group(0);
    cmd
}

/// The soft memory limit of each agent's scope: past it the kernel reclaims
/// and throttles the agent rather than letting it starve the computer.
pub const AGENT_MEMORY_HIGH: &str = "8G";

/// The prefix of agent scopes' unit names: `girard-agent-<girard pid>-<id>`.
#[cfg(target_os = "linux")]
const SCOPE_PREFIX: &str = "girard-agent-";

/// Runs `cmd` in a systemd user scope of its own (Linux), so an
/// out-of-memory kill takes that agent and what it started, not Girard
/// with every session. The scope is bound to Girard's own unit when that
/// is a user unit, so a kill of Girard's cgroup ends its agents too.
/// `systemd-run --scope` execs the command in place, so the pid, pipes and
/// process group stay as they were. Returns `cmd` unchanged where systemd's
/// user manager isn't reachable or the program isn't there (which then
/// fails to spawn with its own error).
fn isolate(cmd: tokio::process::Command) -> tokio::process::Command {
    #[cfg(target_os = "linux")]
    {
        let std = cmd.as_std();
        if !scopes_available() || !findable(std) {
            return cmd;
        }
        let unit = format!(
            "{SCOPE_PREFIX}{}-{}",
            std::process::id(),
            uuid::Uuid::new_v4().simple()
        );
        let bound_to = own_user_unit();
        let mut scoped = tokio::process::Command::new("systemd-run");
        scoped.args(scope_args(
            &unit,
            bound_to.as_deref(),
            std.get_program(),
            std.get_args(),
        ));
        if let Some(dir) = std.get_current_dir() {
            scoped.current_dir(dir);
        }
        for (key, value) in std.get_envs() {
            match value {
                Some(value) => scoped.env(key, value),
                None => scoped.env_remove(key),
            };
        }
        tracing::info!("agent runs in {unit}.scope, bound to {bound_to:?}");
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

/// `systemd-run`'s arguments for running `program` with `args` in `unit`,
/// stopped together with `bound_to` when there is one.
#[cfg(target_os = "linux")]
fn scope_args<'a>(
    unit: &str,
    bound_to: Option<&str>,
    program: &'a std::ffi::OsStr,
    args: impl IntoIterator<Item = &'a std::ffi::OsStr>,
) -> Vec<std::ffi::OsString> {
    let mut out: Vec<std::ffi::OsString> = ["--user", "--scope", "--quiet", "--collect"]
        .into_iter()
        .map(Into::into)
        .collect();
    out.push(format!("--unit={unit}").into());
    out.push("-p".into());
    out.push(format!("MemoryHigh={AGENT_MEMORY_HIGH}").into());
    if let Some(parent) = bound_to {
        out.push("-p".into());
        out.push(format!("BindsTo={parent}").into());
    }
    out.push("--".into());
    out.push(program.to_owned());
    out.extend(args.into_iter().map(ToOwned::to_owned));
    out
}

/// The user-manager unit Girard runs in now (it can change: Chromium moves
/// its host into a scope of its own), when the user manager knows it.
/// Binding to a unit it doesn't know would fail the spawn.
#[cfg(target_os = "linux")]
fn own_user_unit() -> Option<String> {
    let cgroup = std::fs::read_to_string("/proc/self/cgroup").ok()?;
    let unit = user_unit(&cgroup)?;
    static LOADED: std::sync::Mutex<Vec<(String, bool)>> = std::sync::Mutex::new(Vec::new());
    let mut loaded = LOADED
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if let Some((_, known)) = loaded.iter().find(|(u, _)| *u == unit) {
        return known.then_some(unit);
    }
    let known = std::process::Command::new("systemctl")
        .args(["--user", "show", "-p", "LoadState", "--value", &unit])
        .stderr(std::process::Stdio::null())
        .output()
        .is_ok_and(|out| String::from_utf8_lossy(&out.stdout).trim() == "loaded");
    loaded.push((unit.clone(), known));
    known.then_some(unit)
}

/// The unit a cgroup v2 path (`/proc/<pid>/cgroup`) belongs to inside the
/// user manager (`…/user@1000.service/app.slice/<unit>`).
#[cfg(target_os = "linux")]
fn user_unit(cgroup: &str) -> Option<String> {
    let path = cgroup.lines().find_map(|line| line.strip_prefix("0::"))?;
    let (_, inside) = path.split_once(".service/").filter(|(manager, _)| {
        manager
            .rsplit('/')
            .next()
            .is_some_and(|m| m.starts_with("user@"))
    })?;
    let unit = inside.rsplit('/').next()?;
    (unit.ends_with(".scope") || unit.ends_with(".service")).then(|| unit.to_string())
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

/// Off the calling thread, ahead of the first agent: checks for systemd
/// scopes, and stops agent scopes left by a Girard that is gone (one that
/// wasn't in a user unit its agents could be bound to).
pub fn warm_up() {
    #[cfg(target_os = "linux")]
    std::thread::spawn(|| {
        if scopes_available() {
            stop_orphaned_scopes();
        }
    });
}

#[cfg(target_os = "linux")]
fn stop_orphaned_scopes() {
    let Ok(out) = std::process::Command::new("systemctl")
        .args(["--user", "list-units", "--plain", "--no-legend", "--all"])
        .arg(format!("{SCOPE_PREFIX}*"))
        .stderr(std::process::Stdio::null())
        .output()
    else {
        return;
    };
    let listing = String::from_utf8_lossy(&out.stdout);
    let orphans: Vec<&str> = listing
        .lines()
        .filter_map(|line| line.split_whitespace().next())
        .filter(|unit| {
            scope_owner(unit)
                .is_some_and(|pid| !std::path::Path::new(&format!("/proc/{pid}")).exists())
        })
        .collect();
    if orphans.is_empty() {
        return;
    }
    tracing::warn!("stopping agent scopes left by an earlier Girard: {orphans:?}");
    let _ = std::process::Command::new("systemctl")
        .args(["--user", "stop"])
        .args(&orphans)
        .stderr(std::process::Stdio::null())
        .status();
}

/// The pid of the Girard that started the agent scope `unit`.
#[cfg(target_os = "linux")]
fn scope_owner(unit: &str) -> Option<u32> {
    let rest = unit.strip_prefix(SCOPE_PREFIX)?.strip_suffix(".scope")?;
    rest.split_once('-')?.0.parse().ok()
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
            libc::kill(raw, libc::SIGKILL);
        }
        kill_leftovers(pid, &tree);
    }
    #[cfg(not(unix))]
    let _ = pid;
}

/// How long a harness gets to end by itself once its input is closed,
/// before it is asked to with SIGTERM.
pub const END_OF_INPUT_GRACE: std::time::Duration = std::time::Duration::from_secs(3);
/// How long a harness asked to end with SIGTERM gets before it is killed.
pub const TERMINATE_GRACE: std::time::Duration = std::time::Duration::from_secs(2);
/// How long quitting waits for harnesses to end: the longest a harness can
/// take with both graces, and a moment more.
pub const QUIT_GRACE: std::time::Duration =
    std::time::Duration::from_secs(END_OF_INPUT_GRACE.as_secs() + TERMINATE_GRACE.as_secs() + 1);

/// The harness processes running on this computer, ended or not: what
/// quitting waits for ([`end_all`]).
static LIVE: std::sync::Mutex<Vec<u32>> = std::sync::Mutex::new(Vec::new());

/// Counts `pid` as a running harness until [`untrack`].
pub fn track(pid: u32) {
    LIVE.lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .push(pid);
}

/// `pid` was reaped (and what it left was killed).
pub fn untrack(pid: u32) {
    let mut live = LIVE
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if let Some(ix) = live.iter().position(|p| *p == pid) {
        live.swap_remove(ix);
    }
}

/// For quitting, once every harness was asked to end: waits up to `grace`
/// for the [`track`]ed ones, those still ending included, then kills what
/// is left of each, the processes they started too. Blocks.
pub fn end_all(grace: std::time::Duration) {
    let pids = LIVE
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone();
    let trees: Vec<Vec<u32>> = pids.iter().map(|p| descendants(*p)).collect();
    wait_or_kill(&pids, grace);
    for (pid, tree) in pids.iter().zip(&trees) {
        kill_leftovers(*pid, tree);
    }
}

/// Ends `child` (pid `pid`) the way [`kill_tree`] does, but asks first:
/// SIGTERM to the process alone, then the group and its tree are SIGKILLed
/// after `grace` if it is still there. A harness killed outright can lose
/// what it was writing, such as a sign-in it was refreshing. Callers that
/// can close the process's stdin should do so first and wait a moment:
/// most harnesses end by themselves at end of input.
pub async fn terminate_tree(
    pid: Option<u32>,
    child: &mut tokio::process::Child,
    grace: std::time::Duration,
) -> std::io::Result<std::process::ExitStatus> {
    // Only while it hasn't been reaped: the pid could be reused.
    let Some(pid) = pid.filter(|_| matches!(child.try_wait(), Ok(None))) else {
        let _ = child.start_kill();
        return child.wait().await;
    };
    #[cfg(unix)]
    {
        let tree = descendants(pid);
        ask_to_end(pid);
        if let Ok(status) = tokio::time::timeout(grace, child.wait()).await {
            // What it started may outlive it; the group and the tree read
            // before it ended go too.
            kill_leftovers(pid, &tree);
            return status;
        }
        kill_leftovers(pid, &tree);
    }
    #[cfg(not(unix))]
    let _ = (pid, grace);
    let _ = child.start_kill();
    child.wait().await
}

/// Asks process `pid` to end (SIGTERM). Does nothing outside Unix.
pub fn ask_to_end(pid: u32) {
    #[cfg(unix)]
    if let Ok(raw) = i32::try_from(pid) {
        // SAFETY: kill(2) takes no pointers.
        unsafe {
            libc::kill(raw, libc::SIGTERM);
        }
    }
    #[cfg(not(unix))]
    let _ = pid;
}

/// Waits up to `grace` for each of `pids` to end, then [`kill_tree`]s the
/// ones still running. Blocks: for quitting, once the processes were asked
/// to end.
pub fn wait_or_kill(pids: &[u32], grace: std::time::Duration) {
    let start = std::time::Instant::now();
    while pids.iter().any(|p| running(*p)) && start.elapsed() < grace {
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    for pid in pids.iter().copied().filter(|p| running(*p)) {
        kill_tree(pid);
    }
}

/// Whether `pid` is still a running process (not gone, nor a zombie).
pub fn running(pid: u32) -> bool {
    #[cfg(unix)]
    {
        let Ok(raw) = i32::try_from(pid) else {
            return false;
        };
        // SAFETY: signal 0 only checks the pid.
        let exists = unsafe { libc::kill(raw, 0) } == 0;
        exists && !zombie(pid)
    }
    #[cfg(not(unix))]
    {
        let _ = pid;
        false
    }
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

#[cfg(all(unix, not(target_os = "linux")))]
fn zombie(_pid: u32) -> bool {
    false
}

/// SIGKILLs the process group `pid` led and each of `tree` (read with
/// [`descendants`] while `pid` still ran): what a process that ended by
/// itself left running. Does nothing outside Unix.
#[cfg(not(unix))]
pub fn kill_leftovers(_pid: u32, _tree: &[u32]) {}

/// SIGKILLs the process group `pid` led and each of `tree` (read with
/// [`descendants`] while `pid` still ran): what a process that ended by
/// itself left running. Does nothing outside Unix.
#[cfg(unix)]
pub fn kill_leftovers(pid: u32, tree: &[u32]) {
    let Ok(raw) = i32::try_from(pid) else {
        return;
    };
    // SAFETY: kill(2) takes no pointers.
    unsafe {
        libc::kill(-raw, libc::SIGKILL);
    }
    for child in tree.iter().rev() {
        if let Ok(child) = i32::try_from(*child) {
            // SAFETY: as above.
            unsafe {
                libc::kill(child, libc::SIGKILL);
            }
        }
    }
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
        running(pid)
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn scope_args_run_the_command_with_a_memory_cap() {
        use std::ffi::OsStr;
        let args = scope_args(
            "girard-agent-7-1",
            Some("app-girard.scope"),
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
                "--unit=girard-agent-7-1",
                "-p",
                "MemoryHigh=8G",
                "-p",
                "BindsTo=app-girard.scope",
                "--",
                "claude",
                "--verbose",
                "-p"
            ]
        );
        let unbound = scope_args("u", None, OsStr::new("claude"), []);
        assert!(
            !unbound
                .iter()
                .any(|a| a.to_string_lossy().starts_with("BindsTo"))
        );
        assert_eq!(scope_owner("girard-agent-1234-abcdef.scope"), Some(1234));
        assert_eq!(scope_owner("girard-agent-abcdef.scope"), None);
        assert_eq!(scope_owner("other.scope"), None);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn finds_girards_unit_in_the_user_manager() {
        assert_eq!(
            user_unit(
                "0::/user.slice/user-1000.slice/user@1000.service/app.slice/app-org.chromium.Chromium-42.scope\n"
            )
            .as_deref(),
            Some("app-org.chromium.Chromium-42.scope")
        );
        // A login session belongs to the system manager.
        assert_eq!(
            user_unit("0::/user.slice/user-1000.slice/session-2.scope\n"),
            None
        );
        assert_eq!(user_unit("0::/system.slice/docker.service\n"), None);
        assert_eq!(user_unit("0::/\n"), None);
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

    async fn tree_of(child: &tokio::process::Child, at_least: usize) -> Vec<u32> {
        let pid = child.id().unwrap();
        let start = Instant::now();
        loop {
            let tree = descendants(pid);
            if tree.len() >= at_least || start.elapsed() > Duration::from_secs(5) {
                return tree;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    #[tokio::test]
    async fn terminating_lets_a_process_exit_by_itself() {
        let mut cmd = tokio::process::Command::new("sh");
        cmd.args(["-c", "trap 'exit 7' TERM; sleep 300 & wait"]);
        cmd.process_group(0);
        let mut child = cmd.spawn().unwrap();
        let pid = child.id();
        let tree = tree_of(&child, 1).await;
        assert_eq!(tree.len(), 1, "{tree:?}");
        let start = Instant::now();
        let status = terminate_tree(pid, &mut child, Duration::from_secs(10))
            .await
            .unwrap();
        assert_eq!(status.code(), Some(7));
        assert!(start.elapsed() < Duration::from_secs(5));
        let start = Instant::now();
        while tree.iter().any(|p| alive(*p)) && start.elapsed() < Duration::from_secs(5) {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert!(!tree.iter().any(|p| alive(*p)), "{tree:?} still running");
    }

    #[tokio::test]
    async fn terminating_kills_a_process_that_ignores_it() {
        let mut cmd = tokio::process::Command::new("sh");
        cmd.args(["-c", "trap '' TERM; sleep 300 & wait"]);
        cmd.process_group(0);
        let mut child = cmd.spawn().unwrap();
        let pid = child.id();
        let tree = tree_of(&child, 1).await;
        let status = terminate_tree(pid, &mut child, Duration::from_millis(300))
            .await
            .unwrap();
        assert_eq!(exit_signal(&status), Some(libc::SIGKILL));
        let start = Instant::now();
        while tree.iter().any(|p| alive(*p)) && start.elapsed() < Duration::from_secs(5) {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert!(!tree.iter().any(|p| alive(*p)), "{tree:?} still running");
    }
}
