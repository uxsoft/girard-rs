//! The processes a project's tickets and sessions have running, for the
//! canvas's Processes tool and the check before a worktree is removed.
//!
//! A harness passes [`SESSION_VAR`] down to everything it starts, and
//! worktree scripts get [`TICKET_VAR`], so those are found wherever they
//! run; anything else counts when its working directory is in the project
//! or a ticket's worktree. A tagged process no longer below this Girard
//! (its harness was killed, or an earlier Girard started it) is an orphan.
//! Processes in containers are left out: their sandbox ends them.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, Signal, System, UpdateKind};

/// Names the session whose harness or launch terminal started a process.
pub const SESSION_VAR: &str = "GIRARD_SESSION_ID";
/// Names the ticket whose worktree script started a process.
pub const TICKET_VAR: &str = "GIRARD_TICKET_ID";

/// How long [`kill`] gives processes to exit after SIGTERM.
const TERM_GRACE: Duration = Duration::from_secs(3);

#[derive(Clone, Debug, PartialEq)]
pub struct ProcessInfo {
    pub pid: u32,
    pub parent: Option<u32>,
    pub name: String,
    pub command: String,
    pub cwd: Option<PathBuf>,
    pub exe: Option<PathBuf>,
    /// Seconds since the Unix epoch; with the pid, tells a reused pid apart.
    pub started: u64,
    /// Resident memory in bytes.
    pub memory: u64,
    /// Percent of the whole computer's CPU since the previous scan; 0 on
    /// the first, and from a scanner that doesn't measure CPU.
    pub cpu: f32,
    pub session: Option<String>,
    pub ticket: Option<String>,
    /// Whether it descends from this Girard: a harness, terminal or script
    /// that still runs started it.
    pub girard_child: bool,
}

impl ProcessInfo {
    fn tagged(&self) -> bool {
        self.session.is_some() || self.ticket.is_some()
    }

    fn within(&self, dir: &Path) -> bool {
        [&self.cwd, &self.exe]
            .into_iter()
            .flatten()
            .any(|path| path.starts_with(dir))
    }
}

/// Reads the process table, keeping what it learned between scans.
pub struct Scanner {
    /// None where the process table can't be read at all.
    system: Option<System>,
    /// The user namespace Girard runs in; processes in another are in a
    /// container (Linux).
    user_ns: Option<PathBuf>,
    /// Whether scans measure each process's CPU.
    cpu: bool,
}

impl Default for Scanner {
    fn default() -> Self {
        Self {
            system: System::new().ok(),
            user_ns: user_namespace(std::process::id()),
            cpu: false,
        }
    }
}

impl Scanner {
    /// A scanner whose scans also measure each process's CPU, since the
    /// previous scan.
    pub fn with_cpu() -> Self {
        Self {
            cpu: true,
            ..Self::default()
        }
    }

    /// The current user's processes, without Girard and its own helpers
    /// (the browser's) or anything in a container. Blocking.
    pub fn scan(&mut self) -> Vec<ProcessInfo> {
        let kind = ProcessRefreshKind::nothing()
            .with_cmd(UpdateKind::OnlyIfNotSet)
            .with_environ(UpdateKind::OnlyIfNotSet)
            .with_exe(UpdateKind::OnlyIfNotSet)
            .with_user(UpdateKind::OnlyIfNotSet)
            .with_cwd(UpdateKind::Always)
            .with_memory();
        let kind = if self.cpu { kind.with_cpu() } else { kind };
        // A process's CPU is a share of one core.
        let cores = if self.cpu { self.cores() as f32 } else { 1. };
        let Some(system) = self.system.as_mut() else {
            return Vec::new();
        };
        system.refresh_processes_specifics(ProcessesToUpdate::All, true, kind);
        let me = Pid::from_u32(std::process::id());
        let processes = system.processes();
        let user = processes.get(&me).and_then(|p| p.user_id()).cloned();
        let own_exe = std::env::current_exe().ok();
        let below_me = |pid: Pid| {
            let mut next = processes.get(&pid).and_then(|p| p.parent());
            // Bounded: a parent loop in a changing table must not hang.
            for _ in 0..256 {
                match next {
                    Some(parent) if parent == me => return true,
                    Some(parent) => next = processes.get(&parent).and_then(|p| p.parent()),
                    None => return false,
                }
            }
            false
        };
        processes
            .values()
            .filter(|p| p.pid() != me && p.thread_kind().is_none())
            .filter(|p| user.is_none() || p.user_id() == user.as_ref())
            .filter_map(|p| {
                let girard_child = below_me(p.pid());
                // The browser's helpers are Girard's executable again.
                if girard_child && own_exe.is_some() && p.exe() == own_exe.as_deref() {
                    return None;
                }
                let pid = p.pid().as_u32();
                if self.user_ns.is_some() && user_namespace(pid) != self.user_ns {
                    return None;
                }
                let command = p
                    .cmd()
                    .iter()
                    .map(|arg| arg.to_string_lossy())
                    .collect::<Vec<_>>()
                    .join(" ");
                Some(ProcessInfo {
                    pid,
                    parent: p.parent().map(Pid::as_u32),
                    name: p.name().to_string_lossy().into_owned(),
                    command,
                    cwd: p.cwd().map(live_path),
                    exe: p.exe().map(live_path),
                    started: p.start_time(),
                    memory: p.memory(),
                    cpu: p.cpu_usage() / cores,
                    session: env_var(p, SESSION_VAR),
                    ticket: env_var(p, TICKET_VAR),
                    girard_child,
                })
            })
            .collect()
    }

    /// The computer's CPU and memory in use. Blocking. Its CPU, like each
    /// process's, is measured since the previous refresh (a scan with CPU
    /// counts), so the first reads 0.
    pub fn machine(&mut self) -> Machine {
        let cores = self.cores();
        let Some(system) = self.system.as_mut() else {
            return Machine {
                cores,
                ..Machine::default()
            };
        };
        system.refresh_cpu_usage();
        system.refresh_memory();
        Machine {
            cpu: system.global_cpu_usage(),
            memory_used: system.used_memory(),
            memory_total: system.total_memory(),
            cores,
        }
    }

    /// The logical cores, which process CPU percentages are shares of.
    fn cores(&mut self) -> usize {
        let Some(system) = self.system.as_mut() else {
            return 1;
        };
        if system.cpus().is_empty() {
            system.refresh_cpu_usage();
        }
        system.cpus().len().max(1)
    }
}

/// What `process`'s environment sets `name` to; none when that is empty.
fn env_var(process: &sysinfo::Process, name: &str) -> Option<String> {
    process.environ().iter().find_map(|entry| {
        let value = entry.to_str()?.strip_prefix(name)?.strip_prefix('=')?;
        Some(value.to_string()).filter(|v| !v.is_empty())
    })
}

/// The whole computer's use, as [`Scanner::machine`] reads it.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Machine {
    /// Percent of all cores.
    pub cpu: f32,
    pub memory_used: u64,
    pub memory_total: u64,
    pub cores: usize,
}

/// What a session's processes use together.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Usage {
    /// Percent of the whole computer's CPU.
    pub cpu: f32,
    /// Resident memory in bytes.
    pub memory: u64,
}

impl std::ops::AddAssign for Usage {
    fn add_assign(&mut self, other: Self) {
        self.cpu += other.cpu;
        self.memory += other.memory;
    }
}

/// The use of `processes` by the session their environment names, wherever
/// they run: a daemon a harness started keeps the tag after it detaches.
pub fn usage_by_session(processes: &[ProcessInfo]) -> HashMap<String, Usage> {
    let mut usage = HashMap::<String, Usage>::new();
    for p in processes {
        if let Some(session) = &p.session {
            *usage.entry(session.clone()).or_default() += Usage {
                cpu: p.cpu,
                memory: p.memory,
            };
        }
    }
    usage
}

/// `path` without the " (deleted)" Linux adds once a directory is removed.
fn live_path(path: &Path) -> PathBuf {
    path.to_str()
        .and_then(|p| p.strip_suffix(" (deleted)"))
        .map(PathBuf::from)
        .unwrap_or_else(|| path.to_path_buf())
}

#[cfg(target_os = "linux")]
fn user_namespace(pid: u32) -> Option<PathBuf> {
    std::fs::read_link(format!("/proc/{pid}/ns/user")).ok()
}

#[cfg(not(target_os = "linux"))]
fn user_namespace(_pid: u32) -> Option<PathBuf> {
    None
}

/// The processes running in `dir` or from a program in it. Blocking.
pub fn in_dir(dir: &Path) -> Vec<ProcessInfo> {
    let mut found = Scanner::default().scan();
    found.retain(|p| p.within(dir));
    found
}

/// What `session` started, wherever it runs, and whatever runs in `dir`.
/// Blocking.
pub fn of_session(session: &str, dir: &Path) -> Vec<ProcessInfo> {
    let mut found = Scanner::default().scan();
    found.retain(|p| p.session.as_deref() == Some(session) || p.within(dir));
    found
}

/// A process to end, with its start time so a reused pid is left alone.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Target {
    pub pid: u32,
    pub started: u64,
}

impl From<&ProcessInfo> for Target {
    fn from(p: &ProcessInfo) -> Self {
        Self {
            pid: p.pid,
            started: p.started,
        }
    }
}

/// What session `session` launched on `port`, by the environment a launch
/// passes down: not what else runs in its terminal. Blocking.
pub fn launched(session: &str, port: u16) -> Vec<Target> {
    let mut scanner = Scanner::default();
    let mut found = scanner.scan();
    let port = port.to_string();
    found.retain(|p| {
        p.session.as_deref() == Some(session)
            && scanner
                .system
                .as_ref()
                .and_then(|system| system.process(Pid::from_u32(p.pid)))
                .and_then(|p| env_var(p, "PORT"))
                .as_ref()
                == Some(&port)
    });
    found.iter().map(Into::into).collect()
}

/// Whether one of `targets` is in process group `group`.
pub fn any_in_group(targets: &[Target], group: u32) -> bool {
    #[cfg(unix)]
    return targets.iter().any(|target| {
        // SAFETY: only asks the kernel about a pid.
        let found = unsafe { libc::getpgid(target.pid as libc::pid_t) };
        u32::try_from(found) == Ok(group)
    });
    #[cfg(not(unix))]
    {
        let _ = (targets, group);
        false
    }
}

/// Ends `targets` and everything they started: SIGTERM first, children
/// before their parents, then SIGKILL for whatever is still running after
/// [`TERM_GRACE`]. Blocking.
pub fn kill(targets: &[Target]) {
    let Ok(mut system) = System::new() else {
        return;
    };
    system.refresh_processes_specifics(ProcessesToUpdate::All, true, ProcessRefreshKind::nothing());
    let mut children: HashMap<Pid, Vec<Pid>> = HashMap::new();
    for process in system.processes().values() {
        if let Some(parent) = process.parent() {
            children.entry(parent).or_default().push(process.pid());
        }
    }
    let mut doomed: Vec<(Pid, u64)> = Vec::new();
    let mut seen = HashSet::new();
    for target in targets {
        let pid = Pid::from_u32(target.pid);
        if system
            .process(pid)
            .is_none_or(|p| p.start_time() != target.started)
        {
            continue;
        }
        let mut next = vec![pid];
        while let Some(pid) = next.pop() {
            if !seen.insert(pid) {
                continue;
            }
            if let Some(process) = system.process(pid) {
                doomed.push((pid, process.start_time()));
            }
            next.extend(children.get(&pid).into_iter().flatten().copied());
        }
    }
    // Parents were found before their children.
    for (pid, _) in doomed.iter().rev() {
        if let Some(process) = system.process(*pid)
            && process.kill_with(Signal::Term).is_none()
        {
            process.kill();
        }
    }
    let deadline = Instant::now() + TERM_GRACE;
    loop {
        let pids: Vec<Pid> = doomed.iter().map(|(pid, _)| *pid).collect();
        system.refresh_processes_specifics(
            ProcessesToUpdate::Some(&pids),
            true,
            ProcessRefreshKind::nothing(),
        );
        doomed.retain(|(pid, started)| {
            system
                .process(*pid)
                .is_some_and(|p| p.start_time() == *started && !is_zombie(p))
        });
        if doomed.is_empty() {
            return;
        }
        if Instant::now() >= deadline {
            break;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    for (pid, _) in doomed {
        if let Some(process) = system.process(pid) {
            process.kill();
        }
    }
}

fn is_zombie(process: &sysinfo::Process) -> bool {
    matches!(process.status(), sysinfo::ProcessStatus::Zombie)
}

/// What a scope's processes are grouped by: its tickets and sessions.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ProcessContext {
    /// The project's folder, or a session's outside a project.
    pub folder: Option<PathBuf>,
    /// Where the project's ticket worktrees are made.
    pub worktrees_root: Option<PathBuf>,
    pub tickets: Vec<TicketRef>,
    /// The scope's sessions that don't belong to a ticket.
    pub sessions: Vec<SessionRef>,
    /// Sessions of the scope's tickets, with their harness and sandbox.
    pub ticket_sessions: Vec<SessionRef>,
    /// Every session and ticket that still exists, in any scope: their
    /// tags are no sign of an orphan.
    pub live_sessions: HashSet<String>,
    pub live_tickets: HashSet<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct TicketRef {
    pub id: String,
    pub title: String,
    pub worktree: PathBuf,
    /// Its session and reviewer's.
    pub sessions: Vec<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct SessionRef {
    pub id: String,
    pub title: String,
    /// The harness's pid while it runs on this computer.
    pub harness_pid: Option<u32>,
    pub sandboxed: bool,
}

impl ProcessContext {
    /// With its folders resolved as the process table reports them: through
    /// symlinks (macOS's `/var` is `/private/var`). Blocking.
    pub fn resolved(mut self) -> Self {
        let resolve = |path: &mut PathBuf| {
            if let Ok(real) = path.canonicalize() {
                *path = real;
            }
        };
        self.folder.iter_mut().for_each(resolve);
        self.worktrees_root.iter_mut().for_each(resolve);
        for ticket in &mut self.tickets {
            resolve(&mut ticket.worktree);
        }
        self
    }

    fn session(&self, id: &str) -> Option<&SessionRef> {
        self.sessions
            .iter()
            .chain(&self.ticket_sessions)
            .find(|s| s.id == id)
    }

    /// Whether any of the scope's sessions runs in a sandbox.
    pub fn sandboxed(&self) -> bool {
        self.sessions
            .iter()
            .chain(&self.ticket_sessions)
            .any(|s| s.sandboxed)
    }

    /// The group `p` belongs to, if it belongs to the scope.
    fn owner(&self, p: &ProcessInfo) -> Option<GroupKey> {
        if let Some(session) = &p.session {
            if let Some(ticket) = self.tickets.iter().find(|t| t.sessions.contains(session)) {
                return Some(GroupKey::Ticket(ticket.id.clone()));
            }
            if self.sessions.iter().any(|s| &s.id == session) {
                return Some(GroupKey::Session(session.clone()));
            }
        }
        if let Some(ticket) = &p.ticket
            && self.tickets.iter().any(|t| &t.id == ticket)
        {
            return Some(GroupKey::Ticket(ticket.clone()));
        }
        if let Some(ticket) = self.tickets.iter().find(|t| p.within(&t.worktree)) {
            return Some(GroupKey::Ticket(ticket.id.clone()));
        }
        if self
            .worktrees_root
            .as_deref()
            .is_some_and(|root| p.within(root))
        {
            return Some(GroupKey::Removed);
        }
        if self.folder.as_deref().is_some_and(|dir| p.within(dir)) {
            return Some(if self.tag_gone(p) {
                GroupKey::Removed
            } else {
                GroupKey::Folder
            });
        }
        None
    }

    /// Whether `p` names a session or ticket that no longer exists.
    fn tag_gone(&self, p: &ProcessInfo) -> bool {
        p.session
            .as_ref()
            .is_some_and(|s| !self.live_sessions.contains(s))
            || p.ticket
                .as_ref()
                .is_some_and(|t| !self.live_tickets.contains(t))
    }

    fn orphan(&self, p: &ProcessInfo) -> bool {
        let girards = p.tagged()
            || self
                .worktrees_root
                .as_deref()
                .is_some_and(|root| p.within(root));
        girards && !p.girard_child
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum GroupKey {
    Ticket(String),
    /// A session outside a ticket: the Orchestrator, or one on its own.
    Session(String),
    /// Processes of tickets and sessions that were deleted.
    Removed,
    /// Anything else in the project's folder.
    Folder,
}

impl GroupKey {
    /// For element ids.
    pub fn slug(&self) -> String {
        match self {
            Self::Ticket(id) => format!("ticket-{id}"),
            Self::Session(id) => format!("session-{id}"),
            Self::Removed => "removed".into(),
            Self::Folder => "folder".into(),
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Group {
    pub key: GroupKey,
    pub title: String,
    /// Parents before their children.
    pub rows: Vec<Row>,
}

impl Group {
    /// What its Kill all ends: everything but agents, which their session
    /// stops.
    pub fn killable(&self) -> Vec<Target> {
        self.rows
            .iter()
            .filter(|r| !r.agent)
            .map(|r| Target::from(&r.info))
            .collect()
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Row {
    pub info: ProcessInfo,
    /// How far below the group's top processes it is.
    pub depth: usize,
    pub orphan: bool,
    /// A session's harness.
    pub agent: bool,
    /// Where it runs: relative to the ticket's worktree or the folder
    /// ("./web"), else the whole path.
    pub place: Option<String>,
}

/// `processes` in the groups of `ctx`'s tickets and sessions, in that
/// order, then deleted ones' and the rest of the folder's. Processes of
/// sandboxed sessions, and anything outside the scope, are left out.
pub fn group(processes: Vec<ProcessInfo>, ctx: &ProcessContext) -> Vec<Group> {
    let agents: HashSet<u32> = ctx
        .sessions
        .iter()
        .chain(&ctx.ticket_sessions)
        .filter_map(|s| s.harness_pid)
        .collect();
    let mut owned: HashMap<GroupKey, Vec<ProcessInfo>> = HashMap::new();
    for p in processes {
        if p.session
            .as_deref()
            .and_then(|s| ctx.session(s))
            .is_some_and(|s| s.sandboxed)
        {
            continue;
        }
        if let Some(key) = ctx.owner(&p) {
            owned.entry(key).or_default().push(p);
        }
    }
    let order = ctx
        .tickets
        .iter()
        .map(|t| (GroupKey::Ticket(t.id.clone()), t.title.clone()))
        .chain(
            ctx.sessions
                .iter()
                .map(|s| (GroupKey::Session(s.id.clone()), s.title.clone())),
        )
        .chain([
            (
                GroupKey::Removed,
                "Deleted tickets and sessions".to_string(),
            ),
            (
                GroupKey::Folder,
                "Other processes in the folder".to_string(),
            ),
        ]);
    order
        .filter_map(|(key, title)| {
            let members = owned.remove(&key)?;
            let removed = key == GroupKey::Removed;
            let root = match &key {
                GroupKey::Ticket(id) => ctx
                    .tickets
                    .iter()
                    .find(|t| &t.id == id)
                    .map(|t| t.worktree.as_path()),
                GroupKey::Removed => ctx.worktrees_root.as_deref(),
                GroupKey::Session(_) | GroupKey::Folder => ctx.folder.as_deref(),
            };
            let rows = tree(members)
                .into_iter()
                .map(|(info, depth)| Row {
                    orphan: ctx.orphan(&info) || (removed && info.tagged()),
                    agent: agents.contains(&info.pid),
                    place: info.cwd.as_deref().map(|cwd| place(cwd, root)),
                    info,
                    depth,
                })
                .collect();
            Some(Group { key, title, rows })
        })
        .collect()
}

/// `cwd` as "./sub/dir" when it is in `root`, else in full.
fn place(cwd: &Path, root: Option<&Path>) -> String {
    match root.and_then(|root| cwd.strip_prefix(root).ok()) {
        Some(rel) if rel.as_os_str().is_empty() => ".".into(),
        Some(rel) => format!("./{}", rel.display()),
        None => cwd.display().to_string(),
    }
}

/// `members` as a tree: each top process (its parent isn't a member),
/// oldest first, followed by its children.
fn tree(members: Vec<ProcessInfo>) -> Vec<(ProcessInfo, usize)> {
    let pids: HashSet<u32> = members.iter().map(|p| p.pid).collect();
    let mut children: HashMap<Option<u32>, Vec<ProcessInfo>> = HashMap::new();
    for p in members {
        let parent = p.parent.filter(|parent| pids.contains(parent));
        children.entry(parent).or_default().push(p);
    }
    for list in children.values_mut() {
        list.sort_by_key(|p| (p.started, p.pid));
    }
    let mut rows = Vec::new();
    let mut next: Vec<(ProcessInfo, usize)> = children
        .remove(&None)
        .unwrap_or_default()
        .into_iter()
        .rev()
        .map(|p| (p, 0))
        .collect();
    while let Some((p, depth)) = next.pop() {
        if let Some(kids) = children.remove(&Some(p.pid)) {
            next.extend(kids.into_iter().rev().map(|kid| (kid, depth + 1)));
        }
        rows.push((p, depth));
    }
    rows
}

#[cfg(test)]
mod tests {
    use super::*;

    fn process(pid: u32, parent: Option<u32>, cwd: &str) -> ProcessInfo {
        ProcessInfo {
            pid,
            parent,
            name: format!("p{pid}"),
            command: String::new(),
            cwd: Some(PathBuf::from(cwd)),
            exe: None,
            started: u64::from(pid),
            memory: 0,
            cpu: 0.,
            session: None,
            ticket: None,
            girard_child: true,
        }
    }

    fn session(id: &str) -> SessionRef {
        SessionRef {
            id: id.into(),
            title: format!("Session {id}"),
            harness_pid: None,
            sandboxed: false,
        }
    }

    fn context() -> ProcessContext {
        ProcessContext {
            folder: Some("/repo".into()),
            worktrees_root: Some("/data/worktrees/p".into()),
            tickets: vec![TicketRef {
                id: "t1".into(),
                title: "Ticket one".into(),
                worktree: "/data/worktrees/p/t1".into(),
                sessions: vec!["s1".into(), "r1".into()],
            }],
            sessions: vec![session("orch")],
            ticket_sessions: vec![session("s1"), session("r1")],
            live_sessions: ["orch", "s1", "r1"].map(String::from).into(),
            live_tickets: ["t1".to_string()].into(),
        }
    }

    fn keys(groups: &[Group]) -> Vec<(GroupKey, Vec<u32>)> {
        groups
            .iter()
            .map(|g| (g.key.clone(), g.rows.iter().map(|r| r.info.pid).collect()))
            .collect()
    }

    #[test]
    fn groups_by_tag_then_folder() {
        let mut reviewer = process(1, None, "/elsewhere");
        reviewer.session = Some("r1".into());
        let mut script = process(2, None, "/tmp");
        script.ticket = Some("t1".into());
        let in_worktree = process(3, None, "/data/worktrees/p/t1/web");
        let mut orchestrator = process(4, None, "/repo");
        orchestrator.session = Some("orch".into());
        let editor = process(5, None, "/repo/src");
        let deleted_worktree = process(6, None, "/data/worktrees/p/gone");
        let unrelated = process(7, None, "/home/me");
        let mut deleted_session = process(8, None, "/repo");
        deleted_session.session = Some("gone".into());

        let groups = group(
            vec![
                reviewer,
                script,
                in_worktree,
                orchestrator,
                editor,
                deleted_worktree,
                unrelated,
                deleted_session,
            ],
            &context(),
        );

        assert_eq!(
            keys(&groups),
            vec![
                (GroupKey::Ticket("t1".into()), vec![1, 2, 3]),
                (GroupKey::Session("orch".into()), vec![4]),
                (GroupKey::Removed, vec![6, 8]),
                (GroupKey::Folder, vec![5]),
            ]
        );
    }

    #[test]
    fn a_live_session_elsewhere_is_placed_by_its_folder() {
        let mut ctx = context();
        ctx.live_sessions.insert("other".into());
        let mut p = process(1, None, "/repo");
        p.session = Some("other".into());
        p.girard_child = false;
        let groups = group(vec![p], &ctx);
        assert_eq!(keys(&groups), vec![(GroupKey::Folder, vec![1])]);
        assert!(
            groups[0].rows[0].orphan,
            "tagged and no longer below Girard"
        );
    }

    #[test]
    fn orphans_are_girards_processes_girard_no_longer_runs() {
        let mut adopted = process(1, None, "/elsewhere");
        adopted.session = Some("s1".into());
        adopted.girard_child = false;
        let mut running = process(2, None, "/elsewhere");
        running.session = Some("s1".into());
        let mut left_in_worktree = process(3, None, "/data/worktrees/p/t1");
        left_in_worktree.girard_child = false;
        let mut users_own = process(4, None, "/repo");
        users_own.girard_child = false;

        let groups = group(
            vec![adopted, running, left_in_worktree, users_own],
            &context(),
        );
        let orphans: Vec<(u32, bool)> = groups
            .iter()
            .flat_map(|g| &g.rows)
            .map(|r| (r.info.pid, r.orphan))
            .collect();
        assert_eq!(orphans, vec![(1, true), (2, false), (3, true), (4, false)]);
    }

    #[test]
    fn rows_follow_the_process_tree_and_mark_agents() {
        let mut ctx = context();
        ctx.ticket_sessions[0].harness_pid = Some(10);
        let tag = |mut p: ProcessInfo| {
            p.session = Some("s1".into());
            p
        };
        let groups = group(
            vec![
                tag(process(12, Some(11), "/w")),
                tag(process(10, Some(1), "/w")),
                tag(process(20, Some(1), "/w")),
                tag(process(11, Some(10), "/w")),
                tag(process(13, Some(10), "/w")),
            ],
            &ctx,
        );
        let rows: Vec<(u32, usize, bool)> = groups[0]
            .rows
            .iter()
            .map(|r| (r.info.pid, r.depth, r.agent))
            .collect();
        assert_eq!(
            rows,
            vec![
                (10, 0, true),
                (11, 1, false),
                (12, 2, false),
                (13, 1, false),
                (20, 0, false),
            ]
        );
        let killable: Vec<u32> = groups[0].killable().iter().map(|t| t.pid).collect();
        assert_eq!(killable, vec![11, 12, 13, 20]);
    }

    #[test]
    fn sandboxed_sessions_are_left_out() {
        let mut ctx = context();
        ctx.ticket_sessions[0].sandboxed = true;
        let mut p = process(1, None, "/elsewhere");
        p.session = Some("s1".into());
        assert!(group(vec![p], &ctx).is_empty());
        assert!(ctx.sandboxed());
    }

    #[test]
    fn deleted_folders_are_still_matched() {
        assert_eq!(
            live_path(Path::new("/w/t1 (deleted)")),
            PathBuf::from("/w/t1")
        );
    }

    #[test]
    fn places_are_relative_to_the_group() {
        let groups = group(
            vec![
                process(1, None, "/data/worktrees/p/t1/web"),
                process(2, None, "/data/worktrees/p/t1"),
                process(3, None, "/repo/src"),
            ],
            &context(),
        );
        let places: Vec<Option<&str>> = groups
            .iter()
            .flat_map(|g| &g.rows)
            .map(|r| r.place.as_deref())
            .collect();
        assert_eq!(places, vec![Some("./web"), Some("."), Some("./src")]);
    }

    #[test]
    fn sums_use_by_the_session_tag() {
        let tagged = |pid, session: Option<&str>, cpu, memory, girard_child| ProcessInfo {
            cpu,
            memory,
            session: session.map(str::to_string),
            girard_child,
            ..process(pid, None, "/elsewhere")
        };
        let usage = usage_by_session(&[
            tagged(1, Some("a"), 1.5, 100, true),
            tagged(2, Some("a"), 0.5, 50, true),
            // Detached from its harness, but still the session's.
            tagged(3, Some("b"), 2., 10, false),
            tagged(4, None, 9., 1000, true),
        ]);
        assert_eq!(usage.len(), 2);
        assert_eq!(
            usage["a"],
            Usage {
                cpu: 2.,
                memory: 150
            }
        );
        assert_eq!(
            usage["b"],
            Usage {
                cpu: 2.,
                memory: 10
            }
        );
    }

    #[test]
    fn reads_the_machine() {
        let machine = Scanner::default().machine();
        assert!(machine.cores > 0);
        assert!(machine.memory_total > 0);
        assert!(machine.memory_used <= machine.memory_total);
    }

    #[cfg(unix)]
    #[test]
    fn finds_and_ends_a_tagged_process() {
        let dir = tempfile::tempdir().unwrap();
        let dir = dir.path().canonicalize().unwrap();
        let mut child = std::process::Command::new("sleep")
            .arg("300")
            .current_dir(&dir)
            .env(SESSION_VAR, "s-test")
            .spawn()
            .unwrap();
        let start = Instant::now();
        let found = loop {
            let found = in_dir(&dir);
            if !found.is_empty() || start.elapsed() > Duration::from_secs(5) {
                break found;
            }
            std::thread::sleep(Duration::from_millis(50));
        };
        assert_eq!(found.len(), 1, "{found:?}");
        assert_eq!(found[0].pid, child.id());
        assert_eq!(found[0].session.as_deref(), Some("s-test"));
        assert!(found[0].girard_child);

        kill(&[Target::from(&found[0])]);
        let status = child.wait().unwrap();
        assert!(!status.success());
    }
}
