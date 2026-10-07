//! One agent session: a folder, a transcript and (while active) a harness
//! child process (Claude Code, Codex or Copilot CLI).

use std::{
    collections::{HashMap, HashSet, VecDeque},
    sync::Arc,
};

use agent_core::{
    AgentProcess, Binding, ContentBlock, Event, Harness, McpServer, PermissionDecision,
    SlashCommand, SpawnRequest,
};
use anyhow::Result;
use chrono::Utc;
use futures::StreamExt as _;
use gpui_kit::component::message_scroller::MessageScrollerState;
use gpui_kit::*;
use serde_json::Value;

use crate::{
    harnesses, runtime,
    store::{self, ChatItem, Decision, NoticeKind, SessionRecord},
};

/// Everything needed to launch the session's harness against its provider.
#[derive(Clone)]
pub struct SpawnContext {
    pub harness: Arc<dyn Harness>,
    pub binding: Binding,
    pub env: Vec<(String, String)>,
    pub mcp_servers: Vec<McpServer>,
    /// MCP servers left out, shown in the transcript when the harness starts.
    pub mcp_skipped: Vec<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Status {
    Idle,
    Working,
    NeedsInput,
    Error,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PermissionChoice {
    Allow,
    AllowAlways,
    Deny,
}

pub enum SessionEvent {
    ModeChanged,
    CommandsChanged,
    /// The turn ended and the next queued message should be sent.
    SendQueued,
}

pub struct Session {
    pub record: SessionRecord,
    /// Slash commands reported by this session's harness process.
    pub commands: Vec<SlashCommand>,
    process: Option<Box<dyn AgentProcess>>,
    /// The provider the running process was started with.
    process_provider: String,
    /// The model changed in a way the running process can't follow; restart
    /// (resuming the conversation) once the current turn ends.
    restart_after_turn: bool,
    busy: bool,
    /// Messages written while the agent was working, sent one per turn.
    pub queue: Vec<String>,
    /// The turn was interrupted to steer: send the next queued message even
    /// though it ends as interrupted.
    steering: bool,
    killing: bool,
    got_init: bool,
    last_error: Option<String>,
    streaming_text: Option<usize>,
    streaming_thinking: Option<usize>,
    tool_index: HashMap<String, usize>,
    stderr_tail: VecDeque<String>,
    /// Indices of expanded tool / thinking rows.
    pub expanded: HashSet<usize>,
    pub scroller: Entity<MessageScrollerState>,
    touched: Option<usize>,
    _events: Option<Task<()>>,
}

impl EventEmitter<SessionEvent> for Session {}

impl Session {
    pub fn new(record: SessionRecord, cx: &mut Context<Self>) -> Self {
        let count = record.items.len();
        let tool_index = record
            .items
            .iter()
            .enumerate()
            .filter_map(|(i, it)| match it {
                ChatItem::Tool { id, .. } => Some((id.clone(), i)),
                _ => None,
            })
            .collect();
        Self {
            record,
            commands: Vec::new(),
            process: None,
            process_provider: String::new(),
            restart_after_turn: false,
            busy: false,
            queue: Vec::new(),
            steering: false,
            killing: false,
            got_init: false,
            last_error: None,
            streaming_text: None,
            streaming_thinking: None,
            tool_index,
            stderr_tail: VecDeque::new(),
            expanded: HashSet::new(),
            scroller: cx.new(|cx| MessageScrollerState::new(count, cx)),
            touched: None,
            _events: None,
        }
    }

    pub fn id(&self) -> &str {
        &self.record.id
    }

    pub fn status(&self) -> Status {
        if self.has_pending() {
            Status::NeedsInput
        } else if self.busy {
            Status::Working
        } else if self.last_error.is_some() {
            Status::Error
        } else {
            Status::Idle
        }
    }

    pub fn is_busy(&self) -> bool {
        self.busy
    }

    fn has_pending(&self) -> bool {
        self.record.items.iter().rev().any(|it| {
            matches!(
                it,
                ChatItem::Permission {
                    decision: Decision::Pending,
                    ..
                } | ChatItem::Plan {
                    decision: Decision::Pending,
                    ..
                } | ChatItem::Question {
                    decision: Decision::Pending,
                    ..
                }
            )
        })
    }

    // MARK: Commands

    fn harness_label(&self) -> &'static str {
        self.record.harness.label()
    }

    /// Sends `text`, or queues it while the agent is working.
    pub fn send(&mut self, text: String, spawn: &SpawnContext, cx: &mut Context<Self>) {
        if self.busy {
            self.queue.push(text);
            cx.notify();
            return;
        }
        self.dispatch(text, spawn, cx);
    }

    /// Sends the next queued message.
    pub fn send_queued(&mut self, spawn: &SpawnContext, cx: &mut Context<Self>) {
        if !self.busy && !self.queue.is_empty() {
            let text = self.queue.remove(0);
            self.dispatch(text, spawn, cx);
        }
    }

    /// Sends queued message `ix` now: into the running turn when the harness
    /// can take it, otherwise by interrupting the turn and sending it next.
    pub fn steer(&mut self, ix: usize, spawn: &SpawnContext, cx: &mut Context<Self>) {
        if ix >= self.queue.len() {
            return;
        }
        let text = self.queue.remove(ix);
        if !self.busy {
            return self.dispatch(text, spawn, cx);
        }
        match &self.process {
            Some(p) if p.steer(&text) => {
                self.push(ChatItem::User { text });
                self.changed(cx);
                self.save();
            }
            _ => {
                self.queue.insert(0, text);
                self.steering = true;
                self.interrupt();
                cx.notify();
            }
        }
    }

    /// Takes queued message `ix` out of the queue.
    pub fn unqueue(&mut self, ix: usize, cx: &mut Context<Self>) -> Option<String> {
        let text = (ix < self.queue.len()).then(|| self.queue.remove(ix));
        cx.notify();
        text
    }

    fn dispatch(&mut self, text: String, spawn: &SpawnContext, cx: &mut Context<Self>) {
        if let Err(err) = self.ensure_started(spawn, cx) {
            self.notice(
                NoticeKind::Error,
                format!("Failed to start {}: {err:#}", self.harness_label()),
            );
            self.changed(cx);
            return;
        }
        if self
            .record
            .items
            .iter()
            .all(|i| !matches!(i, ChatItem::User { .. }))
        {
            let first_line = text.lines().find(|l| !l.trim().is_empty()).unwrap_or("");
            let mut title: String = first_line.trim().chars().take(60).collect();
            if first_line.trim().chars().count() > 60 {
                title.push('…');
            }
            if !title.is_empty() {
                self.record.title = title;
            }
        }
        if let Some(p) = &self.process {
            p.send_user_message(&text);
        }
        self.push(ChatItem::User { text });
        self.busy = true;
        self.last_error = None;
        self.changed(cx);
        self.save();
    }

    /// Starts the harness if it isn't running. Starting is local (no model
    /// request) and reports the session's slash commands.
    pub fn ensure_started(&mut self, spawn: &SpawnContext, cx: &mut Context<Self>) -> Result<()> {
        if self.process.is_none() {
            self.start(spawn, cx)?;
        }
        Ok(())
    }

    pub fn has_process(&self) -> bool {
        self.process.is_some()
    }

    /// Adds an informational line to the transcript.
    pub fn info(&mut self, text: String, cx: &mut Context<Self>) {
        self.notice(NoticeKind::Info, text);
        self.changed(cx);
        self.save();
    }

    fn start(&mut self, spawn: &SpawnContext, cx: &mut Context<Self>) -> Result<()> {
        if !self.record.cwd.is_dir() {
            anyhow::bail!("folder {} does not exist", self.record.cwd.display());
        }
        anyhow::ensure!(
            spawn.harness.kind() == self.record.harness,
            "spawn context is for {}, not {}",
            spawn.harness.kind().label(),
            self.harness_label()
        );
        let req = SpawnRequest {
            cwd: self.record.cwd.clone(),
            model: self.record.model.clone(),
            mode: spawn.harness.normalize_mode(&self.record.mode),
            resume: self.record.harness_session_id.clone(),
            binding: spawn.binding.clone(),
            runtime_dir: store::runtime_dir(),
            env: spawn.env.clone(),
            mcp_servers: spawn.mcp_servers.clone(),
        };
        for note in &spawn.mcp_skipped {
            self.notice(NoticeKind::Error, note.clone());
        }
        let (process, mut events) = {
            let _guard = runtime::rt().enter();
            spawn.harness.spawn(req)?
        };
        self.process = Some(process);
        self.process_provider = self.record.provider.clone();
        self.restart_after_turn = false;
        self.killing = false;
        self.got_init = false;
        self.stderr_tail.clear();
        self._events = Some(cx.spawn(async move |this, cx| {
            while let Some(event) = events.next().await {
                if this.update(cx, |s, cx| s.handle_event(event, cx)).is_err() {
                    break;
                }
            }
        }));
        Ok(())
    }

    pub fn interrupt(&mut self) {
        if let Some(p) = &self.process {
            p.interrupt();
        }
    }

    /// Stops the harness process (e.g. on sign-out or deletion).
    pub fn stop(&mut self, cx: &mut Context<Self>) {
        if let Some(p) = self.process.take() {
            self.killing = true;
            p.kill();
        }
        self.busy = false;
        self.cancel_pending();
        self.changed(cx);
    }

    /// Uses `provider`'s `model` from now on. When the running process can't
    /// switch in place it is restarted (resuming the conversation) after the
    /// current turn.
    pub fn set_model(&mut self, provider: String, model: String, cx: &mut Context<Self>) {
        if self.record.provider == provider && self.record.model.as_deref() == Some(model.as_str())
        {
            return;
        }
        let in_place = match &self.process {
            Some(p) => provider == self.process_provider && p.set_model(&model),
            None => true,
        };
        self.record.provider = provider;
        self.record.model = Some(model);
        if !in_place {
            if self.busy {
                self.restart_after_turn = true;
            } else {
                self.restart();
            }
        }
        self.save();
        cx.notify();
    }

    /// Switches to another harness; only before the conversation started.
    pub fn set_harness(
        &mut self,
        harness: agent_core::HarnessKind,
        mode: String,
        cx: &mut Context<Self>,
    ) {
        if self.record.harness == harness || self.record.started() {
            return;
        }
        self.restart();
        self.record.harness = harness;
        self.record.mode = mode;
        self.commands.clear();
        self.save();
        cx.emit(SessionEvent::ModeChanged);
        cx.emit(SessionEvent::CommandsChanged);
        cx.notify();
    }

    /// Stops the process quietly; the next message starts (and resumes) it.
    fn restart(&mut self) {
        if let Some(p) = self.process.take() {
            self.killing = true;
            p.kill();
        }
        self.restart_after_turn = false;
    }

    pub fn set_mode(&mut self, mode: String, cx: &mut Context<Self>) {
        if self.record.mode == mode {
            return;
        }
        if let Some(p) = &self.process {
            p.set_mode(&mode);
        }
        self.record.mode = mode;
        self.save();
        cx.emit(SessionEvent::ModeChanged);
        cx.notify();
    }

    pub fn toggle_expanded(&mut self, ix: usize, cx: &mut Context<Self>) {
        if !self.expanded.remove(&ix) {
            self.expanded.insert(ix);
        }
        self.touch(ix);
        self.changed(cx);
    }

    pub fn respond_permission(
        &mut self,
        ix: usize,
        choice: PermissionChoice,
        cx: &mut Context<Self>,
    ) {
        let Some(ChatItem::Permission {
            request_id,
            input,
            suggestions,
            decision,
            ..
        }) = self.record.items.get_mut(ix)
        else {
            return;
        };
        if *decision != Decision::Pending {
            return;
        }
        let (response, new_decision) = match choice {
            PermissionChoice::Allow => (
                PermissionDecision::Allow {
                    updated_input: input.clone(),
                },
                Decision::Allowed,
            ),
            PermissionChoice::AllowAlways => (
                PermissionDecision::AllowAlways {
                    updated_input: input.clone(),
                    suggestions: suggestions.clone(),
                },
                Decision::AllowedAlways,
            ),
            PermissionChoice::Deny => (
                PermissionDecision::Deny {
                    message: "The user denied this action.".into(),
                    interrupt: false,
                },
                Decision::Denied,
            ),
        };
        *decision = new_decision;
        if let Some(p) = &self.process {
            p.respond_permission(request_id, response);
        }
        self.after_decision(ix, cx);
    }

    /// Approve the plan (switching to `mode`) or reject it to keep planning.
    pub fn respond_plan(&mut self, ix: usize, approve: Option<String>, cx: &mut Context<Self>) {
        let Some(ChatItem::Plan {
            request_id,
            input,
            decision,
        }) = self.record.items.get_mut(ix)
        else {
            return;
        };
        if *decision != Decision::Pending {
            return;
        }
        let request_id = request_id.clone();
        match approve {
            Some(mode) => {
                *decision = Decision::Allowed;
                if let Some(p) = &self.process {
                    p.respond_permission(
                        &request_id,
                        PermissionDecision::Allow {
                            updated_input: input.clone(),
                        },
                    );
                }
                // Harnesses whose plan ends the turn (Codex) start the
                // implementation as a new one.
                self.busy = true;
                self.set_mode(mode, cx);
            }
            None => {
                *decision = Decision::Denied;
                if let Some(p) = &self.process {
                    p.respond_permission(
                        &request_id,
                        PermissionDecision::Deny {
                            message: "The user wants to keep planning. Wait for their feedback on the plan.".into(),
                            interrupt: true,
                        },
                    );
                }
            }
        }
        self.after_decision(ix, cx);
    }

    /// Answers every question of an `AskUserQuestion` request, allowing the
    /// tool call with them.
    pub fn submit_answers(&mut self, ix: usize, given: Vec<String>, cx: &mut Context<Self>) {
        let Some(ChatItem::Question {
            request_id,
            input,
            answers,
            decision,
        }) = self.record.items.get_mut(ix)
        else {
            return;
        };
        if *decision != Decision::Pending || given.len() != answers.len() {
            return;
        }
        *answers = given.into_iter().map(Some).collect();
        {
            let questions = input["questions"].as_array().cloned().unwrap_or_default();
            let mut map = serde_json::Map::new();
            for (question, answer) in questions.iter().zip(answers.iter()) {
                let key = question["question"]
                    .as_str()
                    .unwrap_or_default()
                    .to_string();
                map.insert(key, Value::String(answer.clone().unwrap_or_default()));
            }
            let mut updated = input.clone();
            updated["answers"] = Value::Object(map);
            *decision = Decision::Allowed;
            if let Some(p) = &self.process {
                p.respond_permission(
                    request_id,
                    PermissionDecision::Allow {
                        updated_input: updated,
                    },
                );
            }
        }
        self.after_decision(ix, cx);
    }

    fn after_decision(&mut self, ix: usize, cx: &mut Context<Self>) {
        self.touch(ix);
        self.changed(cx);
        self.save();
    }

    // MARK: Events

    fn handle_event(&mut self, event: Event, cx: &mut Context<Self>) {
        match event {
            Event::Init {
                session_id,
                model,
                permission_mode,
                ..
            } => {
                tracing::info!(
                    "session {} init: harness={} model={model} mode={permission_mode}",
                    self.record.id,
                    self.record.harness.id()
                );
                self.got_init = true;
                self.record.harness_session_id = Some(session_id);
                let harness = harnesses::get(self.record.harness);
                let requested = harness.normalize_mode(&self.record.mode);
                let known = harness.modes().iter().any(|m| m.id == permission_mode);
                // The harness may refuse or override the requested mode
                // (e.g. auto mode unavailable); show the one actually in use.
                if known && permission_mode != requested {
                    self.notice(
                        NoticeKind::Info,
                        format!(
                            "{} started in {} mode instead of {}.",
                            self.harness_label(),
                            harnesses::mode_label(self.record.harness, &permission_mode),
                            harnesses::mode_label(self.record.harness, &requested),
                        ),
                    );
                    self.record.mode = permission_mode;
                    cx.emit(SessionEvent::ModeChanged);
                } else if requested != self.record.mode {
                    // Legacy or foreign mode ids: store the harness's own.
                    self.record.mode = requested;
                    cx.emit(SessionEvent::ModeChanged);
                }
                self.save();
            }
            Event::ModeChanged { mode } => {
                let harness = harnesses::get(self.record.harness);
                if harness.modes().iter().any(|m| m.id == mode) && mode != self.record.mode {
                    self.record.mode = mode;
                    cx.emit(SessionEvent::ModeChanged);
                    self.save();
                }
            }
            Event::MessageStart {
                parent_tool_use_id: None,
            } => {
                self.streaming_text = None;
                self.streaming_thinking = None;
            }
            Event::TextDelta {
                parent_tool_use_id: None,
                text,
            } => {
                let ix = match self.streaming_text {
                    Some(ix) => ix,
                    None => {
                        let ix = self.push(ChatItem::Assistant {
                            text: String::new(),
                        });
                        self.streaming_text = Some(ix);
                        ix
                    }
                };
                if let Some(ChatItem::Assistant { text: t }) = self.record.items.get_mut(ix) {
                    t.push_str(&text);
                }
                self.touch(ix);
            }
            Event::ThinkingDelta {
                parent_tool_use_id: None,
                text,
            } => {
                let ix = match self.streaming_thinking {
                    Some(ix) => ix,
                    None => {
                        let ix = self.push(ChatItem::Thinking {
                            text: String::new(),
                        });
                        self.streaming_thinking = Some(ix);
                        ix
                    }
                };
                if let Some(ChatItem::Thinking { text: t }) = self.record.items.get_mut(ix) {
                    t.push_str(&text);
                }
                self.touch(ix);
            }
            Event::Assistant {
                parent_tool_use_id,
                content,
                ..
            } => {
                let nested = parent_tool_use_id.is_some();
                for block in content {
                    match block {
                        ContentBlock::Text(text) if !nested => {
                            if let Some(ix) = self.streaming_text.take() {
                                self.record.items[ix] = ChatItem::Assistant { text };
                                self.touch(ix);
                            } else if !text.trim().is_empty() {
                                self.push(ChatItem::Assistant { text });
                            }
                        }
                        ContentBlock::Thinking(text) if !nested => {
                            if let Some(ix) = self.streaming_thinking.take() {
                                self.record.items[ix] = ChatItem::Thinking { text };
                                self.touch(ix);
                            } else if !text.trim().is_empty() {
                                self.push(ChatItem::Thinking { text });
                            }
                        }
                        ContentBlock::ToolUse { id, name, input } => {
                            let ix = self.push(ChatItem::Tool {
                                id: id.clone(),
                                name,
                                input,
                                result: None,
                                images: Vec::new(),
                                is_error: false,
                                nested,
                            });
                            self.tool_index.insert(id, ix);
                        }
                        _ => {}
                    }
                }
            }
            Event::ToolResults { results, .. } => {
                for r in results {
                    if let Some(&ix) = self.tool_index.get(&r.tool_use_id)
                        && let Some(ChatItem::Tool {
                            result,
                            images,
                            is_error,
                            ..
                        }) = self.record.items.get_mut(ix)
                    {
                        *result = Some(strip_reminders(&r.content));
                        *images = r
                            .images
                            .iter()
                            .filter_map(|image| {
                                store::save_image(image)
                                    .inspect_err(|err| tracing::warn!("{err:#}"))
                                    .ok()
                            })
                            .collect();
                        *is_error = r.is_error;
                        self.touch(ix);
                    }
                }
            }
            Event::PermissionRequest(req) => {
                let item = match req.tool_name.as_str() {
                    "ExitPlanMode" => ChatItem::Plan {
                        request_id: req.request_id,
                        input: req.input,
                        decision: Decision::Pending,
                    },
                    "AskUserQuestion" if req.input["questions"].is_array() => {
                        let n = req.input["questions"].as_array().map_or(0, Vec::len);
                        ChatItem::Question {
                            request_id: req.request_id,
                            input: req.input,
                            answers: vec![None; n],
                            decision: Decision::Pending,
                        }
                    }
                    _ => ChatItem::Permission {
                        request_id: req.request_id,
                        tool_name: req.tool_name,
                        input: req.input,
                        reason: req.decision_reason,
                        suggestions: req.permission_suggestions,
                        decision: Decision::Pending,
                    },
                };
                let auto_allow = matches!(item, ChatItem::Permission { .. })
                    && std::env::var_os("ZEDPILOT_DEV_UPSTREAM").is_some()
                    && std::env::var_os("ZEDPILOT_DEV_AUTO_ALLOW").is_some();
                self.push(item);
                if auto_allow {
                    // Dev-only: lets scripted UI checks exercise the allow path.
                    let ix = self.record.items.len() - 1;
                    cx.spawn(async move |this, cx| {
                        cx.background_executor()
                            .timer(std::time::Duration::from_secs(4))
                            .await;
                        this.update(cx, |this, cx| {
                            this.respond_permission(ix, PermissionChoice::Allow, cx)
                        })
                        .ok();
                    })
                    .detach();
                }
            }
            Event::PermissionCancelled { request_id } => {
                for (ix, item) in self.record.items.iter_mut().enumerate() {
                    if let ChatItem::Permission {
                        request_id: id,
                        decision,
                        ..
                    }
                    | ChatItem::Plan {
                        request_id: id,
                        decision,
                        ..
                    }
                    | ChatItem::Question {
                        request_id: id,
                        decision,
                        ..
                    } = item
                        && *id == request_id
                        && *decision == Decision::Pending
                    {
                        *decision = Decision::Cancelled;
                        self.touched = Some(self.touched.map_or(ix, |t| t.min(ix)));
                    }
                }
            }
            Event::ControlError { error } => {
                self.notice(
                    NoticeKind::Error,
                    format!("{} rejected the request: {error}", self.harness_label()),
                );
            }
            Event::Commands(commands) => {
                self.commands = commands;
                cx.emit(SessionEvent::CommandsChanged);
            }
            Event::ConversationReset => {
                self.record.items.clear();
                self.tool_index.clear();
                self.expanded.clear();
                self.streaming_text = None;
                self.streaming_thinking = None;
                self.touched = None;
                self.notice(NoticeKind::Info, "Conversation cleared".into());
                self.save();
            }
            Event::Result(info) => {
                self.busy = false;
                // A stopped or failed turn keeps the queue for the user to
                // decide on; steering stopped it on purpose.
                let steering = std::mem::take(&mut self.steering);
                if !self.queue.is_empty()
                    && (steering || !info.is_error && info.subtype != "interrupted")
                {
                    cx.emit(SessionEvent::SendQueued);
                }
                self.streaming_text = None;
                self.streaming_thinking = None;
                self.cancel_pending();
                if info.is_error {
                    let msg = info
                        .result
                        .clone()
                        .filter(|r| !r.trim().is_empty())
                        .unwrap_or_else(|| format!("Turn ended with {}", info.subtype));
                    self.last_error = Some(msg.clone());
                    self.notice(NoticeKind::Error, msg);
                }
                // Slash commands like /clear or /context finish without a model
                // turn; a "0 turns · 0 tokens" footer would just be noise.
                if info.num_turns > 0 || info.is_error {
                    self.push(ChatItem::Result {
                        is_error: info.is_error,
                        duration_ms: info.duration_ms,
                        num_turns: info.num_turns,
                        input_tokens: info.usage.input_tokens
                            + info.usage.cache_read_input_tokens
                            + info.usage.cache_creation_input_tokens,
                        output_tokens: info.usage.output_tokens,
                        cached_tokens: info.usage.cache_read_input_tokens,
                        at: Some(chrono::Utc::now()),
                    });
                }
                if self.restart_after_turn {
                    self.restart();
                }
                self.save();
            }
            Event::Stderr(line) => {
                tracing::debug!("{} stderr: {line}", self.record.harness.id());
                if self.stderr_tail.len() >= 12 {
                    self.stderr_tail.pop_front();
                }
                self.stderr_tail.push_back(line);
            }
            Event::Exited { code } => {
                tracing::info!(
                    "session {} {} exited: {code:?}",
                    self.record.id,
                    self.record.harness.id()
                );
                self.process = None;
                self._events = None;
                let was_busy = std::mem::take(&mut self.busy);
                self.steering = false;
                self.cancel_pending();
                if !self.killing && (was_busy || code.is_some_and(|c| c != 0)) {
                    let tail = self
                        .stderr_tail
                        .iter()
                        .cloned()
                        .collect::<Vec<_>>()
                        .join("\n");
                    let label = self.harness_label();
                    if !self.got_init && self.record.harness_session_id.is_some() {
                        // Usually: the conversation to resume no longer exists.
                        self.record.harness_session_id = None;
                        self.notice(
                            NoticeKind::Error,
                            format!(
                                "Couldn't resume the previous {label} conversation; the next message starts a new one.\n\n{tail}"
                            ),
                        );
                    } else {
                        let msg = format!(
                            "{label} exited unexpectedly (code {}).\n\n{tail}",
                            code.map_or("?".into(), |c| c.to_string())
                        );
                        self.last_error = Some(msg.clone());
                        self.notice(NoticeKind::Error, msg);
                    }
                }
                self.killing = false;
                self.save();
            }
            _ => {}
        }
        self.changed(cx);
    }

    // MARK: Helpers

    fn cancel_pending(&mut self) {
        for (ix, item) in self.record.items.iter_mut().enumerate() {
            if let ChatItem::Permission { decision, .. }
            | ChatItem::Plan { decision, .. }
            | ChatItem::Question { decision, .. } = item
                && *decision == Decision::Pending
            {
                *decision = Decision::Cancelled;
                self.touched = Some(self.touched.map_or(ix, |t| t.min(ix)));
            }
        }
    }

    fn notice(&mut self, kind: NoticeKind, text: String) {
        self.push(ChatItem::Notice { kind, text });
    }

    fn push(&mut self, item: ChatItem) -> usize {
        self.record.items.push(item);
        self.record.updated_at = Utc::now();
        self.record.items.len() - 1
    }

    fn touch(&mut self, ix: usize) {
        self.touched = Some(self.touched.map_or(ix, |t| t.min(ix)));
    }

    /// Syncs the virtual list with the transcript and re-renders.
    fn changed(&mut self, cx: &mut Context<Self>) {
        let count = self.record.items.len();
        let touched = self.touched.take();
        self.scroller.update(cx, |s, cx| {
            let current = s.item_count();
            if count < current {
                s.reset(count, cx);
                return;
            }
            if let Some(t) = touched
                && t < current
            {
                s.remeasure_items(t..current, cx);
            }
            if count > current {
                s.append(count - current, cx);
            }
        });
        cx.notify();
    }

    pub fn save(&self) {
        if let Err(err) = store::save_session(&self.record) {
            tracing::warn!("{err:#}");
        }
    }
}

/// Claude Code appends `<system-reminder>` blocks to tool results; hide them.
fn strip_reminders(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(start) = rest.find("<system-reminder>") {
        out.push_str(&rest[..start]);
        match rest[start..].find("</system-reminder>") {
            Some(end) => rest = &rest[start + end + "</system-reminder>".len()..],
            None => {
                rest = "";
            }
        }
    }
    out.push_str(rest);
    out.trim_end().to_string()
}

/// One-line human summary of a tool call's input.
pub fn tool_summary(name: &str, input: &Value) -> String {
    let field = |k: &str| input.get(k).and_then(Value::as_str).map(str::to_string);
    let summary = match name {
        "Bash" => field("command"),
        "Read" | "Write" | "Edit" | "MultiEdit" | "NotebookEdit" => {
            field("file_path").or(field("notebook_path"))
        }
        "Glob" | "Grep" => field("pattern"),
        "WebFetch" => field("url"),
        "WebSearch" => field("query"),
        "Task" | "Agent" => field("description"),
        "TodoWrite" => Some("update todos".into()),
        _ => None,
    };
    summary.unwrap_or_else(|| {
        let s = input.to_string();
        if s == "{}" || s == "null" {
            String::new()
        } else {
            s
        }
    })
}

pub fn pretty_json(v: &Value) -> String {
    serde_json::to_string_pretty(v).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::{strip_reminders, tool_summary};
    use serde_json::json;

    #[test]
    fn strips_system_reminders() {
        assert_eq!(
            strip_reminders("ok\n<system-reminder>x</system-reminder>\nmore"),
            "ok\n\nmore"
        );
        assert_eq!(strip_reminders("plain"), "plain");
    }

    #[test]
    fn summaries() {
        assert_eq!(tool_summary("Bash", &json!({"command": "ls"})), "ls");
        assert_eq!(tool_summary("Read", &json!({"file_path": "/a"})), "/a");
    }
}
