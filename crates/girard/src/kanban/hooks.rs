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
use std::sync::atomic::{AtomicBool, Ordering};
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
/// before they count as still running.
const PROCESS_EXIT_WAIT: Duration = Duration::from_secs(2);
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

/// The project's copy patterns, without blank lines and comments.
pub fn copy_patterns(project: &ProjectRecord) -> Vec<&str> {
    project
        .worktree
        .copy
        .iter()
        .map(|line| line.trim())
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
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
    let matcher = CopyMatcher::new(&patterns)?;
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
    let mut copied = 0;
    for entry in listing.split(|b| *b == 0).filter(|e| !e.is_empty()) {
        let Ok(entry) = std::str::from_utf8(entry) else {
            continue;
        };
        if !matcher.matches(entry) {
            continue;
        }
        let relative = entry.trim_end_matches('/');
        copy_path(&project.path.join(relative), &worktree.join(relative))
            .with_context(|| format!("Copying {relative}"))?;
        output(&format!("Copied {entry}\n"));
        copied += 1;
    }
    if copied == 0 {
        output("No ignored files in the main checkout match the copy patterns\n");
    }
    Ok(())
}

/// Copies a file, a link or a folder with everything in it, replacing what
/// is at `to`.
fn copy_path(from: &Path, to: &Path) -> Result<()> {
    let meta = std::fs::symlink_metadata(from)?;
    if let Some(parent) = to.parent() {
        std::fs::create_dir_all(parent)?;
    }
    if meta.is_dir() {
        std::fs::create_dir_all(to)?;
        for entry in std::fs::read_dir(from)? {
            let entry = entry?;
            copy_path(&entry.path(), &to.join(entry.file_name()))?;
        }
        return Ok(());
    }
    if std::fs::symlink_metadata(to).is_ok_and(|m| !m.is_dir()) {
        std::fs::remove_file(to)?;
    }
    #[cfg(unix)]
    if meta.file_type().is_symlink() {
        std::os::unix::fs::symlink(std::fs::read_link(from)?, to)?;
        return Ok(());
    }
    std::fs::copy(from, to)?;
    Ok(())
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
