//! The messages inside a Noise session.
//!
//! Each is one JSON object, framed by `framing`. On a pairing session the
//! controller sends [`ControllerMessage::Pair`] and the host answers
//! [`HostMessage::PairAccepted`] or [`HostMessage::PairRejected`], then
//! closes; the device reconnects with a `KK` session. On a regular session
//! the controller starts with [`ControllerMessage::Hello`], the host answers
//! [`HostMessage::Welcome`], and then requests and responses flow, with
//! events for whatever the controller has subscribed to.
//!
//! These types are a stable view of Girard, not its internal records, so
//! the app can change without breaking phones. Readers must ignore unknown
//! fields, and enums with an `unknown` case must accept new values: minor
//! versions add both.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{DeviceId, b64_serde};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Version {
    pub major: u16,
    pub minor: u16,
}

/// Who is on the other end, for display and diagnostics.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct PeerInfo {
    pub name: String,
    pub version: String,
    /// `ios`, `macos`, `linux`, `windows`.
    pub platform: String,
}

/// What a paired device may do.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    /// Every v1 method.
    Full,
    /// Listing and subscribing only.
    View,
}

/// From a controller to the host.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ControllerMessage {
    Hello {
        protocol: Version,
        client: PeerInfo,
        #[serde(default)]
        capabilities: Vec<String>,
    },
    Pair(PairRequest),
    Request(Request),
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct PairRequest {
    pub protocol: Version,
    pub client: PeerInfo,
    /// Shown in the host's approval prompt and device list.
    pub device_name: String,
    /// The device's relay key, which the host adds to the relay allow-list.
    #[serde(with = "b64_serde")]
    #[schemars(with = "String")]
    pub relay_public: [u8; 32],
}

/// From the host to a controller.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum HostMessage {
    Welcome {
        protocol: Version,
        host: PeerInfo,
        role: Role,
    },
    PairAccepted {
        device_id: DeviceId,
        role: Role,
        host: PeerInfo,
        /// The key `push::seal` uses for this device.
        #[serde(with = "b64_serde")]
        #[schemars(with = "String")]
        push_key: [u8; 32],
    },
    PairRejected {
        reason: String,
    },
    Response(Response),
    Event(Event),
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Request {
    /// Chosen by the controller; echoed in the response.
    pub id: u64,
    #[serde(flatten)]
    pub call: Call,
}

/// A request's method and parameters: `{"method": "session.send", "params": {…}}`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "method", content = "params")]
pub enum Call {
    #[serde(rename = "ping")]
    Ping,
    #[serde(rename = "projects.list")]
    ProjectsList,
    #[serde(rename = "sessions.list")]
    SessionsList {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        project_id: Option<String>,
    },
    /// Everything waiting for the user, newest first.
    #[serde(rename = "attention.list")]
    AttentionList,
    /// Answers with a [`Snapshot`], then sends [`Event::Items`] and
    /// [`Event::SessionChanged`] for the session until unsubscribed.
    #[serde(rename = "session.subscribe")]
    SessionSubscribe {
        session_id: String,
        /// Only items from this index on; the latest `limit` without it.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        from_ix: Option<u32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        limit: Option<u32>,
    },
    #[serde(rename = "session.unsubscribe")]
    SessionUnsubscribe { session_id: String },
    /// Sends a message as the user; it steers a running turn or starts one.
    #[serde(rename = "session.send")]
    SessionSend { session_id: String, text: String },
    /// Like the Stop button.
    #[serde(rename = "session.stop")]
    SessionStop { session_id: String },
    /// Answers a pending card, found by its request id.
    #[serde(rename = "card.respond")]
    CardRespond {
        session_id: String,
        request_id: String,
        answer: Answer,
    },
    #[serde(rename = "tickets.list")]
    TicketsList {
        project_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        stages: Option<Vec<Stage>>,
    },
    /// Moves a ticket to another column, as dragging it would.
    #[serde(rename = "ticket.move")]
    TicketMove { ticket_id: String, stage: Stage },
    /// Sets or clears (`null`) this device's APNs token.
    #[serde(rename = "device.set_push")]
    DeviceSetPush {
        #[serde(default)]
        apns_token: Option<String>,
    },
}

impl Call {
    /// Whether a [`Role::View`] device may make this call.
    pub fn is_read_only(&self) -> bool {
        matches!(
            self,
            Self::Ping
                | Self::ProjectsList
                | Self::SessionsList { .. }
                | Self::AttentionList
                | Self::SessionSubscribe { .. }
                | Self::SessionUnsubscribe { .. }
                | Self::TicketsList { .. }
                | Self::DeviceSetPush { .. }
        )
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Response {
    pub id: u64,
    /// Exactly one of `ok` and `error` is set.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ok: Option<Reply>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<RpcError>,
}

impl Response {
    pub fn ok(id: u64, reply: Reply) -> Self {
        Self {
            id,
            ok: Some(reply),
            error: None,
        }
    }

    pub fn error(id: u64, code: ErrorCode, message: impl Into<String>) -> Self {
        Self {
            id,
            ok: None,
            error: Some(RpcError {
                code,
                message: message.into(),
            }),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Reply {
    Done,
    Pong,
    Projects { projects: Vec<ProjectSummary> },
    Sessions { sessions: Vec<SessionSummary> },
    Attention { items: Vec<Attention> },
    Snapshot(Snapshot),
    Tickets { tickets: Vec<TicketSummary> },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct RpcError {
    pub code: ErrorCode,
    pub message: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ErrorCode {
    NotFound,
    /// The device's role doesn't allow it, or remote access forbids it.
    Forbidden,
    Invalid,
    /// The state changed: the card was answered, the ticket can't move there.
    Conflict,
    /// Girard can't do it right now (the session can't start, …).
    Unavailable,
    Internal,
    #[serde(other)]
    Unknown,
}

/// Pushed by the host without a request.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum Event {
    ProjectsChanged {
        projects: Vec<ProjectSummary>,
    },
    SessionChanged {
        session: SessionSummary,
    },
    SessionRemoved {
        session_id: String,
    },
    /// New or changed items of a subscribed session. A streaming reply
    /// sends the same index again as it grows.
    Items {
        session_id: String,
        upserts: Vec<ItemUpsert>,
    },
    AttentionChanged {
        items: Vec<Attention>,
    },
    TicketChanged {
        ticket: TicketSummary,
    },
    #[serde(other)]
    Unknown,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ProjectSummary {
    pub id: String,
    pub name: String,
    /// The folder's name, not its path.
    pub folder: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct SessionSummary {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_id: Option<String>,
    pub title: String,
    pub kind: SessionKind,
    pub status: SessionStatus,
    /// `claude`, `codex`, `copilot`.
    pub harness: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ticket_id: Option<String>,
    /// Unix milliseconds.
    pub updated_at: i64,
    /// What it waits for, when it does.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attention: Option<AttentionKind>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum SessionKind {
    Chat,
    Ticket,
    Automation,
    Review,
    #[serde(other)]
    Unknown,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum SessionStatus {
    Idle,
    Working,
    NeedsInput,
    Error,
    #[serde(other)]
    Unknown,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum AttentionKind {
    Permission,
    Question,
    Plan,
    Elicitation,
    McpRequest,
    ComputerAccess,
    Review,
    /// A turn finished with an error.
    Error,
    /// A turn finished; the user may want to read it.
    Finished,
    #[serde(other)]
    Unknown,
}

/// One thing waiting for the user.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Attention {
    pub session_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_id: Option<String>,
    pub kind: AttentionKind,
    /// The card to answer with `card.respond`, when there is one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request_id: Option<String>,
    /// The session's title.
    pub title: String,
    /// A short line about what is asked.
    pub text: String,
    /// Unix milliseconds.
    pub since: i64,
}

/// A Kanban column; ids match Girard's.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Stage {
    Backlog,
    Todo,
    Planning,
    InProgress,
    CodeReview,
    Merge,
    Done,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct TicketSummary {
    pub id: String,
    pub project_id: String,
    pub title: String,
    pub stage: Stage,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
    /// Waiting for the user.
    pub flagged: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub issue: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pull_request: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// The columns `ticket.move` accepts right now.
    pub can_move_to: Vec<Stage>,
}

/// The answer to `session.subscribe`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Snapshot {
    pub session: SessionSummary,
    /// The index of `items[0]` in the transcript.
    pub first_ix: u32,
    /// How many items the transcript has.
    pub total: u32,
    pub items: Vec<RemoteItem>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ItemUpsert {
    pub ix: u32,
    pub item: RemoteItem,
}

/// A transcript entry, as a controller shows it. Long text (tool input and
/// output) is cut by the host; `truncated` says so.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum RemoteItem {
    User {
        text: String,
        #[serde(default)]
        images: u32,
        /// Who sent it when it wasn't the user at the desktop: a device's
        /// name, another session, an automation.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        sender: Option<String>,
    },
    Assistant {
        text: String,
    },
    Thinking {
        text: String,
    },
    Tool {
        id: String,
        name: String,
        /// One line, such as the command or the file path.
        summary: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        output: Option<String>,
        #[serde(default)]
        is_error: bool,
        #[serde(default)]
        running: bool,
        #[serde(default)]
        truncated: bool,
    },
    Permission {
        request_id: String,
        tool_name: String,
        summary: String,
        input: Value,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reason: Option<String>,
        /// Whether "Always allow" is offered.
        #[serde(default)]
        can_always: bool,
        decision: Decision,
    },
    Question {
        request_id: String,
        questions: Vec<Question>,
        #[serde(default)]
        answers: Vec<String>,
        decision: Decision,
    },
    Plan {
        request_id: String,
        /// Markdown.
        plan: String,
        decision: Decision,
    },
    Elicitation {
        request_id: String,
        server: String,
        message: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        url: Option<String>,
        /// The JSON schema of the requested form.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        schema: Option<Value>,
        decision: Decision,
    },
    Result {
        is_error: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        text: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        duration_ms: Option<u64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        cost_usd: Option<f64>,
    },
    Notice {
        level: NoticeLevel,
        text: String,
    },
    /// Something the protocol doesn't model yet; show its label.
    Other {
        label: String,
    },
    #[serde(other)]
    Unknown,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Question {
    pub question: String,
    #[serde(default)]
    pub header: String,
    #[serde(default)]
    pub multi_select: bool,
    pub options: Vec<QuestionOption>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct QuestionOption {
    pub label: String,
    #[serde(default)]
    pub description: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Decision {
    Pending,
    Allowed,
    AllowedAlways,
    Denied,
    Cancelled,
    #[serde(other)]
    Unknown,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum NoticeLevel {
    Info,
    Warning,
    Error,
    #[serde(other)]
    Unknown,
}

/// An answer to a card.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Answer {
    Permission {
        choice: PermissionChoice,
        /// Told to the agent with a denial.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        message: Option<String>,
    },
    /// One answer per question, in order; several labels of a multi-select
    /// question are joined with ", ".
    Questions { answers: Vec<String> },
    Plan {
        approve: bool,
        /// The permission mode to continue in when approving.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        mode: Option<String>,
        /// Sent to the agent with a rejection.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        feedback: Option<String>,
    },
    Elicitation {
        action: ElicitationAction,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        content: Option<Value>,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum PermissionChoice {
    Allow,
    AllowAlways,
    Deny,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ElicitationAction {
    Accept,
    Decline,
    Cancel,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn requests_read_as_method_and_params() {
        let request = ControllerMessage::Request(Request {
            id: 7,
            call: Call::SessionSend {
                session_id: "s".into(),
                text: "hi".into(),
            },
        });
        let json = serde_json::to_value(&request).unwrap();
        assert_eq!(
            json,
            serde_json::json!({
                "type": "request", "id": 7, "method": "session.send",
                "params": { "session_id": "s", "text": "hi" },
            })
        );
        assert_eq!(
            serde_json::from_value::<ControllerMessage>(json).unwrap(),
            request
        );
        let bare = serde_json::json!({ "type": "request", "id": 1, "method": "projects.list" });
        assert!(matches!(
            serde_json::from_value::<ControllerMessage>(bare).unwrap(),
            ControllerMessage::Request(Request {
                call: Call::ProjectsList,
                ..
            })
        ));
    }

    #[test]
    fn newer_values_decode_as_unknown() {
        let item: RemoteItem = serde_json::from_str(r#"{"kind":"hologram","x":1}"#).unwrap();
        assert_eq!(item, RemoteItem::Unknown);
        let event: HostMessage =
            serde_json::from_str(r#"{"type":"event","event":"weather"}"#).unwrap();
        assert_eq!(event, HostMessage::Event(Event::Unknown));
        let status: SessionStatus = serde_json::from_str(r#""sleeping""#).unwrap();
        assert_eq!(status, SessionStatus::Unknown);
    }

    #[test]
    fn view_devices_may_only_read() {
        assert!(Call::AttentionList.is_read_only());
        assert!(
            !Call::SessionStop {
                session_id: "s".into()
            }
            .is_read_only()
        );
        assert!(
            !Call::TicketMove {
                ticket_id: "t".into(),
                stage: Stage::Done
            }
            .is_read_only()
        );
    }
}
