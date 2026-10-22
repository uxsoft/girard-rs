//! One agent session: a folder, a transcript and (while active) a harness
//! child process (Claude Code, Codex or Copilot CLI).

use std::{
    collections::{BTreeMap, HashMap, HashSet, VecDeque},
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
    harnesses,
    mcp::McpSkip,
    runtime,
    store::{
        self, ChatItem, ChatPresentation, Decision, NoticeAction, NoticeKind, SessionRecord,
        TurnTiming,
    },
    todos::Todo,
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
    pub mcp_skipped: Vec<McpSkip>,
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

/// The context window popover's data.
#[derive(Clone, Debug, Default, PartialEq)]
pub enum ContextState {
    /// No harness process to ask, or nothing reported yet.
    #[default]
    Unavailable,
    Loading,
    Ready(agent_core::ContextUsage),
    Failed(String),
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
    /// The user answered an MCP request card. `values` are the secret values
    /// typed into it, held only in memory on their way to the keychain.
    McpDecision {
        request_id: String,
        allow: bool,
        values: Vec<(String, String)>,
    },
    /// The user asked to sign in to OAuth MCP server `server` from a notice.
    McpSignIn {
        server: String,
    },
    /// The user sent (or dismissed) code review checklist `item`.
    ReviewDecided {
        item: usize,
        send: bool,
    },
    /// The user asked to see the reviewer's conversation.
    OpenReview,
    /// The session's token total changed.
    UsageChanged,
    /// The user asked for something from a worktree setup card.
    WorktreeSetup(SetupAction),
}

/// Where a ticket's session is in the ticket's workflow: what the session
/// allows, by its ticket's Kanban stage.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TicketPhase {
    /// Plan mode only, until a final plan is approved.
    Planning,
    Implementing,
    /// Merging the work into the target branch.
    Merging,
    /// Merged: the transcript is kept read-only.
    Done,
}

/// See [`Session::summary`].
#[derive(Clone, Debug, PartialEq)]
pub struct SessionSummary {
    status: Status,
    busy: bool,
    title: String,
    updated_at: chrono::DateTime<Utc>,
    ticket: Option<TicketPhase>,
    setup: crate::store::AgentSetup,
    project_id: Option<String>,
    project_orchestrator: bool,
    assistant_id: Option<String>,
    workflow_blocked: bool,
    workflow_running: bool,
    read_only: bool,
    deletion_idle: bool,
    queue: Vec<QueuedMessage>,
    error: Option<String>,
    pending_action: bool,
    plan_ready: bool,
    merge_ready: bool,
    has_process: bool,
    search_status: Option<(Option<usize>, usize)>,
    todos: Option<Vec<Todo>>,
    usage: Option<crate::token_usage::UsageTotal>,
}

impl SessionSummary {
    /// Whether the agent keeps a task list with something in it.
    pub fn has_todos(&self) -> bool {
        self.todos.as_ref().is_some_and(|t| !t.is_empty())
    }
}

/// How [`Session::deliver`] got a message to the agent.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Delivery {
    /// Injected into the running turn.
    DeliveredNow,
    /// Started a turn with it.
    StartedTurn,
    /// Sent first once the current turn (interrupted if the harness can't
    /// take it mid-turn) or Git workflow ends.
    Queued,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct QueuedMessage {
    pub text: String,
    pub presentation: Option<ChatPresentation>,
    pub attachments: Vec<crate::store::SavedAttachment>,
}

impl From<String> for QueuedMessage {
    fn from(text: String) -> Self {
        Self {
            text,
            presentation: None,
            attachments: Vec::new(),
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
    /// The context window, as the harness last reported it.
    pub context: ContextState,
    process: Option<Box<dyn AgentProcess>>,
    /// The provider the running process was started with.
    process_provider: String,
    /// The harness the running process belongs to. It differs from
    /// `record.setup.harness` after a switch during a turn, until the
    /// process ends.
    process_harness: agent_core::HarnessKind,
    process_effort: (Option<String>, Option<String>),
    /// The model changed in a way the running process can't follow; restart
    /// (resuming the conversation) once the current turn ends.
    restart_after_turn: bool,
    busy: bool,
    /// The running turn's clock and output tokens.
    progress: Option<progress::TurnProgress>,
    /// Redraws the working row while busy.
    _clock: Option<Task<()>>,
    /// Whether the scroller has a row for the working indicator.
    indicator_shown: bool,
    deletion_detached: bool,
    /// Messages written while the agent was working, sent one per turn.
    pub queue: Vec<QueuedMessage>,
    queue_ready: bool,
    /// The turn was interrupted to steer: send the next queued message even
    /// though it ends as interrupted.
    steering: bool,
    killing: bool,
    got_init: bool,
    /// MCP servers already reported unavailable by the running process.
    mcp_reported: HashSet<String>,
    /// The running process's OAuth MCP servers: their id by the name the
    /// harness knows them by.
    mcp_oauth: HashMap<String, String>,
    last_error: Option<String>,
    /// Recovery from a conversation too large to send.
    recovery: recovery::Recovery,
    /// The harness compacted the conversation in the running turn.
    compacted: bool,
    /// First item of the dispatched turn, excluding previously saved history.
    turn_start: Option<usize>,
    streaming_text: Option<usize>,
    streaming_thinking: Option<usize>,
    tool_index: HashMap<String, usize>,
    /// Tool calls of the running turn still waiting for their result,
    /// subagent launchers excluded, for the turn clock.
    open_tools: HashSet<String>,
    stderr_tail: VecDeque<String>,
    /// Indices of expanded transcript disclosures.
    pub expanded: HashSet<usize>,
    pub scroller: Entity<MessageScrollerState>,
    /// Text views of messages, thinking and tool calls, which search reads.
    pub(crate) text_views: search::TextViews,
    /// The Markdown last prepared for rows' text views, with a stamp of the
    /// text it was prepared from.
    part_markdown: HashMap<search::TextKey, (u64, SharedString)>,
    /// The conversation's Markdown plugins, whose images open in the viewer.
    pub(crate) markdown_extensions: gpui_kit::base::MarkdownExtensions,
    /// Rows the transcript laid out when it last rendered.
    pub(crate) laid_out: HashSet<usize>,
    search: Option<search::TranscriptSearch>,
    touched: Option<usize>,
    plan_ui: Option<(usize, bool, bool)>,
    _events: Option<Task<()>>,
    /// Counts dispatched turns, so a stop timer only ends the turn it was set for.
    turn_serial: u64,
    /// Ends the process if it ignores an interrupt; dropped when the turn ends.
    _stop_timer: Option<Task<()>>,
    _scroller_subscription: Subscription,
    /// Accept chat messages while Wisp finishes Git synchronization, but do not
    /// run a harness concurrently with changes to its checkout.
    pub workflow_running: bool,
    /// The agent's task list, re-read from the transcript when tool calls or
    /// their results arrive rather than on every streamed token.
    pub todos: Option<Vec<Todo>>,
    /// The model the running process said it uses.
    init_model: Option<String>,
    /// When the transcript was last drawn: its spinners turn while it shows.
    pub(crate) last_render: std::time::Instant,
    /// Token use is being counted; `true` inside when it must be counted
    /// again once that finishes.
    usage_refresh: Option<bool>,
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
        let todos = crate::todos::todos(&record.items);
        let scroller = cx.new(|cx| MessageScrollerState::new(count, cx));
        // Scroll/jump state also invalidates the cached transcript view.
        let scroller_subscription = cx.observe(&scroller, |_, _, cx| cx.notify());
        let markdown_extensions =
            crate::markdown::conversation_extensions(crate::markdown::Conversation {
                cwd: record.cwd.clone(),
                session: cx.weak_entity(),
            });
        let process_harness = record.setup.harness;
        let mut session = Self {
            record,
            commands: Vec::new(),
            context: ContextState::Unavailable,
            process: None,
            process_provider: String::new(),
            process_harness,
            process_effort: (None, None),
            restart_after_turn: false,
            busy: false,
            progress: None,
            _clock: None,
            indicator_shown: false,
            deletion_detached: false,
            queue: Vec::new(),
            queue_ready: false,
            steering: false,
            killing: false,
            got_init: false,
            mcp_reported: HashSet::new(),
            mcp_oauth: HashMap::new(),
            last_error: None,
            recovery: recovery::Recovery::Idle,
            compacted: false,
            turn_start: None,
            streaming_text: None,
            streaming_thinking: None,
            tool_index,
            open_tools: HashSet::new(),
            stderr_tail: VecDeque::new(),
            expanded: HashSet::new(),
            scroller,
            text_views: HashMap::new(),
            part_markdown: HashMap::new(),
            markdown_extensions,
            laid_out: HashSet::new(),
            search: None,
            touched: None,
            plan_ui: None,
            _events: None,
            turn_serial: 0,
            _stop_timer: None,
            _scroller_subscription: scroller_subscription,
            workflow_running: false,
            todos,
            init_model: None,
            last_render: std::time::Instant::now(),
            usage_refresh: None,
        };
        session.plan_ui = session.plan_ui_state();
        // Sessions predating token totals count theirs once.
        if session.record.usage.is_none() && session.record.started() {
            session.refresh_usage(cx);
        }
        session
    }

    pub fn id(&self) -> &str {
        &self.record.id
    }

    /// What the workspace shows of this session outside its transcript. The
    /// workspace redraws only when this changes, not on every streamed token,
    /// clock tick or scroll of the transcript.
    pub fn summary(&self) -> SessionSummary {
        crate::perf::count(crate::perf::Counter::SessionSummary);
        let r = &self.record;
        SessionSummary {
            status: self.status(),
            busy: self.busy,
            title: r.title.clone(),
            updated_at: r.updated_at,
            ticket: r.ticket,
            setup: r.setup.clone(),
            project_id: r.project_id.clone(),
            project_orchestrator: r.project_orchestrator,
            assistant_id: r.assistant_id.clone(),
            workflow_blocked: r.workflow_blocked,
            workflow_running: self.workflow_running,
            read_only: self.read_only(),
            deletion_idle: self.deletion_idle(),
            queue: self.queue.clone(),
            error: self.last_error.clone(),
            pending_action: self.has_pending_action(),
            plan_ready: self.plan_ready(),
            merge_ready: self.merge_ready(),
            has_process: self.has_process(),
            search_status: self.search_status(),
            todos: self.todos.clone(),
            usage: r.usage.clone(),
        }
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

    /// Asks the harness for its context breakdown. Harnesses that report
    /// usage on their own keep their latest report.
    pub fn request_context(&mut self, cx: &mut Context<Self>) {
        match &self.process {
            Some(p) if p.request_context_usage() => self.context = ContextState::Loading,
            Some(_) => {}
            None if self.record.setup.harness == agent_core::HarnessKind::ClaudeCode => {
                self.context = ContextState::Unavailable
            }
            None => {}
        }
        cx.notify();
    }

    pub fn error(&self) -> Option<&str> {
        self.last_error.as_deref()
    }

    /// Closes a finished ticket's conversation: stops its harness, keeps
    /// the transcript read-only and ends it with the ticket's summary, once.
    pub fn finish_ticket(
        &mut self,
        usage: BTreeMap<String, crate::token_usage::TicketSessionUsage>,
        cx: &mut Context<Self>,
    ) {
        self.stop(cx);
        self.record.ticket = Some(TicketPhase::Done);
        self.record.workflow_blocked = true;
        if !self
            .record
            .items
            .iter()
            .any(|item| matches!(item, ChatItem::TicketSummary { .. }))
        {
            let started_at = self.record.created_at;
            self.push(ChatItem::TicketSummary {
                usage,
                started_at,
                finished_at: Utc::now(),
            });
        }
        self.save();
        self.changed(cx);
    }

    /// Puts the ticket's latest token use and time on its summary.
    pub fn update_ticket_summary(
        &mut self,
        usage: &BTreeMap<String, crate::token_usage::TicketSessionUsage>,
        cx: &mut Context<Self>,
    ) {
        let Some(ix) = self
            .record
            .items
            .iter()
            .rposition(|item| matches!(item, ChatItem::TicketSummary { .. }))
        else {
            return;
        };
        if let ChatItem::TicketSummary { usage: saved, .. } = &mut self.record.items[ix] {
            if saved == usage {
                return;
            }
            saved.clone_from(usage);
        }
        self.touch(ix);
        self.save();
        self.changed(cx);
    }

    pub fn read_only(&self) -> bool {
        self.deletion_detached
            || self.record.review_done
            || self.record.workflow_blocked
            || self.record.ticket == Some(TicketPhase::Done)
    }

    pub fn merge_ready(&self) -> bool {
        self.record.ticket == Some(TicketPhase::Merging)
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
                    } | ChatItem::McpRequest {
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
        if self.record.ticket != Some(TicketPhase::Planning) {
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
                        && crate::plan_text::parse(text, false).plan.as_deref()
                            == Some(plan.trim()) =>
                {
                    assistant = Some(ix);
                }
                _ => {}
            }
        }
        assistant
    }

    /// The plan the plan card at row `ix` shows: its own, or for the current
    /// proposal without one, the plan captured from the reply.
    pub(crate) fn plan_card_text<'a>(&'a self, ix: usize, input: &'a Value) -> &'a str {
        input
            .get("plan")
            .and_then(Value::as_str)
            .filter(|text| !text.trim().is_empty())
            .or_else(|| {
                (self.plan_approval_item() == Some(ix))
                    .then_some(self.record.final_plan.as_deref())
                    .flatten()
            })
            .unwrap_or("")
    }

    /// Whether a plan card later in row `ix`'s turn shows the plan its reply
    /// wraps, so the reply leaves it out.
    pub(crate) fn plan_shown_in_card(&self, ix: usize) -> bool {
        let Some(ChatItem::Assistant { text, .. }) = self.record.items.get(ix) else {
            return false;
        };
        // Rows ask on every frame: look for the card before parsing the reply.
        text.contains("_plan>")
            && self
                .record
                .items
                .iter()
                .enumerate()
                .skip(ix + 1)
                .take_while(|(_, item)| {
                    !matches!(
                        item,
                        ChatItem::User { .. }
                            | ChatItem::ImplementationRequest { .. }
                            | ChatItem::Question { .. }
                    )
                })
                .any(|(card, item)| {
                    matches!(item, ChatItem::Plan { input, .. }
                    if !crate::plan_text::parse(self.plan_card_text(card, input), false)
                        .display
                        .trim()
                        .is_empty())
                })
            && crate::plan_text::parse(text, false).plan.is_some()
    }

    pub fn request_plan_approval(&mut self, item: usize, cx: &mut Context<Self>) {
        if self.plan_approval_item() == Some(item) && self.plan_ready() {
            cx.emit(SessionEvent::ApprovePlan { item });
        }
    }

    /// A pending question or permission request, which the board shows as
    /// waiting for input.
    pub fn has_pending_action(&self) -> bool {
        self.record.items.iter().rev().any(|item| {
            matches!(
                item,
                ChatItem::Question {
                    decision: Decision::Pending,
                    ..
                } | ChatItem::Permission {
                    decision: Decision::Pending,
                    ..
                }
            )
        })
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
                } | ChatItem::McpRequest {
                    decision: Decision::Pending,
                    ..
                }
            )
        })
    }

    // MARK: Commands

    fn harness_label(&self) -> &'static str {
        self.record.setup.harness.label()
    }

    /// Sends `text`, or queues it while the agent is working.
    pub fn toggle_expanded(&mut self, ix: usize, cx: &mut Context<Self>) {
        if !self.expanded.remove(&ix) {
            self.expanded.insert(ix);
        }
        self.touch(ix);
        self.changed(cx);
    }

    // MARK: Helpers

    fn cancel_pending(&mut self) {
        for (ix, item) in self.record.items.iter_mut().enumerate() {
            if let ChatItem::Permission { decision, .. }
            | ChatItem::Plan { decision, .. }
            | ChatItem::Question { decision, .. }
            | ChatItem::McpRequest { decision, .. } = item
                && *decision == Decision::Pending
            {
                *decision = Decision::Cancelled;
                self.touched = Some(self.touched.map_or(ix, |t| t.min(ix)));
            }
        }
    }

    fn notice(&mut self, kind: NoticeKind, text: String) {
        self.push(ChatItem::Notice {
            kind,
            text,
            action: None,
        });
    }

    /// An error notice with a button to sign in to OAuth MCP server `server`.
    fn sign_in_notice(&mut self, text: String, server: String) {
        self.push(ChatItem::Notice {
            kind: NoticeKind::Error,
            text,
            action: Some(NoticeAction::McpSignIn { server }),
        });
    }

    /// The notice's Sign in button: the workspace signs in.
    pub fn request_mcp_sign_in(&mut self, server: String, cx: &mut Context<Self>) {
        cx.emit(SessionEvent::McpSignIn { server });
    }

    fn push(&mut self, item: ChatItem) -> usize {
        self.record.items.push(item);
        self.record.updated_at = Utc::now();
        self.record.items.len() - 1
    }

    fn refresh_todos(&mut self) {
        self.todos = crate::todos::todos(&self.record.items);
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
        crate::perf::count(crate::perf::Counter::SessionChanged);
        self.clock_turn();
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
        // The working indicator is a row after the items, not one of them.
        let shown = self.indicator_visible();
        let was_shown = std::mem::replace(&mut self.indicator_shown, shown);
        // Rows listed for items, without the working indicator's.
        let listed = self
            .scroller
            .read(cx)
            .item_count()
            .saturating_sub(was_shown as usize);
        let reset = count < listed;
        let from = if reset {
            0
        } else {
            touched.map_or(listed, |t| t.min(listed))
        };
        self.search_items_changed(from..count, reset, cx);
        self.scroller.update(cx, |s, cx| {
            let total = s.item_count();
            let current = total.saturating_sub(was_shown as usize);
            if count < current {
                s.reset(count + shown as usize, cx);
                return;
            }
            if let Some(t) = touched
                && t < current
            {
                s.remeasure_items(t..current, cx);
            }
            if count > current || shown != was_shown {
                s.splice(current..total, count - current + shown as usize, cx);
            }
        });
        cx.notify();
    }

    /// Counts the session's token use again off the UI thread, then saves
    /// and reports it if it changed.
    pub fn refresh_usage(&mut self, cx: &mut Context<Self>) {
        if let Some(again) = &mut self.usage_refresh {
            *again = true;
            return;
        }
        self.usage_refresh = Some(false);
        let input = crate::token_usage::UsageInput::of(&self.record);
        let counting = cx.background_spawn(async move { crate::token_usage::tally(&input) });
        cx.spawn(async move |this, cx| {
            let usage = counting.await;
            this.update(cx, |this, cx| {
                let again = this.usage_refresh.take() == Some(true);
                if usage.replaces(this.record.usage.as_ref()) {
                    this.record.usage = Some(usage);
                    this.save();
                    cx.emit(SessionEvent::UsageChanged);
                    cx.notify();
                }
                if again {
                    this.refresh_usage(cx);
                }
            })
            .ok();
        })
        .detach();
    }

    pub fn save(&self) {
        if self.deletion_detached {
            return;
        }
        crate::perf::count(crate::perf::Counter::SessionSave);
        let _span = crate::perf::span("session_save_clone");
        // Written on the session writer thread; a long transcript takes too
        // long to serialize here.
        store::save_session_in_background(self.record.clone());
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
        "TaskCreate" => field("subject"),
        "TaskUpdate" => task_id(input).map(|id| match field("status").or(field("subject")) {
            Some(change) => format!("#{id} → {change}"),
            None => format!("#{id}"),
        }),
        "TaskGet" => task_id(input).map(|id| format!("#{id}")),
        "TaskList" => Some("list todos".into()),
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

/// The `taskId` a `TaskUpdate` or `TaskGet` names, sent as a number or text.
fn task_id(input: &Value) -> Option<String> {
    match &input["taskId"] {
        Value::Number(n) => Some(n.to_string()),
        Value::String(s) if !s.trim().is_empty() => Some(s.trim().to_string()),
        _ => None,
    }
}

pub fn pretty_json(v: &Value) -> String {
    serde_json::to_string_pretty(v).unwrap_or_default()
}

#[cfg(test)]
mod agent_tests;
mod decisions;
mod events;
mod lifecycle;
mod progress;
pub(crate) use progress::tool_parts;
pub use progress::{Activity, TurnIndicator};
mod queue;
mod recovery;
mod review;
mod search;
pub(crate) use search::{TextPart, part_text};
mod worktree_setup;
pub use worktree_setup::{SetupAction, interrupt_worktree_setup};
#[cfg(test)]
mod tests;
