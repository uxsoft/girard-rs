//! A project's worktree hooks: the ignored files a new ticket worktree gets
//! from the main checkout, and the setup and teardown scripts run in it.
//! Everything here blocks on the file system and the scripts.

use super::*;
use crate::git::git_stdout;
use agent_core::container::ContainerExec;
use globset::{GlobBuilder, GlobSet, GlobSetBuilder};
use std::ffi::OsString;
use std::io::Read as _;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc;
use std::time::{Duration, Instant};

/// Starts the error of a failed setup.
pub const SETUP_FAILED: &str = "Worktree setup failed";
/// Starts the error of a failed teardown, which "Remove anyway" offers to skip.
pub const TEARDOWN_FAILED: &str = "Worktree teardown failed";
/// Starts the error of a merge or deletion stopped by processes still
/// running in the worktree, which "Show processes" links to.
pub const PROCESSES_RUNNING: &str = "Processes are still running in the worktree";
/// How long the processes of a session that was just stopped get to exit
/// before they count as still running. Tests leave theirs running on
/// purpose, so they wait less.
const PROCESS_EXIT_WAIT: Duration = if cfg!(test) {
    Duration::from_millis(400)
} else {
    Duration::from_secs(2)
};
/// How many running processes that error names.
const PROCESSES_NAMED: usize = 5;
/// How long a teardown may run before it counts as failed.
const TEARDOWN_TIMEOUT: Duration = Duration::from_secs(10 * 60);
/// The most of a setup's output its conversation keeps.
pub const MAX_OUTPUT: usize = 200_000;
/// How many of a failed teardown's last lines its error shows.
const TEARDOWN_LINES: usize = 20;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Hook {
    Setup,
    Teardown,
}

impl Hook {
    fn name(self) -> &'static str {
        match self {
            Self::Setup => "setup",
            Self::Teardown => "teardown",
        }
    }
}

/// What a hook runs: the project's script, or the repository's file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Script {
    Inline(String),
    File(PathBuf),
}

impl Script {
    /// How the setup card names it.
    pub fn label(&self, worktree: &Path) -> String {
        match self {
            Self::Inline(script) => script.trim().to_string(),
            Self::File(path) => path
                .strip_prefix(worktree)
                .unwrap_or(path)
                .display()
                .to_string(),
        }
    }
}

/// The script `hook` runs in `worktree`: the project's, else the
/// repository's `.girard/<hook>.sh` when the project uses those.
pub fn resolve(project: &ProjectRecord, worktree: &Path, hook: Hook) -> Option<Script> {
    let inline = match hook {
        Hook::Setup => &project.worktree.setup,
        Hook::Teardown => &project.worktree.teardown,
    };
    if !inline.trim().is_empty() {
        return Some(Script::Inline(inline.clone()));
    }
    let file = repo_script(worktree, hook);
    (project.worktree.repo_scripts && file.is_file()).then_some(Script::File(file))
}

/// Where a checkout keeps the script for `hook`.
pub fn repo_script(checkout: &Path, hook: Hook) -> PathBuf {
    checkout.join(".girard").join(format!("{}.sh", hook.name()))
}

/// The project's copy patterns, without blank lines and comments, then its
/// main checkout's `.worktreeinclude` ones.
pub fn copy_patterns(project: &ProjectRecord) -> Vec<String> {
    let mut patterns: Vec<String> = project
        .worktree
        .copy
        .iter()
        .map(|line| line.trim())
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
        .map(str::to_string)
        .collect();
    for pattern in include_patterns(&project.path) {
        if !patterns.contains(&pattern) {
            patterns.push(pattern);
        }
    }
    patterns
}

/// Where `checkout` lists the ignored files new worktrees get, as Claude
/// Code and worktrunk read it.
pub fn include_file(checkout: &Path) -> PathBuf {
    checkout.join(".worktreeinclude")
}

/// The patterns in `checkout`'s `.worktreeinclude`, without blank lines,
/// comments and `!` exceptions, which copying doesn't support.
pub fn include_patterns(checkout: &Path) -> Vec<String> {
    std::fs::read_to_string(include_file(checkout))
        .unwrap_or_default()
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with('#') && !line.starts_with('!'))
        .map(str::to_string)
        .collect()
}

/// Whether a new worktree at `worktree` has anything to set up.
pub fn setup_configured(project: &ProjectRecord, worktree: &Path) -> bool {
    !copy_patterns(project).is_empty() || resolve(project, worktree, Hook::Setup).is_some()
}

/// Matches `git ls-files --directory` entries against `.gitignore`-like
/// patterns: one without a `/` matches at any depth, a leading `/`
/// anchors it to the root, and a trailing `/` matches folders only.
pub struct CopyMatcher {
    files: GlobSet,
    dirs: GlobSet,
}

impl CopyMatcher {
    pub fn new(patterns: &[&str]) -> Result<Self> {
        let (mut files, mut dirs) = (GlobSetBuilder::new(), GlobSetBuilder::new());
        for pattern in patterns {
            let (pattern, dir_only) = match pattern.strip_suffix('/') {
                Some(dir) => (dir, true),
                None => (*pattern, false),
            };
            let pattern = match pattern.strip_prefix('/') {
                Some(anchored) => anchored.to_string(),
                None if pattern.contains('/') => pattern.to_string(),
                None => format!("**/{pattern}"),
            };
            let glob = GlobBuilder::new(&pattern)
                .literal_separator(true)
                .build()
                .with_context(|| format!("Invalid copy pattern {pattern:?}"))?;
            if !dir_only {
                files.add(glob.clone());
            }
            dirs.add(glob);
        }
        Ok(Self {
            files: files.build()?,
            dirs: dirs.build()?,
        })
    }

    /// Whether listing entry `entry` (a folder ends with `/`) is copied.
    pub fn matches(&self, entry: &str) -> bool {
        match entry.strip_suffix('/') {
            Some(dir) => self.dirs.is_match(dir),
            None => self.files.is_match(entry),
        }
    }
}

/// Copies the main checkout's ignored files and folders matching the
/// project's patterns into `worktree`, telling `output` each one.
pub fn copy_ignored(
    project: &ProjectRecord,
    worktree: &Path,
    output: &mut dyn FnMut(&str),
) -> Result<()> {
    let patterns = copy_patterns(project);
    if patterns.is_empty() {
        return Ok(());
    }
    let matcher = CopyMatcher::new(&patterns.iter().map(String::as_str).collect::<Vec<_>>())?;
    let listing = git_stdout(
        &project.path,
        &[
            "ls-files",
            "--others",
            "--ignored",
            "--exclude-standard",
            "--directory",
            "-z",
        ],
    )
    .context("Listing the main checkout's ignored files")?;
    // Git names worktrees by their resolved paths.
    let root = project
        .path
        .canonicalize()
        .unwrap_or_else(|_| project.path.clone());
    let others = other_worktrees(&project.path, &root);
    let mut stats = CopyStats::default();
    let mut copied = 0;
    for entry in listing.split(|b| *b == 0).filter(|e| !e.is_empty()) {
        let Ok(entry) = std::str::from_utf8(entry) else {
            continue;
        };
        if !matcher.matches(entry) {
            continue;
        }
        let relative = entry.trim_end_matches('/');
        let from = root.join(relative);
        if others.iter().any(|other| other.starts_with(&from)) {
            output(&format!("Skipped {entry}, which holds another worktree\n"));
            continue;
        }
        stats.add(
            copy_tree(&from, &worktree.join(relative), &others)
                .with_context(|| format!("Copying {relative}"))?,
        );
        output(&format!("Copied {entry}\n"));
        copied += 1;
    }
    if copied == 0 {
        output("No ignored files in the main checkout match the copy patterns\n");
    } else {
        output(&format!("{}\n", stats.summary()));
    }
    Ok(())
}

/// The resolved paths of `repo`'s worktrees other than its checkout at
/// `root`, which copies leave out.
fn other_worktrees(repo: &Path, root: &Path) -> Vec<PathBuf> {
    let listing = match text(repo, &["worktree", "list", "--porcelain", "-z"]) {
        Ok(listing) => listing,
        Err(error) => {
            tracing::debug!("Listing worktrees to leave out of copies: {error:#}");
            return Vec::new();
        }
    };
    listing
        .split('\0')
        .filter_map(|line| line.strip_prefix("worktree "))
        .map(|path| {
            Path::new(path)
                .canonicalize()
                .unwrap_or_else(|_| path.into())
        })
        .filter(|path| path != root)
        .collect()
}

/// What a copy took: how many files, how many of them were cloned without
/// using more disk, and the bytes the rest copied.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CopyStats {
    pub files: usize,
    pub reflinked: usize,
    pub bytes: u64,
}

impl CopyStats {
    fn add(&mut self, other: CopyStats) {
        self.files += other.files;
        self.reflinked += other.reflinked;
        self.bytes += other.bytes;
    }

    fn count(&mut self, copied: Copied) {
        match copied {
            Copied::Reflinked => {
                self.files += 1;
                self.reflinked += 1;
            }
            Copied::Bytes(bytes) => {
                self.files += 1;
                self.bytes += bytes;
            }
            Copied::Link => self.files += 1,
            Copied::Vanished => {}
        }
    }

    /// `Copied 3 files (reflinked, no extra disk)`.
    pub fn summary(&self) -> String {
        let files = crate::text::count(self.files, "file", "files");
        let size = crate::text::human_bytes(self.bytes);
        match (self.reflinked, self.bytes) {
            (0, 0) => format!("Copied {files}"),
            (_, 0) => format!("Copied {files} (reflinked, no extra disk)"),
            (0, _) => format!("Copied {files} (full copy, {size})"),
            _ => format!("Copied {files} ({size} copied, the rest reflinked)"),
        }
    }
}

/// How one file was copied.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Copied {
    Reflinked,
    Bytes(u64),
    Link,
    /// It was deleted while the copy ran, as a build may.
    Vanished,
}

/// A file or link to copy, once its folder exists.
enum Leaf {
    File {
        from: PathBuf,
        to: PathBuf,
        meta: std::fs::Metadata,
    },
    Link {
        from: PathBuf,
        to: PathBuf,
    },
}

impl Leaf {
    fn from(&self) -> &Path {
        match self {
            Self::File { from, .. } | Self::Link { from, .. } => from,
        }
    }
}

/// Files and links copied in parallel past this many.
const PARALLEL_FROM: usize = 32;
/// The threads copying them, few enough to leave the agent and the UI room.
const COPY_THREADS: usize = 4;

/// Copies a file, a link or a folder with everything in it, replacing what
/// is at `to`. Leaves out folders in `skip` (other worktrees), sockets and
/// FIFOs, and anything deleted while it runs.
fn copy_tree(from: &Path, to: &Path, skip: &[PathBuf]) -> Result<CopyStats> {
    if let Some(parent) = to.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let mut leaves = Vec::new();
    // Folders get their permissions last, so read-only ones still fill.
    let mut dirs = Vec::new();
    let mut stack = vec![(from.to_path_buf(), to.to_path_buf())];
    while let Some((from, to)) = stack.pop() {
        let meta = match std::fs::symlink_metadata(&from) {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
            meta => meta?,
        };
        let kind = meta.file_type();
        if kind.is_dir() {
            if skip.contains(&from) {
                continue;
            }
            match std::fs::symlink_metadata(&to) {
                Ok(existing) if existing.is_dir() => writable(&to, existing),
                Ok(_) => std::fs::remove_file(&to)?,
                Err(_) => {}
            }
            std::fs::create_dir_all(&to)?;
            let entries = match std::fs::read_dir(&from) {
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
                entries => entries?,
            };
            dirs.push((to.clone(), meta.permissions()));
            for entry in entries {
                let entry = entry?;
                stack.push((entry.path(), to.join(entry.file_name())));
            }
        } else if kind.is_file() {
            leaves.push(Leaf::File { from, to, meta });
        } else if kind.is_symlink() {
            leaves.push(Leaf::Link { from, to });
        }
    }
    let stats = copy_leaves(&leaves)?;
    // Each folder comes after the folders in it.
    for (dir, permissions) in dirs.into_iter().rev() {
        if let Err(error) = std::fs::set_permissions(&dir, permissions) {
            tracing::debug!("Keeping {}'s permissions: {error}", dir.display());
        }
    }
    Ok(stats)
}

/// Gives the owner write access to folder `dir`, left read-only by an
/// earlier copy.
fn writable(dir: &Path, meta: std::fs::Metadata) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let mut permissions = meta.permissions();
        permissions.set_mode(permissions.mode() | 0o700);
        let _ = std::fs::set_permissions(dir, permissions);
    }
    #[cfg(not(unix))]
    let _ = (dir, meta);
}

/// Copies `leaves`, on a few threads when there are many.
fn copy_leaves(leaves: &[Leaf]) -> Result<CopyStats> {
    // Once a clone fails, the rest are on the same file systems.
    let reflinks = AtomicBool::new(true);
    let threads = std::thread::available_parallelism()
        .map_or(1, |n| n.get())
        .min(COPY_THREADS);
    let copy = |leaf: &Leaf| {
        copy_leaf(leaf, &reflinks).with_context(|| format!("Copying {}", leaf.from().display()))
    };
    let mut stats = CopyStats::default();
    if leaves.len() < PARALLEL_FROM || threads < 2 {
        for leaf in leaves {
            stats.count(copy(leaf)?);
        }
        return Ok(stats);
    }
    let next = AtomicUsize::new(0);
    let failed = AtomicBool::new(false);
    let results: Vec<Result<CopyStats>> = std::thread::scope(|scope| {
        let workers: Vec<_> = (0..threads)
            .map(|_| {
                scope.spawn(|| {
                    let mut stats = CopyStats::default();
                    while !failed.load(Ordering::Relaxed) {
                        let Some(leaf) = leaves.get(next.fetch_add(1, Ordering::Relaxed)) else {
                            break;
                        };
                        match copy(leaf) {
                            Ok(copied) => stats.count(copied),
                            Err(error) => {
                                failed.store(true, Ordering::Relaxed);
                                return Err(error);
                            }
                        }
                    }
                    Ok(stats)
                })
            })
            .collect();
        workers
            .into_iter()
            .map(|worker| {
                worker
                    .join()
                    .unwrap_or_else(|_| Err(anyhow::anyhow!("A copying thread panicked")))
            })
            .collect()
    });
    for result in results {
        stats.add(result?);
    }
    Ok(stats)
}

/// Copies one file or link, replacing what is at its destination: a file as
/// a clone where the file system can, keeping its modification time.
fn copy_leaf(leaf: &Leaf, reflinks: &AtomicBool) -> std::io::Result<Copied> {
    let to = match leaf {
        Leaf::File { to, .. } | Leaf::Link { to, .. } => to,
    };
    match std::fs::remove_file(to) {
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => return Err(error),
        _ => {}
    }
    let (from, meta) = match leaf {
        Leaf::File { from, meta, .. } => (from, meta),
        Leaf::Link { from, .. } => {
            return match copy_link(from, to) {
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(Copied::Vanished),
                copied => copied,
            };
        }
    };
    let copied = match copy_file(from, to, reflinks) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Copied::Vanished),
        copied => copied?,
    };
    // Builds compare times: a copied artifact must not look newer than it is.
    let kept = meta.modified().and_then(|modified| {
        std::fs::set_times(to, std::fs::FileTimes::new().set_modified(modified))
    });
    if let Err(error) = kept {
        tracing::debug!("Keeping {}'s modification time: {error}", to.display());
    }
    Ok(copied)
}

/// Copies file `from` to the free path `to`, cloning it while `reflinks`
/// says the file system can.
fn copy_file(from: &Path, to: &Path, reflinks: &AtomicBool) -> std::io::Result<Copied> {
    if !reflinks.load(Ordering::Relaxed) {
        return Ok(Copied::Bytes(std::fs::copy(from, to)?));
    }
    match reflink_copy::reflink_or_copy(from, to) {
        Ok(None) => Ok(Copied::Reflinked),
        Ok(Some(bytes)) => {
            reflinks.store(false, Ordering::Relaxed);
            Ok(Copied::Bytes(bytes))
        }
        // Some file systems refuse clones as not permitted.
        Err(error) if error.kind() == std::io::ErrorKind::PermissionDenied => {
            reflinks.store(false, Ordering::Relaxed);
            Ok(Copied::Bytes(std::fs::copy(from, to)?))
        }
        Err(error) => Err(error),
    }
}

/// Makes `to` a link like `from`; on Windows, a copy of what it points to.
fn copy_link(from: &Path, to: &Path) -> std::io::Result<Copied> {
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(std::fs::read_link(from)?, to)?;
        Ok(Copied::Link)
    }
    #[cfg(not(unix))]
    Ok(Copied::Bytes(std::fs::copy(from, to)?))
}

/// A port for ticket `ticket_id`'s dev servers, from 10000 to 19999: the
/// same every run, and seldom another ticket's.
pub fn port(ticket_id: &str) -> u16 {
    10_000 + (fnv1a(ticket_id.as_bytes()) % 10_000) as u16
}

/// 64-bit FNV-1a, which unlike std's hasher never changes between releases.
fn fnv1a(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf2_9ce4_8422_2325, |hash, byte| {
        (hash ^ u64::from(*byte)).wrapping_mul(0x0100_0000_01b3)
    })
}

/// The variables a hook's script gets.
pub fn env(project: &ProjectRecord, ticket: &Ticket, hook: Hook) -> Vec<(&'static str, OsString)> {
    let mut vars: Vec<(&'static str, OsString)> = vec![
        ("GIRARD_HOOK", hook.name().into()),
        ("GIRARD_MAIN_PATH", project.path.clone().into_os_string()),
        (
            "GIRARD_WORKTREE_PATH",
            ticket.worktree.clone().into_os_string(),
        ),
        ("GIRARD_PROJECT_ID", project.id.clone().into()),
        ("GIRARD_PROJECT_NAME", project.name.clone().into()),
        ("GIRARD_TICKET_ID", ticket.id.clone().into()),
        ("GIRARD_TICKET_TITLE", ticket.title.clone().into()),
        ("GIRARD_BRANCH", ticket.branch.clone().into()),
        ("GIRARD_PORT", port(&ticket.id).to_string().into()),
    ];
    if let Some(base) = &ticket.base {
        vars.push(("GIRARD_BASE_COMMIT", base.clone().into()));
    }
    if let Some(target) = ticket.target.as_ref().or(project.target_branch.as_ref()) {
        vars.push(("GIRARD_TARGET_BRANCH", target.clone().into()));
    }
    vars
}

/// The shell scripts run with: `sh`, which Git for Windows brings along on
/// Windows.
fn shell() -> Result<PathBuf> {
    #[cfg(windows)]
    {
        if let Some(git) = crate::git::executable() {
            for dir in git.ancestors().skip(1) {
                let sh = dir.join("bin").join("sh.exe");
                if sh.is_file() {
                    return Ok(sh);
                }
            }
        }
        agent_core::find_tool("sh", "GIRARD_SH_PATH")
            .context("Worktree scripts need sh; install Git for Windows")
    }
    #[cfg(not(windows))]
    Ok(PathBuf::from("sh"))
}

/// How a script run ended.
#[derive(Debug, PartialEq, Eq)]
pub enum ScriptEnd {
    Exited { code: Option<i32>, success: bool },
    Stopped,
    TimedOut,
}

/// Runs `script` in the ticket's worktree with `sh -e`, in the container
/// `exec` names when its agent has one, passing what it prints to `output`
/// as it comes. `cancel` stops it.
#[allow(clippy::too_many_arguments)]
pub fn run_script(
    project: &ProjectRecord,
    ticket: &Ticket,
    hook: Hook,
    script: &Script,
    output: &mut dyn FnMut(&str),
    cancel: &AtomicBool,
    timeout: Option<Duration>,
    exec: Option<&ContainerExec>,
) -> Result<ScriptEnd> {
    // The container's own shell, else the host's.
    let sh = match exec {
        Some(_) => PathBuf::from("sh"),
        None => shell()?,
    };
    let mut command = Command::new(sh);
    command.arg("-e");
    match script {
        Script::Inline(script) => command.arg("-c").arg(script),
        Script::File(path) => command.arg(path),
    };
    command
        .current_dir(&ticket.worktree)
        .envs(env(project, ticket, hook));
    // Kills the script inside its container when it is stopped.
    let mut _guard = None;
    if let Some(exec) = exec {
        let (wrapped, guard) = exec.wrap(command.into(), false);
        command = wrapped.into_std();
        _guard = Some(guard);
    }
    command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    // Its own process group, so stopping it stops what it started too.
    #[cfg(unix)]
    std::os::unix::process::CommandExt::process_group(&mut command, 0);
    let mut child = command
        .spawn()
        .with_context(|| format!("Starting the {} script", hook.name()))?;
    let (sender, chunks) = mpsc::channel();
    let readers = [
        child
            .stdout
            .take()
            .map(|s| Box::new(s) as Box<dyn std::io::Read + Send>),
        child
            .stderr
            .take()
            .map(|s| Box::new(s) as Box<dyn std::io::Read + Send>),
    ]
    .into_iter()
    .flatten()
    .map(|stream| {
        let sender = sender.clone();
        std::thread::spawn(move || read_stream(stream, sender))
    })
    .collect::<Vec<_>>();
    drop(sender);
    let deadline = timeout.map(|timeout| Instant::now() + timeout);
    let end = loop {
        match chunks.recv_timeout(Duration::from_millis(50)) {
            Ok(chunk) => output(&chunk),
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            // Both streams closed: the script is done, or nearly.
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                let status = child.wait()?;
                break ScriptEnd::Exited {
                    code: status.code(),
                    success: status.success(),
                };
            }
        }
        if cancel.load(Ordering::Relaxed) {
            kill(&mut child);
            break ScriptEnd::Stopped;
        }
        if deadline.is_some_and(|deadline| Instant::now() >= deadline) {
            kill(&mut child);
            break ScriptEnd::TimedOut;
        }
    };
    // What a stopped script's children still print is not waited for.
    if matches!(end, ScriptEnd::Exited { .. }) {
        for reader in readers {
            let _ = reader.join();
        }
        while let Ok(chunk) = chunks.try_recv() {
            output(&chunk);
        }
    }
    Ok(end)
}

fn kill(child: &mut Child) {
    #[cfg(unix)]
    // SAFETY: signals the process group the child leads.
    unsafe {
        libc::kill(-(child.id() as i32), libc::SIGKILL);
    }
    let _ = child.kill();
    let _ = child.wait();
}

/// Sends what `stream` prints as text without terminal escapes, keeping a
/// character or escape split between reads for the next one.
fn read_stream(mut stream: Box<dyn std::io::Read + Send>, sender: mpsc::Sender<String>) {
    let mut buffer = [0u8; 8192];
    let mut carry = Vec::new();
    loop {
        let n = match stream.read(&mut buffer) {
            Ok(0) | Err(_) => break,
            Ok(n) => n,
        };
        carry.extend_from_slice(&buffer[..n]);
        let text = take_text(&mut carry);
        if !text.is_empty() && sender.send(text).is_err() {
            return;
        }
    }
    if !carry.is_empty() {
        let _ = sender.send(strip_escapes(&String::from_utf8_lossy(&carry)).0);
    }
}

/// The complete text at the start of `carry`, without escapes; what may
/// continue in the next read stays.
fn take_text(carry: &mut Vec<u8>) -> String {
    let valid = match std::str::from_utf8(carry) {
        Ok(text) => text.len(),
        // An invalid sequence, not a split one: decode it lossily.
        Err(error) if error.error_len().is_some() => carry.len(),
        Err(error) => error.valid_up_to(),
    };
    let decoded = String::from_utf8_lossy(&carry[..valid]).into_owned();
    let (text, unfinished) = strip_escapes(&decoded);
    let keep = decoded.len() - unfinished;
    let mut rest = decoded.as_bytes()[keep..].to_vec();
    rest.extend_from_slice(&carry[valid..]);
    *carry = rest;
    text
}

/// `text` without terminal escape sequences, and how many bytes at its end
/// start one that isn't finished.
pub fn strip_escapes(text: &str) -> (String, usize) {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.char_indices().peekable();
    while let Some((start, c)) = chars.next() {
        if c != '\x1b' {
            out.push(c);
            continue;
        }
        let finished = match chars.next() {
            // CSI: parameters, then a final byte from @ to ~.
            Some((_, '[')) => chars.by_ref().any(|(_, c)| ('@'..='~').contains(&c)),
            // OSC: ended by BEL or ESC \.
            Some((_, ']')) => {
                let mut ended = false;
                while let Some((_, c)) = chars.next() {
                    if c == '\x07' {
                        ended = true;
                        break;
                    }
                    if c == '\x1b' && chars.peek().is_some_and(|(_, c)| *c == '\\') {
                        chars.next();
                        ended = true;
                        break;
                    }
                }
                ended
            }
            Some(_) => true,
            None => false,
        };
        if !finished {
            return (out, text.len() - start);
        }
    }
    (out, 0)
}

/// A script's output as a terminal would leave it: a carriage return starts
/// its line over, and only the last [`MAX_OUTPUT`] bytes are kept.
#[derive(Clone, Debug, Default)]
pub struct OutputTail {
    pub text: String,
    /// A carriage return ended the last chunk; a line feed may follow.
    pending_return: bool,
}

impl OutputTail {
    pub fn push(&mut self, chunk: &str) {
        for c in chunk.chars() {
            if std::mem::take(&mut self.pending_return) && c != '\n' {
                let line_start = self.text.rfind('\n').map_or(0, |ix| ix + 1);
                self.text.truncate(line_start);
            }
            match c {
                '\r' => self.pending_return = true,
                c => self.text.push(c),
            }
        }
        if self.text.len() > MAX_OUTPUT {
            let mut cut = self.text.len() - MAX_OUTPUT;
            while !self.text.is_char_boundary(cut) {
                cut += 1;
            }
            // Keep whole lines.
            if let Some(newline) = self.text[cut..].find('\n') {
                cut += newline + 1;
            }
            self.text.drain(..cut);
        }
    }
}

/// How a setup run ended.
#[derive(Debug, PartialEq, Eq)]
pub struct SetupEnd {
    pub exit: Option<i32>,
    /// Why it failed, if it did.
    pub error: Option<String>,
}

/// Copies the project's ignored files into the ticket's worktree, then runs
/// its setup script there.
pub fn run_setup(
    project: &ProjectRecord,
    ticket: &Ticket,
    output: &mut dyn FnMut(&str),
    cancel: &AtomicBool,
    exec: Option<&ContainerExec>,
) -> SetupEnd {
    let failed = |error: anyhow::Error| SetupEnd {
        exit: None,
        error: Some(format!("{SETUP_FAILED}: {error:#}")),
    };
    if let Err(error) = copy_ignored(project, &ticket.worktree, output) {
        return failed(error);
    }
    let Some(script) = resolve(project, &ticket.worktree, Hook::Setup) else {
        return SetupEnd {
            exit: None,
            error: None,
        };
    };
    match run_script(
        project,
        ticket,
        Hook::Setup,
        &script,
        output,
        cancel,
        None,
        exec,
    ) {
        Ok(ScriptEnd::Exited {
            success: true,
            code,
        }) => SetupEnd {
            exit: code,
            error: None,
        },
        Ok(ScriptEnd::Exited { code, .. }) => SetupEnd {
            exit: code,
            error: Some(match code {
                Some(code) => format!("{SETUP_FAILED} (exit {code})"),
                None => format!("{SETUP_FAILED}: the script was killed"),
            }),
        },
        Ok(ScriptEnd::Stopped) => SetupEnd {
            exit: None,
            error: Some(format!("{SETUP_FAILED}: stopped")),
        },
        Ok(ScriptEnd::TimedOut) => SetupEnd {
            exit: None,
            error: Some(format!("{SETUP_FAILED}: timed out")),
        },
        Err(error) => failed(error),
    }
}

/// Fails with [`PROCESSES_RUNNING`] when processes still run in `worktree`
/// (or from a program in it), rather than deleting it under them.
pub fn ensure_no_processes(worktree: &Path) -> Result<()> {
    let dir = worktree
        .canonicalize()
        .unwrap_or_else(|_| worktree.to_path_buf());
    let deadline = Instant::now() + PROCESS_EXIT_WAIT;
    loop {
        let running = crate::processes::in_dir(&dir);
        if running.is_empty() {
            return Ok(());
        }
        if Instant::now() >= deadline {
            let mut list = running
                .iter()
                .take(PROCESSES_NAMED)
                .map(|p| format!("{} ({})", p.name, p.pid))
                .collect::<Vec<_>>()
                .join(", ");
            if running.len() > PROCESSES_NAMED {
                list.push_str(&format!(" and {} more", running.len() - PROCESSES_NAMED));
            }
            bail!("{PROCESSES_RUNNING}: {list}. Stop them in Processes, then retry");
        }
        std::thread::sleep(Duration::from_millis(200));
    }
}

/// Runs the project's teardown script in the ticket's worktree before it is
/// removed. Nothing runs when the user chose to skip it, none is set up, or
/// the worktree is gone.
pub fn run_teardown(project: &ProjectRecord, ticket: &Ticket) -> Result<()> {
    if ticket.skip_teardown || !ticket.worktree.is_dir() {
        return Ok(());
    }
    let Some(script) = resolve(project, &ticket.worktree, Hook::Teardown) else {
        return Ok(());
    };
    // A container agent's teardown runs in its session's container.
    let exec = match crate::agents::ticket_container(ticket) {
        Some(spec) => Some(
            spec.map_err(anyhow::Error::msg)
                .and_then(|spec| crate::containers::sessions::start_blocking(&spec))
                .map_err(|error| anyhow::anyhow!("{TEARDOWN_FAILED}: {error:#}"))?,
        ),
        None => None,
    };
    let mut tail = OutputTail::default();
    let end = run_script(
        project,
        ticket,
        Hook::Teardown,
        &script,
        &mut |chunk| tail.push(chunk),
        &AtomicBool::new(false),
        Some(TEARDOWN_TIMEOUT),
        exec.as_ref(),
    )
    .map_err(|error| anyhow::anyhow!("{TEARDOWN_FAILED}: {error:#}"))?;
    let reason = match end {
        ScriptEnd::Exited { success: true, .. } => return Ok(()),
        ScriptEnd::Exited {
            code: Some(code), ..
        } => format!("exit {code}"),
        ScriptEnd::Exited { code: None, .. } | ScriptEnd::Stopped => "killed".into(),
        ScriptEnd::TimedOut => "timed out".into(),
    };
    let lines: Vec<&str> = tail.text.trim_end().lines().collect();
    let last = lines[lines.len().saturating_sub(TEARDOWN_LINES)..].join("\n");
    if last.is_empty() {
        bail!("{TEARDOWN_FAILED} ({reason})")
    }
    bail!("{TEARDOWN_FAILED} ({reason}):\n{last}")
}
