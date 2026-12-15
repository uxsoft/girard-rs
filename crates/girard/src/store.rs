//! On-disk persistence for sessions and app settings (JSON files under the
//! user’s ~/.girard directory, unless overridden by GIRARD_DATA_DIR).

use std::{
    collections::{BTreeMap, HashMap},
    path::{Path, PathBuf},
};

use agent_core::{HarnessKind, ImageData, SlashCommand};

use crate::session::TicketPhase;
use crate::token_usage::TicketSessionUsage;
use anyhow::{Context as _, Result};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Decision {
    Pending,
    Allowed,
    AllowedAlways,
    Denied,
    Cancelled,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum NoticeKind {
    Info,
    /// Something the user may need to act on, such as a retried request or
    /// a switch to the fallback model.
    Warning,
    Error,
}

/// Presentation only; message roles, payloads and workflow gates remain unchanged.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ChatPresentation {
    MergeInstructions,
    MergeReady,
    /// A message from another session of the project, or from Girard itself.
    SessionMessage {
        from: String,
    },
    /// A wake-up call the session scheduled for itself.
    WakeupCall,
    /// A run of the automation the session belongs to.
    AutomationRun {
        name: String,
    },
    /// The user's own message, sent from a paired device.
    RemoteDevice {
        device: String,
    },
    /// Code review findings the user chose to send to the ticket's agent.
    ReviewFindings,
    /// The idea a project was created from, sent to its Orchestrator.
    ProjectIdea,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub enum ChatItem {
    /// An automatically generated prompt, distinct from user-authored messages.
    ImplementationRequest {
        text: String,
    },
    User {
        text: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        presentation: Option<ChatPresentation>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        attachments: Vec<SavedAttachment>,
        /// When it was sent (missing in older transcripts).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        at: Option<DateTime<Utc>>,
    },
    Assistant {
        text: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        presentation: Option<ChatPresentation>,
    },
    Thinking {
        text: String,
    },
    Tool {
        id: String,
        name: String,
        input: Value,
        result: Option<String>,
        /// Pictures the tool returned.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        images: Vec<SavedImage>,
        is_error: bool,
        nested: bool,
        /// Where an edit landed in its file.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        edit: Option<crate::edit_diff::EditBase>,
    },
    Permission {
        request_id: String,
        tool_name: String,
        input: Value,
        reason: Option<String>,
        suggestions: Value,
        /// The harness's key for the MCP server whose tool this is.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        mcp_server: Option<String>,
        decision: Decision,
    },
    Plan {
        request_id: String,
        input: Value,
        decision: Decision,
    },
    Question {
        request_id: String,
        input: Value,
        answers: Vec<Option<String>>,
        decision: Decision,
    },
    /// An agent's change to MCP servers, or its request for secret values,
    /// waiting for the user. `request` is a [`crate::mcp_card::McpRequestView`];
    /// it holds secret names, never their values.
    McpRequest {
        request_id: String,
        request: Value,
        decision: Decision,
    },
    /// An agent asking to see and control apps on the user's computer.
    /// `request` is a [`crate::computer_use::card::AccessView`].
    ComputerAccess {
        request_id: String,
        request: Value,
        decision: Decision,
    },
    /// An MCP server asking the user for input through the harness: a
    /// form, or a page to complete. `content` is what the user submitted.
    Elicitation {
        request: agent_core::ElicitationRequest,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        content: Option<Value>,
        decision: Decision,
    },
    Result {
        is_error: bool,
        duration_ms: u64,
        num_turns: u64,
        input_tokens: u64,
        output_tokens: u64,
        /// Part of `input_tokens` read from the prompt cache.
        #[serde(default)]
        cached_tokens: u64,
        /// When the turn ended (missing in older transcripts).
        #[serde(default)]
        at: Option<DateTime<Utc>>,
        /// The model and harness that ran the turn (missing in older
        /// transcripts, which used the session's).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        model: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        harness: Option<HarnessKind>,
        /// How the turn's time split between the model, tools and waiting
        /// for the user (missing in older transcripts).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        timing: Option<TurnTiming>,
        /// The files the turn's edits changed (missing in older
        /// transcripts).
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        files: Vec<TurnFile>,
    },
    Notice {
        kind: NoticeKind,
        text: String,
        /// Something the user can do about it.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        action: Option<NoticeAction>,
    },
    /// A code review's findings, for the user to choose and edit before they
    /// go to the ticket's agent. `decision` is `Allowed` once sent and
    /// `Denied` once dismissed.
    ReviewFindings {
        reviewer: String,
        findings: Vec<ReviewItem>,
        decision: Decision,
    },
    /// What a finished ticket cost and how long it took, the last item of
    /// its conversation.
    TicketSummary {
        /// The ticket's token use and time by session.
        usage: BTreeMap<String, TicketSessionUsage>,
        /// When the ticket's session was created, as planning began.
        started_at: DateTime<Utc>,
        finished_at: DateTime<Utc>,
    },
    /// A ticket worktree's setup: the files it copied and its script's
    /// output, as it runs.
    WorktreeSetup {
        status: SetupStatus,
        /// What runs: the script, or the repository file it is in.
        command: String,
        /// The output's tail.
        output: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        exit: Option<i32>,
        started_at: DateTime<Utc>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        finished_at: Option<DateTime<Utc>>,
    },
    /// Building the image and starting the container a session's agent
    /// runs in, before its first message goes out.
    ContainerPrep {
        status: SetupStatus,
        /// The sandbox's name.
        sandbox: String,
        phase: ContainerPhase,
        /// The build's output tail.
        output: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        error: Option<String>,
        started_at: DateTime<Utc>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        finished_at: Option<DateTime<Utc>>,
    },
}

impl ChatItem {
    /// The request id of a card the user answers.
    pub fn request_id(&self) -> Option<&str> {
        match self {
            Self::Permission { request_id, .. }
            | Self::Plan { request_id, .. }
            | Self::Question { request_id, .. }
            | Self::McpRequest { request_id, .. }
            | Self::ComputerAccess { request_id, .. } => Some(request_id),
            Self::Elicitation { request, .. } => Some(&request.request_id),
            _ => None,
        }
    }

    /// The decision made on a card the user answers.
    pub fn decision(&self) -> Option<Decision> {
        match self {
            Self::Permission { decision, .. }
            | Self::Plan { decision, .. }
            | Self::Question { decision, .. }
            | Self::McpRequest { decision, .. }
            | Self::ComputerAccess { decision, .. }
            | Self::Elicitation { decision, .. } => Some(*decision),
            _ => None,
        }
    }

    /// [`Self::decision`], to make one.
    pub fn decision_mut(&mut self) -> Option<&mut Decision> {
        match self {
            Self::Permission { decision, .. }
            | Self::Plan { decision, .. }
            | Self::Question { decision, .. }
            | Self::McpRequest { decision, .. }
            | Self::ComputerAccess { decision, .. }
            | Self::Elicitation { decision, .. } => Some(decision),
            _ => None,
        }
    }

    /// Whether it is a card waiting for the user.
    pub fn is_pending(&self) -> bool {
        self.decision() == Some(Decision::Pending)
    }

    /// Whether it opens an exchange: what the agent says after it answers
    /// it.
    pub fn opens_exchange(&self) -> bool {
        matches!(
            self,
            Self::User { .. } | Self::ImplementationRequest { .. } | Self::Question { .. }
        )
    }
}

/// What preparing a session's container is doing.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ContainerPhase {
    Building,
    Starting,
}

/// Where a ticket worktree's setup is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum SetupStatus {
    Running,
    Failed,
    Done,
    /// The user went on without it after it failed.
    Skipped,
}

/// A file a turn's edits changed.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TurnFile {
    /// Relative to the session's folder when it's inside.
    pub path: String,
    pub additions: usize,
    pub deletions: usize,
}

/// A turn's wall-clock time by what it was spent on.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TurnTiming {
    /// The model thinking and writing, no tool running.
    #[serde(default)]
    pub llm_ms: u64,
    /// Tools running, subagents' model time excluded.
    #[serde(default)]
    pub tool_ms: u64,
    /// A permission, question or plan waiting for the user.
    #[serde(default)]
    pub waiting_ms: u64,
}

/// One finding of a code review, as the user edits it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReviewItem {
    pub checked: bool,
    pub text: String,
    /// `high`, `medium` or `low`.
    #[serde(default)]
    pub severity: Option<String>,
}

/// A button on a notice.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum NoticeAction {
    /// Sign in to the OAuth MCP server with this id.
    McpSignIn { server: String },
    /// The conversation is too large to send: compact it, or start over.
    Oversized { compact: bool, clear: bool },
    /// The harness's own sign-in to provider `provider` failed: sign in
    /// again, then send the failed message again.
    ProviderSignIn { provider: String },
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SessionRecord {
    /// Where the ticket this session works on is, set from the Kanban board,
    /// which owns ticket stages, when sessions load and tickets move. Never
    /// saved: older files' `ticket_stage` is ignored.
    #[serde(skip)]
    pub ticket: Option<TicketPhase>,
    #[serde(default)]
    pub final_plan: Option<String>,
    /// Transcript row approved by the ticket transition, retained across restarts.
    #[serde(default)]
    pub approved_plan_item: Option<usize>,
    #[serde(default)]
    pub project_orchestrator: bool,
    #[serde(default)]
    pub workflow_blocked: bool,
    /// Flagged to come back to; ticket sessions use their ticket's flag instead.
    #[serde(default)]
    pub flagged: bool,
    /// Its last turn finished while it was out of view, and you haven't
    /// looked since.
    #[serde(default)]
    pub unseen: bool,
    pub id: String,
    pub title: String,
    pub cwd: PathBuf,
    /// Owning project. Ticket sessions use a worktree; Orchestrator uses the project path.
    #[serde(default)]
    pub project_id: Option<String>,
    /// The automation whose runs this session collects; such sessions are
    /// listed under Automations, not their project.
    #[serde(default)]
    pub automation_id: Option<String>,
    /// The chat that resolves conflicts syncing the global skills; it works
    /// in the skills folder and is listed under Automations.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub skills_sync: bool,
    /// The ticket this session reviews in the Code Review stage. The sidebar
    /// lists it under the ticket's session, and it is deleted when the
    /// ticket is Done, which keeps its turns (`Review::days`).
    #[serde(default)]
    pub review_of: Option<String>,
    /// The review returned its findings; the reviewer is read-only since.
    #[serde(default)]
    pub review_done: bool,
    /// Harness, provider, model, effort and mode.
    #[serde(flatten)]
    pub setup: AgentSetup,
    /// The harness's own conversation id, used to resume it.
    pub harness_session_id: Option<String>,
    /// The harness was switched mid-conversation: the new one's first turn
    /// gets the chat so far, until its conversation starts.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub handoff_pending: bool,
    /// The harness, provider and model whose harness refused any reasoning
    /// effort: on them it starts with none, not even the model's default,
    /// until the user picks one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub no_effort: Option<(HarnessKind, String, Option<String>)>,
    /// Every harness conversation the session has had, cleared ones and
    /// earlier review attempts included, for its token use.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub conversations: Vec<(HarnessKind, String)>,
    /// The tokens it used, as last counted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub usage: Option<crate::token_usage::UsageTotal>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    /// Last: a header-only save writes the items after everything else.
    #[serde(default)]
    pub items: crate::transcript::Transcript,
    /// The cards a paired device answered, by request id.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub remote_marks: BTreeMap<String, RemoteMark>,
}

/// Who answered a card from another device, and when.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemoteMark {
    /// The device's name.
    pub device: String,
    pub at: DateTime<Utc>,
}

/// What an agent runs on: the harness and its mode, and the provider, model
/// and effort it uses. Sessions, tickets and the last ticket's preferences
/// store it under these field names.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct AgentSetup {
    /// The agent CLI; switching it once a session's conversation has started
    /// starts a new harness conversation.
    #[serde(default)]
    pub harness: HarnessKind,
    /// The provider id the model comes from.
    pub provider: String,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub effort: Option<String>,
    /// A mode id of the harness.
    #[serde(default)]
    pub mode: String,
    /// The folder name of the agent preset (see [`crate::agents`]) that sets
    /// the harness, model and effort and limits the tools, MCP servers and
    /// skills.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<String>,
}

impl SessionRecord {
    pub fn new(project: &ProjectRecord, setup: AgentSetup) -> Self {
        let now = Utc::now();
        Self {
            id: uuid::Uuid::new_v4().to_string(),
            title: "New session".into(),
            ticket: None,
            final_plan: None,
            approved_plan_item: None,
            project_orchestrator: false,
            workflow_blocked: false,
            flagged: false,
            unseen: false,
            cwd: project.path.clone(),
            project_id: Some(project.id.clone()),
            automation_id: None,
            skills_sync: false,
            review_of: None,
            review_done: false,
            setup,
            harness_session_id: None,
            handoff_pending: false,
            no_effort: None,
            conversations: Vec::new(),
            usage: None,
            created_at: now,
            updated_at: now,
            items: Default::default(),
            remote_marks: BTreeMap::new(),
        }
    }
}

/// A named folder the user works in; sessions are listed under it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ProjectRecord {
    #[serde(default)]
    pub orchestrator_session_id: Option<String>,
    #[serde(default)]
    pub target_branch: Option<String>,
    #[serde(default = "default_remote")]
    pub remote: String,
    pub id: String,
    pub name: String,
    pub path: PathBuf,
    pub created_at: DateTime<Utc>,
    /// The Kanban board is synced with the remote's GitHub issues.
    #[serde(default)]
    pub sync_issues: bool,
    /// Tickets merge through GitHub pull requests instead of a direct push.
    #[serde(default)]
    pub pull_requests: bool,
    /// How ticket worktrees are set up and torn down.
    #[serde(default, skip_serializing_if = "WorktreeConfig::is_empty")]
    pub worktree: WorktreeConfig,
    /// Girard carries To Do tickets to Done itself, one at a time.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub autopilot: bool,
}

/// A project's worktree hooks.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorktreeConfig {
    /// Patterns of ignored files to copy from the main checkout into a new
    /// worktree, matched like `.gitignore` lines.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub copy: Vec<String>,
    /// The script run in a new worktree, after the copies.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub setup: String,
    /// The script run in a worktree before it is removed.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub teardown: String,
    /// Run the repository's `.girard/setup.sh` and `.girard/teardown.sh` when
    /// the matching script above is empty.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub repo_scripts: bool,
}

impl WorktreeConfig {
    pub fn is_empty(&self) -> bool {
        self == &Self::default()
    }
}

fn default_remote() -> String {
    "origin".into()
}

impl ProjectRecord {
    pub fn new(name: String, path: PathBuf) -> Self {
        Self {
            id: uuid::Uuid::new_v4().to_string(),
            name,
            path,
            orchestrator_session_id: None,
            target_branch: None,
            remote: default_remote(),
            created_at: Utc::now(),
            sync_issues: false,
            pull_requests: false,
            worktree: WorktreeConfig::default(),
            autopilot: false,
        }
    }
}

/// Puts every session without a known project into the project for its
/// folder, creating one per folder as needed (sessions predating projects).
/// Returns the sessions that changed.
pub fn assign_projects(
    projects: &mut Vec<ProjectRecord>,
    sessions: &mut [SessionRecord],
) -> Vec<usize> {
    let mut changed = Vec::new();
    for (ix, session) in sessions.iter_mut().enumerate() {
        // A reviewer of a removed project goes at startup with its ticket;
        // its worktree is no project's folder.
        if session.automation_id.is_some() || session.skills_sync || session.review_of.is_some() {
            continue;
        }
        let known = session
            .project_id
            .as_ref()
            .is_some_and(|id| projects.iter().any(|p| &p.id == id));
        if known {
            continue;
        }
        let project = match projects.iter().find(|p| p.path == session.cwd) {
            Some(p) => p.id.clone(),
            None => {
                let p = ProjectRecord::new(folder_name(&session.cwd), session.cwd.clone());
                let id = p.id.clone();
                projects.push(p);
                id
            }
        };
        session.project_id = Some(project);
        changed.push(ix);
    }
    changed
}

impl SessionRecord {
    /// Every harness conversation it had: `conversations`, or for records
    /// from before that list, its current one.
    pub fn all_conversations(&self) -> Vec<(HarnessKind, String)> {
        known_conversations(
            &self.conversations,
            self.setup.harness,
            self.harness_session_id.as_deref(),
        )
    }

    /// Whether the conversation has started: switching its harness then
    /// starts a new harness conversation.
    pub fn started(&self) -> bool {
        self.harness_session_id.is_some() || self.items.flags().has_user
    }
}

pub fn folder_name(path: &Path) -> String {
    path.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.display().to_string())
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Settings {
    #[serde(default)]
    pub last_harness: Option<HarnessKind>,
    #[serde(default)]
    pub last_provider: Option<String>,
    pub last_model: Option<String>,
    /// Mode ids by harness.
    #[serde(default)]
    pub last_modes: HashMap<HarnessKind, String>,
    /// Harness, provider, model, effort and execution mode of the last ticket
    /// created, offered for the next one.
    #[serde(default)]
    pub last_ticket: Option<AgentSetup>,
    pub active_session: Option<String>,
    #[serde(default)]
    pub active_board: Option<String>,
    /// The sidebar is shrunk to its icon rail.
    #[serde(default)]
    pub sidebar_collapsed: bool,
    /// The projects the sidebar's tree lists the sessions of, by id.
    #[serde(default)]
    pub sidebar_unfolded: Vec<String>,
    /// The sidebar's tree lists every automation.
    #[serde(default)]
    pub automations_unfolded: bool,
    /// The remote computers whose sessions the sidebar's tree hides, by id.
    #[serde(default)]
    pub remote_folded: Vec<String>,
    /// The session each project last showed; a project without one shows its
    /// board.
    #[serde(default)]
    pub project_last_session: HashMap<String, String>,
    /// Dragged sidebar width; `None` is the default.
    #[serde(default)]
    pub sidebar_width: Option<f32>,
    /// The sidebar's usage card is shrunk to a chip in the footer.
    #[serde(default)]
    pub usage_card_minimized: bool,
    /// The canvas (right-hand panel) is shown.
    #[serde(default)]
    pub canvas_open: bool,
    /// Dragged canvas width; `None` is the default.
    #[serde(default)]
    pub canvas_width: Option<f32>,
    /// Open canvas tabs by scope: a project id, or `session:` ids outside a
    /// project.
    #[serde(default)]
    pub canvas_tabs: HashMap<String, crate::canvas::CanvasTabs>,
    /// The most recent slash-command list per harness, shown until the
    /// active session's own process reports one.
    #[serde(default)]
    pub commands: HashMap<HarnessKind, Vec<SlashCommand>>,
    /// Where "Clone from GitHub" puts repositories (default `~/Repos`).
    #[serde(default)]
    pub clone_dir: Option<PathBuf>,
    /// Command palette targets, most recent first (`palette::Target::key`).
    #[serde(default)]
    pub recent_targets: Vec<String>,
    /// Whether Home is open, and the automation that writes its brief.
    #[serde(default)]
    pub home: crate::home::HomeSettings,
    /// Whether All Boards is open, and the lanes folded on it.
    #[serde(default)]
    pub all_boards: AllBoardsSettings,
}

/// All Boards' state in `settings.json`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct AllBoardsSettings {
    /// All Boards fills the main pane.
    #[serde(default)]
    pub open: bool,
    /// Projects whose lane is folded, by id.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub collapsed: Vec<String>,
}

#[cfg(test)]
thread_local! {
    static TEST_DATA_DIR: std::cell::RefCell<Option<PathBuf>> = const { std::cell::RefCell::new(None) };
}

#[cfg(test)]
pub(crate) struct TestDataDir(Option<PathBuf>);

#[cfg(test)]
impl TestDataDir {
    pub fn new(path: PathBuf) -> Self {
        Self(TEST_DATA_DIR.with(|current| current.replace(Some(path))))
    }
}

#[cfg(test)]
impl Drop for TestDataDir {
    fn drop(&mut self) {
        TEST_DATA_DIR.with(|current| current.replace(self.0.take()));
    }
}

pub fn data_dir() -> PathBuf {
    // Tests never touch the user's data: one without its own directory (or
    // a thread it starts) shares a throwaway one for the test process.
    #[cfg(test)]
    {
        if let Some(path) = TEST_DATA_DIR.with(|current| current.borrow().clone()) {
            return path;
        }
        std::env::var_os(DATA_DIR_VAR)
            .map(PathBuf::from)
            .unwrap_or_else(|| {
                std::env::temp_dir().join(format!("girard-test-data-{}", std::process::id()))
            })
    }
    #[cfg(not(test))]
    resolve_data_dir(std::env::var_os(DATA_DIR_VAR), dirs::home_dir())
}

/// The variable choosing the data folder.
pub const DATA_DIR_VAR: &str = "GIRARD_DATA_DIR";
/// The data folder's name in the home folder.
const DATA_DIR_NAME: &str = ".girard";

fn resolve_data_dir(override_dir: Option<std::ffi::OsString>, home: Option<PathBuf>) -> PathBuf {
    override_dir
        .map(PathBuf::from)
        .unwrap_or_else(|| home.unwrap_or_else(std::env::temp_dir).join(DATA_DIR_NAME))
}

/// Private directory for per-process Claude settings files (contain the gateway secret).
pub fn runtime_dir() -> PathBuf {
    data_dir().join("run")
}

/// An image saved under [`images_dir`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SavedImage {
    pub path: PathBuf,
    pub width: u32,
    pub height: u32,
}

pub fn images_dir() -> PathBuf {
    data_dir().join("images")
}

/// Saves a tool's base64 image under [`images_dir`], named by its content so
/// the same picture is stored once.
pub fn save_image(image: &ImageData) -> Result<SavedImage> {
    use base64::Engine as _;

    let bytes = base64::engine::general_purpose::STANDARD
        .decode(image.data.trim())
        .context("Image isn't valid base64")?;
    save_image_bytes(&bytes, image_ext(&image.media_type))
}

/// The file extension images of MIME type `media_type` are saved with.
fn image_ext(media_type: &str) -> &'static str {
    match media_type {
        "image/jpeg" | "image/jpg" => "jpg",
        "image/gif" => "gif",
        "image/webp" => "webp",
        "image/svg+xml" => "svg",
        "image/bmp" => "bmp",
        _ => "png",
    }
}

/// The MIME type of an image saved with extension `ext`, as sent to models
/// (which take PNG, JPEG, GIF and WebP).
fn image_media_type(ext: &str) -> &'static str {
    match ext.to_ascii_lowercase().as_str() {
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        _ => "image/png",
    }
}

/// Saves `bytes` under [`images_dir`] with extension `ext`, named by their
/// content so the same picture is stored once.
pub fn save_image_bytes(bytes: &[u8], ext: &str) -> Result<SavedImage> {
    use std::hash::{Hash as _, Hasher as _};

    let size = imagesize::blob_size(bytes).context("Unreadable image")?;
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    bytes.hash(&mut hasher);
    let path = images_dir().join(format!("{:016x}.{ext}", hasher.finish()));
    if !path.exists() {
        write_atomic(&path, bytes)?;
    }
    Ok(SavedImage {
        path,
        width: size.width as u32,
        height: size.height as u32,
    })
}

/// A picture or file the user attached to a message.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum SavedAttachment {
    /// A copy under [`images_dir`], sent for the model to see.
    Image(SavedImage),
    /// The user's own file or folder, passed to the agent by path.
    File { path: PathBuf },
}

impl SavedAttachment {
    pub fn path(&self) -> &Path {
        match self {
            Self::Image(image) => &image.path,
            Self::File { path } => path,
        }
    }

    pub fn name(&self) -> String {
        folder_name(self.path())
    }

    pub fn to_agent(&self) -> agent_core::Attachment {
        match self {
            Self::Image(image) => {
                let ext = image.path.extension().and_then(|e| e.to_str());
                agent_core::Attachment::Image {
                    path: image.path.clone(),
                    media_type: image_media_type(ext.unwrap_or_default()).into(),
                }
            }
            Self::File { path } => agent_core::Attachment::File { path: path.clone() },
        }
    }
}

fn sessions_dir() -> PathBuf {
    data_dir().join("sessions")
}

pub(crate) fn write_atomic(path: &Path, bytes: &[u8]) -> Result<()> {
    use std::io::Write as _;
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    std::fs::create_dir_all(parent)?;
    // A temporary file of its own, so saves of one file from two threads
    // don't write into each other's.
    let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("file");
    let mut tmp = tempfile::Builder::new()
        .prefix(&format!(".{name}."))
        .suffix(".tmp")
        .tempfile_in(parent)?;
    tmp.write_all(bytes)?;
    tmp.persist(path)?;
    Ok(())
}

/// The JSON file at `path`, or `None` when it is missing or unreadable.
pub(crate) fn read_json<T: serde::de::DeserializeOwned>(path: &Path) -> Option<T> {
    std::fs::read(path)
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
}

/// The JSON file at `path`, or `None` when it is missing. One that can't be
/// read is kept as `<name>.bad` and gives what to tell the user: whoever
/// loaded it must not save over it.
pub(crate) fn load_json<T: serde::de::DeserializeOwned>(path: &Path) -> Result<Option<T>, String> {
    let bytes = match std::fs::read(path) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(unreadable(path, &e)),
    };
    serde_json::from_slice(&bytes)
        .map(Some)
        .map_err(|e| unreadable(path, &e))
}

/// Logs that `path` can't be read, copies it to `<name>.bad`, and says so.
pub(crate) fn unreadable(path: &Path, error: &dyn std::fmt::Display) -> String {
    tracing::warn!("reading {}: {error}", path.display());
    let mut bad = path.as_os_str().to_owned();
    bad.push(".bad");
    let bad = PathBuf::from(bad);
    let copy = match std::fs::copy(path, &bad) {
        Ok(_) => format!(" A copy is in {}.", bad.display()),
        Err(e) => {
            tracing::warn!("copying {} to {}: {e}", path.display(), bad.display());
            String::new()
        }
    };
    format!(
        "Couldn't read {}: {error}.{copy} Girard won't change this file until you fix or \
         remove it and restart.",
        path.display()
    )
}

/// Writes `value` to `path` as pretty JSON, atomically.
pub(crate) fn write_json(path: &Path, value: &impl Serialize) -> Result<()> {
    write_atomic(path, &serde_json::to_vec_pretty(value)?)
}

/// Saves a settings file of the data directory from the settings UI. A
/// failure is logged and shown: the change still applies until restart.
pub(crate) fn save_setting(
    file: &str,
    value: &impl Serialize,
    what: &str,
    window: &mut gpui_kit::Window,
    cx: &mut gpui_kit::App,
) {
    use gpui_kit::component::WindowExt as _;
    if let Err(err) = write_json(&data_dir().join(file), value) {
        tracing::warn!("saving {what}: {err:#}");
        window.push_notification(
            format!("Couldn't save {what}. The change applies until restart."),
            cx,
        );
    }
}

/// Creates a folder in `parent` named `base`, or `base-2`, `base-3`… when
/// taken; returns its name and path.
pub(crate) fn create_unique_dir(
    parent: &Path,
    base: &str,
    what: &str,
) -> Result<(String, PathBuf)> {
    std::fs::create_dir_all(parent)?;
    for name in crate::text::numbered(base, "-") {
        let folder = parent.join(&name);
        match std::fs::create_dir(&folder) {
            Ok(()) => return Ok((name, folder)),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(e).with_context(|| format!("Creating the {what} folder")),
        }
    }
    unreachable!("numbered names never run out")
}

/// The settings file `file` of the data directory, or the default when it is
/// missing or unreadable.
pub(crate) fn load_setting<T: serde::de::DeserializeOwned + Default>(file: &str) -> T {
    read_json(&data_dir().join(file)).unwrap_or_default()
}

/// Saves a settings file of the data directory nobody is shown failing to
/// save, such as what a dialog remembers between openings; logs a failure.
pub(crate) fn save_quietly(file: &str, value: &impl Serialize, what: &str) {
    if let Err(err) = write_json(&data_dir().join(file), value) {
        tracing::warn!("saving {what}: {err:#}");
    }
}

/// A global kept in its own settings file, so stale workspace saves can't
/// undo a change made in the settings dialog.
pub(crate) trait SettingFile:
    gpui_kit::Global + Default + Serialize + serde::de::DeserializeOwned
{
    /// The file in the data directory.
    const FILE: &'static str;
    /// What it holds, for "Couldn't save {WHAT}".
    const WHAT: &'static str;

    fn load() -> Self {
        load_setting(Self::FILE)
    }

    /// Saves `self` and makes it the global.
    fn save(self, window: &mut gpui_kit::Window, cx: &mut gpui_kit::App) {
        save_setting(Self::FILE, &self, Self::WHAT, window, cx);
        cx.set_global(self);
    }
}

/// An item of a [`JsonList`].
pub(crate) trait Keyed {
    fn key(&self) -> &str;
}

/// A list of items saved as `{ "<field>": [...] }` in one file.
pub(crate) struct JsonList<T> {
    path: PathBuf,
    field: &'static str,
    /// For "saving {what}" in the log.
    what: &'static str,
    items: Vec<T>,
    /// Why the file couldn't be read; it is then never saved over.
    load_error: Option<String>,
}

impl<T: Keyed + Clone + Serialize + serde::de::DeserializeOwned> JsonList<T> {
    /// The list at `path`; empty when missing or unreadable.
    pub fn load(path: PathBuf, field: &'static str, what: &'static str) -> Self {
        let loaded = load_json::<serde_json::Map<String, Value>>(&path).and_then(|saved| {
            saved
                .and_then(|mut saved| saved.remove(field))
                .map(serde_json::from_value::<Vec<T>>)
                .transpose()
                .map_err(|e| unreadable(&path, &e))
        });
        let (items, load_error) = match loaded {
            Ok(items) => (items.unwrap_or_default(), None),
            Err(error) => (Vec::new(), Some(error)),
        };
        Self {
            path,
            field,
            what,
            items,
            load_error,
        }
    }

    /// Why the file couldn't be read, if it couldn't.
    pub fn load_error(&self) -> Option<&str> {
        self.load_error.as_deref()
    }

    pub fn save(&self) -> Result<()> {
        if let Some(error) = &self.load_error {
            anyhow::bail!("{error}");
        }
        let saved = serde_json::json!({ self.field: self.items });
        let result = write_json(&self.path, &saved);
        if let Err(err) = &result {
            tracing::warn!("saving {}: {err:#}", self.what);
        }
        result
    }

    pub fn all(&self) -> &[T] {
        &self.items
    }

    pub fn get(&self, key: &str) -> Option<&T> {
        self.items.iter().find(|item| item.key() == key)
    }

    /// Adds `item` and saves; leaves the list as it was if saving fails.
    pub fn add(&mut self, item: T) -> Result<()> {
        self.items.push(item);
        if let Err(err) = self.save() {
            self.items.pop();
            return Err(err);
        }
        Ok(())
    }

    /// Replaces the item with `item`'s key and saves; leaves the list as it
    /// was if saving fails.
    pub fn replace(&mut self, item: T) -> Result<()> {
        let Some(slot) = self.items.iter_mut().find(|i| i.key() == item.key()) else {
            anyhow::bail!("It no longer exists");
        };
        let previous = std::mem::replace(slot, item);
        if let Err(err) = self.save() {
            let key = previous.key().to_string();
            if let Some(slot) = self.items.iter_mut().find(|i| i.key() == key) {
                *slot = previous;
            }
            return Err(err);
        }
        Ok(())
    }

    /// Adds `items` and saves; leaves the list as it was if saving fails.
    pub fn add_all(&mut self, items: Vec<T>) -> Result<()> {
        let len = self.items.len();
        self.items.extend(items);
        if let Err(err) = self.save() {
            self.items.truncate(len);
            return Err(err);
        }
        Ok(())
    }

    /// Removes the item with `key` and saves; leaves the list as it was if
    /// saving fails.
    pub fn remove(&mut self, key: &str) -> Result<Option<T>> {
        let Some(ix) = self.items.iter().position(|item| item.key() == key) else {
            return Ok(None);
        };
        let item = self.items.remove(ix);
        if let Err(err) = self.save() {
            self.items.insert(ix, item);
            return Err(err);
        }
        Ok(Some(item))
    }

    /// Removes the items `drop` picks, saving the rest when any went; leaves
    /// the list as it was if saving fails.
    pub fn remove_where(&mut self, drop: impl Fn(&T) -> bool) -> Result<Vec<T>> {
        if !self.items.iter().any(&drop) {
            return Ok(Vec::new());
        }
        let previous = self.items.clone();
        let (gone, kept) = std::mem::take(&mut self.items).into_iter().partition(drop);
        self.items = kept;
        if let Err(err) = self.save() {
            self.items = previous;
            return Err(err);
        }
        Ok(gone)
    }
}

pub fn save_session(record: &SessionRecord) -> Result<()> {
    write_session(&session_path(&record.id), record)
}

/// Where session `id` is saved.
pub fn session_path(id: &str) -> PathBuf {
    sessions_dir().join(format!("{id}.json"))
}

/// Writes `record` to `path` (compact: long transcripts are large) and its
/// meta file beside it. A record whose transcript isn't loaded keeps the
/// items on disk and changes only what precedes them.
fn write_session(path: &Path, record: &SessionRecord) -> Result<()> {
    let digest = match record.items.digest() {
        None => {
            write_atomic(path, &serde_json::to_vec(record)?)
                .with_context(|| format!("saving {}", path.display()))?;
            crate::transcript::TranscriptDigest::of(&record.items, record.approved_plan_item)
        }
        Some(digest) => {
            write_header(path, record)?;
            digest.clone()
        }
    };
    write_meta(path, record, digest)
}

/// Rewrites the session file at `path` with `record`'s fields, keeping its
/// items as they are.
fn write_header(path: &Path, record: &SessionRecord) -> Result<()> {
    #[derive(Deserialize)]
    struct StoredItems<'a> {
        #[serde(borrow, default)]
        items: Option<&'a serde_json::value::RawValue>,
    }
    let stored = std::fs::read(path).with_context(|| format!("reading {}", path.display()))?;
    let items = serde_json::from_slice::<StoredItems>(&stored)
        .with_context(|| format!("reading {}", path.display()))?
        .items
        .map_or("[]", |raw| raw.get());
    let header = SessionRecord {
        items: Default::default(),
        ..record.clone()
    };
    let mut bytes = serde_json::to_vec(&header)?;
    // `items` is the last field, so the stored items go where its `[]` is.
    const EMPTY_TAIL: &[u8] = b"\"items\":[]}";
    anyhow::ensure!(
        bytes.ends_with(EMPTY_TAIL),
        "the session header doesn't end with its items"
    );
    bytes.truncate(bytes.len() - 3);
    bytes.extend_from_slice(items.as_bytes());
    bytes.push(b'}');
    write_atomic(path, &bytes).with_context(|| format!("saving {}", path.display()))
}

/// What loading a session needs without parsing its transcript: the
/// session's fields and a digest of its items, valid while the session
/// file is as `stamp` says.
#[derive(Serialize, Deserialize)]
struct SessionMeta {
    version: u32,
    stamp: FileStamp,
    record: SessionRecord,
    digest: crate::transcript::TranscriptDigest,
}

const META_VERSION: u32 = 1;

/// Identifies a version of a file.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct FileStamp {
    len: u64,
    modified_ns: u128,
    inode: u64,
}

impl FileStamp {
    fn of(path: &Path) -> Option<Self> {
        let meta = std::fs::metadata(path).ok()?;
        #[cfg(unix)]
        let inode = std::os::unix::fs::MetadataExt::ino(&meta);
        #[cfg(not(unix))]
        let inode = 0;
        Some(Self {
            len: meta.len(),
            modified_ns: meta
                .modified()
                .ok()?
                .duration_since(std::time::UNIX_EPOCH)
                .ok()?
                .as_nanos(),
            inode,
        })
    }
}

/// Session `<id>.json`'s meta file: `meta/<id>.json` beside it, a folder
/// older versions of Girard don't read sessions from.
fn meta_path(session: &Path) -> PathBuf {
    let name = session.file_name().unwrap_or_default();
    session.with_file_name("meta").join(name)
}

fn write_meta(
    session: &Path,
    record: &SessionRecord,
    digest: crate::transcript::TranscriptDigest,
) -> Result<()> {
    let stamp = FileStamp::of(session).context("the session file is gone")?;
    let meta = SessionMeta {
        version: META_VERSION,
        stamp,
        record: SessionRecord {
            items: Default::default(),
            ..record.clone()
        },
        digest,
    };
    let path = meta_path(session);
    write_atomic(&path, &serde_json::to_vec(&meta)?)
        .with_context(|| format!("saving {}", path.display()))
}

/// Session `path`'s meta file, if it describes the file as it is.
fn read_meta(path: &Path) -> Option<SessionMeta> {
    let meta: SessionMeta = read_json(&meta_path(path))?;
    (meta.version == META_VERSION && Some(meta.stamp) == FileStamp::of(path)).then_some(meta)
}

/// Session `path`'s transcript, read again after it was let go.
pub fn read_transcript(path: &Path) -> Result<crate::transcript::Transcript> {
    #[derive(Deserialize)]
    struct StoredItems {
        #[serde(default)]
        items: crate::transcript::Transcript,
    }
    flush_session_saves();
    let bytes = std::fs::read(path).with_context(|| format!("reading {}", path.display()))?;
    let mut items = serde_json::from_slice::<StoredItems>(&bytes)
        .with_context(|| format!("reading {}", path.display()))?
        .items;
    // As when the session was loaded: these can no longer be answered.
    items.cancel_pending();
    Ok(items)
}

/// Saves `record` on the session writer thread: a long transcript takes a
/// while to serialize and write, too long for the UI thread. Saves are
/// written in order; a save that a later one of the same file replaces
/// before its turn is skipped.
pub fn save_session_in_background(record: SessionRecord) {
    let path = session_path(&record.id);
    session_writer().send(WriteOp::Save(path, Box::new(record)));
}

/// Waits until the saves queued so far are on disk.
pub fn flush_session_saves() {
    let (done, finished) = std::sync::mpsc::channel();
    session_writer().send(WriteOp::Flush(done));
    finished.recv().ok();
}

/// [`flush_session_saves`] for a panic: waits at most `timeout`, and never
/// starts the writer, as the panic may be its start failing. Whether the
/// saves are on disk.
pub fn flush_session_saves_within(timeout: std::time::Duration) -> bool {
    let Some(writer) = SESSION_WRITER.get() else {
        return true;
    };
    let (done, finished) = std::sync::mpsc::channel();
    writer.send(WriteOp::Flush(done));
    finished.recv_timeout(timeout).is_ok()
}

/// Deletes the session's file after any saves of it queued before, so a
/// late save can't bring it back.
pub fn delete_session(id: &str) -> Result<()> {
    let conversations = conversations_of(id);
    // Its container, if its agent had one, goes with it.
    crate::containers::sessions::remove_container(id);
    let (done, finished) = std::sync::mpsc::channel();
    session_writer().send(WriteOp::Delete(session_path(id), done));
    finished
        .recv()
        .unwrap_or_else(|_| Err(anyhow::anyhow!("The session writer stopped")))?;
    // And so do the harnesses' own logs of it.
    let logs: Vec<PathBuf> = conversations
        .iter()
        .flat_map(|(kind, id)| providers::api_cost::conversation_logs(*kind, id))
        .collect();
    if let Err(e) = providers::api_cost::remove_logs(&logs) {
        tracing::warn!("Cannot delete session {id}'s agent logs: {e:#}");
    }
    Ok(())
}

/// The harness conversations session `id` had, from its meta file when that
/// is current, else from the session file's header.
pub(crate) fn conversations_of(id: &str) -> Vec<(HarnessKind, String)> {
    #[derive(Deserialize)]
    struct Header {
        #[serde(default)]
        conversations: Vec<(HarnessKind, String)>,
        #[serde(default)]
        harness: HarnessKind,
        #[serde(default)]
        harness_session_id: Option<String>,
    }
    let path = session_path(id);
    if let Some(meta) = read_meta(&path) {
        return meta.record.all_conversations();
    }
    read_json::<Header>(&path).map_or_else(Vec::new, |h| {
        known_conversations(&h.conversations, h.harness, h.harness_session_id.as_deref())
    })
}

/// `conversations`, or the `current` one of `harness` when an older record
/// has no list.
fn known_conversations(
    conversations: &[(HarnessKind, String)],
    harness: HarnessKind,
    current: Option<&str>,
) -> Vec<(HarnessKind, String)> {
    match current {
        Some(id) if conversations.is_empty() => vec![(harness, id.to_string())],
        _ => conversations.to_vec(),
    }
}

enum WriteOp {
    Save(PathBuf, Box<SessionRecord>),
    /// A meta file for the session file at the path, computed as it loaded.
    Meta(
        PathBuf,
        Box<SessionRecord>,
        Box<crate::transcript::TranscriptDigest>,
    ),
    Delete(PathBuf, std::sync::mpsc::Sender<Result<()>>),
    Flush(std::sync::mpsc::Sender<()>),
}

struct SessionWriter(std::sync::mpsc::Sender<WriteOp>);

impl SessionWriter {
    fn send(&self, op: WriteOp) {
        // The thread lives as long as the process.
        let _ = self.0.send(op);
    }
}

static SESSION_WRITER: std::sync::OnceLock<SessionWriter> = std::sync::OnceLock::new();

fn session_writer() -> &'static SessionWriter {
    SESSION_WRITER.get_or_init(|| {
        let (tx, rx) = std::sync::mpsc::channel::<WriteOp>();
        std::thread::Builder::new()
            .name("girard-session-writer".into())
            .spawn(move || {
                while let Ok(op) = rx.recv() {
                    let mut batch = vec![op];
                    batch.extend(rx.try_iter());
                    run_write_batch(batch);
                }
            })
            .expect("starting the session writer");
        SessionWriter(tx)
    })
}

fn run_write_batch(batch: Vec<WriteOp>) {
    for (ix, op) in batch.iter().enumerate() {
        match op {
            WriteOp::Save(path, record) => {
                let replaced = batch[ix + 1..]
                    .iter()
                    .any(|later| matches!(later, WriteOp::Save(p, _) if p == path));
                if !replaced && let Err(err) = write_session(path, record) {
                    tracing::warn!("{err:#}");
                }
            }
            WriteOp::Meta(path, record, digest) => {
                // A later save writes its own.
                let replaced = batch[ix + 1..]
                    .iter()
                    .any(|later| matches!(later, WriteOp::Save(p, _) if p == path));
                if !replaced && let Err(err) = write_meta(path, record, (**digest).clone()) {
                    tracing::warn!("{err:#}");
                }
            }
            WriteOp::Delete(path, done) => {
                std::fs::remove_file(meta_path(path)).ok();
                let result = match std::fs::remove_file(path) {
                    Err(err) if err.kind() != std::io::ErrorKind::NotFound => Err(err.into()),
                    _ => Ok(()),
                };
                let _ = done.send(result);
            }
            WriteOp::Flush(done) => {
                let _ = done.send(());
            }
        }
    }
}

/// Copilot CLI's token use with the Copilot provider since `since`, from
/// the turn footers of Girard's transcripts.
pub fn copilot_tally(since: DateTime<Utc>) -> providers::api_cost::Tally {
    use providers::api_cost::{Tally, TokenCount};
    flush_session_saves();
    let mut tally = Tally::default();
    let Ok(entries) = std::fs::read_dir(sessions_dir()) else {
        return tally;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().is_none_or(|x| x != "json") {
            continue;
        }
        // Only the turn footers count: a current meta file has them, or the
        // rest of the transcript is skipped rather than built.
        let record = match read_meta(&path) {
            Some(meta) => TallyRecord {
                harness: meta.record.setup.harness,
                provider: meta.record.setup.provider,
                model: meta.record.setup.model,
                items: meta
                    .digest
                    .results
                    .iter()
                    .map(|item| TallyItem(TallyTurn::of(item)))
                    .collect(),
            },
            None => {
                let Some(record) = std::fs::read(&path)
                    .ok()
                    .and_then(|bytes| serde_json::from_slice::<TallyRecord>(&bytes).ok())
                else {
                    continue;
                };
                record
            }
        };
        if record.provider != providers::COPILOT_ID || record.harness != HarnessKind::CopilotCli {
            continue;
        }
        let model = record.model.unwrap_or_else(|| "unknown".into());
        for TallyItem(turn) in record.items {
            if let Some(TallyTurn {
                input_tokens,
                output_tokens,
                cached_tokens,
                at: Some(at),
                model: turn_model,
            }) = turn
                && at >= since
            {
                tally.add(
                    turn_model.as_deref().unwrap_or(&model),
                    TokenCount {
                        input: input_tokens.saturating_sub(cached_tokens),
                        output: output_tokens,
                        cache_read: cached_tokens,
                        ..Default::default()
                    },
                );
            }
        }
    }
    tally
}

/// The parts of a [`SessionRecord`] [`copilot_tally`] reads.
#[derive(Deserialize)]
struct TallyRecord {
    #[serde(default)]
    harness: HarnessKind,
    provider: String,
    model: Option<String>,
    #[serde(default)]
    items: Vec<TallyItem>,
}

/// A [`ChatItem::Result`]'s token counts; `None` for any other item.
struct TallyItem(Option<TallyTurn>);

#[derive(Deserialize)]
struct TallyTurn {
    input_tokens: u64,
    output_tokens: u64,
    #[serde(default)]
    cached_tokens: u64,
    #[serde(default)]
    at: Option<DateTime<Utc>>,
    #[serde(default)]
    model: Option<String>,
}

impl TallyTurn {
    fn of(item: &ChatItem) -> Option<Self> {
        match item {
            ChatItem::Result {
                input_tokens,
                output_tokens,
                cached_tokens,
                at,
                model,
                ..
            } => Some(Self {
                input_tokens: *input_tokens,
                output_tokens: *output_tokens,
                cached_tokens: *cached_tokens,
                at: *at,
                model: model.clone(),
            }),
            _ => None,
        }
    }
}

impl<'de> Deserialize<'de> for TallyItem {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        use serde::de::{IgnoredAny, MapAccess, Visitor};
        struct ItemVisitor;
        impl<'de> Visitor<'de> for ItemVisitor {
            type Value = TallyItem;
            fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
                f.write_str("a transcript item")
            }
            // Variants without fields.
            fn visit_str<E: serde::de::Error>(self, _: &str) -> Result<TallyItem, E> {
                Ok(TallyItem(None))
            }
            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<TallyItem, A::Error> {
                let mut turn = None;
                while let Some(variant) = map.next_key::<std::borrow::Cow<'de, str>>()? {
                    if variant == "Result" {
                        turn = Some(map.next_value::<TallyTurn>()?);
                    } else {
                        map.next_value::<IgnoredAny>()?;
                    }
                }
                Ok(TallyItem(turn))
            }
        }
        deserializer.deserialize_any(ItemVisitor)
    }
}

/// Every session, transcripts loaded.
#[cfg(test)]
pub fn load_sessions() -> Vec<SessionRecord> {
    load_sessions_measured(Load::Everything).0
}

/// Which transcripts [`load_sessions_measured`] loads.
#[derive(Clone, Copy, Debug)]
pub enum Load<'a> {
    #[cfg(test)]
    Everything,
    /// Only this session's; the others are known by their meta files.
    Only(Option<&'a str>),
}

/// What [`load_sessions_measured`] read.
#[derive(Clone, Copy, Debug, Default)]
pub struct LoadStats {
    pub sessions: usize,
    /// Bytes of session and meta files read.
    pub bytes: u64,
    /// Transcripts parsed in full.
    pub full_parses: usize,
    /// Sessions known by their meta files.
    pub meta_hits: usize,
}

impl std::fmt::Display for LoadStats {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        write!(
            f,
            "sessions={} bytes={} full_parses={} meta_hits={}",
            self.sessions, self.bytes, self.full_parses, self.meta_hits
        )
    }
}

/// One session file as loaded.
struct Loaded {
    record: SessionRecord,
    bytes: u64,
    from_meta: bool,
}

/// Loads every session, newest first. A transcript [`Load`] leaves out is
/// replaced by its digest, from the session's meta file while that matches
/// the session file, or else parsed (and the meta file written for next
/// time).
pub fn load_sessions_measured(load: Load) -> (Vec<SessionRecord>, LoadStats) {
    let _span = crate::perf::span("load_sessions");
    flush_session_saves();
    let dir = sessions_dir();
    let Ok(entries) = std::fs::read_dir(&dir) else {
        return Default::default();
    };
    let paths: Vec<PathBuf> = entries
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|x| x == "json"))
        .collect();
    remove_orphan_metas(&dir, &paths);
    let load_one = |path: &PathBuf| -> Option<Loaded> {
        let id = path.file_stem()?.to_str()?;
        let keep = match load {
            #[cfg(test)]
            Load::Everything => true,
            Load::Only(keep) => keep == Some(id),
        };
        if !keep && let Some(meta) = read_meta(path) {
            let mut record = meta.record;
            record.items =
                crate::transcript::Transcript::unloaded_from(meta.digest.after_restart(), path);
            return Some(Loaded {
                record,
                bytes: std::fs::metadata(meta_path(path)).map_or(0, |m| m.len()),
                from_meta: true,
            });
        }
        let stamp = FileStamp::of(path);
        let mut record = load_session_file(path)?;
        let digest =
            crate::transcript::TranscriptDigest::of(&record.items, record.approved_plan_item);
        // Only if the file didn't change while it was read.
        if stamp.is_some() && stamp == FileStamp::of(path) && read_meta(path).is_none() {
            let header = SessionRecord {
                items: Default::default(),
                ..record.clone()
            };
            session_writer().send(WriteOp::Meta(
                path.clone(),
                Box::new(header),
                Box::new(digest.clone()),
            ));
        }
        if !keep {
            record.items = crate::transcript::Transcript::unloaded_from(digest, path);
        }
        Some(Loaded {
            record,
            bytes: stamp.map_or(0, |s| s.len),
            from_meta: false,
        })
    };
    // Long transcripts take a while to parse; spread the files over the cores.
    let threads = std::thread::available_parallelism()
        .map_or(1, |n| n.get())
        .min(paths.len().max(1));
    let chunk = paths.len().div_ceil(threads).max(1);
    let loaded: Vec<Loaded> = std::thread::scope(|scope| {
        let workers: Vec<_> = paths
            .chunks(chunk)
            .map(|chunk| scope.spawn(|| chunk.iter().filter_map(load_one).collect::<Vec<_>>()))
            .collect();
        workers
            .into_iter()
            .flat_map(|worker| worker.join().unwrap_or_default())
            .collect()
    });
    let mut stats = LoadStats {
        sessions: loaded.len(),
        ..Default::default()
    };
    let mut out: Vec<SessionRecord> = loaded
        .into_iter()
        .map(|l| {
            stats.bytes += l.bytes;
            if l.from_meta {
                stats.meta_hits += 1;
            } else {
                stats.full_parses += 1;
            }
            l.record
        })
        .collect();
    out.sort_by_key(|r| std::cmp::Reverse(r.updated_at));
    (out, stats)
}

/// Removes meta files whose session is gone.
fn remove_orphan_metas(dir: &Path, sessions: &[PathBuf]) {
    let Ok(metas) = std::fs::read_dir(dir.join("meta")) else {
        return;
    };
    for meta in metas.flatten() {
        let name = meta.file_name();
        if !sessions.iter().any(|s| s.file_name() == Some(&name)) {
            std::fs::remove_file(meta.path()).ok();
        }
    }
}

fn load_session_file(path: &Path) -> Option<SessionRecord> {
    let bytes = std::fs::read(path).ok()?;
    match serde_json::from_slice::<SessionRecord>(&bytes) {
        Ok(mut r) => {
            // Requests that were pending when the app quit can no longer be answered.
            r.items.cancel_pending();
            Some(r)
        }
        Err(err) => {
            tracing::warn!("skipping {}: {err}", path.display());
            None
        }
    }
}

impl Settings {
    /// The last harness, provider and model used, for sessions and tickets
    /// whose own setup is missing.
    pub fn fallback_setup(&self) -> AgentSetup {
        let harness = self.last_harness.unwrap_or_default();
        AgentSetup {
            agent: None,
            effort: None,
            harness,
            provider: self
                .last_provider
                .clone()
                .unwrap_or_else(|| providers::COPILOT_ID.into()),
            model: self.last_model.clone(),
            mode: crate::harnesses::get(harness).default_mode(),
        }
    }
}

pub fn load_settings() -> Settings {
    read_json::<Settings>(&data_dir().join("settings.json")).unwrap_or_default()
}

pub fn save_settings(settings: &Settings) -> Result<()> {
    write_json(&data_dir().join("settings.json"), settings)
}

pub fn load_projects() -> Vec<ProjectRecord> {
    read_json(&data_dir().join("projects.json")).unwrap_or_default()
}

pub fn save_projects(projects: &[ProjectRecord]) -> Result<()> {
    write_json(&data_dir().join("projects.json"), &projects)
}

/// The folder of project `id`'s own files: its icon.
pub fn project_dir(id: &str) -> PathBuf {
    data_dir().join("projects").join(id)
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_panic_flush_waits_for_the_writer() {
        super::session_writer();
        assert!(super::flush_session_saves_within(
            std::time::Duration::from_secs(30)
        ));
    }

    #[test]
    fn worktree_setup_items_and_hooks_round_trip() {
        let item = ChatItem::WorktreeSetup {
            status: SetupStatus::Failed,
            command: "npm install".into(),
            output: "boom\n".into(),
            exit: Some(2),
            started_at: Utc::now(),
            finished_at: Some(Utc::now()),
        };
        let json = serde_json::to_value(&item).unwrap();
        assert!(matches!(
            serde_json::from_value(json).unwrap(),
            ChatItem::WorktreeSetup {
                status: SetupStatus::Failed,
                exit: Some(2),
                ..
            }
        ));
        // Projects without hooks keep their files as they were.
        let mut project = ProjectRecord::new("P".into(), "/p".into());
        let json = serde_json::to_value(&project).unwrap();
        assert!(json.get("worktree").is_none());
        assert!(
            serde_json::from_value::<ProjectRecord>(json)
                .unwrap()
                .worktree
                .is_empty()
        );
        project.worktree.copy = vec![".env*".into()];
        project.worktree.repo_scripts = true;
        let json = serde_json::to_value(&project).unwrap();
        assert_eq!(
            serde_json::from_value::<ProjectRecord>(json)
                .unwrap()
                .worktree,
            project.worktree
        );
    }

    #[test]
    fn resolves_app_directory() {
        let home = PathBuf::from("/user-home");
        assert_eq!(
            resolve_data_dir(None, Some(home.clone())),
            home.join(".girard")
        );
        assert_eq!(
            resolve_data_dir(None, None),
            std::env::temp_dir().join(".girard")
        );
        let custom = PathBuf::from("custom-data");
        for home in [Some(home), None] {
            assert_eq!(
                resolve_data_dir(Some(custom.clone().into_os_string()), home),
                custom
            );
        }
    }

    #[test]
    fn tests_without_a_data_directory_never_use_the_users() {
        if std::env::var_os("GIRARD_DATA_DIR").is_some() {
            return;
        }
        let user = dirs::home_dir().unwrap().join(".girard");
        assert!(!data_dir().starts_with(&user));
        let from_thread = std::thread::spawn(data_dir).join().unwrap();
        assert!(!from_thread.starts_with(&user));
    }

    #[test]
    fn test_directory_override_is_nested_and_isolates_persistence() {
        let outer = tempfile::tempdir().unwrap();
        let inner = tempfile::tempdir().unwrap();
        let _outer = TestDataDir::new(outer.path().to_path_buf());
        {
            let _inner = TestDataDir::new(inner.path().to_path_buf());
            assert_eq!(data_dir(), inner.path());
            save_settings(&Settings::default()).unwrap();
            assert!(inner.path().join("settings.json").is_file());
            assert!(!outer.path().join("settings.json").exists());
        }
        assert_eq!(data_dir(), outer.path());
    }

    #[test]
    fn sessions_keep_their_setup_fields_on_disk() {
        let mut record = session("/project", None);
        record.setup = AgentSetup {
            agent: None,
            harness: HarnessKind::Codex,
            provider: "chatgpt".into(),
            model: Some("gpt-5".into()),
            effort: Some("low".into()),
            mode: "auto".into(),
        };
        let json = serde_json::to_value(&record).unwrap();
        assert_eq!(json["harness"], "codex");
        assert_eq!(json["provider"], "chatgpt");
        assert_eq!(json["model"], "gpt-5");
        assert_eq!(json["effort"], "low");
        assert_eq!(json["mode"], "auto");
        assert!(json.get("setup").is_none());
        // The Kanban board owns ticket stages; sessions don't save them.
        record.ticket = Some(TicketPhase::Planning);
        let saved = serde_json::to_value(&record).unwrap();
        assert!(saved.get("ticket").is_none() && saved.get("ticket_stage").is_none());
    }

    #[test]
    fn effort_defaults_and_backward_compatible_persistence() {
        let mut record = session("/project", None);
        let mut old = serde_json::to_value(&record).unwrap();
        old.as_object_mut().unwrap().remove("effort");
        assert!(
            serde_json::from_value::<SessionRecord>(old)
                .unwrap()
                .setup
                .effort
                .is_none()
        );
        record.setup.effort = Some("xhigh".into());
        let loaded: SessionRecord =
            serde_json::from_value(serde_json::to_value(&record).unwrap()).unwrap();
        assert_eq!(loaded.setup.effort, record.setup.effort);
        assert!(session("/another", None).setup.effort.is_none());
    }

    use super::*;

    #[test]
    fn notice_actions_persist_and_old_notices_have_none() {
        let notice = ChatItem::Notice {
            kind: NoticeKind::Error,
            text: "Request too large".into(),
            action: Some(NoticeAction::Oversized {
                compact: true,
                clear: false,
            }),
        };
        let loaded: ChatItem =
            serde_json::from_value(serde_json::to_value(&notice).unwrap()).unwrap();
        assert_eq!(
            serde_json::to_value(&loaded).unwrap(),
            serde_json::to_value(&notice).unwrap()
        );
        let old: ChatItem =
            serde_json::from_str(r#"{"Notice":{"kind":"Error","text":"x"}}"#).unwrap();
        assert!(matches!(old, ChatItem::Notice { action: None, .. }));
    }

    #[test]
    fn session_flags_default_off_and_round_trip() {
        let mut record = session("/p", None);
        let json = serde_json::to_value(&record).unwrap();
        // A pending handoff is saved only when set.
        assert!(json.get("handoff_pending").is_none());
        for field in ["flagged", "handoff_pending"] {
            let mut old = json.clone();
            old.as_object_mut().unwrap().remove(field);
            let loaded: SessionRecord = serde_json::from_value(old).unwrap();
            assert!(!loaded.flagged && !loaded.handoff_pending, "{field}");
        }
        record.flagged = true;
        record.handoff_pending = true;
        let loaded: SessionRecord =
            serde_json::from_value(serde_json::to_value(&record).unwrap()).unwrap();
        assert!(loaded.flagged && loaded.handoff_pending);
    }

    #[test]
    fn layout_settings_persist_and_default_to_closed() {
        let legacy: Settings = serde_json::from_str(r#"{"last_model":null}"#).unwrap();
        assert!(!legacy.sidebar_collapsed && !legacy.canvas_open);
        assert_eq!(legacy.sidebar_width, None);
        assert_eq!(legacy.canvas_width, None);
        assert!(legacy.canvas_tabs.is_empty());
        assert_eq!(legacy.last_ticket, None);
        let prefs = AgentSetup {
            agent: None,
            harness: HarnessKind::ClaudeCode,
            provider: "claude".into(),
            model: Some("opus".into()),
            effort: Some("high".into()),
            mode: "default".into(),
        };
        let mut tabs = crate::canvas::CanvasTabs::default();
        tabs.add(crate::canvas::CanvasTool::Browser);
        let temp = tempfile::tempdir().unwrap();
        let _data = TestDataDir::new(temp.path().to_path_buf());
        save_settings(&Settings {
            sidebar_collapsed: true,
            sidebar_width: Some(320.),
            last_ticket: Some(prefs.clone()),
            canvas_open: true,
            canvas_width: Some(500.),
            canvas_tabs: HashMap::from([("project".to_string(), tabs.clone())]),
            ..Settings::default()
        })
        .unwrap();
        let loaded = load_settings();
        assert!(loaded.sidebar_collapsed && loaded.canvas_open);
        assert_eq!(loaded.sidebar_width, Some(320.));
        assert_eq!(loaded.last_ticket, Some(prefs));
        assert_eq!(loaded.canvas_width, Some(500.));
        assert_eq!(loaded.canvas_tabs.get("project"), Some(&tabs));
    }

    fn session(cwd: &str, project_id: Option<&str>) -> SessionRecord {
        let project = ProjectRecord::new("x".into(), cwd.into());
        SessionRecord {
            project_id: project_id.map(str::to_string),
            ..SessionRecord::new(&project, AgentSetup::default())
        }
    }

    #[test]
    fn merge_presentation_is_opt_in_and_round_trips() {
        for (role, presentation) in [
            ("User", ChatPresentation::MergeInstructions),
            ("Assistant", ChatPresentation::MergeReady),
            ("User", ChatPresentation::ProjectIdea),
            (
                "User",
                ChatPresentation::SessionMessage {
                    from: "Other ticket".into(),
                },
            ),
        ] {
            let old = serde_json::json!({role: {"text": "Original message <girard_merge_ready/>"}});
            let mut item: ChatItem = serde_json::from_value(old.clone()).unwrap();
            assert_eq!(serde_json::to_value(&item).unwrap(), old);
            let (ChatItem::User {
                presentation: tag, ..
            }
            | ChatItem::Assistant {
                presentation: tag, ..
            }) = &mut item
            else {
                panic!()
            };
            assert_eq!(*tag, None);
            *tag = Some(presentation);
            let saved = serde_json::to_value(&item).unwrap();
            let loaded: ChatItem = serde_json::from_value(saved.clone()).unwrap();
            assert_eq!(serde_json::to_value(loaded).unwrap(), saved);
            assert_eq!(saved[role]["text"], old[role]["text"]);
        }
    }

    #[test]
    fn user_attachments_round_trip() {
        let item = ChatItem::User {
            text: "Look".into(),
            presentation: None,
            attachments: vec![
                SavedAttachment::Image(SavedImage {
                    path: "/d/images/1.JPG".into(),
                    width: 2,
                    height: 1,
                }),
                SavedAttachment::File {
                    path: "/r/notes.pdf".into(),
                },
            ],
            at: None,
        };
        let saved = serde_json::to_value(&item).unwrap();
        assert_eq!(
            saved["User"]["attachments"],
            serde_json::json!([
                {"kind": "image", "path": "/d/images/1.JPG", "width": 2, "height": 1},
                {"kind": "file", "path": "/r/notes.pdf"},
            ])
        );
        let loaded: ChatItem = serde_json::from_value(saved.clone()).unwrap();
        assert_eq!(serde_json::to_value(&loaded).unwrap(), saved);
        let ChatItem::User { attachments, .. } = loaded else {
            unreachable!()
        };
        assert_eq!(
            attachments[0].to_agent(),
            agent_core::Attachment::Image {
                path: "/d/images/1.JPG".into(),
                media_type: "image/jpeg".into(),
            }
        );
        assert_eq!(attachments[1].name(), "notes.pdf");
    }

    #[test]
    fn assigns_sessions_to_projects_by_folder() {
        let existing = ProjectRecord::new("Mine".into(), "/r/a".into());
        let mut projects = vec![existing.clone()];
        let mut sessions = vec![
            session("/r/a", None),
            session("/r/b", None),
            session("/r/b", Some("gone")),
            session("/r/c", Some(&existing.id)),
        ];
        assert_eq!(assign_projects(&mut projects, &mut sessions), [0, 1, 2]);
        assert_eq!(projects.len(), 2);
        assert_eq!(projects[1].name, "b");
        assert_eq!(sessions[0].project_id.as_ref(), Some(&existing.id));
        assert_eq!(sessions[1].project_id, sessions[2].project_id);
        assert_eq!(sessions[1].project_id.as_ref(), Some(&projects[1].id));
        // Already assigned sessions keep their project even if folders differ.
        assert_eq!(sessions[3].project_id.as_ref(), Some(&existing.id));
        assert!(assign_projects(&mut projects, &mut sessions).is_empty());
    }

    #[test]
    fn automation_sessions_keep_their_project_or_none() {
        let mut projects = Vec::new();
        let mut private = session("/data/automations/a", None);
        private.automation_id = Some("a".into());
        let mut orphaned = session("/r/b", Some("gone"));
        orphaned.automation_id = Some("b".into());
        let mut sessions = vec![private, orphaned];
        assert!(assign_projects(&mut projects, &mut sessions).is_empty());
        assert!(projects.is_empty());
        assert_eq!(sessions[0].project_id, None);
    }

    #[test]
    fn orphaned_reviewers_make_no_project() {
        let mut projects = Vec::new();
        let mut reviewer = session("/data/worktrees/p/t", Some("gone"));
        reviewer.review_of = Some("t".into());
        let mut sessions = vec![reviewer];
        assert!(assign_projects(&mut projects, &mut sessions).is_empty());
        assert!(projects.is_empty());
        assert_eq!(sessions[0].project_id.as_deref(), Some("gone"));
    }

    #[test]
    fn background_saves_keep_order_and_never_outlive_a_delete() {
        let temp = tempfile::tempdir().unwrap();
        let _data = TestDataDir::new(temp.path().to_path_buf());
        let mut record = session("/project", None);
        for n in 0..20 {
            record.title = format!("title {n}");
            save_session_in_background(record.clone());
        }
        // Reading flushes what is queued: the last save wins.
        let loaded = load_sessions();
        assert_eq!(loaded.len(), 1);
        assert_eq!(loaded[0].title, "title 19");

        save_session_in_background(record.clone());
        delete_session(&record.id).unwrap();
        assert!(load_sessions().is_empty());
        // Deleting what isn't there is fine.
        delete_session(&record.id).unwrap();
    }

    #[test]
    fn an_older_record_s_conversation_is_its_harness_session() {
        let temp = tempfile::tempdir().unwrap();
        let _data = TestDataDir::new(temp.path().to_path_buf());
        let mut record = session("/project", None);
        record.setup.harness = HarnessKind::Codex;
        record.harness_session_id = Some("t1".into());
        save_session(&record).unwrap();
        assert_eq!(
            conversations_of(&record.id),
            vec![(HarnessKind::Codex, "t1".to_string())]
        );
        record.conversations = vec![(HarnessKind::ClaudeCode, "c1".into())];
        save_session(&record).unwrap();
        assert_eq!(record.all_conversations(), record.conversations);
        assert_eq!(conversations_of(&record.id), record.conversations);
    }

    #[test]
    fn copilot_tally_counts_only_copilot_turns_since() {
        let temp = tempfile::tempdir().unwrap();
        let _data = TestDataDir::new(temp.path().to_path_buf());
        let since = Utc::now() - chrono::Duration::days(1);
        let turn = |at: Option<DateTime<Utc>>| ChatItem::Result {
            is_error: false,
            duration_ms: 1,
            num_turns: 1,
            input_tokens: 100,
            output_tokens: 7,
            cached_tokens: 40,
            at,
            model: None,
            harness: None,
            timing: None,
            files: Vec::new(),
        };
        let mut copilot = session("/project", None);
        copilot.setup.provider = providers::COPILOT_ID.into();
        copilot.setup.harness = HarnessKind::CopilotCli;
        copilot.setup.model = Some("gpt-x".into());
        copilot.items = crate::transcript::Transcript::from(vec![
            ChatItem::Assistant {
                text: "hi".into(),
                presentation: None,
            },
            turn(Some(Utc::now())),
            turn(Some(since - chrono::Duration::days(1))),
            turn(None),
            // A turn on a model picked later counts under it.
            ChatItem::Result {
                is_error: false,
                duration_ms: 1,
                num_turns: 1,
                input_tokens: 10,
                output_tokens: 1,
                cached_tokens: 0,
                at: Some(Utc::now()),
                model: Some("gpt-y".into()),
                harness: Some(HarnessKind::CopilotCli),
                timing: None,
                files: Vec::new(),
            },
        ]);
        let mut other = copilot.clone();
        other.id = uuid::Uuid::new_v4().to_string();
        other.setup.harness = HarnessKind::ClaudeCode;
        save_session(&copilot).unwrap();
        save_session(&other).unwrap();

        let tally = copilot_tally(since);
        assert_eq!(tally.0.len(), 2);
        let count = &tally.0["gpt-x"];
        assert_eq!((count.input, count.output, count.cache_read), (60, 7, 40));
        assert_eq!(tally.0["gpt-y"].input, 10);
        // From the meta files above; the same from the transcripts.
        std::fs::remove_dir_all(sessions_dir().join("meta")).unwrap();
        assert_eq!(copilot_tally(since), tally);
    }

    #[test]
    fn usage_fields_default_and_round_trip() {
        let mut record = session("/p", None);
        let json = serde_json::to_value(&record).unwrap();
        assert!(json.get("usage").is_none() && json.get("conversations").is_none());
        let loaded: SessionRecord = serde_json::from_value(json).unwrap();
        assert!(loaded.usage.is_none() && loaded.conversations.is_empty());

        record.conversations = vec![(HarnessKind::Codex, "t1".into())];
        let mut usage = crate::token_usage::UsageTotal {
            turns: 2,
            unreported_turns: 1,
            ..Default::default()
        };
        usage.models.add(
            "gpt-x",
            providers::api_cost::TokenCount {
                input: 5,
                ..Default::default()
            },
        );
        record.usage = Some(usage);
        record.items = crate::transcript::Transcript::from(vec![ChatItem::Result {
            is_error: false,
            duration_ms: 1,
            num_turns: 1,
            input_tokens: 5,
            output_tokens: 1,
            cached_tokens: 0,
            at: None,
            model: Some("gpt-x".into()),
            harness: Some(HarnessKind::Codex),
            timing: None,
            files: Vec::new(),
        }]);
        let loaded: SessionRecord =
            serde_json::from_value(serde_json::to_value(&record).unwrap()).unwrap();
        assert_eq!(loaded.usage, record.usage);
        assert_eq!(loaded.conversations, record.conversations);
        assert!(matches!(
            &loaded.items[0],
            ChatItem::Result { model: Some(m), harness: Some(HarnessKind::Codex), .. } if m == "gpt-x"
        ));
        let old: ChatItem = serde_json::from_str(
            r#"{"Result":{"is_error":false,"duration_ms":1,"num_turns":1,"input_tokens":1,"output_tokens":1}}"#,
        )
        .unwrap();
        assert!(matches!(
            old,
            ChatItem::Result {
                model: None,
                harness: None,
                ..
            }
        ));
    }

    fn items_bytes(id: &str) -> Vec<u8> {
        #[derive(Deserialize)]
        struct Stored<'a> {
            #[serde(borrow)]
            items: &'a serde_json::value::RawValue,
        }
        let bytes = std::fs::read(session_path(id)).unwrap();
        serde_json::from_slice::<Stored>(&bytes)
            .unwrap()
            .items
            .get()
            .as_bytes()
            .to_vec()
    }

    fn talk() -> Vec<ChatItem> {
        vec![
            ChatItem::User {
                text: "Plan it".into(),
                presentation: None,
                attachments: Vec::new(),
                at: None,
            },
            ChatItem::Assistant {
                text: "Here it is.".into(),
                presentation: None,
            },
            ChatItem::Question {
                request_id: "q".into(),
                input: Value::Null,
                answers: Vec::new(),
                decision: Decision::Pending,
            },
        ]
    }

    #[test]
    fn sessions_load_from_meta_files_without_their_transcripts() {
        let temp = tempfile::tempdir().unwrap();
        let _data = TestDataDir::new(temp.path().to_path_buf());
        let mut kept = session("/p", None);
        kept.items = crate::transcript::Transcript::from(talk());
        let mut other = kept.clone();
        other.id = uuid::Uuid::new_v4().to_string();
        save_session(&kept).unwrap();
        save_session(&other).unwrap();
        assert!(
            sessions_dir()
                .join("meta")
                .join(format!("{}.json", kept.id))
                .is_file()
        );

        let (records, stats) = load_sessions_measured(Load::Only(Some(&kept.id)));
        assert_eq!(records.len(), 2, "meta files aren't sessions");
        assert_eq!((stats.full_parses, stats.meta_hits), (1, 1));
        let loaded = records.iter().find(|r| r.id == kept.id).unwrap();
        assert!(loaded.items.is_loaded());
        let unloaded = records.iter().find(|r| r.id == other.id).unwrap();
        assert!(!unloaded.items.is_loaded());
        assert_eq!(unloaded.items.item_count(), 3);
        // The question can't be answered after a restart, as when loaded.
        assert_eq!(unloaded.items.flags(), loaded.items.flags());
        assert!(!unloaded.items.flags().pending_question);
        assert!(unloaded.items.flags().last_turn_question_open);
        assert_eq!(unloaded.items.last_request(), Some("Plan it"));
        assert!(unloaded.started());
    }

    #[test]
    fn header_only_saves_keep_the_stored_transcript() {
        let temp = tempfile::tempdir().unwrap();
        let _data = TestDataDir::new(temp.path().to_path_buf());
        let mut record = session("/p", None);
        record.items = crate::transcript::Transcript::from(talk());
        save_session(&record).unwrap();
        let before = items_bytes(&record.id);

        let (mut records, _) = load_sessions_measured(Load::Only(None));
        let mut unloaded = records.pop().unwrap();
        assert!(!unloaded.items.is_loaded());
        unloaded.title = "Renamed".into();
        save_session(&unloaded).unwrap();
        assert_eq!(items_bytes(&record.id), before);

        let (records, stats) = load_sessions_measured(Load::Only(None));
        assert_eq!(stats.meta_hits, 1, "the save rewrote the meta file too");
        assert_eq!(records[0].title, "Renamed");
        let full = load_sessions();
        assert_eq!(full[0].title, "Renamed");
        assert_eq!(full[0].items.len(), 3);
        assert_eq!(read_transcript(&session_path(&record.id)).unwrap().len(), 3);

        // Without its file, a header-only save writes nothing rather than
        // an empty transcript.
        std::fs::remove_file(session_path(&record.id)).unwrap();
        assert!(save_session(&unloaded).is_err());
        assert!(!session_path(&record.id).exists());
    }

    #[test]
    fn changed_session_files_are_read_again() {
        let temp = tempfile::tempdir().unwrap();
        let _data = TestDataDir::new(temp.path().to_path_buf());
        let mut record = session("/p", None);
        record.items = crate::transcript::Transcript::from(talk());
        save_session(&record).unwrap();
        // Another version of Girard writes the file, leaving the meta file.
        record.items.push(ChatItem::User {
            text: "Newer".into(),
            presentation: None,
            attachments: Vec::new(),
            at: None,
        });
        write_atomic(
            &session_path(&record.id),
            &serde_json::to_vec_pretty(&record).unwrap(),
        )
        .unwrap();
        let (records, stats) = load_sessions_measured(Load::Only(None));
        assert_eq!((stats.full_parses, stats.meta_hits), (1, 0));
        assert_eq!(records[0].items.item_count(), 4);
        assert_eq!(records[0].items.last_request(), Some("Newer"));
        flush_session_saves();
        let (_, stats) = load_sessions_measured(Load::Only(None));
        assert_eq!(stats.meta_hits, 1, "the meta file was written again");
    }

    #[test]
    fn deleting_a_session_deletes_its_meta_file() {
        let temp = tempfile::tempdir().unwrap();
        let _data = TestDataDir::new(temp.path().to_path_buf());
        let record = session("/p", None);
        save_session(&record).unwrap();
        let meta = sessions_dir()
            .join("meta")
            .join(format!("{}.json", record.id));
        assert!(meta.is_file());
        delete_session(&record.id).unwrap();
        assert!(!meta.exists());
        // One left behind by a file removed otherwise goes on the next load.
        save_session(&record).unwrap();
        std::fs::remove_file(session_path(&record.id)).unwrap();
        load_sessions();
        assert!(!meta.exists());
    }

    #[test]
    fn concurrent_saves_of_one_file_all_succeed() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("ticket.json");
        std::thread::scope(|scope| {
            for n in 0..8 {
                let path = &path;
                scope.spawn(move || {
                    for _ in 0..20 {
                        write_json(path, &serde_json::json!({ "n": n })).unwrap();
                    }
                });
            }
        });
        let saved: Value = read_json(&path).unwrap();
        assert!(saved["n"].is_number());
        let names: Vec<_> = std::fs::read_dir(temp.path())
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert_eq!(names, ["ticket.json"], "no temporary files are left");
    }
}
