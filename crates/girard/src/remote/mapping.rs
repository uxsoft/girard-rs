//! Girard's records as a paired device sees them (`remote_protocol::rpc`):
//! transcript items, sessions, what waits for the user, projects and
//! tickets. The protocol's types only grow, so a device sees a stable view
//! however Girard's own records change. Long tool output is cut, and a
//! project's folder is only ever its name, never its path.

use std::collections::BTreeMap;

use remote_protocol::rpc::{
    self, AttentionKind, Decision as RemoteDecision, ItemAction, NoticeLevel, RemoteItem,
    SessionKind, SessionStatus,
};
use serde_json::Value;

use crate::computer_use::{card::AccessView, policy::Warning};
use crate::edit_diff;
use crate::graph_card::GraphRequestView;
use crate::kanban::{self, Ticket};
use crate::mcp::McpKind;
use crate::mcp_card::{McpAction, McpRequestView};
use crate::session::{Session, Status, tool_summary};
use crate::store::{
    ChatItem, ChatPresentation, Decision, NoticeAction, NoticeKind, ProjectRecord, SetupStatus,
};

/// Tool output beyond this many bytes is cut, and marked `truncated`.
pub const TOOL_OUTPUT_LIMIT: usize = 4096;
/// A one-line summary is at most this many characters.
const SUMMARY_LIMIT: usize = 200;

/// A command or changed field longer than this isn't sent, nor allowed from
/// a device: nobody should allow a command they saw half of.
const MCP_TEXT_LIMIT: usize = 8000;

/// A button on a row that a device can press (`item.act`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RowAction {
    SetupRetry,
    SetupContinue,
    ContainerRetry,
    ContainerCancel,
    /// Send the message whose turn failed again.
    Retry,
    Compact,
    NewConversation,
}

impl RowAction {
    const ALL: [RowAction; 7] = [
        RowAction::SetupRetry,
        RowAction::SetupContinue,
        RowAction::ContainerRetry,
        RowAction::ContainerCancel,
        RowAction::Retry,
        RowAction::Compact,
        RowAction::NewConversation,
    ];

    fn id(self) -> &'static str {
        match self {
            RowAction::SetupRetry => "setup-retry",
            RowAction::SetupContinue => "setup-continue",
            RowAction::ContainerRetry => "container-retry",
            RowAction::ContainerCancel => "container-cancel",
            RowAction::Retry => "retry",
            RowAction::Compact => "compact",
            RowAction::NewConversation => "new-conversation",
        }
    }

    /// As on the desktop's button.
    pub fn label(self) -> &'static str {
        match self {
            RowAction::SetupRetry => "Retry setup",
            RowAction::SetupContinue => "Continue anyway",
            RowAction::ContainerRetry | RowAction::Retry => "Retry",
            RowAction::ContainerCancel => "Cancel",
            RowAction::Compact => "Compact & continue",
            RowAction::NewConversation => "Start new conversation",
        }
    }

    pub fn from_id(id: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|a| a.id() == id)
    }

    fn button(self) -> ItemAction {
        ItemAction {
            id: self.id().into(),
            label: self.label().into(),
            destructive: self == RowAction::NewConversation,
        }
    }
}

/// The buttons `session`'s rows offer now, by row: those of the desktop's
/// setup, container and notice cards, but for stopping what runs and for
/// signing in, which happens on the desktop.
pub fn row_actions(session: &Session) -> BTreeMap<usize, Vec<RowAction>> {
    let mut actions = BTreeMap::new();
    let items = &session.record.items;
    if !items.is_loaded() {
        return actions;
    }
    let read_only = session.read_only();
    let (mut setup, mut container) = (None, None);
    for (ix, item) in items.iter().enumerate() {
        match item {
            ChatItem::WorktreeSetup { status, .. } => setup = Some((ix, *status)),
            ChatItem::ContainerPrep { status, .. } => container = Some((ix, *status)),
            ChatItem::Notice {
                action: Some(NoticeAction::Oversized { compact, clear }),
                ..
            } if session.can_recover() => {
                let mut row = Vec::new();
                if *compact {
                    row.push(RowAction::Compact);
                }
                if *clear {
                    row.push(RowAction::NewConversation);
                }
                if !row.is_empty() {
                    actions.insert(ix, row);
                }
            }
            ChatItem::Notice { action: None, .. } if session.retries_at(ix) => {
                actions.insert(ix, vec![RowAction::Retry]);
            }
            _ => {}
        }
    }
    if let Some((ix, SetupStatus::Failed)) = setup
        && session.setup_answerable(ix)
    {
        actions.insert(ix, vec![RowAction::SetupRetry, RowAction::SetupContinue]);
    }
    if let Some((ix, SetupStatus::Failed | SetupStatus::Running)) = container
        && !read_only
        && session.preparing_container()
        && !session.container_preparing_now()
    {
        actions.insert(
            ix,
            vec![RowAction::ContainerRetry, RowAction::ContainerCancel],
        );
    }
    actions
}

/// Transcript row `ix` of `session` as a device shows it, with the buttons
/// `actions` ([`row_actions`]) has for it. `streaming` as for [`item`].
pub fn row(
    session: &Session,
    ix: usize,
    streaming: bool,
    actions: &BTreeMap<usize, Vec<RowAction>>,
) -> Option<RemoteItem> {
    let item = session.record.items.get(ix)?;
    let mut row = match item {
        // A card left running when Girard closed.
        ChatItem::ContainerPrep {
            status: SetupStatus::Running,
            sandbox,
            error,
            ..
        } if !session.container_preparing_now() => {
            setup_item("Container", SetupStatus::Failed, sandbox, error.as_deref())
        }
        item => item_at(ix, item, streaming),
    };
    if let RemoteItem::Notice { actions: row, .. } = &mut row
        && let Some(actions) = actions.get(&ix)
    {
        *row = actions.iter().map(|a| a.button()).collect();
    }
    if let RemoteItem::Tool { files, .. } | RemoteItem::Permission { files, .. } = &mut row {
        *files = session
            .edit_paths(ix)
            .iter()
            .map(|path| edit_diff::display_path(path, &session.record.cwd).to_string())
            .collect();
    }
    if let (RemoteItem::Tool { files, file, .. }, ChatItem::Tool { name, input, .. }) =
        (&mut row, item)
        && files.is_empty()
    {
        *file = crate::session::tool_file(name, input)
            .map(|f| edit_diff::display_path(&f.path, &session.record.cwd).to_string())
            // Others are outside the checkout, which a device can't read.
            .filter(|path| std::path::Path::new(path).is_relative());
    }
    Some(row)
}

/// Why only the desktop can allow the MCP request card `request`, if so:
/// it takes a secret or a sign-in, or a device can't show it in full. It
/// can be denied from anywhere.
pub fn mcp_desktop_only(request: &Value) -> Option<&'static str> {
    if GraphRequestView::is(request) {
        return Some("Microsoft 365 changes are approved on the computer.");
    }
    let Ok(view) = serde_json::from_value::<McpRequestView>(request.clone()) else {
        return Some("This request can only be read on the computer.");
    };
    match view.action {
        McpAction::Secrets => Some("Secrets are entered on the computer."),
        McpAction::SignIn => Some("Signing in happens in the computer's browser."),
        _ if view.target.len() > MCP_TEXT_LIMIT
            || view
                .changes
                .iter()
                .any(|c| c.before.len().max(c.after.len()) > MCP_TEXT_LIMIT) =>
        {
            Some("This request is too long to show here in full.")
        }
        _ => None,
    }
}

fn mcp_request(request_id: &str, request: &Value, decision: Decision) -> RemoteItem {
    let desktop_only = mcp_desktop_only(request).map(str::to_string);
    let decision = self::decision(decision);
    let shown = |text: &str| match cut(text, MCP_TEXT_LIMIT) {
        (text, false) => text.to_string(),
        (text, true) => format!("{text}…"),
    };
    let request_id = request_id.to_string();
    if let Ok(view) = serde_json::from_value::<McpRequestView>(request.clone()) {
        return RemoteItem::McpRequest {
            request_id,
            action: match view.action {
                McpAction::Create => rpc::McpAction::Create,
                McpAction::Update => rpc::McpAction::Update,
                McpAction::Delete => rpc::McpAction::Delete,
                McpAction::Secrets => rpc::McpAction::Secrets,
                McpAction::SignIn => rpc::McpAction::SignIn,
            },
            server_id: view.id,
            name: view.name,
            transport: match view.kind {
                McpKind::Stdio => "stdio".into(),
                McpKind::Http => "http".into(),
            },
            target: shown(&view.target),
            changes: view
                .changes
                .iter()
                .map(|c| rpc::FieldChange {
                    field: c.field.clone(),
                    before: shown(&c.before),
                    after: shown(&c.after),
                })
                .collect(),
            secrets: view.secrets,
            oauth: view.oauth,
            reason: view.reason,
            desktop_only,
            decision,
        };
    }
    // A Microsoft 365 write, or a request this version can't read: what it
    // would do, to deny or to answer on the desktop.
    let (name, target) = match serde_json::from_value::<GraphRequestView>(request.clone()) {
        Ok(view) => {
            let mut lines: Vec<String> = view
                .fields
                .iter()
                .map(|(field, value)| format!("{field}: {value}"))
                .collect();
            lines.extend(view.body);
            (view.title, shown(&lines.join("\n")))
        }
        Err(_) => ("A request".into(), String::new()),
    };
    RemoteItem::McpRequest {
        request_id,
        action: rpc::McpAction::Unknown,
        server_id: String::new(),
        name,
        transport: "other".into(),
        target,
        changes: Vec::new(),
        secrets: Vec::new(),
        oauth: false,
        reason: None,
        desktop_only,
        decision,
    }
}

fn computer_access(request_id: &str, request: &Value, decision: Decision) -> RemoteItem {
    let Ok(view) = serde_json::from_value::<AccessView>(request.clone()) else {
        return RemoteItem::Other {
            label: "Answer on the desktop: a request to use the computer".into(),
        };
    };
    RemoteItem::ComputerAccess {
        request_id: request_id.to_string(),
        apps: view
            .apps
            .into_iter()
            .map(|app| rpc::AccessApp {
                warning: app
                    .warning
                    .as_deref()
                    .and_then(Warning::from_id)
                    .map(|w| w.label().to_string()),
                name: app.name,
            })
            .collect(),
        reason: view.reason,
        whole_desktop: view.whole_desktop,
        kept: view.kept,
        decision: self::decision(decision),
    }
}

/// Transcript row `ix` as a device shows it: [`item`], with a review
/// checklist answerable by its index.
fn item_at(ix: usize, item: &ChatItem, streaming: bool) -> RemoteItem {
    match item {
        ChatItem::ReviewFindings {
            reviewer,
            findings,
            decision,
        } => RemoteItem::Review {
            request_id: review_request_id(ix),
            reviewer: reviewer.clone(),
            findings: findings
                .iter()
                .map(|f| rpc::ReviewFinding {
                    checked: f.checked,
                    text: f.text.clone(),
                    severity: f.severity.clone(),
                })
                .collect(),
            decision: self::decision(*decision),
        },
        item => self::item(item, streaming),
    }
}

/// The transcript row `item` as a device shows it. `streaming` says the
/// session is still writing it: a tool without a result is then running.
pub fn item(item: &ChatItem, streaming: bool) -> RemoteItem {
    match item {
        ChatItem::ImplementationRequest { text } => RemoteItem::User {
            text: text.clone(),
            images: 0,
            sender: Some("Girard".into()),
        },
        ChatItem::User {
            text,
            presentation,
            attachments,
            at: _,
        } => {
            let sender = match presentation {
                Some(ChatPresentation::SessionMessage { from }) => Some(from.clone()),
                Some(ChatPresentation::WakeupCall) => Some("Wake-up call".into()),
                Some(ChatPresentation::AutomationRun { name }) => Some(name.clone()),
                Some(ChatPresentation::RemoteDevice { device }) => Some(device.clone()),
                _ => None,
            };
            let text = if sender.is_some() {
                crate::local_server::message_body(text)
            } else {
                text
            };
            RemoteItem::User {
                text: text.to_string(),
                images: attachments.len() as u32,
                sender,
            }
        }
        ChatItem::Assistant { text, .. } => RemoteItem::Assistant { text: text.clone() },
        ChatItem::Thinking { text } => RemoteItem::Thinking { text: text.clone() },
        ChatItem::Tool {
            id,
            name,
            input,
            result,
            is_error,
            ..
        } => {
            let (output, truncated) = match result {
                Some(result) => {
                    let (cut, truncated) = cut(result, TOOL_OUTPUT_LIMIT);
                    (Some(cut.to_string()), truncated)
                }
                None => (None, false),
            };
            RemoteItem::Tool {
                id: id.clone(),
                name: name.clone(),
                summary: one_line(&tool_summary(name, input)),
                output,
                is_error: *is_error,
                running: result.is_none() && streaming,
                truncated,
                files: Vec::new(),
                file: None,
            }
        }
        ChatItem::Permission {
            request_id,
            tool_name,
            input,
            reason,
            decision,
            ..
        } => RemoteItem::Permission {
            request_id: request_id.clone(),
            tool_name: tool_name.clone(),
            summary: one_line(&tool_summary(tool_name, input)),
            input: input.clone(),
            reason: reason.clone(),
            // The desktop card always offers it.
            can_always: true,
            files: Vec::new(),
            decision: self::decision(*decision),
        },
        ChatItem::Plan {
            request_id,
            input,
            decision,
        } => RemoteItem::Plan {
            request_id: request_id.clone(),
            plan: input["plan"].as_str().unwrap_or_default().to_string(),
            decision: self::decision(*decision),
        },
        ChatItem::Question {
            request_id,
            input,
            answers,
            decision,
        } => RemoteItem::Question {
            request_id: request_id.clone(),
            questions: questions(input),
            answers: answers
                .iter()
                .map(|a| a.clone().unwrap_or_default())
                .collect(),
            decision: self::decision(*decision),
        },
        ChatItem::McpRequest {
            request_id,
            request,
            decision,
        } => mcp_request(request_id, request, *decision),
        ChatItem::ComputerAccess {
            request_id,
            request,
            decision,
        } => computer_access(request_id, request, *decision),
        ChatItem::Elicitation {
            request, decision, ..
        } => RemoteItem::Elicitation {
            request_id: request.request_id.clone(),
            server: request.server.clone(),
            message: request.message.clone(),
            url: request.url.clone(),
            schema: (!request.schema.is_null()).then(|| request.schema.clone()),
            property_order: request.property_order.clone(),
            title: request.title.clone(),
            decision: self::decision(*decision),
        },
        ChatItem::Result {
            is_error,
            duration_ms,
            ..
        } => RemoteItem::Result {
            is_error: *is_error,
            text: None,
            duration_ms: Some(*duration_ms),
            cost_usd: None,
        },
        ChatItem::Notice { kind, text, action } => RemoteItem::Notice {
            level: match kind {
                NoticeKind::Info => NoticeLevel::Info,
                NoticeKind::Warning => NoticeLevel::Warning,
                NoticeKind::Error => NoticeLevel::Error,
            },
            text: match action {
                Some(NoticeAction::McpSignIn { .. } | NoticeAction::ProviderSignIn { .. }) => {
                    format!("{} Sign in on the computer.", text.trim_end())
                }
                _ => text.clone(),
            },
            actions: Vec::new(),
        },
        ChatItem::ReviewFindings { findings, .. } => RemoteItem::Other {
            label: format!(
                "Code review: {}",
                crate::text::count(findings.len(), "finding", "findings")
            ),
        },
        ChatItem::TicketSummary { .. } => RemoteItem::Other {
            label: "Ticket summary".into(),
        },
        ChatItem::WorktreeSetup {
            status, command, ..
        } => setup_item("Worktree setup", *status, command, None),
        ChatItem::ContainerPrep {
            status,
            sandbox,
            error,
            ..
        } => setup_item("Container", *status, sandbox, error.as_deref()),
    }
}

fn setup_item(what: &str, status: SetupStatus, detail: &str, error: Option<&str>) -> RemoteItem {
    match status {
        SetupStatus::Failed => RemoteItem::Notice {
            level: NoticeLevel::Error,
            text: match error {
                Some(error) => {
                    format!("{what} failed: {} · {}", one_line(detail), one_line(error))
                }
                None => format!("{what} failed: {}", one_line(detail)),
            },
            actions: Vec::new(),
        },
        _ => RemoteItem::Other {
            label: format!("{what}: {}", one_line(detail)),
        },
    }
}

pub fn decision(decision: Decision) -> RemoteDecision {
    match decision {
        Decision::Pending => RemoteDecision::Pending,
        Decision::Allowed => RemoteDecision::Allowed,
        Decision::AllowedAlways => RemoteDecision::AllowedAlways,
        Decision::Denied => RemoteDecision::Denied,
        Decision::Cancelled => RemoteDecision::Cancelled,
    }
}

/// An `AskUserQuestion` input's questions.
fn questions(input: &Value) -> Vec<rpc::Question> {
    let s = |v: &Value| v.as_str().unwrap_or_default().to_string();
    input["questions"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|q| rpc::Question {
            question: s(&q["question"]),
            header: s(&q["header"]),
            multi_select: q["multiSelect"].as_bool().unwrap_or(false),
            options: q["options"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|o| rpc::QuestionOption {
                    label: s(&o["label"]),
                    description: s(&o["description"]),
                })
                .collect(),
        })
        .collect()
}

/// How many questions a question card asks.
pub fn question_count(input: &Value) -> usize {
    input["questions"].as_array().map_or(0, Vec::len)
}

/// `text` cut to at most `limit` bytes on a character boundary, and
/// whether it was cut.
pub fn cut(text: &str, limit: usize) -> (&str, bool) {
    if text.len() <= limit {
        return (text, false);
    }
    let mut end = limit;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    (&text[..end], true)
}

/// The first line of `text`, shortened.
fn one_line(text: &str) -> String {
    let line = text
        .lines()
        .find(|l| !l.trim().is_empty())
        .unwrap_or("")
        .trim();
    match line.char_indices().nth(SUMMARY_LIMIT) {
        Some((end, _)) => format!("{}…", &line[..end]),
        None => line.to_string(),
    }
}

/// What a pending card asks for; `None` for anything else.
fn card_kind(item: &ChatItem) -> Option<AttentionKind> {
    if !item.is_pending() {
        return None;
    }
    Some(match item {
        ChatItem::Permission { tool_name, .. } => match tool_name.as_str() {
            "ExitPlanMode" => AttentionKind::Plan,
            "AskUserQuestion" => AttentionKind::Question,
            _ => AttentionKind::Permission,
        },
        ChatItem::Plan { .. } => AttentionKind::Plan,
        ChatItem::Question { .. } => AttentionKind::Question,
        ChatItem::McpRequest { .. } => AttentionKind::McpRequest,
        ChatItem::ComputerAccess { .. } => AttentionKind::ComputerAccess,
        ChatItem::Elicitation { .. } => AttentionKind::Elicitation,
        _ => return None,
    })
}

/// Every card waiting for the user, oldest first, review findings too.
/// None while the transcript isn't loaded: only a live session asks.
pub fn pending_cards(session: &Session) -> Vec<super::push::Pending> {
    let items = &session.record.items;
    let flags = items.flags();
    if !items.is_loaded() || !(flags.pending() || flags.pending_review) {
        return Vec::new();
    }
    items
        .iter()
        .enumerate()
        .filter_map(|(ix, item)| {
            let (kind, key) = match item {
                ChatItem::ReviewFindings {
                    decision: Decision::Pending,
                    ..
                } => (AttentionKind::Review, review_request_id(ix)),
                item => (card_kind(item)?, item.request_id()?.to_string()),
            };
            Some(super::push::Pending { key, kind, ix })
        })
        .collect()
}

/// What a waiting session waits for: the newest pending card's kind and
/// request id, or an error.
pub fn waiting_for(session: &Session) -> Option<(AttentionKind, Option<String>)> {
    waiting_card(session).or_else(|| waiting_review(session))
}

/// The id `card.respond` takes for the review checklist at item `ix`.
pub fn review_request_id(ix: usize) -> String {
    format!("review:{ix}")
}

/// The item of a review checklist's request id.
pub fn review_index(request_id: &str) -> Option<usize> {
    request_id.strip_prefix("review:")?.parse().ok()
}

/// A review checklist waiting for the user, which leaves the session idle.
fn waiting_review(session: &Session) -> Option<(AttentionKind, Option<String>)> {
    let items = &session.record.items;
    if !items.is_loaded() {
        return items
            .flags()
            .pending_review
            .then_some((AttentionKind::Review, None));
    }
    let ix = session.pending_review()?;
    Some((AttentionKind::Review, Some(review_request_id(ix))))
}

fn waiting_card(session: &Session) -> Option<(AttentionKind, Option<String>)> {
    match session.status() {
        Status::NeedsInput => {}
        Status::Error => return Some((AttentionKind::Error, None)),
        _ => return None,
    }
    if !session.record.items.is_loaded() {
        let flags = session.record.items.flags();
        let kind = if flags.pending_plan {
            AttentionKind::Plan
        } else if flags.pending_question {
            AttentionKind::Question
        } else if flags.pending_permission {
            AttentionKind::Permission
        } else {
            AttentionKind::Elicitation
        };
        return Some((kind, None));
    }
    let pending = session.record.items.iter().rev().find_map(|item| {
        let kind = card_kind(item)?;
        let id = item.request_id().map(str::to_string);
        Some((kind, id))
    });
    Some(pending.unwrap_or((AttentionKind::Unknown, None)))
}

/// A session as the sessions list shows it. `ticket_id` is the ticket it
/// works on, if any.
pub fn session_summary(session: &Session, ticket_id: Option<&str>) -> rpc::SessionSummary {
    let record = &session.record;
    let kind = if record.review_of().is_some() {
        SessionKind::Review
    } else if ticket_id.is_some() {
        SessionKind::Ticket
    } else if record.automation_id().is_some() {
        SessionKind::Automation
    } else {
        SessionKind::Chat
    };
    rpc::SessionSummary {
        id: record.id.clone(),
        project_id: record.project_id.clone(),
        title: record.title.clone(),
        kind,
        status: status(session.status()),
        harness: record.setup.harness.id().to_string(),
        model: record.setup.model.clone(),
        mode: Some(record.setup.mode.clone()).filter(|m| !m.is_empty()),
        ticket_id: ticket_id.map(str::to_string),
        updated_at: record.updated_at.timestamp_millis(),
        attention: waiting_for(session).map(|(kind, _)| kind),
        tasks: task_progress(session),
    }
}

/// How far the agent is through its task list, while the composer shows it.
pub fn task_progress(session: &Session) -> Option<rpc::TaskProgress> {
    let todos = session.todos.as_deref()?;
    let (done, step) = crate::todos::progress(todos, session.is_busy())?;
    Some(rpc::TaskProgress {
        done: done as u32,
        total: todos.len() as u32,
        step,
    })
}

pub fn status(status: Status) -> SessionStatus {
    match status {
        Status::Idle => SessionStatus::Idle,
        Status::Working => SessionStatus::Working,
        Status::NeedsInput => SessionStatus::NeedsInput,
        Status::Error => SessionStatus::Error,
    }
}

/// What `session` waits for, if anything.
pub fn attention(session: &Session) -> Option<rpc::Attention> {
    let (kind, request_id) = waiting_for(session)?;
    let record = &session.record;
    let text = match kind {
        AttentionKind::Error => session
            .error()
            .and_then(|e| e.lines().next())
            .unwrap_or("The turn failed.")
            .to_string(),
        AttentionKind::Review => match session.pending_review().and_then(|ix| record.items.get(ix))
        {
            Some(ChatItem::ReviewFindings { findings, .. }) => format!(
                "{} to review",
                crate::text::count(findings.len(), "finding", "findings")
            ),
            _ => "Code review findings to review".into(),
        },
        _ if record.items.is_loaded() => crate::notifications::pending_request(record.items.iter()),
        _ => "Waiting for you.".into(),
    };
    Some(rpc::Attention {
        session_id: record.id.clone(),
        project_id: record.project_id.clone(),
        kind,
        request_id,
        title: record.title.clone(),
        text,
        since: record.updated_at.timestamp_millis(),
    })
}

/// A project: its folder's name, never its path.
pub fn project(project: &ProjectRecord) -> rpc::ProjectSummary {
    let folder = project
        .path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    rpc::ProjectSummary {
        id: project.id.clone(),
        name: project.name.clone(),
        folder,
        orchestrator_session_id: project.orchestrator_session_id.clone(),
    }
}

pub fn stage(stage: kanban::Stage) -> rpc::Stage {
    match stage {
        kanban::Stage::Backlog => rpc::Stage::Backlog,
        kanban::Stage::Todo => rpc::Stage::Todo,
        kanban::Stage::Planning => rpc::Stage::Planning,
        kanban::Stage::InProgress => rpc::Stage::InProgress,
        kanban::Stage::CodeReview => rpc::Stage::CodeReview,
        kanban::Stage::Merge => rpc::Stage::Merge,
        kanban::Stage::Done => rpc::Stage::Done,
    }
}

/// Girard's column for a protocol stage; none for one from a newer version.
pub fn girard_stage(stage: rpc::Stage) -> Option<kanban::Stage> {
    Some(match stage {
        rpc::Stage::Backlog => kanban::Stage::Backlog,
        rpc::Stage::Todo => kanban::Stage::Todo,
        rpc::Stage::Planning => kanban::Stage::Planning,
        rpc::Stage::InProgress => kanban::Stage::InProgress,
        rpc::Stage::CodeReview => kanban::Stage::CodeReview,
        rpc::Stage::Merge => kanban::Stage::Merge,
        rpc::Stage::Done => kanban::Stage::Done,
        rpc::Stage::Unknown => return None,
    })
}

/// Every column, in board order.
pub const STAGES: [kanban::Stage; 7] = [
    kanban::Stage::Backlog,
    kanban::Stage::Todo,
    kanban::Stage::Planning,
    kanban::Stage::InProgress,
    kanban::Stage::CodeReview,
    kanban::Stage::Merge,
    kanban::Stage::Done,
];

/// A ticket on the board. `waiting` says its session waits for the user;
/// `can_move_to` the columns a move to would be accepted now; `agent` who
/// works on it.
pub fn ticket(
    ticket: &Ticket,
    waiting: bool,
    can_move_to: Vec<kanban::Stage>,
    agent: Option<String>,
) -> rpc::TicketSummary {
    rpc::TicketSummary {
        id: ticket.id.clone(),
        project_id: ticket.project_id.clone(),
        title: ticket.title.clone(),
        stage: stage(ticket.stage),
        session_id: (!ticket.session_id.is_empty()).then(|| ticket.session_id.clone()),
        branch: (!ticket.branch.is_empty()).then(|| ticket.branch.clone()),
        flagged: waiting,
        issue: ticket.issue.as_ref().map(|i| i.number),
        pull_request: ticket.pull_request.as_ref().map(|p| p.number),
        error: ticket.error.clone(),
        can_move_to: can_move_to.into_iter().map(stage).collect(),
        agent,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Utc;
    use serde_json::json;
    use std::collections::BTreeMap;

    fn decided(decision: Decision) -> RemoteDecision {
        super::decision(decision)
    }

    #[test]
    fn user_messages_say_who_sent_them() {
        let user = |presentation| ChatItem::User {
            text: "[Girard message from someone]\nHello".into(),
            presentation,
            attachments: Vec::new(),
            at: None,
        };
        let plain = ChatItem::User {
            text: "Hello".into(),
            presentation: None,
            attachments: Vec::new(),
            at: None,
        };
        assert_eq!(
            item(&plain, false),
            RemoteItem::User {
                text: "Hello".into(),
                images: 0,
                sender: None
            }
        );
        for (presentation, sender) in [
            (
                ChatPresentation::SessionMessage {
                    from: "Planner".into(),
                },
                "Planner",
            ),
            (ChatPresentation::WakeupCall, "Wake-up call"),
            (
                ChatPresentation::AutomationRun {
                    name: "Nightly".into(),
                },
                "Nightly",
            ),
            (
                ChatPresentation::RemoteDevice {
                    device: "Jan’s iPhone".into(),
                },
                "Jan’s iPhone",
            ),
        ] {
            assert_eq!(
                item(&user(Some(presentation)), false),
                RemoteItem::User {
                    text: "Hello".into(),
                    images: 0,
                    sender: Some(sender.into())
                }
            );
        }
        assert!(matches!(
            item(&ChatItem::ImplementationRequest { text: "Go".into() }, false),
            RemoteItem::User { sender: Some(s), .. } if s == "Girard"
        ));
    }

    #[test]
    fn text_items_pass_through() {
        let assistant = ChatItem::Assistant {
            text: "Done.".into(),
            presentation: None,
        };
        assert_eq!(
            item(&assistant, false),
            RemoteItem::Assistant {
                text: "Done.".into()
            }
        );
        let thinking = ChatItem::Thinking { text: "Hmm".into() };
        assert_eq!(
            item(&thinking, true),
            RemoteItem::Thinking { text: "Hmm".into() }
        );
    }

    fn tool(result: Option<String>) -> ChatItem {
        ChatItem::Tool {
            id: "t1".into(),
            name: "Bash".into(),
            input: json!({"command": "cargo nextest run -p auth\necho done"}),
            result,
            images: Vec::new(),
            is_error: false,
            nested: false,
            edit: None,
        }
    }

    #[test]
    fn tool_output_is_cut_and_its_summary_is_one_line() {
        let long = "é".repeat(TOOL_OUTPUT_LIMIT);
        let RemoteItem::Tool {
            summary,
            output: Some(output),
            truncated,
            running,
            ..
        } = item(&tool(Some(long)), true)
        else {
            panic!("a tool");
        };
        assert_eq!(summary, "cargo nextest run -p auth");
        assert!(truncated);
        assert!(!running, "it has its result");
        assert!(output.len() <= TOOL_OUTPUT_LIMIT);
        assert!(output.chars().all(|c| c == 'é'));

        let RemoteItem::Tool {
            output, truncated, ..
        } = item(&tool(Some("ok".into())), false)
        else {
            panic!("a tool");
        };
        assert_eq!((output.as_deref(), truncated), (Some("ok"), false));
    }

    #[test]
    fn a_tool_without_a_result_runs_only_while_streaming() {
        assert!(matches!(
            item(&tool(None), true),
            RemoteItem::Tool {
                running: true,
                output: None,
                ..
            }
        ));
        assert!(matches!(
            item(&tool(None), false),
            RemoteItem::Tool { running: false, .. }
        ));
    }

    #[test]
    fn cards_keep_their_request_id_and_decision() {
        let permission = ChatItem::Permission {
            request_id: "p1".into(),
            tool_name: "Bash".into(),
            input: json!({"command": "ls"}),
            reason: Some("Lists files".into()),
            suggestions: Value::Null,
            mcp_server: None,
            decision: Decision::Allowed,
        };
        assert!(matches!(
            item(&permission, false),
            RemoteItem::Permission { request_id, summary, decision, can_always: true, .. }
                if request_id == "p1" && summary == "ls" && decision == decided(Decision::Allowed)
        ));
        let plan = ChatItem::Plan {
            request_id: "plan1".into(),
            input: json!({"plan": "# Plan\n1. Do it"}),
            decision: Decision::Pending,
        };
        assert_eq!(
            item(&plan, false),
            RemoteItem::Plan {
                request_id: "plan1".into(),
                plan: "# Plan\n1. Do it".into(),
                decision: RemoteDecision::Pending
            }
        );
        let question = ChatItem::Question {
            request_id: "q1".into(),
            input: json!({"questions": [{
                "question": "Which?", "header": "Pick", "multiSelect": true,
                "options": [{"label": "A", "description": "first"}, {"label": "B"}]
            }]}),
            answers: vec![Some("A".into())],
            decision: Decision::Allowed,
        };
        let RemoteItem::Question {
            request_id,
            questions,
            answers,
            decision,
        } = item(&question, false)
        else {
            panic!("a question");
        };
        assert_eq!(request_id, "q1");
        assert_eq!(answers, vec!["A".to_string()]);
        assert_eq!(decision, RemoteDecision::Allowed);
        assert_eq!(questions[0].header, "Pick");
        assert!(questions[0].multi_select);
        assert_eq!(questions[0].options[1].label, "B");
        let elicitation = ChatItem::Elicitation {
            request: agent_core::ElicitationRequest {
                request_id: "e1".into(),
                server: "github".into(),
                message: "Pick a repo".into(),
                url: None,
                schema: json!({"type": "object"}),
                property_order: Vec::new(),
                title: None,
            },
            content: None,
            decision: Decision::Denied,
        };
        assert!(matches!(
            item(&elicitation, false),
            RemoteItem::Elicitation { request_id, server, schema: Some(_), decision: RemoteDecision::Denied, .. }
                if request_id == "e1" && server == "github"
        ));
    }

    #[test]
    fn an_agents_requests_show_everything_the_desktop_card_does() {
        let access = AccessView::new(
            &["Kate".into(), "Konsole".into()],
            "Type a note.".into(),
            true,
            vec!["Firefox".into()],
        );
        let card = ChatItem::ComputerAccess {
            request_id: "c".into(),
            request: access.to_value(),
            decision: Decision::Pending,
        };
        let RemoteItem::ComputerAccess {
            apps,
            reason,
            whole_desktop: true,
            kept,
            decision: RemoteDecision::Pending,
            ..
        } = item(&card, false)
        else {
            panic!("a computer access card");
        };
        assert_eq!((apps[0].name.as_str(), &apps[0].warning), ("Kate", &None));
        assert_eq!(
            apps[1].warning.as_deref(),
            Some("Equivalent to shell access")
        );
        assert_eq!(
            (reason.as_str(), kept),
            ("Type a note.", vec!["Firefox".to_string()])
        );

        let mut view = McpRequestView {
            action: McpAction::Create,
            id: "linear".into(),
            name: "Linear".into(),
            kind: McpKind::Stdio,
            target: "npx -y linear".into(),
            changes: Vec::new(),
            secrets: vec!["LINEAR_API_KEY".into()],
            stored: Vec::new(),
            oauth: false,
            reason: Some("To file issues.".into()),
        };
        let shown = |view: &McpRequestView| {
            let request = view.to_value();
            item(
                &ChatItem::McpRequest {
                    request_id: "m".into(),
                    request,
                    decision: Decision::Pending,
                },
                false,
            )
        };
        assert!(matches!(
            shown(&view),
            RemoteItem::McpRequest { action: rpc::McpAction::Create, transport, target,
                secrets, desktop_only: None, .. }
                if transport == "stdio" && target == "npx -y linear"
                    && secrets == ["LINEAR_API_KEY"]
        ));
        // What takes a secret, a sign-in or more room stays on the desktop.
        view.target = "x".repeat(MCP_TEXT_LIMIT + 1);
        assert!(mcp_desktop_only(&view.to_value()).is_some());
        view.target = "npx".into();
        for action in [McpAction::Secrets, McpAction::SignIn] {
            view.action = action;
            assert!(matches!(
                shown(&view),
                RemoteItem::McpRequest {
                    desktop_only: Some(_),
                    ..
                }
            ));
        }
        let mail = json!({"graph": true, "tool": "send_mail", "area": "mail",
            "title": "Send an email", "fields": [["To", "a@example.com"]], "body": "Hi"});
        assert!(mcp_desktop_only(&mail).is_some());
        assert!(mcp_desktop_only(&json!({})).is_some());
        // One that can't be read says where to answer it.
        assert!(matches!(
            item(
                &ChatItem::ComputerAccess {
                    request_id: "c".into(),
                    request: json!({}),
                    decision: Decision::Pending,
                },
                false
            ),
            RemoteItem::Other { label } if label.starts_with("Answer on the desktop")
        ));
    }

    #[test]
    fn row_actions_are_found_by_their_ids() {
        for action in RowAction::ALL {
            assert_eq!(RowAction::from_id(action.id()), Some(action));
        }
        assert_eq!(RowAction::from_id("nope"), None);
    }

    #[test]
    fn results_notices_and_the_rest() {
        let result = ChatItem::Result {
            is_error: true,
            duration_ms: 1200,
            num_turns: 1,
            input_tokens: 0,
            output_tokens: 0,
            cached_tokens: 0,
            at: None,
            model: None,
            harness: None,
            timing: None,
            files: Vec::new(),
        };
        assert!(matches!(
            item(&result, false),
            RemoteItem::Result {
                is_error: true,
                duration_ms: Some(1200),
                ..
            }
        ));
        let notice = ChatItem::Notice {
            kind: NoticeKind::Warning,
            text: "Retrying".into(),
            action: None,
        };
        assert_eq!(
            item(&notice, false),
            RemoteItem::Notice {
                level: NoticeLevel::Warning,
                text: "Retrying".into(),
                actions: Vec::new(),
            }
        );
        let findings = ChatItem::ReviewFindings {
            reviewer: "r".into(),
            findings: Vec::new(),
            decision: Decision::Pending,
        };
        assert!(matches!(item(&findings, false), RemoteItem::Other { .. }));
        let summary = ChatItem::TicketSummary {
            usage: BTreeMap::new(),
            started_at: Utc::now(),
            finished_at: Utc::now(),
        };
        assert!(matches!(item(&summary, false), RemoteItem::Other { .. }));
        let setup = ChatItem::WorktreeSetup {
            status: SetupStatus::Failed,
            command: "npm ci".into(),
            output: String::new(),
            exit: Some(1),
            started_at: Utc::now(),
            finished_at: None,
        };
        assert!(matches!(
            item(&setup, false),
            RemoteItem::Notice {
                level: NoticeLevel::Error,
                ..
            }
        ));
        let container = ChatItem::ContainerPrep {
            status: SetupStatus::Running,
            sandbox: "dev".into(),
            phase: crate::store::ContainerPhase::Building,
            output: String::new(),
            error: None,
            started_at: Utc::now(),
            finished_at: None,
        };
        assert!(matches!(item(&container, false), RemoteItem::Other { .. }));
    }

    #[test]
    fn a_project_is_its_folder_name_never_its_path() {
        let mut record = ProjectRecord::new("Girard".into(), "/home/jan/Repos/girard".into());
        record.id = "p".into();
        let summary = project(&record);
        assert_eq!(summary.folder, "girard");
        assert!(!serde_json::to_string(&summary).unwrap().contains('/'));
    }

    #[test]
    fn stages_round_trip() {
        for stage in STAGES {
            assert_eq!(girard_stage(super::stage(stage)), Some(stage));
        }
        assert_eq!(girard_stage(rpc::Stage::Unknown), None);
    }
}
