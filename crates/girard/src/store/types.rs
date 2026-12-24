//! The records Girard saves: sessions and their transcripts' items,
//! projects and settings.

use super::*;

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
    /// What the session is for.
    #[serde(flatten)]
    pub role: SessionRole,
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

/// What a session is for. Saved as the fields older files have.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(from = "RoleFields", into = "RoleFields")]
pub enum SessionRole {
    /// A conversation the user started.
    #[default]
    Chat,
    /// Its project's Orchestrator, which works on the project's board.
    Orchestrator,
    /// Reviews ticket `ticket` in the Code Review stage. The sidebar lists
    /// it under the ticket's session, and it is deleted when the ticket is
    /// Done, which keeps its turns (`Review::days`).
    Reviewer {
        ticket: String,
        /// The review returned its findings; the reviewer is read-only since.
        done: bool,
    },
    /// Collects the runs of an automation, by id; listed under Automations,
    /// not its project.
    Automation(String),
    /// Resolves conflicts syncing the global skills; it works in the skills
    /// folder and is listed under Automations.
    SkillsSync,
}

/// [`SessionRole`] as session files store it.
#[derive(Default, Serialize, Deserialize)]
struct RoleFields {
    #[serde(default)]
    project_orchestrator: bool,
    #[serde(default)]
    automation_id: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    skills_sync: bool,
    #[serde(default)]
    review_of: Option<String>,
    #[serde(default)]
    review_done: bool,
}

impl From<RoleFields> for SessionRole {
    fn from(f: RoleFields) -> Self {
        if f.skills_sync {
            Self::SkillsSync
        } else if let Some(id) = f.automation_id {
            Self::Automation(id)
        } else if let Some(ticket) = f.review_of {
            Self::Reviewer {
                ticket,
                done: f.review_done,
            }
        } else if f.project_orchestrator {
            Self::Orchestrator
        } else {
            Self::Chat
        }
    }
}

impl From<SessionRole> for RoleFields {
    fn from(role: SessionRole) -> Self {
        let mut f = Self::default();
        match role {
            SessionRole::Chat => {}
            SessionRole::Orchestrator => f.project_orchestrator = true,
            SessionRole::Reviewer { ticket, done } => {
                f.review_of = Some(ticket);
                f.review_done = done;
            }
            SessionRole::Automation(id) => f.automation_id = Some(id),
            SessionRole::SkillsSync => f.skills_sync = true,
        }
        f
    }
}

impl SessionRecord {
    pub fn is_orchestrator(&self) -> bool {
        self.role == SessionRole::Orchestrator
    }

    pub fn is_skills_sync(&self) -> bool {
        self.role == SessionRole::SkillsSync
    }

    /// The automation whose runs it collects.
    pub fn automation_id(&self) -> Option<&str> {
        match &self.role {
            SessionRole::Automation(id) => Some(id),
            _ => None,
        }
    }

    /// The ticket it reviews.
    pub fn review_of(&self) -> Option<&str> {
        match &self.role {
            SessionRole::Reviewer { ticket, .. } => Some(ticket),
            _ => None,
        }
    }

    /// The review returned its findings.
    pub fn review_done(&self) -> bool {
        matches!(self.role, SessionRole::Reviewer { done: true, .. })
    }

    /// Marks a reviewer's review returned, or not.
    pub fn set_review_done(&mut self, review_done: bool) {
        if let SessionRole::Reviewer { done, .. } = &mut self.role {
            *done = review_done;
        }
    }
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
            workflow_blocked: false,
            flagged: false,
            unseen: false,
            cwd: project.path.clone(),
            project_id: Some(project.id.clone()),
            role: SessionRole::Chat,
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
    /// What runs without asking in every session of the project, as
    /// `Bash:<command>` or tool names: saved by "This project" on a
    /// permission card.
    #[serde(default, skip_serializing_if = "std::collections::BTreeSet::is_empty")]
    pub allowed_tools: std::collections::BTreeSet<String>,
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

pub(super) fn default_remote() -> String {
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
            allowed_tools: Default::default(),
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
        if session.role != SessionRole::Chat && !session.is_orchestrator() {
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

/// Preferences, saved in `settings.json`, with the window's [`UiState`]
/// and the [`CommandCache`] kept in files of their own.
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
    /// Where "Clone from GitHub" puts repositories (default `~/Repos`).
    #[serde(default)]
    pub clone_dir: Option<PathBuf>,
    /// Whether Home is open, and the automation that writes its brief.
    #[serde(default)]
    pub home: crate::home::HomeSettings,
    /// What runs without asking in every session of every project, as
    /// `Bash:<command>` or tool names: saved by "All projects" on a
    /// permission card.
    #[serde(default, skip_serializing_if = "std::collections::BTreeSet::is_empty")]
    pub allowed_tools: std::collections::BTreeSet<String>,
    /// Where the window was left, saved in `ui-state.json`.
    #[serde(skip)]
    pub ui: UiState,
    /// Saved in `commands.json`.
    #[serde(skip)]
    pub commands: CommandCache,
}

/// What the window shows and how it is laid out, saved in `ui-state.json`.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct UiState {
    #[serde(default)]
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
    /// Command palette targets, most recent first (`palette::Target::key`).
    #[serde(default)]
    pub recent_targets: Vec<String>,
    /// Whether All Boards is open, and the lanes folded on it.
    #[serde(default)]
    pub all_boards: AllBoardsSettings,
    /// Where the side chat's panel was dragged to; `None` is its default
    /// place, over the composer or near the top.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub side_chat_frame: Option<SideChatFrame>,
}

/// The side chat panel's place and size in the main pane, in zoom units
/// from the pane's top left.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct SideChatFrame {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

/// The most recent slash-command list per harness, shown until the active
/// session's own process reports one. Saved in `commands.json`.
pub type CommandCache = HashMap<HarnessKind, Vec<SlashCommand>>;

/// All Boards' state in `ui-state.json`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct AllBoardsSettings {
    /// All Boards fills the main pane.
    #[serde(default)]
    pub open: bool,
    /// Projects whose lane is folded, by id.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub collapsed: Vec<String>,
}
