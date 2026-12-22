//! Girard's records as a paired device sees them (`remote_protocol::rpc`):
//! transcript items, sessions, what waits for the user, projects and
//! tickets. The protocol's types only grow, so a device sees a stable view
//! however Girard's own records change. Long tool output is cut, and a
//! project's folder is only ever its name, never its path.

use remote_protocol::rpc::{
    self, AttentionKind, Decision as RemoteDecision, NoticeLevel, RemoteItem, SessionKind,
    SessionStatus,
};
use serde_json::Value;

use crate::kanban::{self, Ticket};
use crate::session::{Session, Status, tool_summary};
use crate::store::{ChatItem, ChatPresentation, Decision, NoticeKind, ProjectRecord, SetupStatus};

/// Tool output beyond this many bytes is cut, and marked `truncated`.
pub const TOOL_OUTPUT_LIMIT: usize = 4096;
/// A one-line summary is at most this many characters.
const SUMMARY_LIMIT: usize = 200;

/// Transcript row `ix` as a device shows it: [`item`], with a review
/// checklist answerable by its index.
pub fn item_at(ix: usize, item: &ChatItem, streaming: bool) -> RemoteItem {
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
        ChatItem::McpRequest { .. } => RemoteItem::Other {
            label: "Answer on the desktop: a request to change MCP servers".into(),
        },
        ChatItem::ComputerAccess { .. } => RemoteItem::Other {
            label: "Answer on the desktop: a request to use the computer".into(),
        },
        ChatItem::Elicitation {
            request, decision, ..
        } => RemoteItem::Elicitation {
            request_id: request.request_id.clone(),
            server: request.server.clone(),
            message: request.message.clone(),
            url: request.url.clone(),
            schema: (!request.schema.is_null()).then(|| request.schema.clone()),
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
        ChatItem::Notice { kind, text, .. } => RemoteItem::Notice {
            level: match kind {
                NoticeKind::Info => NoticeLevel::Info,
                NoticeKind::Warning => NoticeLevel::Warning,
                NoticeKind::Error => NoticeLevel::Error,
            },
            text: text.clone(),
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
        } => setup_item("Worktree setup", *status, command),
        ChatItem::ContainerPrep {
            status, sandbox, ..
        } => setup_item("Container", *status, sandbox),
    }
}

fn setup_item(what: &str, status: SetupStatus, detail: &str) -> RemoteItem {
    match status {
        SetupStatus::Failed => RemoteItem::Notice {
            level: NoticeLevel::Error,
            text: format!("{what} failed: {}", one_line(detail)),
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
    }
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
/// `can_move_to` the columns a move to would be accepted now.
pub fn ticket(
    ticket: &Ticket,
    waiting: bool,
    can_move_to: Vec<kanban::Stage>,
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
    fn desktop_only_cards_say_so() {
        for card in [
            ChatItem::McpRequest {
                request_id: "m".into(),
                request: json!({}),
                decision: Decision::Pending,
            },
            ChatItem::ComputerAccess {
                request_id: "c".into(),
                request: json!({}),
                decision: Decision::Pending,
            },
        ] {
            assert!(matches!(
                item(&card, false),
                RemoteItem::Other { label } if label.starts_with("Answer on the desktop")
            ));
        }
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
                text: "Retrying".into()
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
