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
    store::{self, ChatItem, ChatPresentation, Decision, NoticeKind, SessionRecord},
};

/// Everything needed to launch the session's harness against its provider.
#[derive(Clone)]
pub struct SpawnContext {
    pub effort: Option<agent_core::EffortCapabilities>,
    pub harness: Arc<dyn Harness>,
    pub binding: Binding,
    pub env: Vec<(String, String)>,
    pub mcp_servers: Vec<McpServer>,
    /// MCP servers left out, shown in the transcript when the harness starts.
    pub mcp_skipped: Vec<String>,
    /// Repository-backed identity, instructions, skill and memory discovery.
    pub agent_context: Option<String>,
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
    /// Request the workspace-owned, persisted ticket transition.
    ApprovePlan {
        item: usize,
    },
    ModeChanged,
    CommandsChanged,
    /// The turn ended and the next queued message should be sent.
    SendQueued,
    TurnFinished,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct QueuedMessage {
    pub text: String,
    pub presentation: Option<ChatPresentation>,
}

impl From<String> for QueuedMessage {
    fn from(text: String) -> Self {
        Self {
            text,
            presentation: None,
        }
    }
}

impl From<&str> for QueuedMessage {
    fn from(text: &str) -> Self {
        text.to_owned().into()
    }
}

pub struct Session {
    pub record: SessionRecord,
    /// Slash commands reported by this session's harness process.
    pub commands: Vec<SlashCommand>,
    process: Option<Box<dyn AgentProcess>>,
    /// The provider the running process was started with.
    process_provider: String,
    process_effort: (Option<String>, Option<String>),
    /// The model changed in a way the running process can't follow; restart
    /// (resuming the conversation) once the current turn ends.
    restart_after_turn: bool,
    busy: bool,
    deletion_detached: bool,
    /// Messages written while the agent was working, sent one per turn.
    pub queue: Vec<QueuedMessage>,
    queue_ready: bool,
    /// The turn was interrupted to steer: send the next queued message even
    /// though it ends as interrupted.
    steering: bool,
    killing: bool,
    got_init: bool,
    last_error: Option<String>,
    /// First item of the dispatched turn, excluding previously saved history.
    turn_start: Option<usize>,
    streaming_text: Option<usize>,
    streaming_thinking: Option<usize>,
    tool_index: HashMap<String, usize>,
    stderr_tail: VecDeque<String>,
    /// Indices of expanded transcript disclosures.
    pub expanded: HashSet<usize>,
    pub scroller: Entity<MessageScrollerState>,
    touched: Option<usize>,
    plan_ui: Option<(usize, bool, bool)>,
    _events: Option<Task<()>>,
    _scroller_subscription: Subscription,
    /// Accept chat messages while Wisp finishes Git synchronization, but do not
    /// run a harness concurrently with changes to its checkout.
    pub workflow_running: bool,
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
        let scroller = cx.new(|cx| MessageScrollerState::new(count, cx));
        // Scroll/jump state also invalidates the cached transcript view.
        let scroller_subscription = cx.observe(&scroller, |_, _, cx| cx.notify());
        let mut session = Self {
            record,
            commands: Vec::new(),
            process: None,
            process_provider: String::new(),
            process_effort: (None, None),
            restart_after_turn: false,
            busy: false,
            deletion_detached: false,
            queue: Vec::new(),
            queue_ready: false,
            steering: false,
            killing: false,
            got_init: false,
            last_error: None,
            turn_start: None,
            streaming_text: None,
            streaming_thinking: None,
            tool_index,
            stderr_tail: VecDeque::new(),
            expanded: HashSet::new(),
            scroller,
            touched: None,
            plan_ui: None,
            _events: None,
            _scroller_subscription: scroller_subscription,
            workflow_running: false,
        };
        session.plan_ui = session.plan_ui_state();
        session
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

    pub fn error(&self) -> Option<&str> {
        self.last_error.as_deref()
    }

    pub fn read_only(&self) -> bool {
        self.deletion_detached
            || self.record.workflow_blocked
            || self.record.ticket_stage == Some(crate::kanban::Stage::Done)
    }

    pub fn merge_ready(&self) -> bool {
        self.record.ticket_stage == Some(crate::kanban::Stage::Merge)
            && self.status() == Status::Idle
            && self.queue_ready
            && !self.workflow_running
            && self.queue.is_empty()
            && matches!(self.record.items.iter().rev().find(|item| matches!(item,
                ChatItem::Assistant { .. } | ChatItem::User { .. } | ChatItem::ImplementationRequest { .. })),
                Some(ChatItem::Assistant { text, .. }) if text.trim_end().ends_with("<wisp_merge_ready/>"))
    }

    pub fn plan_ready(&self) -> bool {
        !self.read_only()
            && !self.workflow_running
            && self.record.final_plan.as_ref().is_some_and(|p| {
                let parsed = crate::plan_text::parse(p, false);
                !parsed.incomplete && !parsed.display.trim().is_empty()
            })
            && self.queue.is_empty()
            && !self.record.items.iter().any(|i| {
                matches!(
                    i,
                    ChatItem::Question {
                        decision: Decision::Pending,
                        ..
                    } | ChatItem::Permission {
                        decision: Decision::Pending,
                        ..
                    }
                )
            })
            && !self
                .record
                .items
                .iter()
                .rev()
                .take_while(|i| {
                    !matches!(
                        i,
                        ChatItem::User { .. } | ChatItem::ImplementationRequest { .. }
                    )
                })
                .any(|i| {
                    matches!(
                        i,
                        ChatItem::Question {
                            decision: Decision::Pending | Decision::Cancelled,
                            ..
                        } | ChatItem::Permission {
                            decision: Decision::Pending,
                            ..
                        }
                    )
                })
            && (!self.busy
                || self.record.items.iter().any(|i| {
                    matches!(
                        i,
                        ChatItem::Plan {
                            decision: Decision::Pending,
                            ..
                        }
                    )
                }))
    }

    pub fn is_busy(&self) -> bool {
        self.busy
    }

    /// One approval affordance for the current proposal, preferring a native card.
    pub fn plan_approval_item(&self) -> Option<usize> {
        if self.record.ticket_stage != Some(crate::kanban::Stage::Planning) {
            return None;
        }
        self.current_plan_item()
    }

    fn current_plan_item(&self) -> Option<usize> {
        let plan = crate::plan_text::parse(self.record.final_plan.as_deref()?, false).display;
        let recent = self
            .record
            .items
            .iter()
            .enumerate()
            .rev()
            .take_while(|(_, item)| {
                !matches!(
                    item,
                    ChatItem::User { .. }
                        | ChatItem::ImplementationRequest { .. }
                        | ChatItem::Question { .. }
                )
            });
        let mut assistant = None;
        for (ix, item) in recent {
            match item {
                ChatItem::Plan {
                    input, decision, ..
                } if *decision != Decision::Denied => {
                    let text = input["plan"].as_str().unwrap_or_default();
                    if text.trim().is_empty()
                        || crate::plan_text::parse(text, false).display.trim() == plan.trim()
                    {
                        return Some(ix);
                    }
                }
                ChatItem::Assistant { text, .. }
                    if assistant.is_none()
                        && crate::kanban::extract_plan(text).as_deref() == Some(plan.trim()) =>
                {
                    assistant = Some(ix);
                }
                _ => {}
            }
        }
        assistant
    }

    pub fn request_plan_approval(&mut self, item: usize, cx: &mut Context<Self>) {
        if self.plan_approval_item() == Some(item) && self.plan_ready() {
            cx.emit(SessionEvent::ApprovePlan { item });
        }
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
        self.send_message(text.into(), spawn, cx);
    }

    pub fn send_merge_instructions(
        &mut self,
        text: String,
        spawn: &SpawnContext,
        cx: &mut Context<Self>,
    ) {
        self.send_message(
            QueuedMessage {
                text,
                presentation: Some(ChatPresentation::MergeInstructions),
            },
            spawn,
            cx,
        );
    }

    fn send_message(&mut self, text: QueuedMessage, spawn: &SpawnContext, cx: &mut Context<Self>) {
        if self.read_only() {
            return;
        }
        if self.busy || self.workflow_running {
            if self.record.ticket_stage == Some(crate::kanban::Stage::Planning) {
                self.record.final_plan = None;
                if let Some(ix) = self.record.items.iter().rposition(|i| {
                    matches!(
                        i,
                        ChatItem::Plan {
                            decision: Decision::Pending,
                            ..
                        }
                    )
                }) {
                    self.steering = true;
                    self.respond_plan(ix, None, cx);
                }
            }
            self.queue.push(text);
            self.changed(cx);
            return;
        }
        self.dispatch(text, spawn, cx);
    }

    pub fn can_continue_queue(&self) -> bool {
        self.queue_ready && !self.busy && !self.workflow_running && !self.queue.is_empty()
    }

    /// Sends the next queued message.
    pub fn send_queued(&mut self, spawn: &SpawnContext, cx: &mut Context<Self>) {
        if !self.busy && !self.workflow_running && !self.queue.is_empty() {
            let text = self.queue.remove(0);
            self.dispatch(text, spawn, cx);
        }
    }

    /// Sends queued message `ix` now: into the running turn when the harness
    /// can take it, otherwise by interrupting the turn and sending it next.
    pub fn steer(&mut self, ix: usize, spawn: &SpawnContext, cx: &mut Context<Self>) {
        if self.read_only() {
            return;
        }
        if self.record.ticket_stage == Some(crate::kanban::Stage::Planning) {
            self.record.final_plan = None;
        }
        if self.workflow_running || ix >= self.queue.len() {
            return;
        }
        let text = self.queue.remove(ix);
        if !self.busy {
            return self.dispatch(text, spawn, cx);
        }
        match &self.process {
            Some(p) if p.steer(&text.text) => {
                self.push(ChatItem::User {
                    text: text.text,
                    presentation: text.presentation,
                });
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
        self.changed(cx);
        text.map(|message| message.text)
    }

    fn dispatch(&mut self, text: QueuedMessage, spawn: &SpawnContext, cx: &mut Context<Self>) {
        self.dispatch_message(text, false, spawn, cx);
    }

    fn dispatch_message(
        &mut self,
        message: QueuedMessage,
        implementation: bool,
        spawn: &SpawnContext,
        cx: &mut Context<Self>,
    ) {
        let QueuedMessage { text, presentation } = message;
        if self.read_only() {
            return;
        }
        if self.record.ticket_stage == Some(crate::kanban::Stage::Planning) {
            self.record.final_plan = None;
            let pending: Vec<_> = self
                .record
                .items
                .iter()
                .enumerate()
                .filter_map(|(i, item)| {
                    matches!(
                        item,
                        ChatItem::Plan {
                            decision: Decision::Pending,
                            ..
                        }
                    )
                    .then_some(i)
                })
                .collect();
            for i in pending {
                self.respond_plan(i, None, cx);
            }
        }
        if let Err(err) = self.ensure_started(spawn, cx) {
            self.notice(
                NoticeKind::Error,
                format!("Failed to start {}: {err:#}", self.harness_label()),
            );
            self.changed(cx);
            return;
        }
        if self.record.agent_id.is_none()
            && !self.record.project_master
            && self.record.ticket_stage.is_none()
            && self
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
            let message = match &spawn.agent_context {
                Some(context) if !text.starts_with('/') => {
                    format!("{context}\nUser request:\n{text}")
                }
                _ => text.clone(),
            };
            p.send_user_message(&message);
        }
        self.turn_start = Some(self.record.items.len());
        self.push(if implementation {
            ChatItem::ImplementationRequest { text }
        } else {
            ChatItem::User { text, presentation }
        });
        self.busy = true;
        self.queue_ready = false;
        self.last_error = None;
        self.changed(cx);
        self.save();
    }

    /// Starts the harness if it isn't running. Starting is local (no model
    /// request) and reports the session's slash commands.
    pub fn ensure_started(&mut self, spawn: &SpawnContext, cx: &mut Context<Self>) -> Result<()> {
        anyhow::ensure!(
            !self.read_only(),
            "This session is locked by its ticket workflow"
        );
        anyhow::ensure!(
            !self.workflow_running,
            "Repository synchronization is still running"
        );
        anyhow::ensure!(
            self.record.effort.is_none() || spawn.effort.is_some(),
            "Effort capabilities are temporarily unavailable. Reconnect the provider or choose another model before sending."
        );
        self.revalidate_effort(spawn.effort.as_ref(), cx);
        let effort = (
            self.record.effort.clone(),
            spawn.effort.as_ref().and_then(|c| c.default.clone()),
        );
        if effort != self.process_effort
            && let Some(process) = &self.process
        {
            if process.set_effort(effort.0.as_deref(), effort.1.as_deref()) {
                self.process_effort = effort;
            } else {
                self.configuration_changed(cx);
            }
        }
        if self.process.is_none() {
            self.start(spawn, cx)?;
        }
        Ok(())
    }

    /// Effort is a conversation preference; a running turn keeps its old setting.
    pub fn set_effort(&mut self, effort: Option<String>, cx: &mut Context<Self>) {
        if self.read_only() || self.record.effort == effort {
            return;
        }
        self.record.effort = effort;
        // Restarting also clears launch-time flags and gateway headers when returning to Default.
        self.configuration_changed(cx);
        self.save();
        cx.notify();
    }

    pub fn revalidate_effort(
        &mut self,
        caps: Option<&agent_core::EffortCapabilities>,
        cx: &mut Context<Self>,
    ) {
        if self.read_only() {
            return;
        }
        if self
            .record
            .effort
            .as_deref()
            .is_some_and(|e| !caps.is_some_and(|c| c.supports(e)))
        {
            self.set_effort(None, cx);
            self.info("Effort reset to Default because the selected model and provider do not support the previous level.".into(), cx);
        }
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
            effort: self.record.effort.clone(),
            default_effort: spawn.effort.as_ref().and_then(|c| c.default.clone()),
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
        let process_effort = (req.effort.clone(), req.default_effort.clone());
        let (process, mut events) = {
            let _guard = runtime::rt().enter();
            spawn.harness.spawn(req)?
        };
        self.process = Some(process);
        self.process_effort = process_effort;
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
        self.turn_start = None;
        self.queue_ready = false;
        self.cancel_pending();
        self.changed(cx);
    }

    pub fn deletion_idle(&self) -> bool {
        !self.busy && !self.has_pending() && self.queue.is_empty() && !self.workflow_running
    }

    /// Detach callbacks before deleting persistence so late events cannot recreate it.
    pub fn detach_for_deletion(&mut self, cx: &mut Context<Self>) {
        self.deletion_detached = true;
        self._events = None;
        self.stop(cx);
        self.record.workflow_blocked = true;
        cx.notify();
    }

    pub fn restore_after_delete_failure(&mut self, cx: &mut Context<Self>) {
        self.deletion_detached = false;
        self.record.workflow_blocked = false;
        cx.notify();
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
    pub fn configuration_changed(&mut self, cx: &mut Context<Self>) {
        if self.busy {
            self.restart_after_turn = true;
        } else {
            self.restart();
        }
        cx.notify();
    }

    fn restart(&mut self) {
        if let Some(p) = self.process.take() {
            self.killing = true;
            p.kill();
        }
        self.restart_after_turn = false;
    }

    pub fn set_mode(&mut self, mode: String, cx: &mut Context<Self>) {
        if self.record.ticket_stage == Some(crate::kanban::Stage::Planning)
            && Some(mode.clone()) != harnesses::get(self.record.harness).plan_mode()
        {
            return;
        }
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
        if approve.is_some() && self.record.ticket_stage == Some(crate::kanban::Stage::Planning) {
            return;
        }
        if approve.is_none() {
            self.record.final_plan = None;
        }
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
        self.record.final_plan = None;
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

    fn capture_merge_ready(&mut self) {
        let Some(start) = self.turn_start else { return };
        if self.record.ticket_stage != Some(crate::kanban::Stage::Merge) {
            return;
        }
        let Some(ix) = self
            .record
            .items
            .iter()
            .enumerate()
            .skip(start)
            .rev()
            .find_map(|(ix, item)| {
                matches!(
                    item,
                    ChatItem::User { .. }
                        | ChatItem::ImplementationRequest { .. }
                        | ChatItem::Assistant { .. }
                )
                .then_some(ix)
            })
        else {
            return;
        };
        if let ChatItem::Assistant { text, presentation } = &mut self.record.items[ix]
            && text.trim_end().ends_with("<wisp_merge_ready/>")
        {
            *presentation = Some(ChatPresentation::MergeReady);
            self.touch(ix);
        }
    }

    fn capture_plan(&mut self) {
        if self.record.ticket_stage != Some(crate::kanban::Stage::Planning) {
            return;
        }
        for item in self.record.items.iter().rev().take_while(|i| {
            !matches!(
                i,
                ChatItem::User { .. }
                    | ChatItem::ImplementationRequest { .. }
                    | ChatItem::Question { .. }
            )
        }) {
            if let ChatItem::Assistant { text, .. } = item {
                let parsed = crate::plan_text::parse(text, false);
                if parsed.wrapped {
                    self.record.final_plan = parsed.plan;
                    break;
                }
            }
        }
    }

    /// Only the workspace ticket transition may approve ticket implementation.
    pub fn implement_ticket(&mut self, mode: String, spawn: &SpawnContext, cx: &mut Context<Self>) {
        if self.record.approved_plan_item.is_none() {
            self.record.approved_plan_item = self.current_plan_item();
        }
        self.record.ticket_stage = Some(crate::kanban::Stage::InProgress);
        if self.has_process()
            && let Some(ix) = self.record.items.iter().rposition(|i| {
                matches!(
                    i,
                    ChatItem::Plan {
                        decision: Decision::Pending,
                        ..
                    }
                )
            })
        {
            self.respond_plan(ix, Some(mode), cx);
            return;
        }
        self.set_mode(mode, cx);
        let plan = self.record.final_plan.clone().unwrap_or_default();
        self.dispatch_message(
            format!("Implement the approved plan:\n{plan}").into(),
            true,
            spawn,
            cx,
        );
        self.save();
    }

    // MARK: Events

    fn handle_event(&mut self, event: Event, cx: &mut Context<Self>) {
        match event {
            Event::ImplementationRequest { text } => {
                self.push(ChatItem::ImplementationRequest { text });
                self.save();
            }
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
                if self.record.ticket_stage == Some(crate::kanban::Stage::Planning)
                    && Some(permission_mode.clone()) != harness.plan_mode()
                {
                    self.stop(cx);
                    self.notice(NoticeKind::Error, "Harness did not enter plan mode. Planning stopped; check the harness configuration and retry.".into());
                    self.save();
                    self.changed(cx);
                    return;
                }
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
                if self.record.ticket_stage == Some(crate::kanban::Stage::Planning)
                    && Some(mode.clone()) != harness.plan_mode()
                {
                    self.stop(cx);
                    self.notice(
                        NoticeKind::Error,
                        "Planning cannot enter execution until the ticket moves to In Progress."
                            .into(),
                    );
                    self.save();
                    self.changed(cx);
                    return;
                }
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
                            presentation: None,
                            text: String::new(),
                        });
                        self.streaming_text = Some(ix);
                        ix
                    }
                };
                if let Some(ChatItem::Assistant { text: t, .. }) = self.record.items.get_mut(ix) {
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
                                self.record.items[ix] = ChatItem::Assistant {
                                    text,
                                    presentation: None,
                                };
                                self.touch(ix);
                            } else if !text.trim().is_empty() {
                                self.push(ChatItem::Assistant {
                                    text,
                                    presentation: None,
                                });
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
                if self.record.ticket_stage == Some(crate::kanban::Stage::Planning)
                    && req.tool_name == "ExitPlanMode"
                {
                    if let Some(plan) = req.input["plan"].as_str().filter(|p| !p.trim().is_empty())
                    {
                        self.record.final_plan = Some(plan.to_string());
                    } else {
                        self.capture_plan();
                    }
                }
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
                if matches!(item, ChatItem::Question { .. }) {
                    self.record.final_plan = None;
                }
                self.push(item);
                self.save();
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
                if self.record.agent_id.is_some() || self.record.ticket_stage.is_some() {
                    self.info(
                        "Harness context cleared. Full agent history is retained locally.".into(),
                        cx,
                    );
                    return;
                }
                self.record.items.clear();
                self.turn_start = None;
                self.tool_index.clear();
                self.expanded.clear();
                self.streaming_text = None;
                self.streaming_thinking = None;
                self.touched = None;
                self.notice(NoticeKind::Info, "Conversation cleared".into());
                self.save();
            }
            Event::Result(info) => {
                if !info.is_error && info.subtype != "interrupted" {
                    self.capture_plan();
                    self.capture_merge_ready();
                }
                self.turn_start = None;
                self.busy = false;
                // A stopped or failed turn keeps the queue for the user to
                // decide on; steering stopped it on purpose.
                let steering = std::mem::take(&mut self.steering);
                self.queue_ready = steering || !info.is_error && info.subtype != "interrupted";
                cx.emit(SessionEvent::TurnFinished);
                if !self.queue.is_empty() && self.queue_ready {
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
                self.turn_start = None;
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

    fn plan_ui_state(&self) -> Option<(usize, bool, bool)> {
        self.plan_approval_item()
            .map(|ix| (ix, self.plan_ready(), false))
            .or_else(|| self.record.approved_plan_item.map(|ix| (ix, false, true)))
    }

    /// Syncs the virtual list with the transcript and re-renders.
    fn changed(&mut self, cx: &mut Context<Self>) {
        let plan_ui = self.plan_ui_state();
        if plan_ui != self.plan_ui {
            if let Some((ix, _, _)) = self.plan_ui {
                self.touch(ix);
            }
            if let Some((ix, _, _)) = plan_ui {
                self.touch(ix);
            }
            self.plan_ui = plan_ui;
        }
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
        if self.deletion_detached {
            return;
        }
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

#[cfg(test)]
mod agent_tests {
    #[gpui_kit::test]
    fn effort_changes_wait_for_turn_and_survive_queue_resume_and_stages(cx: &mut TestAppContext) {
        use crate::kanban::Stage;
        use agent_core::EffortCapabilities;
        let temp = tempfile::tempdir().unwrap();
        let _data = TestDataDir::new(temp.path().join("data"));
        for kind in HarnessKind::ALL {
            let observed = Arc::new(Mutex::new(Observed::default()));
            let project = ProjectRecord::new("Project".into(), temp.path().into());
            let mut record = SessionRecord::new(
                &project,
                SessionDefaults {
                    harness: kind,
                    effort: Some("low".into()),
                    ..Default::default()
                },
            );
            record.ticket_stage = Some(Stage::Planning);
            record.harness_session_id = Some("existing-session".into());
            let spawn = SpawnContext {
                effort: Some(EffortCapabilities::new(&["low", "high"], Some("low"))),
                harness: Arc::new(FakeHarness(kind, observed.clone())),
                binding: Binding::Native,
                env: vec![],
                mcp_servers: vec![],
                mcp_skipped: vec![],
                agent_context: None,
            };
            let session = cx.new(|cx| Session::new(record, cx));
            session.update(cx, |s, cx| {
                s.send("Plan".into(), &spawn, cx);
                s.set_effort(Some("high".into()), cx);
                assert_eq!(observed.lock().unwrap().kills, 0);
                assert!(s.restart_after_turn);
                s.send("Follow up".into(), &spawn, cx);
                s.handle_event(result(false), cx);
                s.send_queued(&spawn, cx);
                let requests = &observed.lock().unwrap().requests.clone();
                assert_eq!(requests.len(), 2);
                assert_eq!(requests[0].effort.as_deref(), Some("low"));
                assert_eq!(requests[1].effort.as_deref(), Some("high"));
                assert_eq!(requests[1].resume.as_deref(), Some("existing-session"));
                s.handle_event(result(false), cx);
                s.implement_ticket("auto".into(), &spawn, cx);
                assert_eq!(s.record.effort.as_deref(), Some("high"));
                assert_eq!(s.record.ticket_stage, Some(Stage::InProgress));
                s.handle_event(result(false), cx);
                s.set_effort(None, cx);
                s.send("Default".into(), &spawn, cx);
                let requests = &observed.lock().unwrap().requests.clone();
                assert!(requests.last().unwrap().effort.is_none());
                assert_eq!(
                    requests.last().unwrap().default_effort.as_deref(),
                    Some("low")
                );
                s.handle_event(result(false), cx);
                // A provider refresh/model switch can change Default while the process is alive.
                let mut new_default = spawn.clone();
                new_default.effort.as_mut().unwrap().default = Some("high".into());
                s.send("Changed model default".into(), &new_default, cx);
                assert_eq!(
                    observed
                        .lock()
                        .unwrap()
                        .requests
                        .last()
                        .unwrap()
                        .default_effort
                        .as_deref(),
                    Some("high")
                );
                assert!(s.record.effort.is_none());
                s.handle_event(result(false), cx);
                s.set_effort(Some("high".into()), cx);
                let mut unavailable = spawn.clone();
                unavailable.effort = None;
                assert!(s.ensure_started(&unavailable, cx).is_err());
                assert_eq!(s.record.effort.as_deref(), Some("high"));
                s.revalidate_effort(spawn.effort.as_ref(), cx);
                assert_eq!(s.record.effort.as_deref(), Some("high"));
                s.revalidate_effort(Some(&EffortCapabilities::new(&["low"], Some("low"))), cx);
                assert!(s.record.effort.is_none());
                s.stop(cx);
            });
        }
    }

    use super::{Session, SessionEvent, SpawnContext};
    use crate::store::{
        self, ChatItem, ProjectRecord, SessionDefaults, SessionRecord, TestDataDir,
    };
    use agent_core::{
        AgentProcess, Binding, Event, EventStream, Harness, HarnessKind, McpServer, McpTransport,
        ModeInfo, PermissionDecision, ResultInfo, SpawnRequest, Usage,
    };
    use gpui_kit::{AppContext as _, TestAppContext};
    use std::{
        path::PathBuf,
        sync::{Arc, Mutex},
    };

    #[derive(Default)]
    struct Observed {
        requests: Vec<SpawnRequest>,
        messages: Vec<String>,
        kills: usize,
        accepts_steering: bool,
    }
    struct FakeHarness(HarnessKind, Arc<Mutex<Observed>>);
    struct FakeProcess(
        Arc<Mutex<Observed>>,
        futures::channel::mpsc::UnboundedSender<Event>,
    );
    impl AgentProcess for FakeProcess {
        fn send_user_message(&self, text: &str) {
            self.0.lock().unwrap().messages.push(text.into());
        }
        fn steer(&self, text: &str) -> bool {
            let mut observed = self.0.lock().unwrap();
            if !observed.accepts_steering {
                return false;
            }
            observed.messages.push(text.into());
            true
        }
        fn respond_permission(&self, _: &str, _: PermissionDecision) {}
        fn interrupt(&self) {}
        fn set_mode(&self, _: &str) {}
        fn set_model(&self, _: &str) -> bool {
            true
        }
        fn kill(&self) {
            self.0.lock().unwrap().kills += 1;
            self.1.close_channel();
        }
    }
    impl Harness for FakeHarness {
        fn kind(&self) -> HarnessKind {
            self.0
        }
        fn binary(&self) -> Option<PathBuf> {
            None
        }
        fn modes(&self) -> Vec<ModeInfo> {
            vec![ModeInfo::new("test", "Test", "")]
        }
        fn spawn(
            &self,
            request: SpawnRequest,
        ) -> anyhow::Result<(Box<dyn AgentProcess>, EventStream)> {
            self.1.lock().unwrap().requests.push(request);
            let (tx, rx) = futures::channel::mpsc::unbounded();
            Ok((Box::new(FakeProcess(self.1.clone(), tx)), rx))
        }
    }
    fn result(error: bool) -> Event {
        Event::Result(ResultInfo {
            subtype: if error { "error" } else { "success" }.into(),
            is_error: error,
            result: None,
            duration_ms: 1,
            num_turns: 1,
            usage: Usage::default(),
        })
    }

    #[gpui_kit::test]
    fn ticket_approval_tracks_latest_plan_and_restores_generated_messages(cx: &mut TestAppContext) {
        use crate::{kanban::Stage, store::Decision};
        let temp = tempfile::tempdir().unwrap();
        let _data = TestDataDir::new(temp.path().join("data"));
        let project = ProjectRecord::new("Test".into(), temp.path().into());
        let observed = Arc::new(Mutex::new(Observed::default()));
        let spawn = SpawnContext {
            effort: None,
            harness: Arc::new(FakeHarness(HarnessKind::Codex, observed.clone())),
            binding: Binding::Native,
            env: vec![],
            mcp_servers: vec![],
            mcp_skipped: vec![],
            agent_context: None,
        };
        let mut record = SessionRecord::new(&project, SessionDefaults::default());
        record.harness = HarnessKind::Codex;
        record.ticket_stage = Some(Stage::Planning);
        record.final_plan = Some("# Plan\nDo it".into());
        record.items.push(ChatItem::Assistant {
            text: "<proposed_plan>\n<wisp_plan>\n# Plan\nDo it\n</wisp_plan>\n</proposed_plan>"
                .into(),
            presentation: None,
        });
        let session = cx.new(|cx| Session::new(record, cx));
        let requests = Arc::new(Mutex::new(Vec::new()));
        let received = requests.clone();
        let _sub = cx.update(|cx| {
            cx.subscribe(&session, move |_, event, _| {
                if let SessionEvent::ApprovePlan { item } = event {
                    received.lock().unwrap().push(*item);
                }
            })
        });
        session.update(cx, |s, cx| {
            assert_eq!(s.plan_approval_item(), Some(0));
            s.busy = true;
            s.request_plan_approval(0, cx);
            s.busy = false;
            s.queue.push("feedback".into());
            s.request_plan_approval(0, cx);
            s.queue.clear();
            s.record.workflow_blocked = true;
            s.request_plan_approval(0, cx);
            s.record.workflow_blocked = false;
            let native = s.push(ChatItem::Plan {
                request_id: "native".into(),
                input: serde_json::json!({"plan":"# Plan\nDo it"}),
                decision: Decision::Cancelled, // A native proposal reopened from disk.
            });
            assert_eq!(s.plan_approval_item(), Some(native));
            s.request_plan_approval(0, cx); // The duplicate assistant proposal is not actionable.
            s.request_plan_approval(native, cx);
            assert_eq!(s.record.ticket_stage, Some(Stage::Planning)); // Requests alone do not transition.
        });
        cx.run_until_parked();
        assert_eq!(*requests.lock().unwrap(), vec![1]);
        session.update(cx, |s, cx| {
            s.send("Revise it".into(), &spawn, cx);
            assert_eq!(s.plan_approval_item(), None);
            s.push(ChatItem::Assistant { text: "<wisp_plan>incomplete".into(), presentation: None });
            s.handle_event(result(false), cx);
            assert!(!s.plan_ready());
            let revised = s.push(ChatItem::Assistant { text: "<wisp_plan>Revised</wisp_plan>".into(), presentation: None });
            s.handle_event(result(false), cx);
            assert_eq!(s.plan_approval_item(), Some(revised));
            s.implement_ticket("auto".into(), &spawn, cx);
            assert_eq!(s.record.ticket_stage, Some(Stage::InProgress));
            assert_eq!(s.record.approved_plan_item, Some(revised));
            assert_eq!(s.plan_approval_item(), None);
            s.request_plan_approval(revised, cx); // A repeated chat click cannot restart implementation.
            assert!(matches!(s.record.items.last(), Some(ChatItem::ImplementationRequest { text }) if text == "Implement the approved plan:\nRevised"));
            assert_eq!(observed.lock().unwrap().messages.last().unwrap(), "Implement the approved plan:\nRevised");
            let ix = s.record.items.len() - 1;
            assert!(!s.expanded.contains(&ix));
            s.toggle_expanded(ix, cx);
            assert!(s.expanded.contains(&ix));
            s.handle_event(result(false), cx);
            s.stop(cx);
        });
        cx.run_until_parked();
        assert_eq!(*requests.lock().unwrap(), vec![1]);
        let restored = store::load_sessions().pop().unwrap();
        assert!(restored.approved_plan_item.is_some());
        assert_eq!(
            restored
                .items
                .iter()
                .filter(|i| matches!(i, ChatItem::ImplementationRequest { .. }))
                .count(),
            1
        );
        assert_eq!(
            restored
                .items
                .iter()
                .filter(|i| matches!(i, ChatItem::User { .. }))
                .count(),
            1
        );
        let reopened = cx.new(|cx| Session::new(restored, cx));
        reopened.update(cx, |s, cx| {
            assert!(s.expanded.is_empty());
            s.handle_event(Event::ImplementationRequest { text: "Implement the plan.".into() }, cx);
            assert!(matches!(s.record.items.last(), Some(ChatItem::ImplementationRequest { text }) if text == "Implement the plan."));
        });
    }

    #[gpui_kit::test]
    fn deletion_requires_idle_and_detached_sessions_cannot_recreate_records(
        cx: &mut TestAppContext,
    ) {
        let temp = tempfile::tempdir().unwrap();
        let _data = TestDataDir::new(temp.path().join("data"));
        let project = ProjectRecord::new("Project".into(), temp.path().into());
        let record = SessionRecord::new(&project, SessionDefaults::default());
        let session = cx.new(|cx| Session::new(record, cx));
        session.update(cx, |s, cx| {
            assert!(s.deletion_idle());
            s.busy = true;
            assert!(!s.deletion_idle());
            s.busy = false;
            s.workflow_running = true;
            assert!(!s.deletion_idle());
            s.workflow_running = false;
            s.queue.push("next".into());
            assert!(!s.deletion_idle());
            s.queue.clear();
            s.record.items.push(ChatItem::Question {
                request_id: "pending".into(),
                input: serde_json::json!({}),
                answers: vec![],
                decision: crate::store::Decision::Pending,
            });
            assert!(!s.deletion_idle());
            s.record.items.clear();
            s.last_error = Some("Agent failed".into());
            assert!(s.deletion_idle());
            s.save();
            assert_eq!(crate::store::load_sessions().len(), 1);
            s.detach_for_deletion(cx);
            crate::store::delete_session(s.id()).unwrap();
            s.save();
            s.info("late notification".into(), cx);
            assert!(crate::store::load_sessions().is_empty());
            assert!(s.read_only());
        });
    }

    #[gpui_kit::test]
    fn merge_messages_preserve_payloads_and_tag_only_successful_new_responses(
        cx: &mut TestAppContext,
    ) {
        use crate::{kanban::Stage, store::ChatPresentation};
        let temp = tempfile::tempdir().unwrap();
        let _data = TestDataDir::new(temp.path().join("data"));
        for kind in HarnessKind::ALL {
            let observed = Arc::new(Mutex::new(Observed::default()));
            let project = ProjectRecord::new("Project".into(), temp.path().into());
            let mut record = SessionRecord::new(
                &project,
                SessionDefaults {
                    effort: None,
                    harness: kind,
                    provider: "test".into(),
                    model: None,
                    mode: "auto".into(),
                },
            );
            record.ticket_stage = Some(Stage::Merge);
            record.items.push(ChatItem::Assistant {
                text: "Old <wisp_merge_ready/>".into(),
                presentation: None,
            });
            let spawn = SpawnContext {
                effort: None,
                harness: Arc::new(FakeHarness(kind, observed.clone())),
                binding: Binding::Native,
                env: vec![],
                mcp_servers: vec![],
                mcp_skipped: vec![],
                agent_context: None,
            };
            let session = cx.new(|cx| Session::new(record, cx));
            session.update(cx, |s, cx| {
                // A result without a newly dispatched turn must not restyle history.
                s.handle_event(result(false), cx);
                assert!(matches!(s.record.items[0], ChatItem::Assistant { presentation: None, .. }));
                let prompt = "Merge prompt with **literal** instructions";
                s.send_merge_instructions(prompt.into(), &spawn, cx);
                assert_eq!(observed.lock().unwrap().messages.last().unwrap(), prompt);
                assert!(matches!(s.record.items.last(), Some(ChatItem::User { presentation: Some(ChatPresentation::MergeInstructions), .. })));
                s.send_merge_instructions("Retry instructions".into(), &spawn, cx);
                assert_eq!(s.queue[0].presentation, Some(ChatPresentation::MergeInstructions));
                // FakeProcess cannot steer, so the tagged message stays queued until dispatch.
                s.steer(0, &spawn, cx);
                assert_eq!(s.queue[0].presentation, Some(ChatPresentation::MergeInstructions));
                s.handle_event(result(false), cx);
                s.send_queued(&spawn, cx);
                assert_eq!(observed.lock().unwrap().messages.last().unwrap(), "Retry instructions");
                assert!(matches!(s.record.items.last(), Some(ChatItem::User { presentation: Some(ChatPresentation::MergeInstructions), .. })));
                s.handle_event(Event::TextDelta { parent_tool_use_id: None, text: "Checked. <wisp_merge_".into() }, cx);
                s.handle_event(Event::TextDelta { parent_tool_use_id: None, text: "ready/> \n".into() }, cx);
                let ready_ix = s.record.items.len() - 1;
                assert!(matches!(s.record.items[ready_ix], ChatItem::Assistant { presentation: None, .. }));
                s.handle_event(Event::Assistant {
                    message_id: None, parent_tool_use_id: None,
                    content: vec![agent_core::ContentBlock::Text("Checked. <wisp_merge_ready/> \n".into())],
                }, cx);
                assert_eq!(s.record.items.len() - 1, ready_ix);
                s.handle_event(result(false), cx);
                assert!(matches!(s.record.items[ready_ix], ChatItem::Assistant { presentation: Some(ChatPresentation::MergeReady), .. }));
                assert!(s.merge_ready());
                assert!(!s.expanded.contains(&ready_ix));
                s.toggle_expanded(ready_ix, cx);
                assert!(s.expanded.contains(&ready_ix));
                s.toggle_expanded(ready_ix, cx);
                assert!(!s.expanded.contains(&ready_ix));

                observed.lock().unwrap().accepts_steering = true;
                s.send("Check again".into(), &spawn, cx);
                let conflict_prompt = format!("Resolve this pending merge in this chat. {}", crate::kanban::MERGE_INSTRUCTIONS);
                s.send_merge_instructions(conflict_prompt.clone(), &spawn, cx);
                s.steer(0, &spawn, cx);
                assert!(s.queue.is_empty());
                assert_eq!(observed.lock().unwrap().messages.last(), Some(&conflict_prompt));
                assert!(matches!(s.record.items.last(), Some(ChatItem::User { presentation: Some(ChatPresentation::MergeInstructions), .. })));
                s.handle_event(result(false), cx);
                assert!(!s.merge_ready());

                for (text, error, interrupted, stage, expected) in [
                    ("<wisp_merge_ready/>", false, false, Stage::Merge, true),
                    ("<wisp_merge_ready/>", true, false, Stage::Merge, false),
                    ("<wisp_merge_ready/>", false, true, Stage::Merge, false),
                    ("Quoted <wisp_merge_ready/> marker", false, false, Stage::Merge, false),
                    ("<wisp_merge_ready/>", false, false, Stage::InProgress, false),
                ] {
                    s.record.ticket_stage = Some(stage);
                    s.send(prompt.into(), &spawn, cx);
                    assert!(matches!(s.record.items.last(), Some(ChatItem::User { presentation: None, .. })));
                    let ix = s.push(ChatItem::Assistant { text: text.into(), presentation: None });
                    let mut event = result(error);
                    if interrupted && let Event::Result(info) = &mut event { info.subtype = "interrupted".into(); }
                    s.handle_event(event, cx);
                    assert!(matches!(&s.record.items[ix], ChatItem::Assistant { presentation, .. } if presentation.is_some() == expected));
                }
                s.stop(cx);
            });
        }
    }

    #[gpui_kit::test]
    fn kanban_plan_gate_and_read_only_sessions(cx: &mut TestAppContext) {
        use crate::{kanban::Stage, store::Decision};
        let temp = tempfile::tempdir().unwrap();
        let _data = TestDataDir::new(temp.path().join("data"));
        for kind in HarnessKind::ALL {
            let observed = Arc::new(Mutex::new(Observed::default()));
            let project = ProjectRecord::new("Project".into(), temp.path().into());
            let mut record = SessionRecord::new(
                &project,
                SessionDefaults {
                    effort: None,
                    harness: kind,
                    provider: "test".into(),
                    model: Some("model".into()),
                    mode: "plan".into(),
                },
            );
            record.ticket_stage = Some(Stage::Planning);
            record.title = "Ticket title".into();
            let spawn = SpawnContext {
                effort: None,
                harness: Arc::new(FakeHarness(kind, observed.clone())),
                binding: Binding::Native,
                env: vec![],
                mcp_servers: vec![],
                mcp_skipped: vec![],
                agent_context: Some(crate::kanban::PLAN_INSTRUCTIONS.into()),
            };
            let session = cx.new(|cx| Session::new(record, cx));
            session.update(cx, |s, cx| {
                s.send("Plan this work".into(), &spawn, cx);
                assert_eq!(s.record.title, "Ticket title");
                s.push(ChatItem::Assistant {
                    presentation: None,
                    text: "I am still investigating".into(),
                });
                s.handle_event(result(false), cx);
                assert!(!s.plan_ready());
                s.send("Produce a final plan".into(), &spawn, cx);
                s.push(ChatItem::Assistant {
                    presentation: None,
                    text: "<wisp_plan>Build it, then test it.</wisp_plan>".into(),
                });
                s.handle_event(result(false), cx);
                assert!(s.plan_ready());
                s.set_mode("auto".into(), cx);
                assert_eq!(s.record.mode, "plan");
                let ix = s.push(ChatItem::Plan {
                    request_id: "approval".into(),
                    input: serde_json::json!({"plan":"Build it"}),
                    decision: Decision::Pending,
                });
                s.respond_plan(ix, Some("auto".into()), cx);
                assert_eq!(s.record.ticket_stage, Some(Stage::Planning));
                assert_eq!(s.record.mode, "plan");
                s.send("Revise the scope".into(), &spawn, cx);
                assert!(!s.plan_ready());
                s.handle_event(result(false), cx);
                s.push(ChatItem::Assistant {
                    presentation: None,
                    text: "<wisp_plan>Revised plan</wisp_plan>".into(),
                });
                s.handle_event(result(false), cx);
                assert!(s.plan_ready());
                let q = s.push(ChatItem::Question {
                    request_id: "question".into(),
                    input: serde_json::json!({"questions":[{"question":"Which?"}]}),
                    answers: vec![None],
                    decision: Decision::Pending,
                });
                assert!(!s.plan_ready());
                s.submit_answers(q, vec!["One".into()], cx);
                assert!(!s.plan_ready());
                s.push(ChatItem::Assistant {
                    presentation: None,
                    text: "<wisp_plan>Confirmed plan</wisp_plan>".into(),
                });
                s.handle_event(result(false), cx);
                assert!(s.plan_ready());
                s.implement_ticket("auto".into(), &spawn, cx);
                assert_eq!(s.record.ticket_stage, Some(Stage::InProgress));
                assert_eq!(s.record.mode, "auto");
                s.handle_event(result(false), cx);
                s.stop(cx);
                s.record.ticket_stage = Some(Stage::Merge);
                s.record.workflow_blocked = false;
                s.send("Merge this ticket in this chat".into(), &spawn, cx);
                assert!(!s.read_only());
                s.push(ChatItem::Assistant {
                    presentation: None,
                    text: "Which side should I keep?".into(),
                });
                s.handle_event(result(false), cx);
                assert!(
                    !s.merge_ready(),
                    "a question must not trigger synchronization"
                );
                s.send("Keep the new implementation".into(), &spawn, cx);
                s.push(ChatItem::Assistant {
                    presentation: None,
                    text: "Resolved and checked. <wisp_merge_ready/>".into(),
                });
                s.handle_event(result(false), cx);
                assert!(s.merge_ready());
                s.queue.push("One more correction".into());
                assert!(
                    !s.merge_ready(),
                    "user feedback takes precedence over finalization"
                );
                s.queue.clear();
                s.stop(cx);
                s.workflow_running = true;
                let before = observed.lock().unwrap().messages.len();
                s.send("Check the resolution again".into(), &spawn, cx);
                assert!(
                    !s.read_only(),
                    "Git synchronization must not disable the chat"
                );
                assert_eq!(s.queue, ["Check the resolution again".into()]);
                s.send_queued(&spawn, cx);
                s.steer(0, &spawn, cx);
                assert_eq!(observed.lock().unwrap().messages.len(), before);
                assert_eq!(
                    s.queue.len(),
                    1,
                    "messages wait while Git owns the checkout"
                );
                s.workflow_running = false;
                s.send_queued(&spawn, cx);
                assert!(s.queue.is_empty());
                assert_eq!(observed.lock().unwrap().messages.len(), before + 1);
                s.handle_event(result(false), cx);
                assert!(
                    !s.merge_ready(),
                    "an earlier ready marker cannot approve a new turn"
                );
                s.stop(cx);
                s.record.ticket_stage = Some(Stage::Done);
                let before = observed.lock().unwrap().messages.len();
                s.send("Do more".into(), &spawn, cx);
                assert_eq!(observed.lock().unwrap().messages.len(), before);
                assert!(!s.has_process());
            });
        }
    }

    #[gpui_kit::test]
    fn persistent_agent_context_resume_and_history_work_for_every_harness(cx: &mut TestAppContext) {
        let temp = tempfile::tempdir().unwrap();
        let _data = TestDataDir::new(temp.path().join("data"));
        for kind in HarnessKind::ALL {
            let observed = Arc::new(Mutex::new(Observed::default()));
            let project = ProjectRecord::new("Archivist".into(), temp.path().into());
            let mut record = SessionRecord::new(
                &project,
                SessionDefaults {
                    effort: None,
                    harness: kind,
                    provider: "test".into(),
                    model: Some("model".into()),
                    mode: "test".into(),
                },
            );
            record.project_id = None;
            record.agent_id = Some("agent".into());
            record.title = "Archivist".into();
            record.harness_session_id = Some("existing-conversation".into());
            let session = cx.new(|cx| Session::new(record, cx));
            let spawn = SpawnContext { effort: None, harness: Arc::new(FakeHarness(kind, observed.clone())), binding: Binding::Native, env: Vec::new(),
                mcp_servers: vec![McpServer { name: "docs".into(), transport: McpTransport::Stdio { command: "docs".into(), args: Vec::new(), env: Vec::new() } }],
                mcp_skipped: Vec::new(), agent_context: Some("Name: Archivist\nInstructions: Check dates\nSkills: skills/research/SKILL.md\nMemory: memory/index.md".into()) };
            session.update(cx, |s, cx| {
                s.send("Remember my preference".into(), &spawn, cx);
                s.queue.push("Next task".into());
                s.configuration_changed(cx);
                s.handle_event(result(false), cx);
            });
            {
                let seen = observed.lock().unwrap();
                assert_eq!(seen.requests[0].cwd, temp.path());
                assert_eq!(
                    seen.requests[0].resume.as_deref(),
                    Some("existing-conversation")
                );
                assert_eq!(seen.requests[0].mcp_servers[0].name, "docs");
                assert!(seen.messages[0].contains("skills/research/SKILL.md"));
                assert!(seen.messages[0].contains("memory/index.md"));
                assert!(seen.messages[0].ends_with("User request:\nRemember my preference"));
                assert_eq!(seen.kills, 1);
            }
            session.update(cx, |s, cx| {
                assert!(s.can_continue_queue());
                assert_eq!(s.record.title, "Archivist");
                s.send_queued(&spawn, cx);
                s.handle_event(result(false), cx);
                s.handle_event(Event::ConversationReset, cx);
                assert_eq!(
                    s.record
                        .items
                        .iter()
                        .filter(|i| matches!(i, ChatItem::User { .. }))
                        .count(),
                    2
                );
                assert!(s.record.items.iter().any(
                    |i| matches!(i, ChatItem::User { text, .. } if text == "Remember my preference")
                ));
                s.send("/compact".into(), &spawn, cx);
                s.handle_event(result(false), cx);
            });
            assert_eq!(
                observed.lock().unwrap().messages.last().unwrap(),
                "/compact"
            );
            let restored = store::load_sessions()
                .into_iter()
                .find(|r| r.harness == kind)
                .unwrap();
            assert_eq!(restored.agent_id.as_deref(), Some("agent"));
            assert_eq!(
                restored.harness_session_id.as_deref(),
                Some("existing-conversation")
            );
            session.update(cx, |s, cx| s.stop(cx));
        }
    }

    #[gpui_kit::test]
    fn failed_or_stopped_turn_does_not_automatically_resume_agent_queue(cx: &mut TestAppContext) {
        let temp = tempfile::tempdir().unwrap();
        let _data = TestDataDir::new(temp.path().into());
        let project = ProjectRecord::new("Agent".into(), temp.path().into());
        let mut record = SessionRecord::new(&project, SessionDefaults::default());
        record.agent_id = Some("agent".into());
        let session = cx.new(|cx| Session::new(record, cx));
        session.update(cx, |s, cx| {
            s.busy = true;
            s.queue.push("Pending task".into());
            s.handle_event(result(true), cx);
            assert!(!s.can_continue_queue());
            s.queue_ready = true;
            s.stop(cx);
            assert!(!s.can_continue_queue());
        });
    }
}
