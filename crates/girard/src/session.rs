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
use futures::channel::oneshot;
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
    /// The container the harness runs in, when the session's agent has one.
    pub container: Option<crate::containers::ContainerSpec>,
    /// Repository-backed identity, instructions, skill and memory discovery.
    pub agent_context: Option<String>,
    /// Folders outside the session's folder the agent reads without asking.
    pub read_dirs: Vec<std::path::PathBuf>,
    /// Modes the harness refuses for the session's model.
    pub unsupported_modes: Vec<String>,
    /// Girard reviews the auto mode's permission requests, with this
    /// session's model, because the harness can't for it.
    pub auto_review: Option<auto_review::Reviewer>,
    /// The provider's models, with the efforts the harness can ask of each.
    /// Empty for a harness that isn't told about them (all but Codex).
    pub models: Vec<agent_core::ModelInfo>,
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
    /// Allow, and this tool (a `Bash` command: that command) for the rest of
    /// the session.
    AllowAlways,
    /// Allow, and the same in every session of this project, saved.
    AllowAlwaysProject,
    /// Allow, and the same in every session of every project, saved.
    AllowAlwaysGlobal,
    /// Allow, and trust the tool's MCP server: its tools run without asking
    /// in every session.
    TrustServer,
    Deny,
}

/// One of the running process's MCP servers.
#[derive(Clone, Debug, PartialEq, Eq)]
struct McpServerRef {
    /// The server's id in Girard's MCP settings.
    id: String,
    trusted: bool,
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
    /// The user approved text plan card `item`: the workspace starts its
    /// implementation.
    ImplementPlan {
        item: usize,
    },
    CommandsChanged,
    /// The turn ended and the next queued message should be sent.
    SendQueued,
    /// The user asked to see the session's subagents in the canvas: the
    /// one launched by call `launch_id`, when given.
    OpenSubagent {
        launch_id: Option<String>,
    },
    /// The user asked to see a file's change in the canvas.
    OpenChange {
        path: std::path::PathBuf,
    },
    /// The user asked to see a file in the canvas.
    OpenFile {
        path: std::path::PathBuf,
        line: Option<u32>,
    },
    /// The user asked to attach a file to the next message.
    AttachFile {
        path: std::path::PathBuf,
    },
    /// The user turned a plan or request down with a message, whose turn is
    /// over.
    SendReply {
        text: String,
    },
    /// The field for turning a card down is gone; `focus` was its focus.
    RefusalEnded {
        focus: FocusHandle,
    },
    /// The user asked to send the message whose turn failed again.
    RetryTurn,
    TurnFinished,
    /// The user answered an MCP request card. `values` are the secret values
    /// typed into it, held only in memory on their way to the keychain.
    McpDecision {
        request_id: String,
        allow: bool,
        values: Vec<(String, String)>,
    },
    /// The user answered a computer use request card.
    ComputerAccessDecision {
        request_id: String,
        allow: bool,
    },
    /// The user asked to sign in to OAuth MCP server `server` from a notice.
    McpSignIn {
        server: String,
    },
    /// The user asked to sign in to provider `provider` again from a notice.
    ProviderSignIn {
        provider: String,
    },
    /// The user trusted MCP server `server` (its id) from a permission card.
    TrustMcpServer {
        server: String,
    },
    /// The user always allowed `key` (an [`allow_key`]) in this session's
    /// project, or in every project, from a permission card.
    AllowAlways {
        key: String,
        project: bool,
    },
    /// The user sent (or dismissed) code review checklist `item`.
    ReviewDecided {
        item: usize,
        send: bool,
    },
    /// The user asked to see the reviewer's conversation.
    OpenReview,
    /// The agent published a claude.ai page (an `Artifact` call); `first`
    /// when this session hadn't published that artifact before.
    ArtifactPublished {
        url: String,
        first: bool,
    },
    /// The user asked to see a published page in the canvas.
    OpenArtifact {
        url: String,
    },
    /// The agent reported code review findings (a `ReportFindings` call).
    FindingsReported,
    /// The agent asked to get the user's attention (Claude Code's
    /// `PushNotification`).
    PushNotification {
        message: String,
    },
    /// The user asked to see the findings of item `item` in the canvas.
    OpenFindings {
        item: usize,
    },
    /// The session's token total changed.
    UsageChanged,
    /// The turn's model responses were timed, for their speed.
    SpeedSamples(Vec<crate::speed::SpeedSample>),
    /// The user asked for something from a worktree setup card.
    WorktreeSetup(SetupAction),
    /// The session's container runs (or should be prepared again): send
    /// the message held for it.
    ContainerReady,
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
    unseen: bool,
    busy: bool,
    title: String,
    updated_at: chrono::DateTime<Utc>,
    ticket: Option<TicketPhase>,
    setup: crate::store::AgentSetup,
    project_id: Option<String>,
    project_orchestrator: bool,
    workflow_blocked: bool,
    workflow_running: bool,
    preparing_container: bool,
    read_only: bool,
    deletion_idle: bool,
    pub(crate) queue: Vec<QueuedMessage>,
    paused: Option<Paused>,
    error: Option<String>,
    pending_action: bool,
    plan_ready: bool,
    merge_ready: bool,
    has_process: bool,
    search_status: Option<(Option<usize>, usize)>,
    todos: Option<Arc<[Todo]>>,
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

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct QueuedMessage {
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub presentation: Option<ChatPresentation>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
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

/// How an `ask_user` call gets the user's answer, or why there is none.
type ToolQuestionReply = oneshot::Sender<Result<Value, String>>;

/// A transcript row that just arrived, as it settles.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Fresh {
    pub born: std::time::Instant,
    /// A new row, which opens to its height and slides in. A card that gave
    /// way to its summary only fades in where it was.
    pub opens: bool,
    /// Your message, sent from the composer: it rises from there, further.
    pub sent: bool,
}

pub struct Session {
    pub record: SessionRecord,
    /// Slash commands reported by this session's harness process.
    pub commands: Vec<SlashCommand>,
    /// The context window, as the harness last reported it.
    pub context: ContextState,
    process: Option<Box<dyn AgentProcess>>,
    /// The process ended last, until it has: a new one waits for it, so two
    /// never resume the conversation (or refresh the sign-in) at once.
    ending: Option<Box<dyn AgentProcess>>,
    /// Sends what waited for [`Self::ending`] once it has ended.
    end_wait: Option<Task<()>>,
    /// The user signed in again during a turn: the failed message goes
    /// again once it ends.
    auth_resend_pending: bool,
    /// The provider the running process was started with.
    process_provider: String,
    /// The harness the running process belongs to. It differs from
    /// `record.setup.harness` after a switch during a turn, until the
    /// process ends.
    process_harness: agent_core::HarnessKind,
    process_effort: ProcessEffort,
    /// The harness refused the effort the running process was started with
    /// (why), which it exits on.
    effort_refused: Option<String>,
    /// The turn's message to send again, before the queue: its turn never
    /// reached the harness.
    resend: Option<TurnMessage>,
    /// The message of a turn that failed for the harness's sign-in, and
    /// where it is: sent again once the user signs in (see
    /// [`Session::provider_signed_in`]).
    auth_retry: Option<(usize, TurnMessage)>,
    /// The model changed in a way the running process can't follow; restart
    /// (resuming the conversation) once the current turn ends.
    restart_after_turn: bool,
    busy: bool,
    /// What the harness runs in the background between turns.
    background: Background,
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
    /// The queue is from before a restart: it goes out only once the user
    /// says so.
    queue_held: bool,
    /// How the last turn ended, if it failed or was stopped.
    turn_end: Option<recovery::TurnEnd>,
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
    /// The running process's MCP servers, by the name the harness knows
    /// them by.
    mcp_servers: HashMap<String, McpServerRef>,
    /// What the user allowed for the rest of the session, kept across
    /// restarts of its process: see [`decisions::allow_key`].
    always_allowed: HashSet<String>,
    /// The [`allow_key`]s saved for this session's project and for every
    /// project, kept current by the workspace.
    saved_allowed: HashSet<String>,
    /// Whether the workspace has this session's project, so "This project"
    /// can save a rule for it.
    project_known: bool,
    /// The `ask_user` calls waiting for the user's answer in a question
    /// card, by its request id.
    tool_questions: HashMap<String, ToolQuestionReply>,
    last_error: Option<String>,
    /// Recovery from a conversation too large to send.
    recovery: recovery::Recovery,
    /// The harness compacted the conversation in the running turn.
    compacted: bool,
    /// Keys of the harness notices the running turn already showed.
    cli_notices: HashSet<String>,
    /// The running turn's API retry notice, updated by later retries.
    retry_notice: Option<usize>,
    /// The artifacts this session published since it was opened, by id.
    artifacts: HashSet<String>,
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
    /// The first card waiting for an answer, which the keys answer, and since
    /// when they could.
    key_card: Option<(usize, std::time::Instant)>,
    /// The message box is empty, so the keys answer cards.
    answers_keys: bool,
    question_picks: HashMap<usize, cards::QuestionPicks>,
    /// The message whose tick is under the pointer.
    pub(crate) tick_hovered: Option<usize>,
    /// The reason being typed for turning a card down.
    refusal: Option<refusal::Refusal>,
    /// Rows that just appeared live, or turned into their summary, and when:
    /// they fade in.
    pub(crate) fresh: HashMap<usize, Fresh>,
    /// When the working indicator appeared, as it settles. It isn't an item,
    /// so its index passes to the next one, and it has its own.
    pub(crate) indicator_fresh: Option<Fresh>,
    /// Rows whose growth glides: those streaming in (`None`), and, until it
    /// settles, any that stopped (when), whose last growth may still be on
    /// its way.
    gliding: HashMap<usize, Option<std::time::Instant>>,
    /// Set while you send from the composer, so the message slides in from
    /// there and the transcript scrolls to it. Nothing else sets it: queued
    /// messages going out at a turn's end, and messages from other sessions,
    /// leave you where you are.
    yours: bool,
    pub scroller: Entity<MessageScrollerState>,
    /// Text views of messages, thinking and tool calls, which search reads.
    pub(crate) text_views: search::TextViews,
    /// The Markdown last prepared for rows' text views, with a stamp of the
    /// text it was prepared from.
    part_markdown: HashMap<search::TextKey, (u64, SharedString)>,
    edits: edits::Edits,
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
    /// Ends the session's work once its last background task ended, unless
    /// the harness takes it up in a turn.
    _background_settle: Option<Task<()>>,
    _scroller_subscription: Subscription,
    /// Accept chat messages while Girard finishes Git synchronization, but do not
    /// run a harness concurrently with changes to its checkout.
    pub workflow_running: bool,
    /// The agent's task list, re-read from the transcript when tool calls or
    /// their results arrive rather than on every streamed token.
    pub todos: Option<Arc<[Todo]>>,
    /// What the session's subagents are doing, live; not saved.
    pub subagents: crate::subagents::Subagents,
    /// When streamed subagent text last redrew the views.
    subagents_drawn: std::time::Instant,
    /// Draws streamed subagent text the throttle held back.
    _subagents_redraw: Option<Task<()>>,
    /// The model the running process said it uses.
    init_model: Option<String>,
    /// The process was started and hasn't said it's ready yet.
    process_fresh: bool,
    /// Modes the session's model refuses, as last checked.
    pub unsupported_modes: Vec<String>,
    /// Girard reviews the running process's auto mode, with this.
    auto_review: Option<auto_review::Reviewer>,
    /// Permission requests the auto reviewer is deciding, by request id.
    auto_reviewing: HashSet<String>,
    /// When the transcript was last drawn, by the executor's clock: its
    /// spinners turn while it shows, and it is let go after a while hidden.
    pub(crate) last_render: std::time::Instant,
    /// Reads a large transcript back off the UI thread.
    loading: Option<Task<()>>,
    /// The items' revision last saved.
    saved_rev: std::cell::Cell<u64>,
    /// Events are being handled together: see [`Self::handle_events`].
    defer_changes: bool,
    /// A change waits for the events being handled together.
    change_deferred: bool,
    /// Counts the event streams the session has had.
    events_generation: u64,
    /// The hash of the final plan last checked, and whether it was whole.
    final_plan_checked: std::cell::Cell<Option<(u64, bool)>>,
    /// Token use is being counted; `true` inside when it must be counted
    /// again once that finishes.
    usage_refresh: Option<bool>,
    /// A message held back until the session's container runs.
    container_wait: Option<container::ContainerWait>,
    /// The running harness is in the session's container.
    process_in_container: bool,
}

/// The message that started a turn.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct TurnMessage {
    pub message: QueuedMessage,
    /// It was an implementation request.
    pub implementation: bool,
}

/// The effort a process was started with, and its model's default.
#[derive(Clone, Debug, Default, PartialEq)]
struct ProcessEffort {
    effort: Option<String>,
    default: Option<String>,
}

/// What the harness runs in the background, which keeps the session working
/// between turns; it ends with the process.
#[derive(Default)]
struct Background {
    tasks: Vec<agent_core::BackgroundTask>,
    /// Tasks that just ended, whose `task_notification` may come after the
    /// list that no longer has them; the newest last.
    ended: Vec<agent_core::BackgroundTask>,
    /// The last task just ended: the session still works while the turn the
    /// harness begins on it has yet to arrive.
    settling: bool,
    /// A turn ended while background work ran: its `TurnFinished` waits
    /// until that work is done too.
    finish_pending: bool,
    /// Stop was pressed as the last task ended: it stops the turn the
    /// harness begins on it.
    stop_next_turn: bool,
}

impl Background {
    /// A turn of the session's own began, and reports when it finishes.
    fn turn_began(&mut self) {
        self.settling = false;
        self.finish_pending = false;
        self.stop_next_turn = false;
    }

    /// Whether anything still runs or is about to.
    fn working(&self) -> bool {
        !self.tasks.is_empty() || self.settling
    }
}

impl EventEmitter<SessionEvent> for Session {}

impl Session {
    pub fn new(record: SessionRecord, cx: &mut Context<Self>) -> Self {
        // A transcript not loaded has no rows until it is read back.
        let loaded = record.items.is_loaded();
        let count = if loaded { record.items.len() } else { 0 };
        let tool_index = if loaded {
            record
                .items
                .iter()
                .enumerate()
                .filter_map(|(i, it)| match it {
                    ChatItem::Tool { id, .. } => Some((id.clone(), i)),
                    _ => None,
                })
                .collect()
        } else {
            HashMap::new()
        };
        let todos = record.items.todos().map(Arc::from);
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
            ending: None,
            end_wait: None,
            auth_resend_pending: false,
            process_provider: String::new(),
            process_harness,
            process_effort: ProcessEffort::default(),
            effort_refused: None,
            resend: None,
            auth_retry: None,
            restart_after_turn: false,
            busy: false,
            background: Background::default(),
            progress: None,
            _clock: None,
            indicator_shown: false,
            deletion_detached: false,
            queue: Vec::new(),
            queue_ready: false,
            queue_held: false,
            turn_end: None,
            steering: false,
            killing: false,
            got_init: false,
            mcp_reported: HashSet::new(),
            mcp_oauth: HashMap::new(),
            mcp_servers: HashMap::new(),
            always_allowed: HashSet::new(),
            saved_allowed: HashSet::new(),
            project_known: false,
            tool_questions: HashMap::new(),
            last_error: None,
            recovery: recovery::Recovery::Idle,
            compacted: false,
            cli_notices: HashSet::new(),
            retry_notice: None,
            artifacts: HashSet::new(),
            turn_start: None,
            streaming_text: None,
            streaming_thinking: None,
            tool_index,
            open_tools: HashSet::new(),
            stderr_tail: VecDeque::new(),
            expanded: HashSet::new(),
            key_card: None,
            answers_keys: true,
            question_picks: HashMap::new(),
            tick_hovered: None,
            refusal: None,
            fresh: HashMap::new(),
            indicator_fresh: None,
            gliding: HashMap::new(),
            yours: false,
            scroller,
            text_views: HashMap::new(),
            part_markdown: HashMap::new(),
            edits: Default::default(),
            markdown_extensions,
            laid_out: HashSet::new(),
            search: None,
            touched: None,
            plan_ui: None,
            _events: None,
            turn_serial: 0,
            _stop_timer: None,
            _background_settle: None,
            _scroller_subscription: scroller_subscription,
            workflow_running: false,
            todos,
            subagents: Default::default(),
            subagents_drawn: cx.background_executor().now(),
            _subagents_redraw: None,
            init_model: None,
            process_fresh: false,
            unsupported_modes: Vec::new(),
            auto_review: None,
            auto_reviewing: HashSet::new(),
            last_render: cx.background_executor().now(),
            loading: None,
            saved_rev: Default::default(),
            final_plan_checked: Default::default(),
            defer_changes: false,
            change_deferred: false,
            events_generation: 0,
            usage_refresh: None,
            container_wait: None,
            process_in_container: false,
        };
        session.plan_ui = session.plan_ui_state();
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
            unseen: r.unseen,
            busy: self.busy,
            title: r.title.clone(),
            updated_at: r.updated_at,
            ticket: r.ticket,
            setup: r.setup.clone(),
            project_id: r.project_id.clone(),
            project_orchestrator: r.is_orchestrator(),
            workflow_blocked: r.workflow_blocked,
            workflow_running: self.workflow_running,
            preparing_container: self.container_preparing_now(),
            read_only: self.read_only(),
            deletion_idle: self.deletion_idle(),
            queue: self.queue.clone(),
            paused: self.paused(),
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

    /// Marks the conversation as finished out of view, or as seen. Its place
    /// in lists stays: `updated_at` doesn't change.
    pub fn set_unseen(&mut self, unseen: bool, cx: &mut Context<Self>) {
        if self.record.unseen != unseen {
            self.record.unseen = unseen;
            self.save();
            cx.notify();
        }
    }

    pub fn status(&self) -> Status {
        if self.has_pending() {
            Status::NeedsInput
        } else if self.busy {
            Status::Working
        } else if self.last_error.is_some() {
            // A failed turn shows, even with background tasks still running.
            Status::Error
        } else if self.is_working() {
            Status::Working
        } else {
            Status::Idle
        }
    }

    /// Adds `item` live, as you would from the composer, with the agent at
    /// work.
    #[cfg(test)]
    pub(crate) fn preview_arrive(&mut self, item: store::ChatItem, cx: &mut Context<Self>) {
        self.as_yours(cx, |s, cx| {
            s.start_busy(cx);
            s.push(item);
            s.refresh_todos();
            s.changed(cx);
        });
    }

    /// Streams `text` onto the reply, as the agent would.
    #[cfg(test)]
    pub(crate) fn preview_stream(&mut self, text: &str, cx: &mut Context<Self>) {
        self.handle_event(
            Event::TextDelta {
                parent_tool_use_id: None,
                text: text.into(),
            },
            cx,
        );
    }

    /// Handles `events` as if the harness sent them, for previews.
    #[cfg(test)]
    pub(crate) fn preview_events(&mut self, events: Vec<Event>, cx: &mut Context<Self>) {
        self.handle_events(events, cx);
    }

    /// Makes the session report `status`, for checks of what shows it. Idle
    /// doesn't take back a pending request.
    #[cfg(test)]
    pub(crate) fn preview_status(&mut self, status: Status) {
        match status {
            Status::Working => self.busy = true,
            Status::Error => self.last_error = Some("Preview".into()),
            Status::NeedsInput => self.record.items.push(store::ChatItem::Permission {
                request_id: "preview".into(),
                tool_name: "Bash".into(),
                input: serde_json::Value::Null,
                reason: None,
                suggestions: serde_json::Value::Null,
                mcp_server: None,
                decision: store::Decision::Pending,
            }),
            Status::Idle => {
                self.busy = false;
                self.end_background();
                self.last_error = None;
            }
        }
    }

    /// A done edit with `done` and one asking with `asked`; their rows.
    #[cfg(test)]
    pub(crate) fn preview_edits(
        &mut self,
        done: &serde_json::Value,
        asked: &serde_json::Value,
        cx: &mut Context<Self>,
    ) -> (usize, usize) {
        self.record.items.clear();
        self.push(ChatItem::User {
            text: "Pause the queue after a failed turn.".into(),
            presentation: None,
            attachments: Vec::new(),
            at: None,
        });
        let tool = self.push(ChatItem::Tool {
            id: "t".into(),
            name: "Edit".into(),
            input: done.clone(),
            result: Some("The file has been updated.".into()),
            images: Vec::new(),
            is_error: false,
            nested: false,
            edit: None,
        });
        let card = self.push(ChatItem::Permission {
            request_id: "p".into(),
            tool_name: "Write".into(),
            input: asked.clone(),
            reason: None,
            suggestions: serde_json::Value::Null,
            mcp_server: None,
            decision: crate::store::Decision::Pending,
        });
        self.read_edit_base(tool, cx);
        self.changed(cx);
        (tool, card)
    }

    /// Adds `item` to the transcript.
    #[cfg(test)]
    pub(crate) fn preview_item(&mut self, item: ChatItem, cx: &mut Context<Self>) {
        self.push(item);
        self.changed(cx);
    }

    /// A reply to a turn that changed `files`.
    #[cfg(test)]
    pub(crate) fn preview_turn(
        &mut self,
        reply: &str,
        files: &[(&str, usize, usize)],
        cx: &mut Context<Self>,
    ) {
        self.push(ChatItem::Assistant {
            text: reply.into(),
            presentation: None,
        });
        self.push(ChatItem::Result {
            is_error: false,
            duration_ms: 134_000,
            num_turns: 6,
            input_tokens: 18_200,
            output_tokens: 2_100,
            cached_tokens: 0,
            at: Some(Utc::now()),
            model: None,
            harness: None,
            timing: None,
            files: files
                .iter()
                .map(|(path, additions, deletions)| store::TurnFile {
                    path: path.to_string(),
                    additions: *additions,
                    deletions: *deletions,
                })
                .collect(),
        });
        self.changed(cx);
    }

    /// A turn that failed while `waiting` messages were queued.
    #[cfg(test)]
    pub(crate) fn preview_failure(&mut self, waiting: &[&str], cx: &mut Context<Self>) {
        self.record.items.clear();
        let start = self.push(ChatItem::User {
            text: "Keep the queue when a turn fails.".into(),
            presentation: None,
            attachments: Vec::new(),
            at: None,
        });
        self.notice(NoticeKind::Error, "API Error: 529 Overloaded".into());
        self.queue = waiting.iter().map(|text| (*text).into()).collect();
        self.note_failure(Some(start), Some(start + 1));
        self.changed(cx);
    }

    /// Makes the session report `tasks` running in the background.
    #[cfg(test)]
    pub(crate) fn preview_background_tasks(&mut self, tasks: Vec<agent_core::BackgroundTask>) {
        self.background.tasks = tasks;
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
        self.ensure_transcript(cx);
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
        self.ensure_transcript(cx);
        let Some(ix) = self
            .record
            .items
            .iter()
            .rposition(|item| matches!(item, ChatItem::TicketSummary { .. }))
        else {
            return;
        };
        if let Some(ChatItem::TicketSummary { usage: saved, .. }) = self.record.items.get_mut(ix) {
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
            || self.record.review_done()
            || self.record.workflow_blocked
            || self.record.ticket == Some(TicketPhase::Done)
    }

    pub fn merge_ready(&self) -> bool {
        self.record.ticket == Some(TicketPhase::Merging)
            && self.status() == Status::Idle
            && self.queue_ready
            && !self.workflow_running
            && self.queue.is_empty()
            && self.record.items.flags().merge_ready_reply
    }

    pub fn plan_ready(&self) -> bool {
        let flags = self.record.items.flags();
        !self.read_only()
            && !self.workflow_running
            && self.final_plan_complete()
            && self.queue.is_empty()
            && !(flags.pending_question || flags.pending_permission || flags.pending_mcp)
            && !flags.last_turn_question_open
            && !flags.last_turn_permission_pending
            && (!self.busy || flags.pending_plan)
    }

    /// Whether the final plan is whole, remembered by the plan's hash: the
    /// workspace asks on every update of the session.
    fn final_plan_complete(&self) -> bool {
        use std::hash::{Hash as _, Hasher as _};
        let Some(plan) = &self.record.final_plan else {
            return false;
        };
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        plan.hash(&mut hasher);
        let hash = hasher.finish();
        if let Some((seen, complete)) = self.final_plan_checked.get()
            && seen == hash
        {
            return complete;
        }
        let parsed = crate::plan_text::parse(plan, false);
        let complete = !parsed.incomplete && !parsed.display.trim().is_empty();
        self.final_plan_checked.set(Some((hash, complete)));
        complete
    }

    /// Whether a turn runs.
    pub fn is_busy(&self) -> bool {
        self.busy
    }

    /// Whether a message waits for the previous process to end
    /// ([`Self::hold_until_ended`]): the session isn't busy yet, but will be.
    #[cfg(test)]
    pub fn holds_message(&self) -> bool {
        self.end_wait.is_some()
    }

    /// Whether a message the user sent waits to go out, outside the queue:
    /// for the previous process to end or for the container being prepared.
    /// The session isn't busy yet, but will be.
    pub fn send_pending(&self) -> bool {
        self.end_wait.is_some() || self.container_preparing_now()
    }

    /// Whether the agent is at work: in a turn, or running tasks in the
    /// background whose results it will act on. Messages still go out right
    /// away while only background tasks run.
    pub fn is_working(&self) -> bool {
        self.busy || self.background.working()
    }

    /// Forgets the background tasks, which ended with the process; whether
    /// a finished turn was waiting for them.
    pub(super) fn end_background(&mut self) -> bool {
        std::mem::take(&mut self.background).finish_pending
    }

    pub fn background_tasks(&self) -> &[agent_core::BackgroundTask] {
        &self.background.tasks
    }

    /// Asks for the session's subagents in the canvas: the one launched by
    /// call `launch_id`, when given.
    pub fn open_subagent(&mut self, launch_id: Option<String>, cx: &mut Context<Self>) {
        cx.emit(SessionEvent::OpenSubagent { launch_id });
    }

    /// Counts the turns dispatched so far.
    pub fn turn_serial(&self) -> u64 {
        self.turn_serial
    }

    /// Stops the background subagent launched by call `launch_id`, when
    /// Stop can stop it.
    pub fn stop_subagent(&mut self, launch_id: &str, cx: &mut Context<Self>) {
        let Some(task) = self.subagents.stoppable_task(launch_id) else {
            return;
        };
        if let Some(p) = &self.process {
            p.stop_background_tasks(std::slice::from_ref(&task));
        }
        let now = cx.background_executor().now();
        self.subagents.stopped(launch_id, now);
        cx.notify();
    }

    /// The harness's pid while it runs on this computer.
    pub fn harness_pid(&self) -> Option<u32> {
        self.process.as_ref()?.pid()
    }

    /// Whether the running harness is in the session's container.
    pub fn in_container(&self) -> bool {
        self.process.is_some() && self.process_in_container
    }

    /// One approval affordance for the current proposal, preferring a native card.
    pub fn plan_approval_item(&self) -> Option<usize> {
        if self.record.ticket != Some(TicketPhase::Planning) {
            return None;
        }
        self.current_plan_item()
    }

    /// Whether a plan in the reply becomes the plan card: plan mode outside
    /// tickets and reviews, on a harness that can't propose one itself.
    pub(crate) fn text_plans(&self) -> bool {
        let harness = harnesses::get(self.record.setup.harness);
        self.record.ticket.is_none()
            && self.record.review_of().is_none()
            && !self.record.setup.harness.spec().proposes_plans
            && harness.is_plan_mode(&self.record.setup.mode)
    }

    fn current_plan_item(&self) -> Option<usize> {
        if !self.transcript_loaded() {
            return None;
        }
        let plan = crate::plan_text::parse(self.record.final_plan.as_deref()?, false).display;
        let recent = self
            .record
            .items
            .iter()
            .enumerate()
            .rev()
            .take_while(|(_, item)| !item.opens_exchange());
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
                .take_while(|(_, item)| !item.opens_exchange())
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
        let flags = self.record.items.flags();
        flags.pending_question || flags.pending_permission
    }

    fn has_pending(&self) -> bool {
        self.record.items.flags().pending()
    }

    // MARK: Rows

    /// Expands or collapses the transcript row at `ix`.
    pub fn toggle_expanded(&mut self, ix: usize, cx: &mut Context<Self>) {
        if !self.expanded.remove(&ix) {
            self.expanded.insert(ix);
        }
        self.touch(ix);
        self.changed(cx);
    }

    // MARK: Helpers

    pub(crate) fn harness_label(&self) -> &'static str {
        self.record.setup.harness.label()
    }

    fn cancel_pending(&mut self, cx: &mut Context<Self>) {
        // Stop answers its own; what is left ended with the turn or the
        // process, the user's card untouched.
        self.dismiss_tool_questions(
            "The question closed without an answer: the turn or the agent process ended.",
        );
        // On disk only, the digest tells whether anything waits.
        if !self.transcript_loaded() {
            if !self.has_pending() {
                return;
            }
            self.ensure_transcript(cx);
        }
        if let Some(ix) = self.record.items.cancel_pending() {
            self.touch(ix);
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

    /// The notice's Sign in button for the harness's own sign-in: the
    /// workspace signs in.
    pub fn request_provider_sign_in(&mut self, provider: String, cx: &mut Context<Self>) {
        cx.emit(SessionEvent::ProviderSignIn { provider });
    }

    fn push(&mut self, item: ChatItem) -> usize {
        self.record.items.push(item);
        self.record.updated_at = Utc::now();
        self.record.items.len() - 1
    }

    fn refresh_todos(&mut self) {
        self.todos = self.record.items.todos().map(Arc::from);
    }

    fn touch(&mut self, ix: usize) {
        self.touched = Some(self.touched.map_or(ix, |t| t.min(ix)));
    }

    fn plan_ui_state(&self) -> Option<(usize, bool, bool)> {
        self.plan_approval_item()
            .map(|ix| (ix, self.plan_ready(), false))
            .or_else(|| self.record.approved_plan_item.map(|ix| (ix, false, true)))
    }

    /// Runs `send` as your own send from the composer: the message it adds
    /// rises in from the composer, and the transcript scrolls to show it.
    /// One it only queues goes out later as any other.
    pub fn as_yours<R>(
        &mut self,
        cx: &mut Context<Self>,
        send: impl FnOnce(&mut Self, &mut Context<Self>) -> R,
    ) -> R {
        self.yours = true;
        let result = send(self, cx);
        self.yours = false;
        result
    }

    /// Notes the rows from `listed` to `count` as just arrived, and the
    /// working indicator when it `appeared`. A batch too large to be live,
    /// such as a replay, arrives as it is. Returns whether it holds a
    /// message you sent.
    fn note_fresh(
        &mut self,
        listed: usize,
        count: usize,
        reset: bool,
        appeared: bool,
        cx: &mut Context<Self>,
    ) -> bool {
        /// More rows than a turn adds at once.
        const LIVE_BATCH: usize = 8;
        if reset {
            self.fresh.clear();
            self.indicator_fresh = None;
            return false;
        }
        let now = crate::motion::now(cx);
        let slow = crate::motion::slow(cx);
        let settled = |fresh: &Fresh| crate::motion::settled_over(fresh.born, slow, cx);
        self.fresh.retain(|_, fresh| !settled(fresh));
        self.indicator_fresh = self.indicator_fresh.filter(|fresh| !settled(fresh));
        let mut sent = false;
        if count > listed && count - listed <= LIVE_BATCH {
            for ix in listed..count {
                let yours =
                    self.yours && matches!(self.record.items.get(ix), Some(ChatItem::User { .. }));
                sent |= yours;
                let fresh = Fresh {
                    born: now,
                    opens: true,
                    sent: yours,
                };
                self.fresh.insert(ix, fresh);
            }
        }
        if appeared {
            // It opens with the message that started the turn, as they
            // arrive together, so the two glide up as one.
            self.indicator_fresh = Some(Fresh {
                born: now,
                opens: true,
                sent: false,
            });
        }
        sent
    }

    /// Notes which rows stream in now, keeping one that stopped until its
    /// last growth has settled.
    fn note_gliding(&mut self, reset: bool, cx: &mut Context<Self>) {
        if reset {
            self.gliding.clear();
        }
        let now = crate::motion::now(cx);
        let slow = crate::motion::slow(cx);
        let live = [self.streaming_text, self.streaming_thinking];
        for (ix, ended) in &mut self.gliding {
            if ended.is_none() && !live.contains(&Some(*ix)) {
                *ended = Some(now);
            }
        }
        self.gliding
            .retain(|_, ended| ended.is_none_or(|e| !crate::motion::settled_over(e, slow, cx)));
        for ix in live.into_iter().flatten() {
            self.gliding.insert(ix, None);
        }
    }

    /// Whether row `ix`'s growth glides: it streams in, or only just
    /// stopped.
    pub(crate) fn glides(&self, ix: usize, cx: &App) -> bool {
        let slow = crate::motion::slow(cx);
        self.gliding
            .get(&ix)
            .is_some_and(|ended| ended.is_none_or(|e| !crate::motion::settled_over(e, slow, cx)))
    }

    /// Syncs the virtual list with the transcript and re-renders.
    fn changed(&mut self, cx: &mut Context<Self>) {
        crate::perf::count(crate::perf::Counter::SessionChanged);
        self.change_deferred = false;
        self.clock_turn();
        self.follow_refusal(cx);
        self.find_key_card(cx);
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
        // Unloaded, the list shows no rows (unloading reset it).
        let count = if self.transcript_loaded() {
            self.record.items.len()
        } else {
            0
        };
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
        let sent = self.note_fresh(listed, count, reset, shown && !was_shown, cx);
        self.note_gliding(reset, cx);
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
            // Your message slides in where you can see it.
            if sent {
                s.scroll_to_end(cx);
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
        self.saved_rev.set(self.record.items.rev());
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

/// The file a tool call is about, and the line it starts at.
pub fn tool_file(name: &str, input: &Value) -> Option<crate::file_ref::FileRef> {
    if !matches!(
        name,
        "Read" | "Write" | "Edit" | "MultiEdit" | "NotebookEdit"
    ) {
        return None;
    }
    let path = input.get("file_path").or(input.get("notebook_path"))?;
    let line = input.get("offset").and_then(Value::as_u64);
    Some(crate::file_ref::FileRef {
        path: path.as_str()?.to_string(),
        line: line
            .and_then(|line| line.try_into().ok())
            .filter(|n| *n > 0),
    })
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
        "Skill" => field("skill").map(|skill| match field("args") {
            Some(args) if !args.trim().is_empty() => format!("{skill} {args}"),
            _ => skill,
        }),
        "ToolSearch" => field("query"),
        "Monitor" => field("description").or(field("command")),
        "SendMessage" => field("to").map(|to| format!("to {to}")),
        "ScheduleWakeup" => field("reason"),
        "CronCreate" => match (field("cron"), field("prompt")) {
            (Some(cron), Some(prompt)) => Some(format!("{cron} {prompt}")),
            (cron, prompt) => cron.or(prompt),
        },
        "PushNotification" => field("message"),
        "Artifact" => {
            let action = field("action").unwrap_or_else(|| "publish".into());
            let what = field("title").or(field("url")).or_else(|| {
                field("file_path").map(|path| {
                    std::path::Path::new(&path)
                        .file_name()
                        .map(|name| name.to_string_lossy().into_owned())
                        .unwrap_or(path)
                })
            });
            Some(match what {
                Some(what) => format!("{action} · {what}"),
                None => action,
            })
        }
        "ArtifactComments" | "ArtifactData" => field("action").map(|action| match field("url") {
            Some(url) => format!("{action} · {url}"),
            None => action,
        }),
        "DesignSync" => field("method"),
        "ReportFindings" => input["findings"]
            .as_array()
            .map(|f| crate::text::count(f.len(), "finding", "findings")),
        "EnterWorktree" => field("name"),
        "Workflow" => field("name").or(Some("workflow script".into())),
        _ => None,
    };
    summary.unwrap_or_else(|| {
        let s = json_prefix(input, 240);
        if s == "{}" || s == "null" {
            String::new()
        } else {
            s
        }
    })
}

/// `value` as compact JSON, cut after about `max` bytes: summaries show a
/// line of it, and MCP tools' inputs can be long.
fn json_prefix(value: &Value, max: usize) -> String {
    struct Limited(Vec<u8>, usize);
    impl std::io::Write for Limited {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            let room = self.1.saturating_sub(self.0.len());
            self.0.extend_from_slice(&buf[..buf.len().min(room)]);
            if buf.len() > room {
                return Err(std::io::ErrorKind::WriteZero.into());
            }
            Ok(buf.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let mut out = Limited(Vec::new(), max);
    let whole = serde_json::to_writer(&mut out, value).is_ok();
    // The cut may split a character.
    let valid = match std::str::from_utf8(&out.0) {
        Ok(text) => text,
        Err(err) => std::str::from_utf8(&out.0[..err.valid_up_to()]).unwrap_or_default(),
    };
    let mut text = valid.to_string();
    if !whole {
        text.push('…');
    }
    text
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
pub(crate) mod auto_review;
mod container;
pub use cards::{CardKey, QuestionPicks};
pub use container::ContainerAction;
mod cards;
mod cli_notices;
mod decisions;
pub(crate) use decisions::allow_key_parts;
mod events;
mod lifecycle;
mod loading;
mod progress;
pub(crate) use progress::tool_parts;
pub use progress::{Activity, TurnIndicator};
mod edits;
mod queue;
pub use edits::EditSearch;
mod recovery;
mod refusal;
pub use recovery::{Paused, Why};
mod review;
mod search;
pub(crate) use search::{TextPart, part_text};
mod worktree_setup;
pub use worktree_setup::{SetupAction, interrupt_worktree_setup};
#[cfg(test)]
mod tests;
