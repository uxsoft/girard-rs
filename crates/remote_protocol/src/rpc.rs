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
//! the app can change without breaking phones. Minor versions only add:
//! fields, which readers ignore; message types, replies, events and enum
//! values, which decode as `Unknown`; and methods. A host that can't decode
//! a request, such as a newer method, still answers it by id
//! ([`ControllerMessage::decode`]), with [`ErrorCode::Unsupported`].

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
    /// Listing and subscribing, and managing its own push token
    /// (`device.set_push`) and name (`device.rename`), which change nothing
    /// on the host but how it reaches and shows this device.
    View,
    /// A role from a newer version: treat it as [`Role::View`].
    #[serde(other)]
    Unknown,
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
    /// A message type from a newer version; ignore it.
    #[serde(other)]
    Unknown,
}

impl ControllerMessage {
    /// Decodes a controller message. When it is a request the host can't
    /// decode, the error still carries its id, so the host can answer it
    /// rather than leave the controller waiting.
    pub fn decode(json: &[u8]) -> Result<Self, Undecodable> {
        serde_json::from_slice(json).map_err(|error| {
            let request = serde_json::from_slice::<Value>(json)
                .ok()
                .filter(|v| v["type"] == "request");
            let method = request.as_ref().and_then(|v| v["method"].as_str());
            Undecodable {
                request_id: request.as_ref().and_then(|v| v["id"].as_u64()),
                code: match method {
                    Some(m) if !Call::METHODS.contains(&m) => ErrorCode::Unsupported,
                    _ => ErrorCode::Invalid,
                },
                message: error.to_string(),
            }
        })
    }
}

/// A controller message [`ControllerMessage::decode`] couldn't read.
#[derive(Clone, Debug, PartialEq)]
pub struct Undecodable {
    /// Its id, when it is a request with one.
    pub request_id: Option<u64>,
    /// [`ErrorCode::Unsupported`] for a method this version doesn't know,
    /// [`ErrorCode::Invalid`] otherwise.
    pub code: ErrorCode,
    pub message: String,
}

impl Undecodable {
    /// The response to send, when the message was a request.
    pub fn response(&self) -> Option<Response> {
        self.request_id
            .map(|id| Response::error(id, self.code, self.message.clone()))
    }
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
    /// A message type from a newer version; ignore it.
    #[serde(other)]
    Unknown,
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
    /// Since 1.4 it may carry pictures for the model to see.
    #[serde(rename = "session.send")]
    SessionSend {
        session_id: String,
        text: String,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        images: Vec<ImageUpload>,
    },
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
    /// Sets or clears (`null`) this device's APNs token. Since 1.2,
    /// `finished` also asks for a push when a turn finishes; off when
    /// absent.
    #[serde(rename = "device.set_push")]
    DeviceSetPush {
        #[serde(default)]
        apns_token: Option<String>,
        #[serde(default)]
        finished: bool,
    },
    /// Renames this device on the host, as its settings show it. Since 1.3.
    #[serde(rename = "device.rename")]
    DeviceRename { name: String },
    /// Adds a ticket to the Backlog or To Do. Since 1.4.
    #[serde(rename = "ticket.create")]
    TicketCreate {
        project_id: String,
        title: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        description: Option<String>,
        /// [`Stage::Backlog`] or [`Stage::Todo`].
        stage: Stage,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        images: Vec<ImageUpload>,
        /// Who works on it; the host's own default without it. Since 1.7.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        setup: Option<Box<TicketSetup>>,
    },
    /// A ticket's description and attachments. Since 1.4.
    #[serde(rename = "ticket.get")]
    TicketGet { ticket_id: String },
    /// One of a ticket's pictures, by name. Since 1.4.
    #[serde(rename = "ticket.attachment")]
    TicketAttachment { ticket_id: String, name: String },
    /// Changes a ticket that hasn't started. Since 1.4.
    #[serde(rename = "ticket.edit")]
    TicketEdit {
        ticket_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        title: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        description: Option<String>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        add_images: Vec<ImageUpload>,
        /// Names of attachments to take off.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        remove: Vec<String>,
        /// Who works on it. Since 1.7.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        setup: Option<Box<TicketSetup>>,
    },
    /// Deletes a ticket with its session, worktree and branch, as the
    /// desktop's Delete does. Answered once it is gone. Since 1.4.
    #[serde(rename = "ticket.delete")]
    TicketDelete { ticket_id: String },
    /// The models and modes a session can switch to. Since 1.4.
    #[serde(rename = "session.options")]
    SessionOptions { session_id: String },
    /// Switches a session's model or mode. Since 1.4.
    #[serde(rename = "session.configure")]
    SessionConfigure {
        session_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        model: Option<ModelRef>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        mode: Option<String>,
    },
    /// Presses one of a row's buttons ([`ItemAction`]), checked again
    /// before it acts. Since 1.6.
    #[serde(rename = "item.act")]
    ItemAct {
        session_id: String,
        /// The row, as in [`ItemUpsert`].
        ix: u32,
        /// The [`ItemAction::id`].
        action: String,
    },
    /// What a new project can be created with, and the ones being created.
    /// Since 1.6.
    #[serde(rename = "project.options")]
    ProjectOptions,
    /// The repositories a GitHub account sees, last pushed first. Since 1.6.
    #[serde(rename = "github.repos")]
    GithubRepos {
        /// One of [`ProjectOptions::accounts`].
        account: String,
        /// Only those whose name or description contains it.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        query: Option<String>,
    },
    /// Creates a project in the host's projects folder. Answered at once
    /// with a [`ProjectJob`]; [`Event::ProjectJob`] follows it. Since 1.6.
    #[serde(rename = "project.create")]
    ProjectCreate {
        name: String,
        /// Its GitHub repository; without it the project stays on the host.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        github: Option<NewRepo>,
    },
    /// Clones a GitHub repository as a project, like
    /// [`Call::ProjectCreate`]. Since 1.6.
    #[serde(rename = "project.clone")]
    ProjectClone {
        /// One of [`ProjectOptions::accounts`].
        account: String,
        /// `owner/name`.
        repo: String,
    },
    /// Stops a running [`ProjectJob`] and removes what it made. Since 1.6.
    #[serde(rename = "project.cancel")]
    ProjectCancel { job_id: String },
    /// The files changed in a session's checkout: a ticket's since its
    /// branch left the merge target, otherwise the uncommitted ones.
    /// Since 1.7.
    #[serde(rename = "session.changes")]
    SessionChanges { session_id: String },
    /// The lines changed in one of [`Reply::Changes`]' files. Since 1.7.
    #[serde(rename = "session.diff")]
    SessionDiff {
        session_id: String,
        path: String,
        /// Up to 2,000 lines rather than the first ones.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        all: bool,
    },
    /// The lines an edit's row changes: a tool call, or the permission it
    /// asks for. Since 1.7.
    #[serde(rename = "item.diff")]
    ItemDiff {
        session_id: String,
        /// The row, as in [`ItemUpsert`].
        ix: u32,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        all: bool,
    },
    /// The agent's task list. Since 1.7.
    #[serde(rename = "session.tasks")]
    SessionTasks { session_id: String },
    /// Whether autopilot moves a board's tickets, and what it is doing.
    /// Since 1.7.
    #[serde(rename = "board.get")]
    BoardGet { project_id: String },
    /// Switches a board between Manual and Autopilot. Since 1.7.
    #[serde(rename = "board.set_autopilot")]
    BoardSetAutopilot { project_id: String, on: bool },
    /// Who can work on a project's tickets. Since 1.7.
    #[serde(rename = "ticket.options")]
    TicketOptions {
        project_id: String,
        /// The ticket whose setup to start from, rather than a new one's.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        ticket_id: Option<String>,
    },
    /// A folder of a session's checkout, without what Git ignores. Since 1.8.
    #[serde(rename = "files.list")]
    FilesList {
        session_id: String,
        /// Relative to the checkout; empty for the checkout itself.
        #[serde(default, skip_serializing_if = "String::is_empty")]
        path: String,
    },
    /// The files of a session's checkout whose path matches, best first.
    /// Since 1.8.
    #[serde(rename = "files.find")]
    FilesFind { session_id: String, query: String },
    /// One of those files, as [`Reply::File`] named by its path in the
    /// checkout. `path` may be the end of one, as agents write them.
    /// Since 1.8.
    #[serde(rename = "file.read")]
    FileRead {
        session_id: String,
        path: String,
        /// Only the file at that very path, as a page's own files are named.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        exact: bool,
    },
    /// The local servers a session's processes run. Since 1.8.
    #[serde(rename = "servers.list")]
    ServersList { session_id: String },
    /// Connects to a port on the host itself. Since 1.8.
    #[serde(rename = "tunnel.open")]
    TunnelOpen { session_id: String, port: u16 },
    /// Bytes for the server, answered once it took them. Since 1.8.
    #[serde(rename = "tunnel.write")]
    TunnelWrite {
        id: u32,
        #[serde(with = "b64_serde")]
        #[schemars(with = "String")]
        data: Vec<u8>,
    },
    /// The device handled this many more bytes of [`Event::TunnelData`]:
    /// the host stops at [`TUNNEL_WINDOW`] unacknowledged. Since 1.8.
    #[serde(rename = "tunnel.ack")]
    TunnelAck { id: u32, bytes: u32 },
    #[serde(rename = "tunnel.close")]
    TunnelClose { id: u32 },
}

/// Most bytes of a tunnel under way to a device. Since 1.8.
pub const TUNNEL_WINDOW: usize = 256 * 1024;
/// Most bytes in one `tunnel.write` or [`Event::TunnelData`]. Since 1.8.
pub const TUNNEL_CHUNK: usize = 32 * 1024;

impl Call {
    /// Every method this version knows, as sent in `method`.
    pub const METHODS: &[&str] = &[
        "ping",
        "projects.list",
        "sessions.list",
        "attention.list",
        "session.subscribe",
        "session.unsubscribe",
        "session.send",
        "session.stop",
        "card.respond",
        "tickets.list",
        "ticket.move",
        "device.set_push",
        "device.rename",
        "ticket.create",
        "ticket.get",
        "ticket.attachment",
        "ticket.edit",
        "ticket.delete",
        "session.options",
        "session.configure",
        "item.act",
        "project.options",
        "github.repos",
        "project.create",
        "project.clone",
        "project.cancel",
        "session.changes",
        "session.diff",
        "item.diff",
        "session.tasks",
        "board.get",
        "board.set_autopilot",
        "ticket.options",
        "files.list",
        "files.find",
        "file.read",
        "servers.list",
        "tunnel.open",
        "tunnel.write",
        "tunnel.ack",
        "tunnel.close",
    ];

    /// Whether a [`Role::View`] device may make this call: reads, and
    /// `device.set_push` and `device.rename`, which only concern the device
    /// itself. `project.options` and `github.repos` read too, but the
    /// user's GitHub accounts, which only creating a project needs. Local
    /// servers are left out: a page there can change things.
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
                | Self::TicketGet { .. }
                | Self::TicketAttachment { .. }
                | Self::SessionOptions { .. }
                | Self::SessionChanges { .. }
                | Self::SessionDiff { .. }
                | Self::ItemDiff { .. }
                | Self::SessionTasks { .. }
                | Self::BoardGet { .. }
                | Self::FilesList { .. }
                | Self::FilesFind { .. }
                | Self::FileRead { .. }
                | Self::DeviceSetPush { .. }
                | Self::DeviceRename { .. }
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
    Projects {
        projects: Vec<ProjectSummary>,
    },
    Sessions {
        sessions: Vec<SessionSummary>,
    },
    Attention {
        items: Vec<Attention>,
    },
    Snapshot(Snapshot),
    Tickets {
        tickets: Vec<TicketSummary>,
    },
    /// The ticket `ticket.create` or `ticket.edit` saved. Since 1.4.
    Ticket {
        ticket: TicketSummary,
        /// Why a ticket asked for To Do stayed in the Backlog.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        notice: Option<String>,
    },
    TicketDetail(TicketDetail),
    /// A file's contents.
    File {
        name: String,
        mime: String,
        #[serde(with = "b64_serde")]
        #[schemars(with = "String")]
        data: Vec<u8>,
    },
    SessionOptions(SessionOptions),
    /// The answer to `project.options`. Since 1.6.
    ProjectOptions(ProjectOptions),
    /// The answer to `github.repos`. Since 1.6.
    Repos {
        repos: Vec<RepoSummary>,
        /// Whether more match than were sent.
        #[serde(default)]
        more: bool,
    },
    /// The job `project.create` or `project.clone` started. Since 1.6.
    ProjectJob {
        job: ProjectJob,
    },
    /// The answer to `session.changes`. Since 1.7.
    Changes(Changes),
    /// The answer to `session.diff` and `item.diff`. Since 1.7.
    Diffs {
        files: Vec<FileDiff>,
    },
    /// The answer to `session.tasks`. Since 1.7.
    Tasks {
        tasks: Vec<AgentTask>,
    },
    /// The answer to `board.get` and `board.set_autopilot`. Since 1.7.
    Board {
        board: Box<Board>,
    },
    /// The answer to `ticket.options`. Since 1.7.
    TicketOptions(TicketOptions),
    /// The answer to `files.list` and `files.find`. Since 1.8.
    Files {
        entries: Vec<FileEntry>,
        /// Whether there are more than were sent.
        #[serde(default)]
        more: bool,
    },
    /// The answer to `servers.list`. Since 1.8.
    Servers {
        servers: Vec<LocalServer>,
    },
    /// The answer to `tunnel.open`. Since 1.8.
    Tunnel {
        id: u32,
    },
    /// A reply from a newer version; the request succeeded.
    #[serde(other)]
    Unknown,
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
    /// The host doesn't know the method: it runs an older version.
    Unsupported,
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
        /// How many items the transcript has now (since 1.1). Items from
        /// this index on are gone, as when the conversation was rewound:
        /// drop them.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        total: Option<u32>,
    },
    AttentionChanged {
        items: Vec<Attention>,
    },
    TicketChanged {
        ticket: TicketSummary,
    },
    /// A project being created got further, or ended. Since 1.6.
    ProjectJob {
        job: ProjectJob,
    },
    /// A board's autopilot was switched, or got further. Since 1.7.
    BoardChanged {
        project_id: String,
        board: Box<Board>,
    },
    /// Bytes from the server behind a tunnel, for the device that opened
    /// it. Since 1.8.
    TunnelData {
        id: u32,
        #[serde(with = "b64_serde")]
        #[schemars(with = "String")]
        data: Vec<u8>,
    },
    /// The server hung up. Since 1.8.
    TunnelClosed {
        id: u32,
    },
    #[serde(other)]
    Unknown,
}

/// A file or folder of a session's checkout.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct FileEntry {
    pub name: String,
    /// Relative to the checkout.
    pub path: String,
    #[serde(default)]
    pub dir: bool,
    /// How the file changed on its branch, or since the last commit.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<FileStatus>,
    /// How many changed files a folder holds.
    #[serde(default)]
    pub changed: u32,
}

/// A program listening on a port of the host.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct LocalServer {
    pub port: u16,
    /// The program's name.
    pub process: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ProjectSummary {
    pub id: String,
    pub name: String,
    /// The folder's name, not its path.
    pub folder: String,
    /// The project's Orchestrator chat (since 1.4).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub orchestrator_session_id: Option<String>,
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
    /// The permission mode's id (since 1.4).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ticket_id: Option<String>,
    /// Unix milliseconds.
    pub updated_at: i64,
    /// What it waits for, when it does.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attention: Option<AttentionKind>,
    /// How far the agent is through its task list, while it has one to
    /// show. Since 1.7.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tasks: Option<TaskProgress>,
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
    /// A column from a newer version.
    #[serde(other)]
    Unknown,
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
    /// Who works on it, or will: an agent's name, or a model's. Since 1.7.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<String>,
}

/// How far an agent is through its task list.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct TaskProgress {
    pub done: u32,
    pub total: u32,
    /// The task it is on.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub step: Option<String>,
}

/// One item of an agent's task list.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct AgentTask {
    pub text: String,
    /// Its label while in progress, such as "Running the tests".
    pub active: String,
    pub status: TaskStatus,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum TaskStatus {
    Pending,
    InProgress,
    Completed,
    #[serde(other)]
    Unknown,
}

/// The files changed in a session's checkout.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Changes {
    /// The branch a ticket's changes are compared with; without it they are
    /// the uncommitted ones.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<String>,
    pub files: Vec<ChangedFile>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ChangedFile {
    /// Relative to the checkout.
    pub path: String,
    /// Its path before a rename.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub old_path: Option<String>,
    pub status: FileStatus,
    pub added: u32,
    pub removed: u32,
    #[serde(default)]
    pub binary: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum FileStatus {
    Added,
    Modified,
    Deleted,
    Renamed,
    #[serde(other)]
    Unknown,
}

/// The lines changed in a file.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct FileDiff {
    pub file: ChangedFile,
    pub hunks: Vec<DiffHunk>,
    /// Lines left out of `hunks`.
    #[serde(default)]
    pub hidden: u32,
    /// Why there are no lines, such as a file too large to read.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct DiffHunk {
    /// `@@ -1,2 +1,3 @@ fn main()`; empty when the place isn't known.
    pub header: String,
    pub lines: Vec<DiffLine>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct DiffLine {
    pub kind: LineKind,
    /// Its number before the change.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub old: Option<u32>,
    /// Its number after it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub new: Option<u32>,
    pub text: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum LineKind {
    Context,
    Added,
    Removed,
    /// A remark about the lines, such as a missing newline at the end.
    Note,
    #[serde(other)]
    Unknown,
}

/// A board's autopilot.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Board {
    pub autopilot: bool,
    /// The ticket it works on.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub current: Option<AutopilotTicket>,
    /// The To Do tickets it starts next, in order.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub queue: Vec<String>,
    /// Why it switched itself off.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub paused: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct AutopilotTicket {
    pub ticket_id: String,
    pub title: String,
    pub step: AutopilotStep,
    /// It needs the user before it goes on.
    #[serde(default)]
    pub waiting: bool,
    /// When it reached each step so far, in order.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub reached: Vec<StepReached>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct StepReached {
    pub step: AutopilotStep,
    /// Unix milliseconds.
    pub at: i64,
}

/// The steps autopilot takes a ticket through, in order.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum AutopilotStep {
    Plan,
    Implement,
    Review,
    Fix,
    Merge,
    #[serde(other)]
    Unknown,
}

/// Who works on a ticket: an agent, or a harness and model.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct TicketSetup {
    /// An [`AgentOption::id`]. It sets the harness and model, so those are
    /// ignored with it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<String>,
    /// A [`HarnessOption::id`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub harness: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<ModelRef>,
    /// The mode it works in once its plan is approved.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode: Option<String>,
}

/// The answer to `ticket.options`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct TicketOptions {
    pub agents: Vec<AgentOption>,
    pub harnesses: Vec<HarnessOption>,
    /// The ticket's setup, or what a new ticket gets.
    pub setup: TicketSetup,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct AgentOption {
    pub id: String,
    pub name: String,
    /// The [`HarnessOption::id`] it runs on, whose modes it takes.
    pub harness: String,
    /// Its model's name.
    pub model: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct HarnessOption {
    pub id: String,
    pub name: String,
    pub models: Vec<ModelOption>,
    /// The modes a ticket can work in. The host picks another when the
    /// model can't take the one chosen.
    pub modes: Vec<ModeOption>,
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
        /// The files it edits, for `item.diff`. Since 1.7.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        files: Vec<String>,
        /// The file it is about without editing it, for `file.read`.
        /// Since 1.8.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        file: Option<String>,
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
        /// The files it would edit, for `item.diff`. Since 1.7.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        files: Vec<String>,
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
        /// The form's fields in the server's order; any others come after.
        /// Since 1.6.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        property_order: Vec<String>,
        /// A heading the server gave the request. Since 1.6.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        title: Option<String>,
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
        /// The buttons it offers now, for `item.act`. Since 1.6.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        actions: Vec<ItemAction>,
    },
    /// A code review's findings, to choose and edit before they go to the
    /// ticket's agent; answered with [`Answer::Review`]. Since 1.4.
    Review {
        /// `review:<ix>`, the id `card.respond` takes.
        request_id: String,
        reviewer: String,
        findings: Vec<ReviewFinding>,
        decision: Decision,
    },
    /// An agent asking to see and control apps on the computer; answered
    /// with [`Answer::Permission`], allow or deny. Since 1.6.
    ComputerAccess {
        request_id: String,
        apps: Vec<AccessApp>,
        reason: String,
        /// The host can't keep the agent to these apps: allowing gives it
        /// the whole screen, mouse and keyboard.
        #[serde(default)]
        whole_desktop: bool,
        /// Apps the agent has already and keeps.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        kept: Vec<String>,
        decision: Decision,
    },
    /// An agent's change to the host's MCP servers; answered with
    /// [`Answer::Permission`], allow or deny. Since 1.6.
    McpRequest {
        request_id: String,
        action: McpAction,
        server_id: String,
        name: String,
        /// `stdio`, where `target` is a command the host will run, or
        /// `http`, where it is a URL.
        transport: String,
        target: String,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        changes: Vec<FieldChange>,
        /// Names of the secrets it needs, never their values. They're
        /// entered on the host.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        secrets: Vec<String>,
        /// Whether the user signs in to it, which happens on the host.
        #[serde(default)]
        oauth: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reason: Option<String>,
        /// Why only the host can allow it; it can still be denied.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        desktop_only: Option<String>,
        decision: Decision,
    },
    /// Something the protocol doesn't model yet; show its label.
    Other {
        label: String,
    },
    #[serde(other)]
    Unknown,
}

/// A button on a row, pressed with `item.act`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ItemAction {
    pub id: String,
    pub label: String,
    /// Ask before pressing it.
    #[serde(default)]
    pub destructive: bool,
}

/// An app an agent asks to control.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct AccessApp {
    pub name: String,
    /// What allowing it gives beyond the app itself.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub warning: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum McpAction {
    Create,
    Update,
    Delete,
    Secrets,
    SignIn,
    #[serde(other)]
    Unknown,
}

/// One changed field of an MCP server, as text.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct FieldChange {
    pub field: String,
    pub before: String,
    pub after: String,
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
    /// The findings as the user left them: the checked ones go to the
    /// agent with `send`; without it nothing is sent. Since 1.4.
    Review {
        findings: Vec<ReviewFinding>,
        send: bool,
    },
}

/// One code review finding.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ReviewFinding {
    pub checked: bool,
    pub text: String,
    /// `high`, `medium` or `low`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub severity: Option<String>,
}

/// A picture sent from the controller.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ImageUpload {
    /// `image/jpeg` or `image/png`.
    pub mime: String,
    #[serde(with = "b64_serde")]
    #[schemars(with = "String")]
    pub data: Vec<u8>,
}

/// The answer to `ticket.get`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct TicketDetail {
    pub ticket: TicketSummary,
    /// Markdown; what the ticket's agent is asked to do.
    pub description: String,
    pub attachments: Vec<AttachmentInfo>,
    /// Whether `ticket.edit` takes it: it hasn't started.
    pub editable: bool,
    /// Why `ticket.delete` would be refused right now.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delete_block: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct AttachmentInfo {
    pub name: String,
    /// Whether `ticket.attachment` serves it.
    pub image: bool,
}

/// A model, by its provider.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ModelRef {
    pub provider: String,
    pub id: String,
}

/// The answer to `session.options`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct SessionOptions {
    pub models: Vec<ModelOption>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<ModelRef>,
    pub modes: Vec<ModeOption>,
    pub mode: String,
    /// Why the model can't change here, such as an agent preset setting it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_locked: Option<String>,
    /// Why the mode can't change here, such as a ticket planning.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode_locked: Option<String>,
    /// The modes a plan card can be approved in, most autonomous first.
    /// Since 1.5.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub approve_modes: Vec<ModeOption>,
    /// The one of `approve_modes` to offer first: a ticket's execution
    /// mode while it plans. Since 1.5.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub approve_mode: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ModelOption {
    pub provider: String,
    pub provider_name: String,
    pub id: String,
    pub name: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ModeOption {
    pub id: String,
    pub label: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub description: String,
}

/// The answer to `project.options`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ProjectOptions {
    /// The name of the folder new projects go to, never its path.
    pub folder: String,
    /// Accounts to clone as.
    pub accounts: Vec<String>,
    /// Who a new repository can belong to: the accounts and their
    /// organizations.
    pub owners: Vec<RepoOwner>,
    /// The [`RepoOwner::id`] last created under.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner: Option<String>,
    /// Whether the last project got a GitHub repository.
    pub github: bool,
    /// Whether the last repository was private.
    pub private: bool,
    /// Why there are no accounts.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notice: Option<String>,
    /// Projects being created, and those that ended lately.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub jobs: Vec<ProjectJob>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct RepoOwner {
    pub id: String,
    pub label: String,
}

/// The GitHub repository a new project gets.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct NewRepo {
    /// A [`RepoOwner::id`].
    pub owner: String,
    pub private: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct RepoSummary {
    /// `owner/name`.
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    pub private: bool,
    /// Unix milliseconds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pushed_at: Option<i64>,
}

/// A project being created or cloned.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ProjectJob {
    pub id: String,
    /// The project's name.
    pub name: String,
    pub state: JobState,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum JobState {
    Running {
        /// What it is doing, such as git's last progress line.
        step: String,
    },
    Failed {
        message: String,
    },
    Done {
        project_id: String,
        /// What went wrong once the project was there.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        warning: Option<String>,
    },
    #[serde(other)]
    Unknown,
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
                images: Vec::new(),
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
        let toast: HostMessage = serde_json::from_str(r#"{"type":"toast","text":"hi"}"#).unwrap();
        assert_eq!(toast, HostMessage::Unknown);
        let usage: HostMessage =
            serde_json::from_str(r#"{"type":"response","id":3,"ok":{"kind":"usage","tokens":9}}"#)
                .unwrap();
        assert!(matches!(
            usage,
            HostMessage::Response(Response {
                id: 3,
                ok: Some(Reply::Unknown),
                ..
            })
        ));
        let welcome: HostMessage = serde_json::from_str(
            r#"{"type":"welcome","protocol":{"major":1,"minor":1},"host":{"name":"h","version":"1","platform":"linux"},"role":"auditor"}"#,
        )
        .unwrap();
        assert!(matches!(
            welcome,
            HostMessage::Welcome {
                role: Role::Unknown,
                ..
            }
        ));
        let stages: Vec<Stage> = serde_json::from_str(r#"["todo","blocked"]"#).unwrap();
        assert_eq!(stages, [Stage::Todo, Stage::Unknown]);
        let code: ErrorCode = serde_json::from_str(r#""teapot""#).unwrap();
        assert_eq!(code, ErrorCode::Unknown);
        let message = ControllerMessage::decode(br#"{"type":"bye"}"#).unwrap();
        assert_eq!(message, ControllerMessage::Unknown);
    }

    #[test]
    fn undecodable_requests_are_answered_by_id() {
        let newer = ControllerMessage::decode(
            br#"{"type":"request","id":9,"method":"session.fork","params":{"session_id":"s"}}"#,
        )
        .unwrap_err();
        assert_eq!(newer.request_id, Some(9));
        assert_eq!(newer.code, ErrorCode::Unsupported);
        let response = newer.response().unwrap();
        assert_eq!(response.id, 9);
        assert_eq!(response.error.unwrap().code, ErrorCode::Unsupported);

        let bare =
            ControllerMessage::decode(br#"{"type":"request","id":4,"method":"session.fork"}"#)
                .unwrap_err();
        assert_eq!(
            (bare.request_id, bare.code),
            (Some(4), ErrorCode::Unsupported)
        );

        let bad = ControllerMessage::decode(
            br#"{"type":"request","id":5,"method":"session.send","params":{"text":1}}"#,
        )
        .unwrap_err();
        assert_eq!((bad.request_id, bad.code), (Some(5), ErrorCode::Invalid));

        let no_id =
            ControllerMessage::decode(br#"{"type":"request","method":"ping"}"#).unwrap_err();
        assert_eq!(no_id.request_id, None);
        assert!(no_id.response().is_none());
        assert!(
            ControllerMessage::decode(b"not json")
                .unwrap_err()
                .response()
                .is_none()
        );
    }

    #[test]
    fn set_push_without_finished_leaves_finished_turns_off() {
        let message = serde_json::json!({
            "type": "request", "id": 1, "method": "device.set_push",
            "params": { "apns_token": "ab" },
        });
        let Ok(ControllerMessage::Request(request)) = serde_json::from_value(message) else {
            panic!("not a request");
        };
        assert_eq!(
            request.call,
            Call::DeviceSetPush {
                apns_token: Some("ab".into()),
                finished: false
            }
        );
    }

    #[test]
    fn view_devices_may_only_read() {
        assert!(Call::AttentionList.is_read_only());
        assert!(
            Call::DeviceSetPush {
                apns_token: None,
                finished: false
            }
            .is_read_only()
        );
        assert!(
            Call::DeviceRename {
                name: "Phone".into()
            }
            .is_read_only()
        );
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
        assert!(
            Call::TicketGet {
                ticket_id: "t".into()
            }
            .is_read_only()
        );
        assert!(
            Call::SessionOptions {
                session_id: "s".into()
            }
            .is_read_only()
        );
        for write in [
            Call::TicketDelete {
                ticket_id: "t".into(),
            },
            Call::SessionConfigure {
                session_id: "s".into(),
                model: None,
                mode: Some("plan".into()),
            },
            Call::TicketCreate {
                project_id: "p".into(),
                title: "T".into(),
                description: None,
                stage: Stage::Backlog,
                images: Vec::new(),
                setup: None,
            },
            Call::BoardSetAutopilot {
                project_id: "p".into(),
                on: true,
            },
            Call::ServersList {
                session_id: "s".into(),
            },
            Call::TunnelOpen {
                session_id: "s".into(),
                port: 5173,
            },
        ] {
            assert!(!write.is_read_only(), "{write:?}");
        }
        assert!(
            Call::FileRead {
                session_id: "s".into(),
                path: "README.md".into(),
                exact: false,
            }
            .is_read_only()
        );
    }
}
