//! What the model can do: run shell commands, and reach Girard and the user
//! through tools named as Claude Code names them, so Girard's cards and
//! transcript treat them alike.

use std::{
    collections::HashSet,
    io::Read as _,
    path::{Path, PathBuf},
    process::Stdio,
    sync::{
        Arc, Mutex, PoisonError,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};

use agent_core::{
    BackgroundTask, Event, ImageData, PermissionDecision, PermissionRequest,
    container::ContainerExec,
    process_tree::{self, Isolation},
};
use model_gateway::ir;
use serde_json::{Value, json};

use crate::{
    process::{CancelToken, Shared},
    profile::Settings,
};

pub const BASH: &str = "bash";
pub const TODO_WRITE: &str = "TodoWrite";
pub const ASK_USER: &str = "AskUserQuestion";
pub const EXIT_PLAN: &str = "ExitPlanMode";
pub const TASK: &str = "Task";
pub const REPORT_FINDINGS: &str = "ReportFindings";

/// The name Girard shows a tool by: Claude Code's for the shell.
pub fn display_name(name: &str) -> &str {
    match name {
        BASH => "Bash",
        other => other,
    }
}

/// What a session's tools work with.
pub struct Env {
    pub shared: Arc<Shared>,
    pub cwd: PathBuf,
    /// Environment for commands: the session's, and Girard's tags.
    pub env: Vec<(String, String)>,
    pub container: Option<ContainerExec>,
    pub session_dir: PathBuf,
    /// Folders the agent may read without asking, canonical, `cwd` first.
    pub read_dirs: Vec<PathBuf>,
    pub settings: Settings,
    /// Commands and tools the user allowed for the session.
    pub allow: Mutex<HashSet<String>>,
    pub todos: Mutex<Value>,
    next_output: AtomicU64,
    /// Whether this is a code review: it reports with `ReportFindings`.
    pub review: std::sync::atomic::AtomicBool,
}

impl Env {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        shared: Arc<Shared>,
        cwd: PathBuf,
        env: Vec<(String, String)>,
        container: Option<ContainerExec>,
        session_dir: PathBuf,
        read_dirs: &[PathBuf],
        settings: Settings,
    ) -> Self {
        let mut dirs = vec![cwd.clone()];
        dirs.extend(read_dirs.iter().cloned());
        Self {
            shared,
            read_dirs: agent_core::read_only::canonical_dirs(&dirs),
            cwd,
            env,
            container,
            session_dir,
            settings,
            allow: Mutex::default(),
            todos: Mutex::new(Value::Array(Vec::new())),
            next_output: AtomicU64::new(0),
            review: Default::default(),
        }
    }

    pub fn outputs_dir(&self) -> PathBuf {
        self.session_dir.join("outputs")
    }

    fn output_path(&self, prefix: &str) -> PathBuf {
        let n = self.next_output.fetch_add(1, Ordering::SeqCst);
        self.outputs_dir()
            .join(format!("{prefix}-{}-{n}.txt", std::process::id()))
    }

    pub fn allowed(&self, key: &str) -> bool {
        self.allow
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .contains(key)
    }

    pub fn allow(&self, key: String) {
        self.allow
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(key);
    }
}

/// A tool's answer.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ToolOutput {
    pub text: String,
    pub images: Vec<ImageData>,
    pub is_error: bool,
    /// The user stopped the turn in answering (a denied card with
    /// interrupt, a plan sent back).
    pub interrupt: bool,
    /// What a file written over another changed; only for Girard to show.
    pub patch: Option<String>,
}

impl ToolOutput {
    pub fn ok(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            ..Default::default()
        }
    }

    pub fn error(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            is_error: true,
            ..Default::default()
        }
    }
}

fn function(name: &str, description: &str, schema: Value) -> ir::Tool {
    ir::Tool {
        name: name.into(),
        description: description.into(),
        schema,
        kind: ir::ToolKind::Function,
    }
}

pub fn bash_spec(settings: &Settings) -> ir::Tool {
    function(
        BASH,
        &format!(
            "Run a command with `bash -lc` in the working directory. Returns its combined output and exit code. timeout_s: seconds until it is stopped (default {}, at most {}). run_in_background: start it and return at once; you are told when it ends.",
            settings.bash_timeout_s, settings.max_timeout_s
        ),
        json!({
            "type": "object",
            "properties": {
                "command": {"type": "string"},
                "timeout_s": {"type": "integer", "minimum": 1, "maximum": settings.max_timeout_s},
                "run_in_background": {"type": "boolean"}
            },
            "required": ["command"]
        }),
    )
}

pub fn todo_spec() -> ir::Tool {
    function(
        TODO_WRITE,
        "Replace your to-do list, which the user sees above the conversation.",
        json!({
            "type": "object",
            "properties": {
                "todos": {
                    "type": "array",
                    "items": {
                        "type": "object",
                        "properties": {
                            "content": {"type": "string"},
                            "status": {"type": "string", "enum": ["pending", "in_progress", "completed"]},
                            "activeForm": {"type": "string"}
                        },
                        "required": ["content", "status"]
                    }
                }
            },
            "required": ["todos"]
        }),
    )
}

pub fn ask_spec() -> ir::Tool {
    function(
        ASK_USER,
        "Ask the user 1-4 multiple-choice questions and wait for their answers. They can always answer in their own words instead.",
        json!({
            "type": "object",
            "properties": {
                "questions": {
                    "type": "array",
                    "items": {
                        "type": "object",
                        "properties": {
                            "question": {"type": "string"},
                            "header": {"type": "string", "description": "A label of at most 12 characters"},
                            "options": {
                                "type": "array",
                                "items": {
                                    "type": "object",
                                    "properties": {
                                        "label": {"type": "string"},
                                        "description": {"type": "string"}
                                    },
                                    "required": ["label", "description"]
                                }
                            },
                            "multiSelect": {"type": "boolean"}
                        },
                        "required": ["question", "header", "options", "multiSelect"]
                    }
                }
            },
            "required": ["questions"]
        }),
    )
}

pub fn exit_plan_spec() -> ir::Tool {
    function(
        EXIT_PLAN,
        "Propose your plan (Markdown) for the user's approval. Approved, you leave plan mode and carry it out.",
        json!({
            "type": "object",
            "properties": {"plan": {"type": "string"}},
            "required": ["plan"]
        }),
    )
}

pub fn task_spec(agents: &[(String, String)]) -> ir::Tool {
    let mut description = String::from(
        "Hand a self-contained task to a sub-agent with a fresh context and the same tools; you get its final reply.",
    );
    if !agents.is_empty() {
        description.push_str(" subagent_type picks a specialised agent:");
        for (name, about) in agents {
            description.push_str(&format!("\n- {name}: {about}"));
        }
    }
    function(
        TASK,
        &description,
        json!({
            "type": "object",
            "properties": {
                "description": {"type": "string", "description": "3-5 words"},
                "prompt": {"type": "string"},
                "subagent_type": {"type": "string"}
            },
            "required": ["description", "prompt"]
        }),
    )
}

pub fn report_findings_spec() -> ir::Tool {
    function(
        REPORT_FINDINGS,
        "Report a code review's findings, most severe first; an empty list when there are none.",
        json!({
            "type": "object",
            "properties": {
                "findings": {
                    "type": "array",
                    "items": {
                        "type": "object",
                        "properties": {
                            "file": {"type": "string"},
                            "line": {"type": "integer"},
                            "summary": {"type": "string"},
                            "failure_scenario": {"type": "string"},
                            "category": {"type": "string"},
                            "short_summary": {"type": "string"}
                        },
                        "required": ["file", "summary", "failure_scenario"]
                    }
                }
            },
            "required": ["findings"]
        }),
    )
}

/// What a call's arguments say, as JSON; malformed ones as an error.
pub fn parse_args(call: &ir::ToolCall) -> Result<Value, String> {
    match &call.kind {
        ir::CallKind::Function { arguments } if arguments.trim().is_empty() => Ok(json!({})),
        ir::CallKind::Function { arguments } => serde_json::from_str(arguments)
            .map_err(|e| format!("The arguments are not valid JSON ({e}): {arguments}")),
        ir::CallKind::Custom { input } => Ok(json!({ "input": input })),
        ir::CallKind::LocalShell { command, .. } => Ok(json!({ "command": command })),
    }
}

// MARK: Permissions

/// Asks Girard to allow `tool` with `input`: a card, an allow list, or
/// Girard's reviewer in auto mode. `Err` is the tool's answer when refused.
pub async fn ask_permission(
    env: &Env,
    tool: &str,
    tool_use_id: &str,
    input: Value,
    mcp_server: Option<String>,
    token: &CancelToken,
) -> Result<Value, ToolOutput> {
    let request_id = uuid::Uuid::new_v4().to_string();
    let answer = env.shared.wait_permission(&request_id);
    env.shared.emit(Event::PermissionRequest(PermissionRequest {
        request_id: request_id.clone(),
        tool_name: tool.to_string(),
        tool_use_id: Some(tool_use_id.to_string()),
        input: input.clone(),
        decision_reason: None,
        blocked_path: None,
        permission_suggestions: Value::Null,
        mcp_server,
    }));
    let decision = tokio::select! {
        d = answer => d.ok(),
        () = token.cancelled() => {
            env.shared.forget_permission(&request_id);
            env.shared.emit(Event::PermissionCancelled { request_id });
            return Err(ToolOutput { interrupt: true, ..ToolOutput::error("Stopped by the user.") });
        }
    };
    match decision {
        Some(PermissionDecision::Allow { updated_input }) => Ok(non_null(updated_input, input)),
        Some(PermissionDecision::AllowAlways { updated_input, .. }) => {
            env.allow(allow_key(tool, &input));
            Ok(non_null(updated_input, input))
        }
        Some(PermissionDecision::Deny { message, interrupt }) => Err(ToolOutput {
            text: if message.is_empty() {
                "The user refused this.".into()
            } else {
                format!("The user refused this: {message}")
            },
            is_error: true,
            interrupt,
            ..Default::default()
        }),
        None => Err(ToolOutput::error("The session ended.")),
    }
}

fn non_null(updated: Value, original: Value) -> Value {
    if updated.is_null() || updated == json!({}) {
        original
    } else {
        updated
    }
}

/// What "always allow" remembers: the exact command, or the tool.
pub fn allow_key(tool: &str, input: &Value) -> String {
    match tool {
        "Bash" => format!("Bash:{}", input["command"].as_str().unwrap_or_default()),
        other => other.to_string(),
    }
}

/// Whether `command` only reads inside the folders the agent may read.
pub fn reads_only(env: &Env, command: &str) -> bool {
    let Some(cwd) = env.read_dirs.first() else {
        return false;
    };
    let Ok(cwd) = shlex::try_quote(&cwd.to_string_lossy()).map(|q| q.into_owned()) else {
        return false;
    };
    agent_core::read_only::reads_within(&format!("cd {cwd} && {command}"), &env.read_dirs)
}

// MARK: Shell

/// How a command ended.
#[derive(Debug, Default, PartialEq)]
pub struct Ran {
    pub output: String,
    pub code: Option<i32>,
    pub timed_out: bool,
    pub stopped: bool,
}

/// Keeps a command's output: all of it up to a cap, then its tail.
#[derive(Default)]
struct Collected {
    bytes: Vec<u8>,
    dropped: usize,
}

const COLLECT_CAP: usize = 32 << 20;

impl Collected {
    /// The output as text, noting where bytes were dropped. The note goes
    /// between the raw buffer's two halves, each decoded on its own, so it
    /// can't fall inside a character.
    fn text(&self) -> String {
        if self.dropped == 0 {
            return String::from_utf8_lossy(&self.bytes).into_owned();
        }
        let keep = (COLLECT_CAP / 4).min(self.bytes.len());
        format!(
            "{}\n… [{} bytes not kept] …\n{}",
            String::from_utf8_lossy(&self.bytes[..keep]),
            self.dropped,
            String::from_utf8_lossy(&self.bytes[keep..])
        )
    }

    fn push(&mut self, chunk: &[u8]) {
        self.bytes.extend_from_slice(chunk);
        if self.bytes.len() > COLLECT_CAP {
            let cut = self.bytes.len() - COLLECT_CAP / 2;
            let keep = COLLECT_CAP / 4;
            self.bytes.drain(keep..keep + cut);
            self.dropped += cut;
        }
    }
}

/// How long output may keep coming once the command itself has ended:
/// something it left running in the background may hold the pipe open.
const DRAIN_GRACE: Duration = Duration::from_millis(500);

/// Builds the process for `command`: in the container when the session has
/// one, in a process group of its own, inside the plan-mode sandbox when
/// `read_only`.
fn command_process(
    env: &Env,
    command: &str,
    read_only: bool,
) -> std::io::Result<(
    tokio::process::Command,
    Option<agent_core::container::ExecGuard>,
)> {
    let mut cmd = tokio::process::Command::new("bash");
    cmd.arg("-lc")
        .arg(command)
        .current_dir(&env.cwd)
        .envs(env.env.iter().cloned());
    let (mut cmd, guard) = match &env.container {
        Some(container) => {
            let (cmd, guard) = container.wrap(cmd, false);
            (cmd, Some(guard))
        }
        None => (cmd, None),
    };
    if read_only {
        crate::sandbox::read_only(&mut cmd, env, guard.is_some())?;
    }
    let cmd = process_tree::local(cmd, Isolation::Shared);
    Ok((cmd, guard))
}

/// Runs `command`, keeping its combined output, until it ends, `timeout`
/// passes or `token` is cancelled.
pub async fn run_command(
    env: &Env,
    command: &str,
    timeout: Duration,
    token: &CancelToken,
    read_only: bool,
) -> std::io::Result<Ran> {
    let (mut cmd, _guard) = command_process(env, command, read_only)?;
    let (mut reader, writer) = std::io::pipe()?;
    cmd.stdin(Stdio::null())
        .stdout(writer.try_clone()?)
        .stderr(writer)
        .kill_on_drop(true);
    let mut child = cmd.spawn()?;
    // The pipe ends with the command's own copies of its writer.
    drop(cmd);
    let pid = child.id();
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<Vec<u8>>();
    std::thread::spawn(move || {
        let mut buf = vec![0u8; 64 * 1024];
        loop {
            match reader.read(&mut buf) {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    if tx.send(buf[..n].to_vec()).is_err() {
                        break;
                    }
                }
            }
        }
    });
    let mut out = Collected::default();
    let mut ran = Ran::default();
    let deadline = tokio::time::sleep(timeout);
    tokio::pin!(deadline);
    // Armed once the command ends, and not pushed back by more output: a
    // process it left in the background may write to the pipe for ever.
    let drain = tokio::time::sleep(Duration::from_secs(365 * 86_400));
    tokio::pin!(drain);
    let mut deadline_passed = false;
    let mut status = None;
    let mut eof = false;
    let kill = |pid: Option<u32>| {
        if let Some(pid) = pid {
            process_tree::kill_tree(pid);
        }
    };
    loop {
        if eof && status.is_some() {
            break;
        }
        tokio::select! {
            chunk = rx.recv(), if !eof => match chunk {
                Some(chunk) => out.push(&chunk),
                None => eof = true,
            },
            s = child.wait(), if status.is_none() => {
                status = Some(s?);
                drain.as_mut().reset(tokio::time::Instant::now() + DRAIN_GRACE);
            },
            () = &mut deadline, if !deadline_passed => {
                deadline_passed = true;
                if status.is_some() {
                    break;
                }
                ran.timed_out = true;
                kill(pid);
            },
            // Stop ends the command, or, once it has ended, the wait for
            // what it left behind.
            () = token.cancelled(), if !ran.stopped => {
                if status.is_some() {
                    break;
                }
                ran.stopped = true;
                kill(pid);
            },
            () = &mut drain, if status.is_some() => break,
        }
    }
    // Whatever arrived meanwhile.
    while let Ok(chunk) = rx.try_recv() {
        out.push(&chunk);
    }
    ran.code = status.and_then(|s| s.code());
    ran.output = out.text();
    Ok(ran)
}

/// `output` cut to `max` characters, its head and tail kept, the whole of
/// it saved to `spill` when given.
pub fn fit_output(output: &str, max: usize, spill: Option<&Path>) -> String {
    let count = output.chars().count();
    if count <= max {
        return output.to_string();
    }
    let half = max / 2;
    let head: String = output.chars().take(half).collect();
    let tail: String = output.chars().skip(count - half).collect();
    let saved = spill.and_then(|path| {
        let written = path
            .parent()
            .map_or(Ok(()), std::fs::create_dir_all)
            .and_then(|()| std::fs::write(path, output));
        match written {
            Ok(()) => Some(path.display().to_string()),
            Err(e) => {
                tracing::warn!("saving output to {}: {e}", path.display());
                None
            }
        }
    });
    let note = match saved {
        Some(path) => format!(
            "\n\n… [{} characters omitted; the whole output is in {path}] …\n\n",
            count - max
        ),
        None => format!("\n\n… [{} characters omitted] …\n\n", count - max),
    };
    format!("{head}{note}{tail}")
}

/// The model's `bash` call.
pub async fn bash(env: &Env, args: &Value, token: &CancelToken, read_only: bool) -> ToolOutput {
    let Some(command) = args["command"].as_str().filter(|c| !c.trim().is_empty()) else {
        return ToolOutput::error("`command` is missing.");
    };
    let settings = &env.settings;
    if args["run_in_background"].as_bool() == Some(true) {
        return start_background(env, command, read_only);
    }
    let secs = args["timeout_s"]
        .as_u64()
        .unwrap_or(settings.bash_timeout_s)
        .clamp(1, settings.max_timeout_s);
    let ran = match run_command(env, command, Duration::from_secs(secs), token, read_only).await {
        Ok(ran) => ran,
        Err(e) => return ToolOutput::error(format!("The command could not start: {e}")),
    };
    let spill = settings.spill.then(|| env.output_path("output"));
    let mut text = fit_output(
        ran.output.trim_end(),
        settings.max_output_chars,
        spill.as_deref(),
    );
    if !text.is_empty() {
        text.push('\n');
    }
    let status = if ran.stopped {
        "[stopped by the user]".to_string()
    } else if ran.timed_out {
        format!("[timed out after {secs} s; the command was stopped]")
    } else {
        match ran.code {
            Some(code) => format!("[exit code {code}]"),
            None => "[ended by a signal]".to_string(),
        }
    };
    text.push_str(&status);
    ToolOutput {
        is_error: ran.code.is_some_and(|c| c != 0) || ran.timed_out,
        interrupt: ran.stopped,
        text,
        ..Default::default()
    }
}

/// Starts `command` in the background, its output going to a file; the
/// agent hears when it ends.
fn start_background(env: &Env, command: &str, read_only: bool) -> ToolOutput {
    let id = format!("bash-{}", &uuid::Uuid::new_v4().simple().to_string()[..8]);
    let log = env.outputs_dir().join(format!("{id}.log"));
    let started = (|| -> std::io::Result<tokio::process::Child> {
        std::fs::create_dir_all(env.outputs_dir())?;
        let file = std::fs::File::create(&log)?;
        let (mut cmd, guard) = command_process(env, command, read_only)?;
        cmd.stdin(Stdio::null())
            .stdout(file.try_clone()?)
            .stderr(file)
            .kill_on_drop(true);
        let child = cmd.spawn()?;
        // The container keeps the command running on its own.
        std::mem::forget(guard);
        Ok(child)
    })();
    let mut child = match started {
        Ok(child) => child,
        Err(e) => return ToolOutput::error(format!("The command could not start: {e}")),
    };
    let token = CancelToken::default();
    let description: String = command
        .lines()
        .next()
        .unwrap_or(command)
        .chars()
        .take(80)
        .collect();
    env.shared.add_background(
        BackgroundTask {
            id: id.clone(),
            kind: "local_bash".into(),
            description: description.clone(),
        },
        token.clone(),
    );
    let shared = env.shared.clone();
    let started_id = id.clone();
    let pid = child.id();
    let log_path = log.clone();
    tokio::spawn(async move {
        let (status, stopped) = tokio::select! {
            s = child.wait() => (s.ok(), false),
            () = token.cancelled() => {
                if let Some(pid) = pid {
                    process_tree::kill_tree(pid);
                }
                (child.wait().await.ok(), true)
            }
        };
        let code = status.and_then(|s| s.code());
        let state = if stopped {
            "killed"
        } else if code == Some(0) {
            "completed"
        } else {
            "failed"
        };
        let summary = match code {
            Some(code) => {
                format!("Background command \"{description}\" {state} (exit code {code})")
            }
            None => format!("Background command \"{description}\" {state}"),
        };
        // The turn that acts on it is asked for before the task leaves the
        // list, so nothing watching the list sees the session idle between.
        if !stopped {
            let tail = tail_of(&log_path, 2_000);
            shared.notify(format!(
                "{summary}. Its output is in {}.{}",
                log_path.display(),
                if tail.is_empty() {
                    String::new()
                } else {
                    format!(" It ends with:\n{tail}")
                }
            ));
        }
        shared.end_background(&id);
        shared.emit(Event::System {
            subtype: "task_notification".into(),
            raw: json!({
                "task_id": id,
                "status": state,
                "summary": summary,
                "output_file": log_path,
            }),
        });
    });
    ToolOutput::ok(format!(
        "Started in the background as {started_id}; you'll be told when it ends. Its output goes to {}.",
        log.display()
    ))
}

/// The last `chars` characters of the file at `path`.
fn tail_of(path: &Path, chars: usize) -> String {
    let text = std::fs::read(path)
        .map(|b| String::from_utf8_lossy(&b).into_owned())
        .unwrap_or_default();
    let count = text.chars().count();
    text.chars()
        .skip(count.saturating_sub(chars))
        .collect::<String>()
        .trim_end()
        .to_string()
}

// MARK: Girard's tools

pub fn todo_write(env: &Env, args: &Value) -> ToolOutput {
    let Some(todos) = args["todos"].as_array() else {
        return ToolOutput::error("`todos` must be an array.");
    };
    *env.todos.lock().unwrap_or_else(PoisonError::into_inner) = Value::Array(todos.clone());
    ToolOutput::ok("Updated the to-do list.")
}

pub async fn ask_user(env: &Env, call_id: &str, args: Value, token: &CancelToken) -> ToolOutput {
    if !args["questions"].is_array() {
        return ToolOutput::error("`questions` must be an array.");
    }
    match ask_permission(env, ASK_USER, call_id, args, None, token).await {
        Ok(answered) => {
            let answers = answered["answers"].as_object().cloned().unwrap_or_default();
            if answers.is_empty() {
                return ToolOutput::ok("The user didn't answer.");
            }
            let mut text = String::from("The user answered: ");
            let parts: Vec<String> = answers
                .iter()
                .map(|(q, a)| format!("\"{q}\"=\"{}\"", a.as_str().unwrap_or_default()))
                .collect();
            text.push_str(&parts.join(", "));
            if let Some(notes) = answered["annotations"].as_object() {
                for (q, note) in notes {
                    if let Some(preview) = note["preview"].as_str() {
                        text.push_str(&format!("\nThe preview picked for \"{q}\":\n{preview}"));
                    }
                }
            }
            text.push_str(". Go on with these answers in mind.");
            ToolOutput::ok(text)
        }
        Err(refused) => refused,
    }
}

pub async fn exit_plan(env: &Env, call_id: &str, args: Value, token: &CancelToken) -> ToolOutput {
    if args["plan"].as_str().is_none_or(|p| p.trim().is_empty()) {
        return ToolOutput::error("`plan` is missing.");
    }
    match ask_permission(env, EXIT_PLAN, call_id, args, None, token).await {
        Ok(_) => ToolOutput::ok(
            "The user approved your plan, and you've left plan mode. Carry it out now, keeping your to-do list up to date.",
        ),
        Err(refused) => refused,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn capped_output_notes_the_gap_whatever_its_bytes() {
        let mut out = Collected::default();
        // Multi-byte characters and invalid bytes across the cap.
        let chunk: Vec<u8> = "é€😀"
            .bytes()
            .chain([0xff, 0xfe])
            .cycle()
            .take(1 << 20)
            .collect();
        for _ in 0..40 {
            out.push(&chunk);
        }
        assert!(out.dropped > 0);
        let text = out.text();
        assert!(text.contains("bytes not kept"));
        assert!(text.starts_with('é'));
    }

    #[test]
    fn long_output_keeps_head_and_tail_and_spills() {
        let dir = tempfile::tempdir().unwrap();
        let spill = dir.path().join("out.txt");
        let output: String = (0..1000).map(|i| format!("line {i}\n")).collect();
        let fitted = fit_output(&output, 200, Some(&spill));
        assert!(fitted.starts_with("line 0\n"));
        assert!(fitted.trim_end().ends_with("line 999"));
        assert!(fitted.contains(&spill.display().to_string()));
        assert_eq!(std::fs::read_to_string(&spill).unwrap(), output);
        assert_eq!(fit_output("short", 200, Some(&spill)), "short");
    }
}
