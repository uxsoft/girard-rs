//! Persisted ticket state and restartable Git operations. No UI or model calls.
pub mod order;

use crate::session::TicketPhase;
use crate::token_usage::TicketSessionUsage;
use crate::{
    git::{git, git_stdout},
    store::{self, AgentSetup, ProjectRecord},
};
use anyhow::{Context, Result, bail, ensure};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// [`MERGE_READY`] as a literal, for `concat!` in the instructions.
macro_rules! merge_ready {
    () => {
        "<girard_merge_ready/>"
    };
}

pub const MERGE_INSTRUCTIONS: &str = concat!(
    "Prepare this ticket for merging in its current worktree. Commit the ticket changes and merge the target branch named in the merge prompt into the current checkout, fetching it first when it is on a remote. If a merge is already pending, resolve it and commit it first. Run relevant checks. Discuss ambiguous conflicts with the user in this chat and wait for their answer. Do not push, switch branches, modify the Orchestrator checkout, or remove the worktree; Girard handles final integration and synchronization. Only when all conflicts are resolved, checks pass, and the worktree is clean, finish your response with ",
    merge_ready!(),
    "."
);

/// The merge preparation the ticket's agent does before Girard pushes a pull
/// request ticket's branch and merges its pull request.
pub const MERGE_PR_INSTRUCTIONS: &str = concat!(
    "Prepare this ticket for merging in its current worktree. It merges through a GitHub pull request from its own branch. Commit the ticket changes, fetch the configured target branch, and merge that target into the ticket branch. If a merge is already pending, resolve it and commit it first. Run relevant checks. Discuss ambiguous conflicts with the user in this chat and wait for their answer. Then push the ticket branch to its remote branch, never force-pushing. Do not push to any other branch, switch branches, merge the pull request, modify the Orchestrator checkout, or remove the worktree; Girard waits for the pull request's required checks, merges it and synchronizes the Orchestrator. Only when all conflicts are resolved, checks pass, the worktree is clean and the branch is pushed, finish your response with ",
    merge_ready!(),
    "."
);

/// The standing instructions of a ticket that merges through a pull request,
/// while it is implemented and reviewed.
pub const PR_IMPLEMENT_INSTRUCTIONS: &str = "This Kanban ticket merges through a GitHub pull request from its own branch. Commit each finished piece of work with a descriptive message and push the branch to its remote branch so the pull request stays up to date. Never force-push, rebase pushed commits, or push to any other branch. Do not merge or close the pull request; Girard merges it when the ticket moves to Merging.";

/// What the Orchestrator of a project created from an idea does with it.
pub const PROJECT_IDEA_INSTRUCTIONS: &str = "The repository holds only a README with the idea. Ask the user about anything material that is unclear, such as the scope, the platform, and the language and framework to use, and wait for their answers. Then use the create_ticket tool to split the work into To Do tickets in the order they should be built. Each ticket is one reviewable change, and its description is the full prompt for the agent that will plan and implement it. The first ticket scaffolds the project: toolchain, build, tests and a README describing how to run it. Do not write code, edit files or commit yourself; the tickets do the work. Finish with a short list of the tickets you created.";

/// The first message to the Orchestrator of a project just created from
/// `idea`; `remote` is its GitHub `owner/name`, if it has one.
pub fn project_idea_message(idea: &str, remote: Option<&str>) -> String {
    let created = match remote {
        Some(remote) => format!(
            "This project was just created from the idea below and pushed to GitHub as {remote}."
        ),
        None => "This project was just created from the idea below as a local Git repository without a remote; tickets merge into its local branch.".into(),
    };
    format!(
        "{created} {PROJECT_IDEA_INSTRUCTIONS}\n\nIdea:\n{}",
        idea.trim()
    )
}

/// Whether `ticket` merges through a pull request: the project does so and
/// has a remote, or the ticket already has one.
pub fn via_pull_request(project: &ProjectRecord, ticket: &Ticket) -> bool {
    (project.pull_requests && !project.remote.is_empty()) || ticket.pull_request.is_some()
}

/// The merge preparation instructions for `ticket`.
pub fn merge_instructions(project: &ProjectRecord, ticket: &Ticket) -> &'static str {
    if via_pull_request(project, ticket) {
        MERGE_PR_INSTRUCTIONS
    } else {
        MERGE_INSTRUCTIONS
    }
}

pub fn merge_prompt(project: &ProjectRecord, ticket: &Ticket) -> Result<String> {
    let branch = ticket
        .target
        .clone()
        .map(Ok)
        .unwrap_or_else(|| target(project))?;
    let mut prompt = if local(project) {
        format!(
            "Merge this ticket using this chat. The target is local branch {branch:?}; the repository has no remote, so there is nothing to fetch or push. You are working in {}.",
            ticket.worktree.display()
        )
    } else {
        format!(
            "Merge this ticket using this chat. The target is branch {branch:?} on remote {:?}. You are working in {}.",
            project.remote,
            ticket.worktree.display()
        )
    };
    if via_pull_request(project, ticket) {
        prompt.push_str(&format!(
            " The ticket branch is {:?}; push it with `git push {} HEAD:{}`.",
            ticket.branch, project.remote, ticket.branch
        ));
        if let Some(pr) = &ticket.pull_request {
            prompt.push_str(&format!(
                " Its pull request is #{} ({}).",
                pr.number, pr.url
            ));
        }
    }
    if let Some(error) = &ticket.error {
        prompt.push_str(&format!(
            "\n\nThe last merge attempt failed: {error}\nFix that first."
        ));
    }
    prompt.push_str("\n\n");
    prompt.push_str(merge_instructions(project, ticket));
    Ok(prompt)
}

/// The message that starts implementing `ticket`; the approved plan follows it.
pub fn implement_prefix(project: &ProjectRecord, ticket: &Ticket) -> String {
    // The ticket's files, to reopen even in a fresh conversation.
    let files = attachments::files_note(ticket)
        .map(|note| format!("{note}\n\n"))
        .unwrap_or_default();
    if !via_pull_request(project, ticket) {
        return format!("{files}{IMPLEMENT_PREFIX}");
    }
    files
        + &format!(
            "The ticket is now In Progress in Girard. It merges through a GitHub pull request from branch {:?} on remote {:?}. Commit each finished piece of work with a descriptive message and push it with `git push {} HEAD:{}`. Never force-push, rebase pushed commits, or push to any other branch. Implement the approved plan:\n",
            ticket.branch, project.remote, project.remote, ticket.branch
        )
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Stage {
    /// Not queued yet; new tickets start here.
    Backlog,
    #[default]
    Todo,
    Planning,
    InProgress,
    CodeReview,
    Merge,
    Done,
}
impl Stage {
    pub const ALL: [Self; 7] = [
        Self::Backlog,
        Self::Todo,
        Self::Planning,
        Self::InProgress,
        Self::CodeReview,
        Self::Merge,
        Self::Done,
    ];
    pub fn index(self) -> usize {
        Self::ALL.iter().position(|stage| *stage == self).unwrap()
    }
    pub fn label(self) -> &'static str {
        match self {
            Self::Backlog => "Backlog",
            Self::Todo => "To Do",
            Self::Planning => "Planning",
            Self::InProgress => "In Progress",
            Self::CodeReview => "Code Review",
            Self::Merge => "Merging",
            Self::Done => "Done",
        }
    }
    /// The stage's name in Girard's agent tools.
    pub fn id(self) -> &'static str {
        match self {
            Self::Backlog => "backlog",
            Self::Todo => "todo",
            Self::Planning => "planning",
            Self::InProgress => "in_progress",
            Self::CodeReview => "code_review",
            Self::Merge => "merge",
            Self::Done => "done",
        }
    }
    pub fn from_id(id: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|stage| stage.id() == id)
    }
    pub fn next(self) -> Option<Self> {
        match self {
            Self::Backlog => Some(Self::Todo),
            Self::Todo => Some(Self::Planning),
            Self::Planning => Some(Self::InProgress),
            Self::InProgress => Some(Self::CodeReview),
            Self::CodeReview => Some(Self::Merge),
            _ => None,
        }
    }
    /// Where a ticket may go past [`Self::next`]: a Backlog ticket may start
    /// without queueing, and Code Review is optional, so In Progress may skip
    /// it.
    pub fn skip(self) -> Option<Self> {
        match self {
            Self::Backlog => Some(Self::Planning),
            Self::InProgress => Some(Self::Merge),
            _ => None,
        }
    }
    /// Stages are forward-only, except for [`Self::skip`] and that a queued
    /// ticket may go back to the Backlog.
    pub fn can_move_to(self, destination: Self) -> bool {
        self.next() == Some(destination)
            || self.skip() == Some(destination)
            || (self, destination) == (Self::Todo, Self::Backlog)
    }
    /// Whether the ticket hasn't started: no worktree, session or branch yet.
    pub fn is_unstarted(self) -> bool {
        matches!(self, Self::Backlog | Self::Todo)
    }
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum MergeStep {
    #[default]
    Commit,
    Integrate,
    Push,
    /// Waiting for the pull request's required checks, then merging it.
    PullRequest,
    UpdateOrchestrator,
    Cleanup,
    Complete,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Ticket {
    pub id: String,
    pub project_id: String,
    pub title: String,
    pub prompt: String,
    /// The setup its session runs with; `mode` is the execution mode,
    /// stored as `execution_mode`.
    #[serde(flatten, with = "ticket_setup")]
    pub setup: AgentSetup,
    pub stage: Stage,
    pub session_id: String,
    #[serde(default)]
    pub deletion_pending: bool,
    pub worktree: PathBuf,
    pub branch: String,
    pub base: Option<String>,
    pub prepared: bool,
    pub initial_sent: bool,
    #[serde(default)]
    pub conflict_prompt_sent: bool,
    pub step: MergeStep,
    pub integration: Option<String>,
    pub target: Option<String>,
    pub error: Option<String>,
    /// The GitHub issue the ticket is synced with.
    #[serde(default)]
    pub issue: Option<IssueLink>,
    /// The GitHub pull request the ticket merges through.
    #[serde(default)]
    pub pull_request: Option<PullRequest>,
    /// A read-only copy of a ticket another computer started: it has no
    /// session or worktree here, and follows its issue.
    #[serde(default)]
    pub remote: bool,
    /// Flagged to come back to; also marks its session in the sidebar.
    #[serde(default)]
    pub flagged: bool,
    /// Its single code review round, once one has started.
    #[serde(default)]
    pub review: Option<Review>,
    /// The tokens each of its sessions used, by session id; kept after the
    /// sessions are gone.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub usage: BTreeMap<String, TicketSessionUsage>,
    /// Its worktree's setup, once one was due; `prepared` waits for it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worktree_setup: Option<SetupState>,
    /// When it entered each stage, oldest first, for the time it spent in
    /// them. Tickets from before Girard logged stages have none.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub stages: Vec<StageEntry>,
    /// The user chose to remove the worktree without its teardown.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub skip_teardown: bool,
    /// Files and pictures for its agent, sent with the first planning
    /// message; kept on this computer only.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub attachments: Vec<TicketAttachment>,
}
/// The ticket entered `stage` at `at`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct StageEntry {
    pub stage: Stage,
    pub at: DateTime<Utc>,
}
/// A ticket worktree's setup run.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SetupState {
    pub status: store::SetupStatus,
    pub error: Option<String>,
}
impl SetupState {
    /// Setup no longer holds the ticket back.
    pub fn settled(&self) -> bool {
        matches!(
            self.status,
            store::SetupStatus::Done | store::SetupStatus::Skipped
        )
    }
}
/// A ticket's code review, run by a separate reviewer session.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Review {
    /// The reviewer's session.
    pub session_id: String,
    pub status: ReviewStatus,
    pub error: Option<String>,
    /// Findings waiting for the ticket's agent to finish its turn before
    /// they join its chat, with the reviewer's name.
    #[serde(default)]
    pub held: Option<(String, Vec<store::ReviewItem>)>,
    /// Its reviewer's turns by day and model, kept once the ticket is Done
    /// and the reviewer's conversation is deleted.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub days: Vec<crate::archive::Day>,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ReviewStatus {
    Running,
    /// Findings wait in the ticket chat for the user.
    Findings,
    /// Findings were sent to the ticket's agent.
    Sent,
    Dismissed,
    /// Only a failed review can run again.
    Failed,
}
impl Review {
    pub fn running(session_id: String) -> Self {
        Self {
            session_id,
            status: ReviewStatus::Running,
            error: None,
            held: None,
            days: Vec::new(),
        }
    }
}
/// A ticket's GitHub issue, and the issue as last seen, to tell which side
/// changed since.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct IssueLink {
    pub number: u64,
    pub url: String,
    pub title: String,
    pub body: String,
    pub stage: Stage,
    /// Closed, or no longer synced: nothing is written to it any more.
    pub closed: bool,
}
/// A ticket's GitHub pull request.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PullRequest {
    pub number: u64,
    pub url: String,
    /// The GraphQL id, to mark a draft ready for review.
    pub node_id: String,
}
/// Ticket files name the mode `execution_mode`.
mod ticket_setup {
    use agent_core::HarnessKind;
    use serde::{Deserialize, Deserializer, Serialize, Serializer};

    use crate::store::AgentSetup;

    #[derive(Serialize, Deserialize)]
    struct Stored {
        harness: HarnessKind,
        provider: String,
        model: Option<String>,
        #[serde(default)]
        effort: Option<String>,
        execution_mode: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        agent: Option<String>,
    }

    pub fn serialize<S: Serializer>(setup: &AgentSetup, s: S) -> Result<S::Ok, S::Error> {
        Stored {
            harness: setup.harness,
            provider: setup.provider.clone(),
            model: setup.model.clone(),
            effort: setup.effort.clone(),
            execution_mode: setup.mode.clone(),
            agent: setup.agent.clone(),
        }
        .serialize(s)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<AgentSetup, D::Error> {
        let stored = Stored::deserialize(d)?;
        Ok(AgentSetup {
            agent: stored.agent,
            harness: stored.harness,
            provider: stored.provider,
            model: stored.model,
            effort: stored.effort,
            mode: stored.execution_mode,
        })
    }
}

impl Stage {
    /// What the stage allows its ticket's session.
    pub fn phase(self) -> TicketPhase {
        match self {
            // A ticket has no session before it is planned.
            Self::Backlog | Self::Todo | Self::Planning => TicketPhase::Planning,
            // The ticket's agent fixes review findings in the same chat.
            Self::InProgress | Self::CodeReview => TicketPhase::Implementing,
            Self::Merge => TicketPhase::Merging,
            Self::Done => TicketPhase::Done,
        }
    }
}

impl Ticket {
    pub fn new(project: &ProjectRecord, title: String, prompt: String, setup: AgentSetup) -> Self {
        let id = uuid::Uuid::new_v4().to_string();
        Self {
            worktree: store::data_dir()
                .join("worktrees")
                .join(&project.id)
                .join(&id),
            branch: format!("{}{id}", BRANCH_PREFIXES[0]),
            id,
            project_id: project.id.clone(),
            title,
            prompt,
            setup,
            stage: Stage::Backlog,
            session_id: uuid::Uuid::new_v4().to_string(),
            deletion_pending: false,
            base: None,
            prepared: false,
            initial_sent: false,
            conflict_prompt_sent: false,
            step: MergeStep::Commit,
            integration: None,
            target: None,
            error: None,
            issue: None,
            pull_request: None,
            remote: false,
            flagged: false,
            review: None,
            usage: BTreeMap::new(),
            worktree_setup: None,
            skip_teardown: false,
            attachments: Vec::new(),
            stages: vec![StageEntry {
                stage: Stage::Backlog,
                at: Utc::now(),
            }],
        }
    }
    /// Moves the ticket to `stage`, logging when it entered it.
    pub fn set_stage(&mut self, stage: Stage) {
        self.stage = stage;
        if self.stages.last().map(|e| e.stage) != Some(stage) {
            self.stages.push(StageEntry {
                stage,
                at: Utc::now(),
            });
        }
    }
    /// What its agent is asked to do: the prompt, or the title of a ticket
    /// added with only that.
    pub fn agent_prompt(&self) -> &str {
        if self.prompt.trim().is_empty() {
            &self.title
        } else {
            &self.prompt
        }
    }
    /// When it entered its stage; tickets from before Girard logged stages
    /// don't say.
    pub fn entered_stage(&self) -> Option<DateTime<Utc>> {
        self.stages
            .last()
            .filter(|entry| entry.stage == self.stage)
            .map(|entry| entry.at)
    }
    pub fn save(&self) -> Result<()> {
        store::write_json(&ticket_path(&self.id), self)
    }

    /// Whether the ticket's branch is the one made for it, named as now or
    /// as Wisp named it.
    pub fn owns_branch(&self) -> bool {
        BRANCH_PREFIXES
            .iter()
            .any(|prefix| self.branch.strip_prefix(prefix) == Some(self.id.as_str()))
    }
}
/// What a ticket operation (preparing, merging, claiming its issue) may
/// change, carried back to the board's ticket so the rest of it, changed
/// meanwhile (flag, usage, review), stays.
#[derive(Clone, Debug)]
pub struct WorkflowFields {
    title: String,
    prompt: String,
    remote: bool,
    stage: Stage,
    stages: Vec<StageEntry>,
    base: Option<String>,
    prepared: bool,
    worktree_setup: Option<SetupState>,
    step: MergeStep,
    target: Option<String>,
    integration: Option<String>,
    error: Option<String>,
    issue: Option<IssueLink>,
    pull_request: Option<PullRequest>,
}
impl WorkflowFields {
    pub fn of(ticket: &Ticket) -> Self {
        Self {
            title: ticket.title.clone(),
            prompt: ticket.prompt.clone(),
            remote: ticket.remote,
            stage: ticket.stage,
            stages: ticket.stages.clone(),
            base: ticket.base.clone(),
            prepared: ticket.prepared,
            worktree_setup: ticket.worktree_setup.clone(),
            step: ticket.step,
            target: ticket.target.clone(),
            integration: ticket.integration.clone(),
            error: ticket.error.clone(),
            issue: ticket.issue.clone(),
            pull_request: ticket.pull_request.clone(),
        }
    }
    /// Sets them on `ticket`. Links the operation didn't find stay, as an
    /// issue sync or pull request check may have made them meanwhile; the
    /// title and prompt change only for an issue started elsewhere.
    pub fn apply(self, ticket: &mut Ticket) {
        if self.remote {
            ticket.remote = true;
            ticket.title = self.title;
            ticket.prompt = self.prompt;
        }
        ticket.stage = self.stage;
        ticket.stages = self.stages;
        ticket.base = self.base;
        ticket.prepared = self.prepared;
        ticket.worktree_setup = self.worktree_setup;
        ticket.step = self.step;
        ticket.target = self.target;
        ticket.integration = self.integration;
        ticket.error = self.error;
        if self.issue.is_some() {
            ticket.issue = self.issue;
        }
        if self.pull_request.is_some() {
            ticket.pull_request = self.pull_request;
        }
    }
}
/// What ticket branches are named with, before the ticket's ID: the first
/// for new tickets, then as Wisp named them.
// 2026-10-27: kept; tickets on wisp/<id> branches may remain (T5).
const BRANCH_PREFIXES: [&str; 2] = ["girard/", "wisp/"];
fn ticket_path(id: &str) -> PathBuf {
    store::data_dir().join("tickets").join(format!("{id}.json"))
}
/// The tickets on disk, and the IDs of those that couldn't be read.
#[derive(Default)]
pub struct Loaded {
    pub tickets: Vec<Ticket>,
    /// Left out and logged, as unreadable sessions are; their files stay.
    pub skipped: Vec<String>,
}
pub fn load() -> Result<Loaded> {
    let dir = store::data_dir().join("tickets");
    if !dir.exists() {
        return Ok(Loaded::default());
    }
    let mut out = Loaded::default();
    for entry in std::fs::read_dir(dir)? {
        let p = entry?.path();
        if p.extension().is_none_or(|e| e != "json") {
            continue;
        }
        let read = std::fs::read(&p)
            .map_err(anyhow::Error::from)
            .and_then(|bytes| Ok(serde_json::from_slice::<Ticket>(&bytes)?));
        match read {
            Ok(ticket) => out.tickets.push(ticket),
            Err(error) => {
                tracing::warn!("Skipping ticket {}: {error:#}", p.display());
                let id = p.file_stem().unwrap_or_default().to_string_lossy();
                out.skipped.push(id.into_owned());
            }
        }
    }
    out.tickets.sort_by(|a, b| a.id.cmp(&b.id));
    out.skipped.sort();
    // Tests set their tickets up in the stages they mean.
    #[cfg(not(test))]
    migrate_to_backlog(&mut out.tickets, &store::data_dir().join(STAGES_MARKER));
    Ok(out)
}

/// Written once To Do tickets from before the Backlog column have moved
/// there, so To Do starts empty as autopilot's queue.
const STAGES_MARKER: &str = "ticket-stages.json";
const STAGES_VERSION: u32 = 2;

#[derive(Serialize, Deserialize)]
struct StagesMarker {
    version: u32,
    /// Tickets whose move couldn't be saved, to move on the next load; only
    /// they, so tickets queued since stay queued.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pending: Vec<String>,
}

/// Moves this computer's To Do tickets to the Backlog, once.
fn migrate_to_backlog(tickets: &mut [Ticket], marker: &Path) {
    let recorded = std::fs::read(marker)
        .ok()
        .and_then(|bytes| serde_json::from_slice::<StagesMarker>(&bytes).ok())
        .filter(|m| m.version >= STAGES_VERSION);
    if recorded.as_ref().is_some_and(|m| m.pending.is_empty()) {
        return;
    }
    let due = |ticket: &Ticket| {
        ticket.stage == Stage::Todo
            && !ticket.remote
            && recorded
                .as_ref()
                .is_none_or(|m| m.pending.contains(&ticket.id))
    };
    let mut pending = Vec::new();
    for ticket in tickets.iter_mut().filter(|t| due(t)) {
        ticket.set_stage(Stage::Backlog);
        if let Err(error) = ticket.save() {
            tracing::warn!("Cannot move ticket {} to the Backlog: {error:#}", ticket.id);
            pending.push(ticket.id.clone());
        }
    }
    let marker_value = StagesMarker {
        version: STAGES_VERSION,
        pending,
    };
    if let Err(error) = store::write_json(marker, &marker_value) {
        tracing::warn!("Cannot record the Backlog migration: {error:#}");
    }
}
pub fn remove(id: &str) -> Result<()> {
    match std::fs::remove_file(ticket_path(id)) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        result => result.context("Removing ticket metadata")?,
    }
    // Its files go with it when they can; any left over are swept at the
    // next start, as no ticket owns them then.
    if let Err(error) = attachments::remove_all(id) {
        tracing::warn!("removing a deleted ticket's files: {error:#}");
    }
    Ok(())
}
/// How the planning instructions start.
macro_rules! planning_session {
    () => {
        "This is a Kanban planning session."
    };
}
pub const PLANNING_SESSION: &str = planning_session!();

/// The planning instructions, asking questions as `$ask` says.
macro_rules! plan_instructions {
    ($ask:literal) => {
        concat!(
            planning_session!(),
            " Investigate, interrogate the user about material uncertainties, and prepare a decision-complete plan. Do not implement. ",
            $ask,
            " Once all questions are resolved, return the complete final plan inside ",
            crate::plan_text::plan_open!(),
            " and ",
            crate::plan_text::plan_close!(),
            " tags, and use the native plan proposal mechanism if available. Remain in plan mode until your plan is approved. Approval of your plan proposal means the user has moved the ticket to In Progress in Girard; then implement the approved plan immediately. While implementing, track the plan's steps with your native to-do tool (TodoWrite, or TaskCreate/TaskUpdate, in Claude Code; the plan tool in Codex; the `todos` table of the sql tool in Copilot CLI), keeping exactly one step in progress and marking each completed as you finish it; Girard shows that list to the user. You cannot see the board, so never refuse or delay because of the ticket's column. Every subsequent planning discussion requires a new final plan."
        )
    };
}
/// The instructions of a planning session whose harness has a question tool
/// of its own.
pub const PLAN_INSTRUCTIONS: &str =
    plan_instructions!("Ask questions through the harness question tool.");
/// The instructions of a planning session offered Girard's `ask_user` tool,
/// because its harness has no question tool of its own.
pub const PLAN_INSTRUCTIONS_ASK_USER: &str =
    plan_instructions!("Ask questions through the girard MCP server's `ask_user` tool.");
/// What a merge preparation reply ends with once the ticket is ready to
/// merge; the instructions ask for it.
pub const MERGE_READY: &str = merge_ready!();

/// `text` without the [`MERGE_READY`] marker it ends with, if it does.
pub fn strip_merge_ready(text: &str) -> Option<&str> {
    let text = text.trim_end();
    text.strip_suffix(MERGE_READY)
}

/// A ticket's message to its agent: `text` with the ticket's attachments.
pub fn ticket_message(ticket: &Ticket, text: String) -> crate::session::QueuedMessage {
    crate::session::QueuedMessage {
        text,
        presentation: None,
        attachments: ticket.attachments.iter().map(|a| a.file.clone()).collect(),
    }
}

/// Starts the implementation message sent when a ticket moves to In Progress.
pub const IMPLEMENT_PREFIX: &str =
    "The ticket is now In Progress in Girard. Implement the approved plan:\n";

pub mod attachments;
pub use attachments::TicketAttachment;
mod deletion;
pub mod review;
pub use deletion::{delete_ticket, issue_to_close, uncommitted_files};
mod git_workflow;
pub mod hooks;
pub mod issues;
pub mod pulls;
mod repo;
mod status;
pub use status::{GitStatus, git_status, target_reference};
pub mod sync;
pub mod trash;
pub use git_workflow::Destination;
pub use git_workflow::destination;
pub use git_workflow::local;
pub use git_workflow::merge;
pub use git_workflow::merge_base;
pub use git_workflow::open_pull_request;
pub use git_workflow::prepare;
pub use git_workflow::setup_due;
pub use git_workflow::start_commit;
pub use git_workflow::target;
use git_workflow::text;
pub use git_workflow::waiting_for_checks;
#[cfg(test)]
mod tests;
