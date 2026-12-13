//! The agent: one task per session that runs its turns. Each turn sends the
//! conversation to the model, runs the tools it calls, and goes on until it
//! answers without one; the model may rewrite its own transcript between
//! rounds, and the meter after each tool result tells it what it has used.

use std::{
    path::PathBuf,
    sync::{Arc, PoisonError},
    time::{Duration, Instant},
};

use agent_core::{ContentBlock, Event, ImageData, ResultInfo, SlashCommand, ToolResult, WireApi};
use futures::StreamExt as _;
use model_gateway::{CallOpts, Client, SendError, ir};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::{
    AUTH_FAILED, FULL_ACCESS, PLAN, context,
    meter::{Meter, Totals},
    process::{CancelToken, Command, Shared, UserInput},
    prompt::{self, PromptContext},
    tools::{self, Env, ToolOutput},
    transcript::{ReadBack, Transcript},
};

/// What a session keeps besides its transcript, to resume from.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct SavedState {
    pub model: String,
    pub wire: Option<WireApi>,
    pub meter: Meter,
    #[serde(default)]
    pub allow: Vec<String>,
    #[serde(default)]
    pub todos: Value,
}

/// What the session's turns and its sub-agents share.
pub struct Ctx {
    pub shared: Arc<Shared>,
    pub env: Arc<Env>,
    pub client: Client,
    pub provider: String,
    pub mcp: crate::mcp::Hub,
    /// Agents plugins define, by name: (description, prompt).
    pub agents: Vec<(String, String, String)>,
    pub project_instructions: Vec<(PathBuf, String)>,
    /// What the session has used, sub-agents included.
    pub meter: std::sync::Mutex<Meter>,
    /// Where each request's usage is logged.
    pub log: std::sync::Mutex<PathBuf>,
    /// Plugins' slash commands: (name, description, hint, prompt).
    pub plugin_commands: Vec<(String, String, String, String)>,
    /// Plugins' hooks the user trusts.
    pub hooks: Vec<crate::plugins::Hook>,
    /// What SessionStart hooks added, for the first turn.
    pub session_context: std::sync::Mutex<Vec<String>>,
}

impl Ctx {
    /// Runs the plugins' `event` hooks.
    pub async fn hooks(
        &self,
        event: &str,
        tool: Option<&str>,
        mut input: Value,
    ) -> crate::plugins::HookOutcome {
        if self.hooks.is_empty() {
            return Default::default();
        }
        let session = self
            .log
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .parent()
            .and_then(|p| p.file_name())
            .map(|n| n.to_string_lossy().into_owned());
        input["hook_event_name"] = json!(event);
        input["cwd"] = json!(self.env.cwd);
        input["session_id"] = json!(session);
        crate::plugins::run_hooks(
            &self.hooks,
            event,
            tool,
            input,
            &self.env.cwd,
            &self.env.env,
        )
        .await
    }

    pub fn record(&self, model: &str, usage: &ir::Usage) {
        let log = self
            .log
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        self.meter
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .record(model, usage, Some(&log));
    }

    pub fn meter(&self) -> std::sync::MutexGuard<'_, Meter> {
        self.meter.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// A model's answer, gathered from its stream.
#[derive(Debug, Default)]
pub struct Reply {
    pub id: String,
    pub parts: Vec<ir::Part>,
    pub usage: ir::Usage,
}

impl Reply {
    pub fn calls(&self) -> Vec<ir::ToolCall> {
        self.parts
            .iter()
            .filter_map(|p| match p {
                ir::Part::ToolCall(c) => Some(c.clone()),
                _ => None,
            })
            .collect()
    }

    pub fn text(&self) -> String {
        self.parts
            .iter()
            .filter_map(ir::Part::as_text)
            .collect::<Vec<_>>()
            .join("")
    }
}

/// Why a request failed.
#[derive(Debug)]
pub enum Failure {
    Interrupted,
    Error(SendError),
}

/// How many times a request that failed for a passing reason is retried.
const RETRIES: u32 = 4;

fn transient(e: &SendError) -> bool {
    matches!(e.status, 408 | 429 | 500..=599)
}

fn too_long(e: &SendError) -> bool {
    let m = e.message.to_ascii_lowercase();
    e.status == 413
        || m.contains("prompt is too long")
        || m.contains("context length")
        || m.contains("context window")
        || m.contains("maximum context")
        || m.contains("too many tokens")
}

/// Streams `req`'s answer, showing it as it comes (nested under `parent`
/// for a sub-agent), retrying failures that may pass.
pub async fn stream_reply(
    ctx: &Ctx,
    req: &ir::Request,
    parent: Option<&str>,
    explicit_effort: bool,
    token: &CancelToken,
) -> Result<Reply, Failure> {
    stream_reply_shown(ctx, req, parent, explicit_effort, token, true).await
}

/// [`stream_reply`], shown in Girard's transcript only when `show`.
pub async fn stream_reply_shown(
    ctx: &Ctx,
    req: &ir::Request,
    parent: Option<&str>,
    explicit_effort: bool,
    token: &CancelToken,
    show: bool,
) -> Result<Reply, Failure> {
    let parent = parent.map(str::to_string);
    let emit = |event: Event| {
        if show {
            ctx.shared.emit(event);
        }
    };
    let mut attempt = 0;
    'attempts: loop {
        if token.is_cancelled() {
            return Err(Failure::Interrupted);
        }
        let opts = CallOpts {
            explicit_effort,
            initiator: None,
        };
        let sent = tokio::select! {
            s = ctx.client.stream(&ctx.provider, req.clone(), opts) => s,
            () = token.cancelled() => return Err(Failure::Interrupted),
        };
        let mut stream = match sent {
            Ok(stream) => stream,
            Err(e) if transient(&e) && attempt < RETRIES => {
                attempt += 1;
                retry_pause(ctx, attempt, &e, token).await?;
                continue;
            }
            Err(e) => return Err(Failure::Error(e)),
        };
        let mut reply = Reply::default();
        // Parts by stream index: text, reasoning (with its carrier), or a
        // call (id, name, kind, arguments).
        let mut parts: std::collections::BTreeMap<usize, Gathering> = Default::default();
        let mut started = false;
        loop {
            let event = tokio::select! {
                e = stream.next() => e,
                () = token.cancelled() => return Err(Failure::Interrupted),
            };
            let Some(event) = event else {
                break;
            };
            match event {
                ir::Event::Start { id, .. } => {
                    reply.id = id;
                    if !started {
                        started = true;
                        emit(Event::MessageStart {
                            parent_tool_use_id: parent.clone(),
                        });
                    }
                }
                ir::Event::PartStart { index, kind } => {
                    parts.insert(
                        index,
                        match kind {
                            ir::PartKind::Text => Gathering::Text(String::new()),
                            ir::PartKind::Reasoning => Gathering::Reasoning(String::new(), None),
                            ir::PartKind::ToolCall { id, name, kind } => {
                                Gathering::Call(id, name, kind, String::new())
                            }
                        },
                    );
                }
                ir::Event::TextDelta { index, text } => {
                    if let Some(Gathering::Text(t)) = parts.get_mut(&index) {
                        t.push_str(&text);
                    }
                    emit(Event::TextDelta {
                        parent_tool_use_id: parent.clone(),
                        text,
                    });
                }
                ir::Event::ReasoningDelta { index, text } => {
                    if let Some(Gathering::Reasoning(t, _)) = parts.get_mut(&index) {
                        t.push_str(&text);
                    }
                    emit(Event::ThinkingDelta {
                        parent_tool_use_id: parent.clone(),
                        text,
                    });
                }
                ir::Event::Carrier { index, carrier } => {
                    if let Some(Gathering::Reasoning(_, c)) = parts.get_mut(&index) {
                        *c = Some(carrier);
                    }
                }
                ir::Event::ToolArgsDelta { index, delta } => {
                    if let Some(Gathering::Call(_, _, _, args)) = parts.get_mut(&index) {
                        args.push_str(&delta);
                    }
                }
                ir::Event::PartStop { .. } | ir::Event::Stop(_) => {}
                ir::Event::Usage(usage) => reply.usage = usage,
                ir::Event::Error { status, message } => {
                    let e = SendError { status, message };
                    // A stream that broke before anything came can start over.
                    if transient(&e) && attempt < RETRIES && parts.is_empty() {
                        attempt += 1;
                        retry_pause(ctx, attempt, &e, token).await?;
                        continue 'attempts;
                    }
                    return Err(Failure::Error(e));
                }
            }
        }
        reply.parts = parts
            .into_values()
            .filter_map(Gathering::into_part)
            .collect();
        return Ok(reply);
    }
}

async fn retry_pause(
    ctx: &Ctx,
    attempt: u32,
    e: &SendError,
    token: &CancelToken,
) -> Result<(), Failure> {
    let delay = Duration::from_secs(2u64.pow(attempt));
    ctx.shared.emit(Event::System {
        subtype: "api_retry".into(),
        raw: json!({
            "attempt": attempt,
            "max_retries": RETRIES,
            "retry_delay_ms": delay.as_millis() as u64,
            "error_status": e.status,
            "error": e.message,
        }),
    });
    tokio::select! {
        () = tokio::time::sleep(delay) => Ok(()),
        () = token.cancelled() => Err(Failure::Interrupted),
    }
}

enum Gathering {
    Text(String),
    Reasoning(String, Option<ir::Carrier>),
    Call(String, String, ir::CallKindTag, String),
}

impl Gathering {
    fn into_part(self) -> Option<ir::Part> {
        Some(match self {
            Self::Text(text) if text.is_empty() => return None,
            Self::Text(text) => ir::Part::text(text),
            Self::Reasoning(text, carrier) => ir::Part::Reasoning { text, carrier },
            Self::Call(id, name, kind, args) => ir::Part::ToolCall(ir::ToolCall {
                id,
                name,
                kind: match kind {
                    ir::CallKindTag::Function => ir::CallKind::Function { arguments: args },
                    ir::CallKindTag::Custom => ir::CallKind::Custom { input: args },
                    ir::CallKindTag::LocalShell => {
                        let v: Value = serde_json::from_str(&args).unwrap_or_default();
                        ir::CallKind::LocalShell {
                            command: v["command"].clone(),
                            workdir: v["workdir"].clone(),
                            timeout_ms: v["timeout_ms"].clone(),
                        }
                    }
                },
            }),
        })
    }
}

/// Shows a reply as Girard's transcript has it.
pub fn emit_reply(ctx: &Ctx, reply: &Reply, parent: Option<&str>) {
    let content: Vec<ContentBlock> = reply
        .parts
        .iter()
        .filter_map(|p| match p {
            ir::Part::Text { text, .. } => Some(ContentBlock::Text(text.clone())),
            ir::Part::Reasoning { text, .. } if !text.is_empty() => {
                Some(ContentBlock::Thinking(text.clone()))
            }
            ir::Part::ToolCall(call) => Some(ContentBlock::ToolUse {
                id: call.id.clone(),
                name: tools::display_name(&call.name).to_string(),
                input: tools::parse_args(call).unwrap_or(Value::Null),
            }),
            _ => None,
        })
        .collect();
    if !content.is_empty() {
        ctx.shared.emit(Event::Assistant {
            message_id: Some(reply.id.clone()).filter(|id| !id.is_empty()),
            parent_tool_use_id: parent.map(str::to_string),
            content,
        });
    }
    ctx.shared.emit(Event::OutputTokens {
        parent_tool_use_id: parent.map(str::to_string),
        tokens: reply.usage.output,
    });
}

/// The tools on offer in `mode`; a sub-agent's (`sub`) can't ask the user
/// or start sub-agents of its own.
pub fn tool_specs(ctx: &Ctx, mode: &str, sub: bool) -> Vec<ir::Tool> {
    let env = &ctx.env;
    let mut specs = vec![tools::bash_spec(&env.settings)];
    if env.settings.file_tools {
        specs.extend(crate::fs::specs());
    }
    if !sub {
        specs.push(tools::todo_spec());
        specs.push(tools::ask_spec());
        // Offered in every mode, as Claude Code does: a plan approved
        // mid-turn leaves the tool list (and its prompt cache) unchanged.
        let _ = mode;
        specs.push(tools::exit_plan_spec());
        let agents: Vec<(String, String)> = ctx
            .agents
            .iter()
            .map(|(name, about, _)| (name.clone(), about.clone()))
            .collect();
        specs.push(tools::task_spec(&agents));
        if env.review.load(std::sync::atomic::Ordering::SeqCst) {
            specs.push(tools::report_findings_spec());
        }
    }
    specs.extend(ctx.mcp.tools());
    specs
}

/// Runs one tool call, asking first where the mode says to.
pub fn run_tool<'a>(
    ctx: &'a Arc<Ctx>,
    call: &'a ir::ToolCall,
    parent: Option<&'a str>,
    token: &'a CancelToken,
) -> futures::future::BoxFuture<'a, ToolOutput> {
    Box::pin(async move {
        let tool = tools::display_name(&call.name).to_string();
        let input = tools::parse_args(call).unwrap_or(Value::Null);
        let before = ctx
            .hooks(
                "PreToolUse",
                Some(&tool),
                json!({"tool_name": tool, "tool_input": input}),
            )
            .await;
        if let Some(why) = before.blocked {
            return ToolOutput::error(format!("A hook blocked this: {why}"));
        }
        let mut out = run_tool_inner(ctx, call, parent, token).await;
        let after = ctx
            .hooks(
                "PostToolUse",
                Some(&tool),
                json!({"tool_name": tool, "tool_input": input, "tool_response": out.text}),
            )
            .await;
        for extra in after.blocked.into_iter().chain(after.context) {
            out.text.push_str(&format!("\n\n[hook] {extra}"));
        }
        out
    })
}

async fn run_tool_inner(
    ctx: &Arc<Ctx>,
    call: &ir::ToolCall,
    parent: Option<&str>,
    token: &CancelToken,
) -> ToolOutput {
    let env = &ctx.env;
    let args = match tools::parse_args(call) {
        Ok(args) => args,
        Err(e) => return ToolOutput::error(e),
    };
    let mode = ctx.shared.live().mode;
    match call.name.as_str() {
        tools::BASH => {
            let command = args["command"].as_str().unwrap_or_default().to_string();
            let mut args = args;
            let mut sandboxed = false;
            if mode == PLAN {
                if !tools::reads_only(env, &command) {
                    if !crate::sandbox::available(env) {
                        return ToolOutput::error(
                            "Plan mode allows only commands that read files here. Propose your plan with ExitPlanMode once you know enough.",
                        );
                    }
                    sandboxed = true;
                }
            } else if mode != FULL_ACCESS
                && !tools::reads_only(env, &command)
                && !env.allowed(&tools::allow_key("Bash", &json!({ "command": command })))
            {
                let input = json!({ "command": command, "description": args["description"] });
                match tools::ask_permission(env, "Bash", &call.id, input, None, token).await {
                    Ok(updated) => {
                        if let Some(c) = updated["command"].as_str() {
                            args["command"] = json!(c);
                        }
                    }
                    Err(refused) => return refused,
                }
            }
            tools::bash(env, &args, token, sandboxed).await
        }
        tools::TODO_WRITE => tools::todo_write(env, &args),
        tools::ASK_USER => tools::ask_user(env, &call.id, args, token).await,
        tools::EXIT_PLAN => tools::exit_plan(env, &call.id, args, token).await,
        tools::REPORT_FINDINGS => ToolOutput::ok("Reported the findings."),
        tools::TASK if parent.is_none() => crate::subagent::run(ctx, &call.id, &args, token).await,
        name if crate::fs::handles(name) => crate::fs::call(ctx, call, &args, &mode, token).await,
        name if ctx.mcp.handles(name) => ctx.mcp.call(ctx, call, args, &mode, token).await,
        name => ToolOutput::error(format!("There is no tool named {name}.")),
    }
}

/// A tool's answer as Girard shows it.
pub fn shown(call: &ir::ToolCall, out: &ToolOutput) -> ToolResult {
    ToolResult {
        tool_use_id: call.id.clone(),
        content: out.text.clone(),
        images: out.images.clone(),
        is_error: out.is_error,
        patch: out.patch.clone(),
    }
}

/// A tool's answer as the model gets it.
pub fn result_part(call: &ir::ToolCall, out: &ToolOutput, extra: Option<&str>) -> ir::Part {
    let mut text = out.text.clone();
    if let Some(extra) = extra {
        if !text.is_empty() {
            text.push_str("\n\n");
        }
        text.push_str(extra);
    }
    let mut content = vec![ir::Part::text(text)];
    content.extend(out.images.iter().map(|i: &ImageData| {
        ir::Part::Image(ir::Image::Base64 {
            media_type: i.media_type.clone(),
            data: i.data.clone(),
        })
    }));
    ir::Part::ToolResult {
        call_id: call.id.clone(),
        content,
        is_error: out.is_error,
    }
}

/// A message from the user (or of the harness's own) as model input.
pub fn user_parts(input: &UserInput) -> Vec<ir::Part> {
    let files: Vec<&std::path::Path> = input
        .attachments
        .iter()
        .filter(|a| matches!(a, agent_core::Attachment::File { .. }))
        .map(|a| a.path())
        .collect();
    let mut parts = vec![ir::Part::text(agent_core::with_files_note(
        &input.text,
        &files,
    ))];
    for a in &input.attachments {
        if let agent_core::Attachment::Image { .. } = a {
            match a.read_image() {
                Ok(image) => parts.push(ir::Part::Image(ir::Image::Base64 {
                    media_type: image.media_type,
                    data: image.data,
                })),
                Err(e) => parts.push(ir::Part::text(format!(
                    "(The picture couldn't be read: {e:#})"
                ))),
            }
        }
    }
    parts
}

/// How a message the user sent while the agent worked reaches it, in the
/// next tool result's message.
pub const STEERED: &str = "The user sent a new message while you were working:\n";

/// A session's agent: its conversation and what it has used.
pub struct Agent {
    pub ctx: Arc<Ctx>,
    pub session_id: String,
    pub session_dir: PathBuf,
    pub history: Vec<ir::Message>,
    pub transcript: Transcript,
}

/// How a turn ended.
enum End {
    Done,
    Interrupted,
    Failed(String),
}

impl Agent {
    pub fn state_path(dir: &std::path::Path) -> PathBuf {
        dir.join("state.json")
    }

    pub fn save(&self) {
        let env = &self.ctx.env;
        let state = SavedState {
            model: self.ctx.shared.live().model,
            wire: Some(self.transcript.wire),
            meter: self.ctx.meter().snapshot(),
            allow: env
                .allow
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .iter()
                .cloned()
                .collect(),
            todos: env
                .todos
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .clone(),
        };
        let written = serde_json::to_vec_pretty(&state)
            .map_err(anyhow::Error::from)
            .and_then(|bytes| {
                crate::transcript::write_atomic(&Self::state_path(&self.session_dir), &bytes)
            })
            .and_then(|()| {
                if self.history.is_empty() {
                    Ok(())
                } else {
                    let mut t = Transcript::new(self.transcript.path.clone(), self.transcript.wire);
                    t.write(&self.history)
                }
            });
        if let Err(e) = written {
            tracing::warn!("saving session {}: {e:#}", self.session_id);
        }
    }

    fn system_prompt(&self, mode: &str) -> String {
        prompt::system_prompt(&PromptContext {
            cwd: &self.ctx.env.cwd,
            transcript: &self.transcript.path,
            wire: self.transcript.wire,
            settings: &self.ctx.env.settings,
            plan_mode: mode == PLAN,
            subagents: true,
            mcp_instructions: &self.ctx.mcp.instructions(),
            project_instructions: &self.ctx.project_instructions,
        })
    }

    pub fn commands(&self) -> Vec<SlashCommand> {
        let mut commands = Self::builtin_commands();
        commands.extend(
            self.ctx
                .plugin_commands
                .iter()
                .map(|(name, description, hint, _)| SlashCommand {
                    name: name.clone(),
                    description: description.clone(),
                    argument_hint: hint.clone(),
                }),
        );
        commands
    }

    /// Runs the SessionStart hooks; what they say joins the first turn.
    pub async fn session_start(&self) {
        let outcome = self
            .ctx
            .hooks("SessionStart", None, json!({"source": "startup"}))
            .await;
        self.ctx
            .session_context
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .extend(outcome.context);
    }

    fn builtin_commands() -> Vec<SlashCommand> {
        let command = |name: &str, description: &str, hint: &str| SlashCommand {
            name: name.into(),
            description: description.into(),
            argument_hint: hint.into(),
        };
        vec![
            command("clear", "Clear the conversation and start a fresh one", ""),
            command(
                "compact",
                "Summarize the conversation so far to free context",
                "[what to keep]",
            ),
            command(
                "code-review",
                "Review the current changes",
                "[what to review]",
            ),
        ]
    }

    /// The actor: runs turns as Girard asks until the session ends.
    pub async fn run(mut self, mut commands: tokio::sync::mpsc::UnboundedReceiver<Command>) {
        while let Some(command) = commands.recv().await {
            match command {
                Command::Kill => break,
                Command::Send(input, token) => {
                    self.ctx.shared.install(&token);
                    self.handle(Some(input), false).await;
                }
                Command::BackgroundDone(token) => {
                    self.ctx.shared.install(&token);
                    self.handle(None, true).await;
                }
            }
            if self
                .ctx
                .shared
                .ended
                .load(std::sync::atomic::Ordering::SeqCst)
            {
                break;
            }
        }
        self.save();
    }

    async fn handle(&mut self, input: Option<UserInput>, by_harness: bool) {
        let text = input
            .as_ref()
            .map(|i| i.text.trim().to_string())
            .unwrap_or_default();
        if text == "/clear" {
            return self.clear();
        }
        if let Some(rest) = text.strip_prefix("/compact")
            && (rest.is_empty() || rest.starts_with(char::is_whitespace))
        {
            let token = self.ctx.shared.turn_token();
            let started = Instant::now();
            let result = self.compact(rest.trim(), &token).await;
            self.finish_gate();
            self.save();
            return self.emit_result(started, 0, Totals::default(), result.err());
        }
        let mut input = input;
        // `/code-review [target]`, as a word of its own: `/code-reviewer`
        // may be a plugin's command.
        let review = text
            .strip_prefix("/code-review")
            .filter(|rest| rest.is_empty() || rest.starts_with(char::is_whitespace));
        if let Some(input) = input.as_mut() {
            if let Some(rest) = review {
                self.ctx
                    .env
                    .review
                    .store(true, std::sync::atomic::Ordering::SeqCst);
                input.text = crate::subagent::review_prompt(rest.trim());
            } else if let Some(rest) = text.strip_prefix('/') {
                let (name, args) = rest.split_once(char::is_whitespace).unwrap_or((rest, ""));
                let found = self.ctx.plugin_commands.iter().find(|(n, ..)| {
                    n == name || n.split_once(':').is_some_and(|(_, short)| short == name)
                });
                if let Some((_, _, _, prompt)) = found {
                    input.text = if prompt.contains("$ARGUMENTS") {
                        prompt.replace("$ARGUMENTS", args.trim())
                    } else if args.trim().is_empty() {
                        prompt.clone()
                    } else {
                        format!("{prompt}\n\n{}", args.trim())
                    };
                }
            }
            // What hooks add goes after the prompt the turn really sends.
            let submitted = self
                .ctx
                .hooks("UserPromptSubmit", None, json!({ "prompt": input.text }))
                .await;
            if let Some(why) = submitted.blocked {
                self.ctx
                    .env
                    .review
                    .store(false, std::sync::atomic::Ordering::SeqCst);
                self.finish_gate();
                let why = format!("A hook blocked the prompt: {why}");
                return self.emit_result(Instant::now(), 0, Totals::default(), Some(why));
            }
            let started = std::mem::take(
                &mut *self
                    .ctx
                    .session_context
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner),
            );
            for extra in submitted.context.into_iter().chain(started) {
                input.text.push_str(&format!("\n\n{extra}"));
            }
        }
        if by_harness {
            self.ctx.shared.emit(Event::TurnStarted);
        }
        self.turn(input).await;
        self.ctx
            .env
            .review
            .store(false, std::sync::atomic::Ordering::SeqCst);
    }

    fn clear(&mut self) {
        self.history.clear();
        {
            let mut meter = self.ctx.meter();
            *meter = Meter::default();
            meter.start();
        }
        *self
            .ctx
            .env
            .todos
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = json!([]);
        self.session_id = uuid::Uuid::new_v4().to_string();
        self.session_dir = self.session_dir.with_file_name(&self.session_id);
        self.transcript = Transcript::new(
            self.session_dir.join("transcript.json"),
            self.transcript.wire,
        );
        *self.ctx.log.lock().unwrap_or_else(PoisonError::into_inner) =
            self.session_dir.join("usage.jsonl");
        self.ctx.shared.emit(Event::ConversationReset);
        self.emit_init();
        self.finish_gate();
        self.save();
        self.emit_result(Instant::now(), 0, Totals::default(), None);
    }

    pub fn emit_init(&self) {
        let live = self.ctx.shared.live();
        let mut tools: Vec<String> = tool_specs(&self.ctx, &live.mode, false)
            .iter()
            .map(|t| tools::display_name(&t.name).to_string())
            .collect();
        tools.dedup();
        self.ctx.shared.emit(Event::Init {
            session_id: self.session_id.clone(),
            model: live.model,
            cwd: self.ctx.env.cwd.display().to_string(),
            permission_mode: live.mode,
            tools,
            mcp_problems: self.ctx.mcp.problems(),
        });
    }

    /// Ends the turn's hold on the session. Messages steered in as it
    /// ended, and background tasks that ended meanwhile, start the next.
    fn finish_gate(&self) {
        let mut gate = self.ctx.shared.gate();
        let steered: Vec<UserInput> = gate.steered.drain(..).collect();
        if !steered.is_empty() {
            drop(gate);
            let text = steered
                .iter()
                .map(|s| s.text.as_str())
                .collect::<Vec<_>>()
                .join("\n\n");
            let attachments = steered.into_iter().flat_map(|s| s.attachments).collect();
            self.ctx.shared.dispatch(false, |token| {
                Command::Send(UserInput { text, attachments }, token)
            });
        } else if !gate.notices.is_empty() {
            drop(gate);
            self.ctx.shared.dispatch(false, Command::BackgroundDone);
        } else {
            gate.running = false;
        }
    }

    fn emit_result(&self, started: Instant, turns: u64, used: Totals, error: Option<String>) {
        self.ctx.shared.emit(Event::Result(ResultInfo {
            subtype: if error.is_some() { "error" } else { "success" }.into(),
            is_error: error.is_some(),
            result: error,
            duration_ms: started.elapsed().as_millis() as u64,
            num_turns: turns,
            usage: used.usage(),
        }));
    }

    fn emit_context(&self, system: &str, tools: &[ir::Tool]) {
        let model = self.ctx.shared.live().model;
        self.ctx.shared.set_context(context::usage(
            &model,
            system,
            tools,
            &self.history,
            Some(self.ctx.meter().context),
        ));
    }

    /// One turn: from the user's message to the model's last answer.
    async fn turn(&mut self, input: Option<UserInput>) {
        let token = self.ctx.shared.turn_token();
        let started = Instant::now();
        let mut parts = input.as_ref().map(user_parts).unwrap_or_default();
        parts.extend(self.notices());
        if parts.is_empty() {
            self.finish_gate();
            return;
        }
        // A model switch may change the transcript's format.
        let model = self.ctx.shared.live().model;
        let wire = crate::transcript_wire(&self.ctx.client, &self.ctx.provider, &model).await;
        if wire != self.transcript.wire {
            self.transcript = Transcript::new(self.transcript.path.clone(), wire);
        }
        self.history.push(ir::Message::new(ir::Role::User, parts));
        let mut rounds = 0u64;
        let mut used = Totals::default();
        let mut compacted_for_length = false;
        let end = loop {
            if token.is_cancelled() {
                break End::Interrupted;
            }
            let live = self.ctx.shared.live();
            let specs = tool_specs(&self.ctx, &live.mode, false);
            let system = self.system_prompt(&live.mode);
            if let Err(e) = self.compact_if_full(&system, &specs, &token).await {
                break e;
            }
            let settings = &self.ctx.env.settings;
            if settings.self_managed_context
                && let Err(e) = self.transcript.write(&self.history)
            {
                tracing::warn!("writing the transcript: {e:#}");
            }
            let req = ir::Request {
                model: live.model.clone(),
                system: vec![ir::Part::text(system.clone())],
                messages: self.history.clone(),
                tools: specs.clone(),
                reasoning: live.effort.clone().map(|effort| ir::Reasoning {
                    effort: Some(effort),
                    budget: None,
                    summary: true,
                }),
                stream: true,
                ..Default::default()
            };
            let reply =
                match stream_reply(&self.ctx, &req, None, live.effort.is_some(), &token).await {
                    Ok(reply) => reply,
                    Err(Failure::Interrupted) => break End::Interrupted,
                    Err(Failure::Error(e)) if too_long(&e) && !compacted_for_length => {
                        compacted_for_length = true;
                        if let Err(end) = self.compact("", &token).await.map_err(End::Failed) {
                            break end;
                        }
                        continue;
                    }
                    Err(Failure::Error(e)) => break End::Failed(failure_text(&e)),
                };
            rounds += 1;
            used.add(Totals::of(&reply.usage));
            self.ctx.record(&live.model, &reply.usage);
            emit_reply(&self.ctx, &reply, None);
            let calls = reply.calls();
            let before = self.history.clone();
            self.history
                .push(ir::Message::new(ir::Role::Assistant, reply.parts.clone()));
            if calls.is_empty() {
                let steered = self.take_steered_or_stop();
                if steered.is_empty() {
                    self.emit_context(&system, &specs);
                    break End::Done;
                }
                self.history.push(ir::Message::new(ir::Role::User, steered));
                continue;
            }
            let mut outputs = Vec::with_capacity(calls.len());
            for call in &calls {
                let out = if token.is_cancelled() {
                    ToolOutput {
                        interrupt: true,
                        ..ToolOutput::error("Stopped by the user before it ran.")
                    }
                } else {
                    run_tool(&self.ctx, call, None, &token).await
                };
                if out.interrupt {
                    token.cancel();
                }
                outputs.push(out);
            }
            self.ctx.shared.emit(Event::ToolResults {
                parent_tool_use_id: None,
                results: calls
                    .iter()
                    .zip(&outputs)
                    .map(|(c, o)| shown(c, o))
                    .collect(),
            });
            // The model's edit of its transcript replaces what it was sent.
            let mut note = None;
            if self.ctx.env.settings.self_managed_context {
                match self.transcript.read_back(&before) {
                    ReadBack::Unchanged => {}
                    ReadBack::Edited(edited) => {
                        let assistant = self.history.pop();
                        self.history = edited;
                        self.history.extend(assistant);
                        self.ctx.shared.emit(Event::System {
                            subtype: "transcript_edited".into(),
                            raw: json!({ "messages": self.history.len() }),
                        });
                    }
                    ReadBack::Reverted(why) => {
                        note = Some(format!(
                            "[girard] Your edit of the transcript was undone: {why}"
                        ));
                    }
                }
            }
            let footer = self
                .ctx
                .env
                .settings
                .footer
                .then(|| self.ctx.meter().footer());
            let extra = [note, footer]
                .into_iter()
                .flatten()
                .collect::<Vec<_>>()
                .join("\n");
            let last = calls.len() - 1;
            let mut results: Vec<ir::Part> = calls
                .iter()
                .zip(&outputs)
                .enumerate()
                .map(|(i, (c, o))| {
                    result_part(
                        c,
                        o,
                        (i == last && !extra.is_empty()).then_some(extra.as_str()),
                    )
                })
                .collect();
            results.extend(self.take_steered());
            results.extend(self.notices());
            self.history.push(ir::Message::new(ir::Role::User, results));
            self.emit_context(&system, &specs);
            self.save();
        };
        self.answer_open_calls();
        self.save();
        match end {
            // The gate closed as the last answer came.
            End::Done => self.emit_result(started, rounds, used, None),
            End::Failed(e) => {
                self.ctx.shared.emit(Event::Result(ResultInfo {
                    subtype: "error".into(),
                    is_error: true,
                    result: Some(e),
                    duration_ms: started.elapsed().as_millis() as u64,
                    num_turns: rounds,
                    usage: used.usage(),
                }));
                self.finish_gate();
            }
            End::Interrupted => {
                self.ctx.shared.emit(Event::Result(ResultInfo {
                    subtype: "interrupted".into(),
                    is_error: false,
                    result: None,
                    duration_ms: started.elapsed().as_millis() as u64,
                    num_turns: rounds,
                    usage: used.usage(),
                }));
                // Messages steered into the stopped turn go out next.
                self.finish_gate();
            }
        }
    }

    /// A turn that stopped between a call and its result: the calls are
    /// answered as stopped, so the conversation stays valid.
    fn answer_open_calls(&mut self) {
        let Some(last) = self.history.last() else {
            return;
        };
        if last.role != ir::Role::Assistant {
            return;
        }
        let results: Vec<ir::Part> = last
            .parts
            .iter()
            .filter_map(|p| match p {
                ir::Part::ToolCall(c) => Some(ir::Part::ToolResult {
                    call_id: c.id.clone(),
                    content: vec![ir::Part::text("Stopped by the user.")],
                    is_error: true,
                }),
                _ => None,
            })
            .collect();
        if !results.is_empty() {
            self.history.push(ir::Message::new(ir::Role::User, results));
        }
    }

    /// Messages the user steered in, as parts of the next user message.
    fn take_steered(&self) -> Vec<ir::Part> {
        let steered: Vec<UserInput> = self.ctx.shared.gate().steered.drain(..).collect();
        steered
            .iter()
            .flat_map(|s| {
                let mut parts = user_parts(s);
                if let Some(ir::Part::Text { text, .. }) = parts.first_mut() {
                    *text = format!("{STEERED}{text}");
                }
                parts
            })
            .collect()
    }

    /// The steered messages, or, when there are none, the turn's end: the
    /// gate closes in the same step, so none can slip in between.
    fn take_steered_or_stop(&self) -> Vec<ir::Part> {
        let mut gate = self.ctx.shared.gate();
        if gate.steered.is_empty() && gate.notices.is_empty() {
            gate.running = false;
            return Vec::new();
        }
        drop(gate);
        let mut parts = self.take_steered();
        parts.extend(self.notices());
        parts
    }

    /// Background tasks that ended, as parts of the next user message.
    fn notices(&self) -> Vec<ir::Part> {
        self.ctx
            .shared
            .gate()
            .notices
            .drain(..)
            .map(|n| ir::Part::text(format!("[girard] {n}")))
            .collect()
    }

    /// Compacts when the context passed the profile's threshold, or when
    /// the next request would hardly fit.
    async fn compact_if_full(
        &mut self,
        system: &str,
        tools: &[ir::Tool],
        token: &CancelToken,
    ) -> Result<(), End> {
        let model = self.ctx.shared.live().model;
        let window = context::window(&model) as f64;
        let estimate = context::usage(&model, system, tools, &self.history, None).used as f64;
        let last = self.ctx.meter().context as f64;
        let size = estimate.max(last);
        let at = self.ctx.env.settings.compact_at.unwrap_or(0.95);
        if size < at * window || self.history.len() < 3 {
            return Ok(());
        }
        self.compact("", token).await.map_err(End::Failed)
    }

    /// Replaces the conversation with the model's summary of it.
    pub async fn compact(&mut self, focus: &str, token: &CancelToken) -> Result<(), String> {
        if self.history.is_empty() {
            return Ok(());
        }
        let live = self.ctx.shared.live();
        let ask = format!(
            "Summarize the conversation above for yourself, to continue from it with nothing else: the task and the user's requests, decisions made, what is done and what is left, and the file paths, commands and facts you will need.{} Reply with the summary only.",
            if focus.is_empty() {
                String::new()
            } else {
                format!(" Keep especially: {focus}.")
            }
        );
        // The conversation as text within a budget, not resent as it is: a
        // conversation too long for the window would fail again.
        let mut budget = (context::window(&live.model) as usize * 4) / 2;
        let reply = loop {
            let req = ir::Request {
                model: live.model.clone(),
                system: vec![ir::Part::text(
                    "You summarize a coding agent's conversation.",
                )],
                messages: vec![ir::Message::new(
                    ir::Role::User,
                    vec![ir::Part::text(format!(
                        "<conversation>\n{}\n</conversation>\n\n{ask}",
                        conversation_text(&self.history, budget)
                    ))],
                )],
                stream: true,
                ..Default::default()
            };
            match stream_reply_shown(&self.ctx, &req, None, false, token, false).await {
                Ok(reply) => break reply,
                Err(Failure::Interrupted) => return Err("Stopped while compacting".into()),
                Err(Failure::Error(e)) if too_long(&e) && budget > 8_000 => budget /= 2,
                Err(Failure::Error(e)) => return Err(failure_text(&e)),
            }
        };
        self.ctx.record(&live.model, &reply.usage);
        let summary = reply.text();
        if summary.trim().is_empty() {
            return Err("The model gave no summary".into());
        }
        let pre_tokens = self.ctx.meter().context;
        self.history = vec![ir::Message::new(
            ir::Role::User,
            vec![ir::Part::text(format!(
                "This session continues from an earlier part of the conversation, summarized here:\n\n{summary}\n\nGo on from where it left off."
            ))],
        )];
        self.ctx.shared.emit(Event::System {
            subtype: "compact_boundary".into(),
            raw: json!({ "compact_metadata": { "pre_tokens": pre_tokens } }),
        });
        Ok(())
    }
}

/// Each tool result keeps at most this many characters in a compaction's
/// rendering of the conversation.
const COMPACT_RESULT_CHARS: usize = 2_000;

/// `messages` as plain text of at most about `budget` characters, for a
/// summary request: tool results cut to [`COMPACT_RESULT_CHARS`], pictures
/// named, and when it is still too long the start (the task) and the most
/// recent part kept.
pub fn conversation_text(messages: &[ir::Message], budget: usize) -> String {
    let cut = |text: &str, max: usize| -> String {
        let count = text.chars().count();
        if count <= max {
            return text.to_string();
        }
        let half = max / 2;
        let head: String = text.chars().take(half).collect();
        let tail: String = text.chars().skip(count - half).collect();
        format!("{head}\n… [{} characters left out] …\n{tail}", count - max)
    };
    let mut out = String::new();
    for m in messages {
        let who = match m.role {
            ir::Role::User => "User",
            ir::Role::Assistant => "Assistant",
        };
        for part in &m.parts {
            match part {
                ir::Part::Text { text, .. } => out.push_str(&format!("{who}: {text}\n\n")),
                ir::Part::Reasoning { .. } => {}
                ir::Part::Image(_) => out.push_str(&format!("{who}: [a picture]\n\n")),
                ir::Part::ToolCall(call) => {
                    let input = tools::parse_args(call).unwrap_or(Value::Null);
                    let input = cut(&input.to_string(), COMPACT_RESULT_CHARS);
                    out.push_str(&format!("Assistant called {}: {input}\n\n", call.name));
                }
                ir::Part::ToolResult { content, .. } => {
                    let text: Vec<&str> = content.iter().filter_map(ir::Part::as_text).collect();
                    let text = cut(&text.join("\n"), COMPACT_RESULT_CHARS);
                    out.push_str(&format!("Tool result: {text}\n\n"));
                }
            }
        }
    }
    // The task at the start, then as much of the end as fits.
    let count = out.chars().count();
    if count <= budget {
        return out;
    }
    let head_len = budget / 5;
    let head: String = out.chars().take(head_len).collect();
    let tail: String = out.chars().skip(count - (budget - head_len)).collect();
    format!(
        "{head}\n… [{} characters of the middle left out] …\n{tail}",
        count - budget
    )
}

/// What a failed request tells the user.
fn failure_text(e: &SendError) -> String {
    if matches!(e.status, 401 | 403) {
        format!("{AUTH_FAILED}: {}", e.message)
    } else {
        format!("API error ({}): {}", e.status, e.message)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_compaction_request_fits_its_budget() {
        let call = ir::ToolCall {
            id: "c".into(),
            name: "bash".into(),
            kind: ir::CallKind::Function {
                arguments: r#"{"command":"cat big.log"}"#.into(),
            },
        };
        let mut messages = vec![ir::Message::new(
            ir::Role::User,
            vec![ir::Part::text("THE TASK: fix the parser")],
        )];
        for i in 0..200 {
            messages.push(ir::Message::new(
                ir::Role::Assistant,
                vec![ir::Part::ToolCall(call.clone())],
            ));
            messages.push(ir::Message::new(
                ir::Role::User,
                vec![ir::Part::ToolResult {
                    call_id: "c".into(),
                    content: vec![ir::Part::text(format!("{i} {}", "x".repeat(500_000)))],
                    is_error: false,
                }],
            ));
        }
        let text = conversation_text(&messages, 100_000);
        assert!(text.chars().count() < 101_000, "{}", text.chars().count());
        assert!(text.starts_with("User: THE TASK"));
        // The most recent output is kept, cut.
        assert!(text.contains("199 x"));
        assert!(text.contains("characters left out"));
    }
}
