import Foundation

// The messages inside a Noise session (`remote_protocol::rpc`). Each is one
// JSON object, framed by `Framing`. Minor versions only add: fields, which
// decoding ignores; message types, replies, events and enum values, which
// decode as `.unknown`; and methods.

/// The protocol version this package speaks.
public let protocolVersion = Version(major: 1, minor: 8)

public struct Version: Codable, Sendable, Equatable {
    public var major: UInt16
    public var minor: UInt16

    public init(major: UInt16, minor: UInt16) {
        self.major = major
        self.minor = minor
    }

    /// Whether a computer on this version has what came with `major.minor`.
    public func has(_ major: UInt16, _ minor: UInt16) -> Bool {
        self.major == major && self.minor >= minor
    }
}

/// Who is on the other end, for display and diagnostics.
public struct PeerInfo: Codable, Sendable, Equatable {
    public var name: String
    public var version: String
    /// `ios`, `macos`, `linux`, `windows`.
    public var platform: String

    public init(name: String, version: String, platform: String) {
        self.name = name
        self.version = version
        self.platform = platform
    }
}

/// What a paired device may do.
public enum Role: String, Codable, Sendable, Equatable {
    /// Every v1 method.
    case full
    /// Listing and subscribing, and managing its own push token.
    case view
    /// A role from a newer version: treat it as ``view`` (``effective``).
    case unknown

    public init(from decoder: Decoder) throws {
        self = Self(rawValue: try decoder.singleValueContainer().decode(String.self)) ?? .unknown
    }

    /// The role to act on: an unknown role counts as view.
    public var effective: Role { self == .full ? .full : .view }
}

// MARK: - Controller to host

/// From a controller to the host.
public enum ControllerMessage: Codable, Sendable, Equatable {
    case hello(Hello)
    case pair(PairRequest)
    case request(Request)
    /// A message type from a newer version; ignore it.
    case unknown

    public struct Hello: Codable, Sendable, Equatable {
        public var protocolVersion: Version
        public var client: PeerInfo
        public var capabilities: [String]

        public init(protocolVersion: Version, client: PeerInfo, capabilities: [String] = []) {
            self.protocolVersion = protocolVersion
            self.client = client
            self.capabilities = capabilities
        }

        enum CodingKeys: String, CodingKey {
            case protocolVersion = "protocol"
            case client, capabilities
        }

        public init(from decoder: Decoder) throws {
            let c = try decoder.container(keyedBy: CodingKeys.self)
            protocolVersion = try c.decode(Version.self, forKey: .protocolVersion)
            client = try c.decode(PeerInfo.self, forKey: .client)
            capabilities = try c.decode([String].self, forKey: .capabilities, default: [])
        }
    }

    public init(from decoder: Decoder) throws {
        switch try decoder.tag("type") {
        case "hello": self = .hello(try Hello(from: decoder))
        case "pair": self = .pair(try PairRequest(from: decoder))
        case "request": self = .request(try Request(from: decoder))
        default: self = .unknown
        }
    }

    public func encode(to encoder: Encoder) throws {
        switch self {
        case .hello(let hello):
            try hello.encode(to: encoder)
            try encoder.encodeTag("type", "hello")
        case .pair(let pair):
            try pair.encode(to: encoder)
            try encoder.encodeTag("type", "pair")
        case .request(let request):
            try request.encode(to: encoder)
            try encoder.encodeTag("type", "request")
        case .unknown:
            try encoder.encodeTag("type", "unknown")
        }
    }
}

public struct PairRequest: Codable, Sendable, Equatable {
    public var protocolVersion: Version
    public var client: PeerInfo
    /// Shown in the host's approval prompt and device list.
    public var deviceName: String
    /// The device's relay key, which the host adds to the relay allow-list.
    public var relayPublic: Data

    public init(protocolVersion: Version, client: PeerInfo, deviceName: String, relayPublic: Data) {
        self.protocolVersion = protocolVersion
        self.client = client
        self.deviceName = deviceName
        self.relayPublic = relayPublic
    }

    enum CodingKeys: String, CodingKey {
        case protocolVersion = "protocol"
        case client
        case deviceName = "device_name"
        case relayPublic = "relay_public"
    }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        protocolVersion = try c.decode(Version.self, forKey: .protocolVersion)
        client = try c.decode(PeerInfo.self, forKey: .client)
        deviceName = try c.decode(String.self, forKey: .deviceName)
        relayPublic = try c.decodeBase64(forKey: .relayPublic, length: 32)
    }

    public func encode(to encoder: Encoder) throws {
        var c = encoder.container(keyedBy: CodingKeys.self)
        try c.encode(protocolVersion, forKey: .protocolVersion)
        try c.encode(client, forKey: .client)
        try c.encode(deviceName, forKey: .deviceName)
        try c.encodeBase64(relayPublic, forKey: .relayPublic)
    }
}

/// `{"type": "request", "id": 7, "method": "session.send", "params": {…}}`.
public struct Request: Codable, Sendable, Equatable {
    /// Chosen by the controller; echoed in the response.
    public var id: UInt64
    public var call: Call

    public init(id: UInt64, call: Call) {
        self.id = id
        self.call = call
    }

    enum CodingKeys: String, CodingKey {
        case id
    }

    public init(from decoder: Decoder) throws {
        id = try decoder.container(keyedBy: CodingKeys.self).decode(UInt64.self, forKey: .id)
        call = try Call(from: decoder)
    }

    public func encode(to encoder: Encoder) throws {
        var c = encoder.container(keyedBy: CodingKeys.self)
        try c.encode(id, forKey: .id)
        try call.encode(to: encoder)
    }
}

/// A request's method and parameters.
public enum Call: Codable, Sendable, Equatable {
    case ping
    case projectsList
    case sessionsList(projectId: String?)
    /// Everything waiting for the user, newest first.
    case attentionList
    /// Answers with a ``Snapshot``, then sends `items` and `session_changed`
    /// events for the session until unsubscribed.
    case sessionSubscribe(sessionId: String, fromIx: UInt32?, limit: UInt32?)
    case sessionUnsubscribe(sessionId: String)
    /// Sends a message as the user; it steers a running turn or starts one.
    /// Since 1.4 it may carry pictures.
    case sessionSend(sessionId: String, text: String, images: [ImageUpload] = [])
    /// Like the Stop button.
    case sessionStop(sessionId: String)
    /// Answers a pending card, found by its request id.
    case cardRespond(sessionId: String, requestId: String, answer: Answer)
    case ticketsList(projectId: String, stages: [Stage]?)
    /// Moves a ticket to another column, as dragging it would.
    case ticketMove(ticketId: String, stage: Stage)
    /// Sets or clears (`nil`) this device's APNs token. Since 1.2,
    /// `finished` also asks for a push when a turn finishes.
    case deviceSetPush(apnsToken: String?, finished: Bool = false)
    /// Renames this device on the host. Since 1.3.
    case deviceRename(name: String)
    /// Adds a ticket to the Backlog or To Do. Since 1.4.
    /// `setup` says who works on it, since 1.7.
    case ticketCreate(
        projectId: String, title: String, description: String?, stage: Stage, images: [ImageUpload] = [],
        setup: TicketSetup? = nil)
    /// A ticket's description and attachments. Since 1.4.
    case ticketGet(ticketId: String)
    /// One of a ticket's pictures, by name. Since 1.4.
    case ticketAttachment(ticketId: String, name: String)
    /// Changes a ticket that hasn't started. Since 1.4.
    case ticketEdit(
        ticketId: String, title: String?, description: String?, addImages: [ImageUpload] = [], remove: [String] = [],
        setup: TicketSetup? = nil)
    /// Deletes a ticket with its session, worktree and branch. Since 1.4.
    case ticketDelete(ticketId: String)
    /// The models and modes a session can switch to. Since 1.4.
    case sessionOptions(sessionId: String)
    /// Switches a session's model or mode. Since 1.4.
    case sessionConfigure(sessionId: String, model: ModelRef?, mode: String?)
    /// Presses one of a row's buttons (``ItemAction``). Since 1.6.
    case itemAct(sessionId: String, ix: UInt32, action: String)
    /// What a new project can be created with, and the ones being created.
    /// Since 1.6.
    case projectOptions
    /// The repositories a GitHub account sees, last pushed first. Since 1.6.
    case githubRepos(account: String, query: String?)
    /// Creates a project; without `github` it stays on the computer.
    /// Answered at once with a ``ProjectJob``. Since 1.6.
    case projectCreate(name: String, github: NewRepo?)
    /// Clones a GitHub repository, `owner/name`, as a project. Since 1.6.
    case projectClone(account: String, repo: String)
    /// Stops a running ``ProjectJob``. Since 1.6.
    case projectCancel(jobId: String)
    /// The files changed in a session's checkout: a ticket's since its
    /// branch left the merge target, otherwise the uncommitted ones.
    /// Since 1.7.
    case sessionChanges(sessionId: String)
    /// The lines changed in one of those files: the first ones, or with
    /// `all` up to 2,000. Since 1.7.
    case sessionDiff(sessionId: String, path: String, all: Bool = false)
    /// The lines an edit's row changes. Since 1.7.
    case itemDiff(sessionId: String, ix: UInt32, all: Bool = false)
    /// The agent's task list. Since 1.7.
    case sessionTasks(sessionId: String)
    /// What a board's autopilot is doing. Since 1.7.
    case boardGet(projectId: String)
    /// Switches a board between Manual and Autopilot. Since 1.7.
    case boardSetAutopilot(projectId: String, on: Bool)
    /// Who can work on a project's tickets. Since 1.7.
    case ticketOptions(projectId: String, ticketId: String?)
    /// A folder of a session's checkout, `""` for the checkout itself,
    /// without what Git ignores. Since 1.8.
    case filesList(sessionId: String, path: String)
    /// The checkout's files whose path matches, best first. Since 1.8.
    case filesFind(sessionId: String, query: String)
    /// One of those files, as ``Reply/file(name:mime:data:)`` named by its
    /// path in the checkout. `path` may be the end of one, unless `exact`.
    /// Since 1.8.
    case fileRead(sessionId: String, path: String, exact: Bool = false)
    /// The local servers a session's processes run. Since 1.8.
    case serversList(sessionId: String)
    /// Connects to a port on the computer itself. Since 1.8.
    case tunnelOpen(sessionId: String, port: UInt16)
    /// Bytes for the server, answered once it took them. Since 1.8.
    case tunnelWrite(id: UInt32, data: Data)
    /// This many more bytes of ``Event/tunnelData(id:data:)`` were handled.
    /// Since 1.8.
    case tunnelAck(id: UInt32, bytes: UInt32)
    case tunnelClose(id: UInt32)
    /// A method this version doesn't know. Only decoding makes it.
    case unknown(method: String)

    /// Every method this version knows, as sent in `method`.
    public static let methods = [
        "ping", "projects.list", "sessions.list", "attention.list", "session.subscribe",
        "session.unsubscribe", "session.send", "session.stop", "card.respond", "tickets.list",
        "ticket.move", "device.set_push", "device.rename", "ticket.create", "ticket.get", "ticket.attachment",
        "ticket.edit", "ticket.delete", "session.options", "session.configure",
        "item.act", "project.options", "github.repos", "project.create", "project.clone", "project.cancel",
        "session.changes", "session.diff", "item.diff", "session.tasks", "board.get", "board.set_autopilot",
        "ticket.options", "files.list", "files.find", "file.read", "servers.list", "tunnel.open", "tunnel.write",
        "tunnel.ack", "tunnel.close",
    ]

    public var method: String {
        switch self {
        case .ping: "ping"
        case .projectsList: "projects.list"
        case .sessionsList: "sessions.list"
        case .attentionList: "attention.list"
        case .sessionSubscribe: "session.subscribe"
        case .sessionUnsubscribe: "session.unsubscribe"
        case .sessionSend: "session.send"
        case .sessionStop: "session.stop"
        case .cardRespond: "card.respond"
        case .ticketsList: "tickets.list"
        case .ticketMove: "ticket.move"
        case .deviceSetPush: "device.set_push"
        case .deviceRename: "device.rename"
        case .ticketCreate: "ticket.create"
        case .ticketGet: "ticket.get"
        case .ticketAttachment: "ticket.attachment"
        case .ticketEdit: "ticket.edit"
        case .ticketDelete: "ticket.delete"
        case .sessionOptions: "session.options"
        case .sessionConfigure: "session.configure"
        case .itemAct: "item.act"
        case .projectOptions: "project.options"
        case .githubRepos: "github.repos"
        case .projectCreate: "project.create"
        case .projectClone: "project.clone"
        case .projectCancel: "project.cancel"
        case .sessionChanges: "session.changes"
        case .sessionDiff: "session.diff"
        case .itemDiff: "item.diff"
        case .sessionTasks: "session.tasks"
        case .boardGet: "board.get"
        case .boardSetAutopilot: "board.set_autopilot"
        case .ticketOptions: "ticket.options"
        case .filesList: "files.list"
        case .filesFind: "files.find"
        case .fileRead: "file.read"
        case .serversList: "servers.list"
        case .tunnelOpen: "tunnel.open"
        case .tunnelWrite: "tunnel.write"
        case .tunnelAck: "tunnel.ack"
        case .tunnelClose: "tunnel.close"
        case .unknown(let method): method
        }
    }

    /// Whether a view-only device may make this call.
    public var isReadOnly: Bool {
        switch self {
        case .ping, .projectsList, .sessionsList, .attentionList, .sessionSubscribe, .sessionUnsubscribe,
            .ticketsList, .deviceSetPush, .deviceRename, .ticketGet, .ticketAttachment, .sessionOptions,
            .sessionChanges, .sessionDiff, .itemDiff, .sessionTasks, .boardGet, .filesList, .filesFind, .fileRead:
            true
        case .sessionSend, .sessionStop, .cardRespond, .ticketMove, .ticketCreate, .ticketEdit, .ticketDelete,
            .sessionConfigure, .itemAct, .projectOptions, .githubRepos, .projectCreate, .projectClone, .projectCancel,
            .boardSetAutopilot, .ticketOptions, .serversList, .tunnelOpen, .tunnelWrite, .tunnelAck, .tunnelClose,
            .unknown:
            false
        }
    }

    enum CodingKeys: String, CodingKey {
        case method, params
    }

    enum Params: String, CodingKey {
        case projectId = "project_id"
        case sessionId = "session_id"
        case fromIx = "from_ix"
        case limit, text
        case requestId = "request_id"
        case answer, stages
        case ticketId = "ticket_id"
        case stage
        case apnsToken = "apns_token"
        case finished, name
        case images, title, description
        case addImages = "add_images"
        case remove, model, mode
        case ix, action, account, query, github, repo
        case jobId = "job_id"
        case path, all, on, setup
        case id, port, data, bytes, exact
    }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        let method = try c.decode(String.self, forKey: .method)
        let unit: [String: Call] = [
            "ping": .ping, "projects.list": .projectsList, "attention.list": .attentionList,
            "project.options": .projectOptions,
        ]
        if let call = unit[method] {
            self = call
            return
        }
        guard Self.methods.contains(method) else {
            self = .unknown(method: method)
            return
        }
        let p = try c.nestedContainer(keyedBy: Params.self, forKey: .params)
        switch method {
        case "sessions.list":
            self = .sessionsList(projectId: try p.decodeIfPresent(String.self, forKey: .projectId))
        case "session.subscribe":
            self = .sessionSubscribe(
                sessionId: try p.decode(String.self, forKey: .sessionId),
                fromIx: try p.decodeIfPresent(UInt32.self, forKey: .fromIx),
                limit: try p.decodeIfPresent(UInt32.self, forKey: .limit))
        case "session.unsubscribe":
            self = .sessionUnsubscribe(sessionId: try p.decode(String.self, forKey: .sessionId))
        case "session.send":
            self = .sessionSend(
                sessionId: try p.decode(String.self, forKey: .sessionId),
                text: try p.decode(String.self, forKey: .text),
                images: try p.decode([ImageUpload].self, forKey: .images, default: []))
        case "session.stop":
            self = .sessionStop(sessionId: try p.decode(String.self, forKey: .sessionId))
        case "card.respond":
            self = .cardRespond(
                sessionId: try p.decode(String.self, forKey: .sessionId),
                requestId: try p.decode(String.self, forKey: .requestId),
                answer: try p.decode(Answer.self, forKey: .answer))
        case "tickets.list":
            self = .ticketsList(
                projectId: try p.decode(String.self, forKey: .projectId),
                stages: try p.decodeIfPresent([Stage].self, forKey: .stages))
        case "ticket.move":
            self = .ticketMove(
                ticketId: try p.decode(String.self, forKey: .ticketId),
                stage: try p.decode(Stage.self, forKey: .stage))
        case "device.rename":
            self = .deviceRename(name: try p.decode(String.self, forKey: .name))
        case "ticket.create":
            self = .ticketCreate(
                projectId: try p.decode(String.self, forKey: .projectId),
                title: try p.decode(String.self, forKey: .title),
                description: try p.decodeIfPresent(String.self, forKey: .description),
                stage: try p.decode(Stage.self, forKey: .stage),
                images: try p.decode([ImageUpload].self, forKey: .images, default: []),
                setup: try p.decodeIfPresent(TicketSetup.self, forKey: .setup))
        case "ticket.get":
            self = .ticketGet(ticketId: try p.decode(String.self, forKey: .ticketId))
        case "ticket.attachment":
            self = .ticketAttachment(
                ticketId: try p.decode(String.self, forKey: .ticketId),
                name: try p.decode(String.self, forKey: .name))
        case "ticket.edit":
            self = .ticketEdit(
                ticketId: try p.decode(String.self, forKey: .ticketId),
                title: try p.decodeIfPresent(String.self, forKey: .title),
                description: try p.decodeIfPresent(String.self, forKey: .description),
                addImages: try p.decode([ImageUpload].self, forKey: .addImages, default: []),
                remove: try p.decode([String].self, forKey: .remove, default: []),
                setup: try p.decodeIfPresent(TicketSetup.self, forKey: .setup))
        case "ticket.delete":
            self = .ticketDelete(ticketId: try p.decode(String.self, forKey: .ticketId))
        case "session.options":
            self = .sessionOptions(sessionId: try p.decode(String.self, forKey: .sessionId))
        case "session.configure":
            self = .sessionConfigure(
                sessionId: try p.decode(String.self, forKey: .sessionId),
                model: try p.decodeIfPresent(ModelRef.self, forKey: .model),
                mode: try p.decodeIfPresent(String.self, forKey: .mode))
        case "item.act":
            self = .itemAct(
                sessionId: try p.decode(String.self, forKey: .sessionId),
                ix: try p.decode(UInt32.self, forKey: .ix),
                action: try p.decode(String.self, forKey: .action))
        case "github.repos":
            self = .githubRepos(
                account: try p.decode(String.self, forKey: .account),
                query: try p.decodeIfPresent(String.self, forKey: .query))
        case "project.create":
            self = .projectCreate(
                name: try p.decode(String.self, forKey: .name),
                github: try p.decodeIfPresent(NewRepo.self, forKey: .github))
        case "project.clone":
            self = .projectClone(
                account: try p.decode(String.self, forKey: .account),
                repo: try p.decode(String.self, forKey: .repo))
        case "project.cancel":
            self = .projectCancel(jobId: try p.decode(String.self, forKey: .jobId))
        case "session.changes":
            self = .sessionChanges(sessionId: try p.decode(String.self, forKey: .sessionId))
        case "session.diff":
            self = .sessionDiff(
                sessionId: try p.decode(String.self, forKey: .sessionId),
                path: try p.decode(String.self, forKey: .path),
                all: try p.decode(Bool.self, forKey: .all, default: false))
        case "item.diff":
            self = .itemDiff(
                sessionId: try p.decode(String.self, forKey: .sessionId),
                ix: try p.decode(UInt32.self, forKey: .ix),
                all: try p.decode(Bool.self, forKey: .all, default: false))
        case "session.tasks":
            self = .sessionTasks(sessionId: try p.decode(String.self, forKey: .sessionId))
        case "board.get":
            self = .boardGet(projectId: try p.decode(String.self, forKey: .projectId))
        case "board.set_autopilot":
            self = .boardSetAutopilot(
                projectId: try p.decode(String.self, forKey: .projectId),
                on: try p.decode(Bool.self, forKey: .on))
        case "ticket.options":
            self = .ticketOptions(
                projectId: try p.decode(String.self, forKey: .projectId),
                ticketId: try p.decodeIfPresent(String.self, forKey: .ticketId))
        case "files.list":
            self = .filesList(
                sessionId: try p.decode(String.self, forKey: .sessionId),
                path: try p.decode(String.self, forKey: .path, default: ""))
        case "files.find":
            self = .filesFind(
                sessionId: try p.decode(String.self, forKey: .sessionId),
                query: try p.decode(String.self, forKey: .query))
        case "file.read":
            self = .fileRead(
                sessionId: try p.decode(String.self, forKey: .sessionId),
                path: try p.decode(String.self, forKey: .path),
                exact: try p.decode(Bool.self, forKey: .exact, default: false))
        case "servers.list":
            self = .serversList(sessionId: try p.decode(String.self, forKey: .sessionId))
        case "tunnel.open":
            self = .tunnelOpen(
                sessionId: try p.decode(String.self, forKey: .sessionId),
                port: try p.decode(UInt16.self, forKey: .port))
        case "tunnel.write":
            self = .tunnelWrite(
                id: try p.decode(UInt32.self, forKey: .id), data: try p.decodeBase64(forKey: .data))
        case "tunnel.ack":
            self = .tunnelAck(
                id: try p.decode(UInt32.self, forKey: .id), bytes: try p.decode(UInt32.self, forKey: .bytes))
        case "tunnel.close":
            self = .tunnelClose(id: try p.decode(UInt32.self, forKey: .id))
        default:
            self = .deviceSetPush(
                apnsToken: try p.decodeIfPresent(String.self, forKey: .apnsToken),
                finished: try p.decode(Bool.self, forKey: .finished, default: false))
        }
    }

    public func encode(to encoder: Encoder) throws {
        var c = encoder.container(keyedBy: CodingKeys.self)
        try c.encode(method, forKey: .method)
        switch self {
        case .ping, .projectsList, .attentionList, .projectOptions, .unknown:
            return
        default:
            break
        }
        var p = c.nestedContainer(keyedBy: Params.self, forKey: .params)
        switch self {
        case .sessionsList(let projectId):
            try p.encodeIfPresent(projectId, forKey: .projectId)
        case .sessionSubscribe(let sessionId, let fromIx, let limit):
            try p.encode(sessionId, forKey: .sessionId)
            try p.encodeIfPresent(fromIx, forKey: .fromIx)
            try p.encodeIfPresent(limit, forKey: .limit)
        case .sessionUnsubscribe(let sessionId), .sessionStop(let sessionId), .sessionOptions(let sessionId),
            .sessionChanges(let sessionId), .sessionTasks(let sessionId), .serversList(let sessionId):
            try p.encode(sessionId, forKey: .sessionId)
        case .sessionSend(let sessionId, let text, let images):
            try p.encode(sessionId, forKey: .sessionId)
            try p.encode(text, forKey: .text)
            if !images.isEmpty { try p.encode(images, forKey: .images) }
        case .cardRespond(let sessionId, let requestId, let answer):
            try p.encode(sessionId, forKey: .sessionId)
            try p.encode(requestId, forKey: .requestId)
            try p.encode(answer, forKey: .answer)
        case .ticketsList(let projectId, let stages):
            try p.encode(projectId, forKey: .projectId)
            try p.encodeIfPresent(stages, forKey: .stages)
        case .ticketMove(let ticketId, let stage):
            try p.encode(ticketId, forKey: .ticketId)
            try p.encode(stage, forKey: .stage)
        case .deviceSetPush(let apnsToken, let finished):
            // Serde writes `null` for a cleared token, and always `finished`.
            if let apnsToken {
                try p.encode(apnsToken, forKey: .apnsToken)
            } else {
                try p.encodeNil(forKey: .apnsToken)
            }
            try p.encode(finished, forKey: .finished)
        case .deviceRename(let name):
            try p.encode(name, forKey: .name)
        case .ticketCreate(let projectId, let title, let description, let stage, let images, let setup):
            try p.encode(projectId, forKey: .projectId)
            try p.encode(title, forKey: .title)
            try p.encodeIfPresent(description, forKey: .description)
            try p.encode(stage, forKey: .stage)
            if !images.isEmpty { try p.encode(images, forKey: .images) }
            try p.encodeIfPresent(setup, forKey: .setup)
        case .ticketGet(let ticketId), .ticketDelete(let ticketId):
            try p.encode(ticketId, forKey: .ticketId)
        case .ticketAttachment(let ticketId, let name):
            try p.encode(ticketId, forKey: .ticketId)
            try p.encode(name, forKey: .name)
        case .ticketEdit(let ticketId, let title, let description, let addImages, let remove, let setup):
            try p.encode(ticketId, forKey: .ticketId)
            try p.encodeIfPresent(title, forKey: .title)
            try p.encodeIfPresent(description, forKey: .description)
            if !addImages.isEmpty { try p.encode(addImages, forKey: .addImages) }
            if !remove.isEmpty { try p.encode(remove, forKey: .remove) }
            try p.encodeIfPresent(setup, forKey: .setup)
        case .sessionConfigure(let sessionId, let model, let mode):
            try p.encode(sessionId, forKey: .sessionId)
            try p.encodeIfPresent(model, forKey: .model)
            try p.encodeIfPresent(mode, forKey: .mode)
        case .itemAct(let sessionId, let ix, let action):
            try p.encode(sessionId, forKey: .sessionId)
            try p.encode(ix, forKey: .ix)
            try p.encode(action, forKey: .action)
        case .githubRepos(let account, let query):
            try p.encode(account, forKey: .account)
            try p.encodeIfPresent(query, forKey: .query)
        case .projectCreate(let name, let github):
            try p.encode(name, forKey: .name)
            try p.encodeIfPresent(github, forKey: .github)
        case .projectClone(let account, let repo):
            try p.encode(account, forKey: .account)
            try p.encode(repo, forKey: .repo)
        case .projectCancel(let jobId):
            try p.encode(jobId, forKey: .jobId)
        case .sessionDiff(let sessionId, let path, let all):
            try p.encode(sessionId, forKey: .sessionId)
            try p.encode(path, forKey: .path)
            if all { try p.encode(all, forKey: .all) }
        case .itemDiff(let sessionId, let ix, let all):
            try p.encode(sessionId, forKey: .sessionId)
            try p.encode(ix, forKey: .ix)
            if all { try p.encode(all, forKey: .all) }
        case .boardGet(let projectId):
            try p.encode(projectId, forKey: .projectId)
        case .boardSetAutopilot(let projectId, let on):
            try p.encode(projectId, forKey: .projectId)
            try p.encode(on, forKey: .on)
        case .ticketOptions(let projectId, let ticketId):
            try p.encode(projectId, forKey: .projectId)
            try p.encodeIfPresent(ticketId, forKey: .ticketId)
        case .filesList(let sessionId, let path):
            try p.encode(sessionId, forKey: .sessionId)
            if !path.isEmpty { try p.encode(path, forKey: .path) }
        case .filesFind(let sessionId, let query):
            try p.encode(sessionId, forKey: .sessionId)
            try p.encode(query, forKey: .query)
        case .fileRead(let sessionId, let path, let exact):
            try p.encode(sessionId, forKey: .sessionId)
            try p.encode(path, forKey: .path)
            if exact { try p.encode(exact, forKey: .exact) }
        case .tunnelOpen(let sessionId, let port):
            try p.encode(sessionId, forKey: .sessionId)
            try p.encode(port, forKey: .port)
        case .tunnelWrite(let id, let data):
            try p.encode(id, forKey: .id)
            try p.encodeBase64(data, forKey: .data)
        case .tunnelAck(let id, let bytes):
            try p.encode(id, forKey: .id)
            try p.encode(bytes, forKey: .bytes)
        case .tunnelClose(let id):
            try p.encode(id, forKey: .id)
        case .ping, .projectsList, .attentionList, .projectOptions, .unknown:
            break
        }
    }
}

// MARK: - Host to controller

/// From the host to a controller.
public enum HostMessage: Codable, Sendable, Equatable {
    case welcome(Welcome)
    case pairAccepted(PairAccepted)
    case pairRejected(reason: String)
    case response(Response)
    case event(Event)
    /// A message type from a newer version; ignore it.
    case unknown

    public struct Welcome: Codable, Sendable, Equatable {
        public var protocolVersion: Version
        public var host: PeerInfo
        public var role: Role

        public init(protocolVersion: Version, host: PeerInfo, role: Role) {
            self.protocolVersion = protocolVersion
            self.host = host
            self.role = role
        }

        enum CodingKeys: String, CodingKey {
            case protocolVersion = "protocol"
            case host, role
        }
    }

    public struct PairAccepted: Codable, Sendable, Equatable {
        public var deviceId: DeviceId
        public var role: Role
        public var host: PeerInfo
        /// The key the host seals this device's pushes with.
        public var pushKey: Data

        public init(deviceId: DeviceId, role: Role, host: PeerInfo, pushKey: Data) {
            self.deviceId = deviceId
            self.role = role
            self.host = host
            self.pushKey = pushKey
        }

        enum CodingKeys: String, CodingKey {
            case deviceId = "device_id"
            case role, host
            case pushKey = "push_key"
        }

        public init(from decoder: Decoder) throws {
            let c = try decoder.container(keyedBy: CodingKeys.self)
            deviceId = try c.decode(DeviceId.self, forKey: .deviceId)
            role = try c.decode(Role.self, forKey: .role)
            host = try c.decode(PeerInfo.self, forKey: .host)
            pushKey = try c.decodeBase64(forKey: .pushKey, length: 32)
        }

        public func encode(to encoder: Encoder) throws {
            var c = encoder.container(keyedBy: CodingKeys.self)
            try c.encode(deviceId, forKey: .deviceId)
            try c.encode(role, forKey: .role)
            try c.encode(host, forKey: .host)
            try c.encodeBase64(pushKey, forKey: .pushKey)
        }
    }

    enum RejectedKeys: String, CodingKey {
        case reason
    }

    public init(from decoder: Decoder) throws {
        switch try decoder.tag("type") {
        case "welcome": self = .welcome(try Welcome(from: decoder))
        case "pair_accepted": self = .pairAccepted(try PairAccepted(from: decoder))
        case "pair_rejected":
            self = .pairRejected(
                reason: try decoder.container(keyedBy: RejectedKeys.self).decode(String.self, forKey: .reason))
        case "response": self = .response(try Response(from: decoder))
        case "event": self = .event(try Event(from: decoder))
        default: self = .unknown
        }
    }

    public func encode(to encoder: Encoder) throws {
        switch self {
        case .welcome(let welcome):
            try welcome.encode(to: encoder)
            try encoder.encodeTag("type", "welcome")
        case .pairAccepted(let accepted):
            try accepted.encode(to: encoder)
            try encoder.encodeTag("type", "pair_accepted")
        case .pairRejected(let reason):
            var c = encoder.container(keyedBy: RejectedKeys.self)
            try c.encode(reason, forKey: .reason)
            try encoder.encodeTag("type", "pair_rejected")
        case .response(let response):
            try response.encode(to: encoder)
            try encoder.encodeTag("type", "response")
        case .event(let event):
            try event.encode(to: encoder)
            try encoder.encodeTag("type", "event")
        case .unknown:
            try encoder.encodeTag("type", "unknown")
        }
    }
}

public struct Response: Codable, Sendable, Equatable {
    public var id: UInt64
    /// Exactly one of `ok` and `error` is set.
    public var ok: Reply?
    public var error: RPCError?

    public init(id: UInt64, ok: Reply? = nil, error: RPCError? = nil) {
        self.id = id
        self.ok = ok
        self.error = error
    }
}

public enum Reply: Codable, Sendable, Equatable {
    case done
    case pong
    case projects([ProjectSummary])
    case sessions([SessionSummary])
    case attention([Attention])
    case snapshot(Snapshot)
    case tickets([TicketSummary])
    /// The ticket `ticket.create` or `ticket.edit` saved; `notice` says why
    /// one asked for To Do stayed in the Backlog. Since 1.4.
    case ticket(TicketSummary, notice: String?)
    case ticketDetail(TicketDetail)
    /// A file's contents.
    case file(name: String, mime: String, data: Data)
    case sessionOptions(SessionOptions)
    /// Since 1.6.
    case projectOptions(ProjectOptions)
    /// `more` says others match too. Since 1.6.
    case repos([RepoSummary], more: Bool)
    /// The job `project.create` or `project.clone` started. Since 1.6.
    case projectJob(ProjectJob)
    /// Since 1.7.
    case changes(Changes)
    /// The answer to `session.diff` and `item.diff`. Since 1.7.
    case diffs([FileDiff])
    /// Since 1.7.
    case tasks([AgentTask])
    /// The answer to `board.get` and `board.set_autopilot`. Since 1.7.
    case board(Board)
    /// Since 1.7.
    case ticketOptions(TicketOptions)
    /// The answer to `files.list` and `files.find`. Since 1.8.
    case files([FileEntry], more: Bool)
    /// Since 1.8.
    case servers([LocalServer])
    /// The answer to `tunnel.open`. Since 1.8.
    case tunnel(id: UInt32)
    /// A reply from a newer version; the request succeeded.
    case unknown

    enum CodingKeys: String, CodingKey {
        case projects, sessions, items, tickets, ticket, notice, name, mime, data, repos, more, job
        case files, tasks, board, entries, servers, id
    }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        switch try decoder.tag("kind") {
        case "done": self = .done
        case "pong": self = .pong
        case "projects": self = .projects(try c.decode([ProjectSummary].self, forKey: .projects))
        case "sessions": self = .sessions(try c.decode([SessionSummary].self, forKey: .sessions))
        case "attention": self = .attention(try c.decode([Attention].self, forKey: .items))
        case "snapshot": self = .snapshot(try Snapshot(from: decoder))
        case "tickets": self = .tickets(try c.decode([TicketSummary].self, forKey: .tickets))
        case "ticket":
            self = .ticket(
                try c.decode(TicketSummary.self, forKey: .ticket),
                notice: try c.decodeIfPresent(String.self, forKey: .notice))
        case "ticket_detail": self = .ticketDetail(try TicketDetail(from: decoder))
        case "file":
            self = .file(
                name: try c.decode(String.self, forKey: .name),
                mime: try c.decode(String.self, forKey: .mime),
                data: try c.decodeBase64(forKey: .data))
        case "session_options": self = .sessionOptions(try SessionOptions(from: decoder))
        case "project_options": self = .projectOptions(try ProjectOptions(from: decoder))
        case "repos":
            self = .repos(
                try c.decode([RepoSummary].self, forKey: .repos),
                more: try c.decode(Bool.self, forKey: .more, default: false))
        case "project_job": self = .projectJob(try c.decode(ProjectJob.self, forKey: .job))
        case "changes": self = .changes(try Changes(from: decoder))
        case "diffs": self = .diffs(try c.decode([FileDiff].self, forKey: .files))
        case "tasks": self = .tasks(try c.decode([AgentTask].self, forKey: .tasks))
        case "board": self = .board(try c.decode(Board.self, forKey: .board))
        case "ticket_options": self = .ticketOptions(try TicketOptions(from: decoder))
        case "files":
            self = .files(
                try c.decode([FileEntry].self, forKey: .entries),
                more: try c.decode(Bool.self, forKey: .more, default: false))
        case "servers": self = .servers(try c.decode([LocalServer].self, forKey: .servers))
        case "tunnel": self = .tunnel(id: try c.decode(UInt32.self, forKey: .id))
        default: self = .unknown
        }
    }

    public func encode(to encoder: Encoder) throws {
        var c = encoder.container(keyedBy: CodingKeys.self)
        let kind: String
        switch self {
        case .done: kind = "done"
        case .pong: kind = "pong"
        case .projects(let projects):
            kind = "projects"
            try c.encode(projects, forKey: .projects)
        case .sessions(let sessions):
            kind = "sessions"
            try c.encode(sessions, forKey: .sessions)
        case .attention(let items):
            kind = "attention"
            try c.encode(items, forKey: .items)
        case .snapshot(let snapshot):
            kind = "snapshot"
            try snapshot.encode(to: encoder)
        case .tickets(let tickets):
            kind = "tickets"
            try c.encode(tickets, forKey: .tickets)
        case .ticket(let ticket, let notice):
            kind = "ticket"
            try c.encode(ticket, forKey: .ticket)
            try c.encodeIfPresent(notice, forKey: .notice)
        case .ticketDetail(let detail):
            kind = "ticket_detail"
            try detail.encode(to: encoder)
        case .file(let name, let mime, let data):
            kind = "file"
            try c.encode(name, forKey: .name)
            try c.encode(mime, forKey: .mime)
            try c.encodeBase64(data, forKey: .data)
        case .sessionOptions(let options):
            kind = "session_options"
            try options.encode(to: encoder)
        case .projectOptions(let options):
            kind = "project_options"
            try options.encode(to: encoder)
        case .repos(let repos, let more):
            kind = "repos"
            try c.encode(repos, forKey: .repos)
            try c.encode(more, forKey: .more)
        case .projectJob(let job):
            kind = "project_job"
            try c.encode(job, forKey: .job)
        case .changes(let changes):
            kind = "changes"
            try changes.encode(to: encoder)
        case .diffs(let files):
            kind = "diffs"
            try c.encode(files, forKey: .files)
        case .tasks(let tasks):
            kind = "tasks"
            try c.encode(tasks, forKey: .tasks)
        case .board(let board):
            kind = "board"
            try c.encode(board, forKey: .board)
        case .ticketOptions(let options):
            kind = "ticket_options"
            try options.encode(to: encoder)
        case .files(let entries, let more):
            kind = "files"
            try c.encode(entries, forKey: .entries)
            try c.encode(more, forKey: .more)
        case .servers(let servers):
            kind = "servers"
            try c.encode(servers, forKey: .servers)
        case .tunnel(let id):
            kind = "tunnel"
            try c.encode(id, forKey: .id)
        case .unknown: kind = "unknown"
        }
        try encoder.encodeTag("kind", kind)
    }
}

public struct RPCError: Codable, Sendable, Equatable, Error {
    public var code: ErrorCode
    public var message: String

    public init(code: ErrorCode, message: String) {
        self.code = code
        self.message = message
    }
}

public enum ErrorCode: String, Codable, Sendable, Equatable {
    case notFound = "not_found"
    /// The device's role doesn't allow it, or remote access forbids it.
    case forbidden
    case invalid
    /// The state changed: the card was answered, the ticket can't move there.
    case conflict
    /// Girard can't do it right now.
    case unavailable
    case `internal`
    /// The host doesn't know the method: it runs an older version.
    case unsupported
    case unknown

    public init(from decoder: Decoder) throws {
        self = Self(rawValue: try decoder.singleValueContainer().decode(String.self)) ?? .unknown
    }
}

/// Pushed by the host without a request.
public enum Event: Codable, Sendable, Equatable {
    case projectsChanged(projects: [ProjectSummary])
    case sessionChanged(session: SessionSummary)
    case sessionRemoved(sessionId: String)
    /// New or changed items of a subscribed session. A streaming reply sends
    /// the same index again as it grows. Items from `total` on (since 1.1)
    /// are gone, as when the conversation was rewound: drop them.
    case items(sessionId: String, upserts: [ItemUpsert], total: UInt32?)
    case attentionChanged(items: [Attention])
    case ticketChanged(ticket: TicketSummary)
    /// A project being created got further, or ended. Since 1.6.
    case projectJob(ProjectJob)
    /// A board's autopilot was switched, or got further. Since 1.7.
    case boardChanged(projectId: String, board: Board)
    /// Bytes from the server behind a tunnel this device opened. Since 1.8.
    case tunnelData(id: UInt32, data: Data)
    /// The server hung up. Since 1.8.
    case tunnelClosed(id: UInt32)
    case unknown

    enum CodingKeys: String, CodingKey {
        case projects, session
        case sessionId = "session_id"
        case upserts, total, items, ticket, job, board, id, data
        case projectId = "project_id"
    }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        switch try decoder.tag("event") {
        case "projects_changed":
            self = .projectsChanged(projects: try c.decode([ProjectSummary].self, forKey: .projects))
        case "session_changed":
            self = .sessionChanged(session: try c.decode(SessionSummary.self, forKey: .session))
        case "session_removed":
            self = .sessionRemoved(sessionId: try c.decode(String.self, forKey: .sessionId))
        case "items":
            self = .items(
                sessionId: try c.decode(String.self, forKey: .sessionId),
                upserts: try c.decode([ItemUpsert].self, forKey: .upserts),
                total: try c.decodeIfPresent(UInt32.self, forKey: .total))
        case "attention_changed":
            self = .attentionChanged(items: try c.decode([Attention].self, forKey: .items))
        case "ticket_changed":
            self = .ticketChanged(ticket: try c.decode(TicketSummary.self, forKey: .ticket))
        case "project_job":
            self = .projectJob(try c.decode(ProjectJob.self, forKey: .job))
        case "board_changed":
            self = .boardChanged(
                projectId: try c.decode(String.self, forKey: .projectId),
                board: try c.decode(Board.self, forKey: .board))
        case "tunnel_data":
            self = .tunnelData(
                id: try c.decode(UInt32.self, forKey: .id), data: try c.decodeBase64(forKey: .data))
        case "tunnel_closed":
            self = .tunnelClosed(id: try c.decode(UInt32.self, forKey: .id))
        default:
            self = .unknown
        }
    }

    public func encode(to encoder: Encoder) throws {
        var c = encoder.container(keyedBy: CodingKeys.self)
        let event: String
        switch self {
        case .projectsChanged(let projects):
            event = "projects_changed"
            try c.encode(projects, forKey: .projects)
        case .sessionChanged(let session):
            event = "session_changed"
            try c.encode(session, forKey: .session)
        case .sessionRemoved(let sessionId):
            event = "session_removed"
            try c.encode(sessionId, forKey: .sessionId)
        case .items(let sessionId, let upserts, let total):
            event = "items"
            try c.encode(sessionId, forKey: .sessionId)
            try c.encode(upserts, forKey: .upserts)
            try c.encodeIfPresent(total, forKey: .total)
        case .attentionChanged(let items):
            event = "attention_changed"
            try c.encode(items, forKey: .items)
        case .ticketChanged(let ticket):
            event = "ticket_changed"
            try c.encode(ticket, forKey: .ticket)
        case .projectJob(let job):
            event = "project_job"
            try c.encode(job, forKey: .job)
        case .boardChanged(let projectId, let board):
            event = "board_changed"
            try c.encode(projectId, forKey: .projectId)
            try c.encode(board, forKey: .board)
        case .tunnelData(let id, let data):
            event = "tunnel_data"
            try c.encode(id, forKey: .id)
            try c.encodeBase64(data, forKey: .data)
        case .tunnelClosed(let id):
            event = "tunnel_closed"
            try c.encode(id, forKey: .id)
        case .unknown:
            event = "unknown"
        }
        try encoder.encodeTag("event", event)
    }
}

// MARK: - Views of Girard

public struct ProjectSummary: Codable, Sendable, Equatable {
    public var id: String
    public var name: String
    /// The folder's name, not its path.
    public var folder: String
    /// The project's Orchestrator chat (since 1.4).
    public var orchestratorSessionId: String?

    public init(id: String, name: String, folder: String, orchestratorSessionId: String? = nil) {
        self.id = id
        self.name = name
        self.folder = folder
        self.orchestratorSessionId = orchestratorSessionId
    }

    enum CodingKeys: String, CodingKey {
        case id, name, folder
        case orchestratorSessionId = "orchestrator_session_id"
    }
}

public struct SessionSummary: Codable, Sendable, Equatable {
    public var id: String
    public var projectId: String?
    public var title: String
    public var kind: SessionKind
    public var status: SessionStatus
    /// `claude`, `codex`, `copilot`.
    public var harness: String
    public var model: String?
    /// The permission mode's id (since 1.4).
    public var mode: String?
    public var ticketId: String?
    /// Unix milliseconds.
    public var updatedAt: Int64
    /// What it waits for, when it does.
    public var attention: AttentionKind?
    /// How far the agent is through its task list, while it has one to
    /// show. Since 1.7.
    public var tasks: TaskProgress?

    public init(
        id: String, projectId: String? = nil, title: String, kind: SessionKind, status: SessionStatus,
        harness: String, model: String? = nil, mode: String? = nil, ticketId: String? = nil, updatedAt: Int64,
        attention: AttentionKind? = nil, tasks: TaskProgress? = nil
    ) {
        self.mode = mode
        self.id = id
        self.projectId = projectId
        self.title = title
        self.kind = kind
        self.status = status
        self.harness = harness
        self.model = model
        self.ticketId = ticketId
        self.updatedAt = updatedAt
        self.attention = attention
        self.tasks = tasks
    }

    enum CodingKeys: String, CodingKey {
        case id
        case projectId = "project_id"
        case title, kind, status, harness, model, mode
        case ticketId = "ticket_id"
        case updatedAt = "updated_at"
        case attention, tasks
    }
}

public enum SessionKind: String, Codable, Sendable, Equatable {
    case chat, ticket, automation, review, unknown

    public init(from decoder: Decoder) throws {
        self = Self(rawValue: try decoder.singleValueContainer().decode(String.self)) ?? .unknown
    }
}

public enum SessionStatus: String, Codable, Sendable, Equatable {
    case idle, working
    case needsInput = "needs_input"
    case error, unknown

    public init(from decoder: Decoder) throws {
        self = Self(rawValue: try decoder.singleValueContainer().decode(String.self)) ?? .unknown
    }
}

public enum AttentionKind: String, Codable, Sendable, Equatable {
    case permission, question, plan, elicitation
    case mcpRequest = "mcp_request"
    case computerAccess = "computer_access"
    case review
    /// A turn finished with an error.
    case error
    /// A turn finished; the user may want to read it.
    case finished
    case unknown

    public init(from decoder: Decoder) throws {
        self = Self(rawValue: try decoder.singleValueContainer().decode(String.self)) ?? .unknown
    }
}

/// One thing waiting for the user.
public struct Attention: Codable, Sendable, Equatable {
    public var sessionId: String
    public var projectId: String?
    public var kind: AttentionKind
    /// The card to answer with `card.respond`, when there is one.
    public var requestId: String?
    /// The session's title.
    public var title: String
    /// A short line about what is asked.
    public var text: String
    /// Unix milliseconds.
    public var since: Int64

    public init(
        sessionId: String, projectId: String? = nil, kind: AttentionKind, requestId: String? = nil, title: String,
        text: String, since: Int64
    ) {
        self.sessionId = sessionId
        self.projectId = projectId
        self.kind = kind
        self.requestId = requestId
        self.title = title
        self.text = text
        self.since = since
    }

    enum CodingKeys: String, CodingKey {
        case sessionId = "session_id"
        case projectId = "project_id"
        case kind
        case requestId = "request_id"
        case title, text, since
    }
}

/// A Kanban column; ids match Girard's.
public enum Stage: String, Codable, Sendable, Equatable {
    case backlog, todo, planning
    case inProgress = "in_progress"
    case codeReview = "code_review"
    case merge, done
    /// A column from a newer version.
    case unknown

    public init(from decoder: Decoder) throws {
        self = Self(rawValue: try decoder.singleValueContainer().decode(String.self)) ?? .unknown
    }
}

public struct TicketSummary: Codable, Sendable, Equatable {
    public var id: String
    public var projectId: String
    public var title: String
    public var stage: Stage
    public var sessionId: String?
    public var branch: String?
    /// Waiting for the user.
    public var flagged: Bool
    public var issue: UInt64?
    public var pullRequest: UInt64?
    public var error: String?
    /// The columns `ticket.move` accepts right now.
    public var canMoveTo: [Stage]
    /// Who works on it, or will: an agent's name, or a model's. Since 1.7.
    public var agent: String?

    public init(
        id: String, projectId: String, title: String, stage: Stage, sessionId: String? = nil, branch: String? = nil,
        flagged: Bool, issue: UInt64? = nil, pullRequest: UInt64? = nil, error: String? = nil, canMoveTo: [Stage],
        agent: String? = nil
    ) {
        self.id = id
        self.projectId = projectId
        self.title = title
        self.stage = stage
        self.sessionId = sessionId
        self.branch = branch
        self.flagged = flagged
        self.issue = issue
        self.pullRequest = pullRequest
        self.error = error
        self.canMoveTo = canMoveTo
        self.agent = agent
    }

    enum CodingKeys: String, CodingKey {
        case id
        case projectId = "project_id"
        case title, stage
        case sessionId = "session_id"
        case branch, flagged, issue
        case pullRequest = "pull_request"
        case error
        case canMoveTo = "can_move_to"
        case agent
    }
}

/// The answer to `session.subscribe`.
public struct Snapshot: Codable, Sendable, Equatable {
    public var session: SessionSummary
    /// The index of `items[0]` in the transcript.
    public var firstIx: UInt32
    /// How many items the transcript has.
    public var total: UInt32
    public var items: [RemoteItem]

    public init(session: SessionSummary, firstIx: UInt32, total: UInt32, items: [RemoteItem]) {
        self.session = session
        self.firstIx = firstIx
        self.total = total
        self.items = items
    }

    enum CodingKeys: String, CodingKey {
        case session
        case firstIx = "first_ix"
        case total, items
    }
}

public struct ItemUpsert: Codable, Sendable, Equatable {
    public var ix: UInt32
    public var item: RemoteItem

    public init(ix: UInt32, item: RemoteItem) {
        self.ix = ix
        self.item = item
    }
}

/// A transcript entry, as a controller shows it. Long text is cut by the
/// host; `truncated` says so.
public enum RemoteItem: Codable, Sendable, Equatable {
    case user(User)
    case assistant(text: String)
    case thinking(text: String)
    case tool(Tool)
    case permission(Permission)
    case question(QuestionCard)
    case plan(Plan)
    case elicitation(Elicitation)
    case result(Result)
    /// `actions` are the buttons it offers now, for `item.act`. Since 1.6.
    case notice(level: NoticeLevel, text: String, actions: [ItemAction] = [])
    /// A code review's findings, answered with ``Answer/review(findings:send:)``. Since 1.4.
    case review(Review)
    /// An agent asking to control apps, answered with
    /// ``Answer/permission(choice:message:)``. Since 1.6.
    case computerAccess(ComputerAccess)
    /// An agent's change to MCP servers, answered the same way. Since 1.6.
    case mcpRequest(McpRequest)
    /// Something the protocol doesn't model yet; show its label.
    case other(label: String)
    case unknown

    public struct User: Codable, Sendable, Equatable {
        public var text: String
        public var images: UInt32
        /// Who sent it when it wasn't the user at the desktop.
        public var sender: String?

        public init(text: String, images: UInt32 = 0, sender: String? = nil) {
            self.text = text
            self.images = images
            self.sender = sender
        }

        enum CodingKeys: String, CodingKey {
            case text, images, sender
        }

        public init(from decoder: Decoder) throws {
            let c = try decoder.container(keyedBy: CodingKeys.self)
            text = try c.decode(String.self, forKey: .text)
            images = try c.decode(UInt32.self, forKey: .images, default: 0)
            sender = try c.decodeIfPresent(String.self, forKey: .sender)
        }
    }

    public struct Tool: Codable, Sendable, Equatable {
        public var id: String
        public var name: String
        /// One line, such as the command or the file path.
        public var summary: String
        public var output: String?
        public var isError: Bool
        public var running: Bool
        public var truncated: Bool
        /// The files it edits, for `item.diff`. Since 1.7.
        public var files: [String]
        /// The file it is about without editing it, for `file.read`. Since 1.8.
        public var file: String?

        public init(
            id: String, name: String, summary: String, output: String? = nil, isError: Bool = false,
            running: Bool = false, truncated: Bool = false, files: [String] = [], file: String? = nil
        ) {
            self.id = id
            self.name = name
            self.summary = summary
            self.output = output
            self.isError = isError
            self.running = running
            self.truncated = truncated
            self.files = files
            self.file = file
        }

        enum CodingKeys: String, CodingKey {
            case id, name, summary, output
            case isError = "is_error"
            case running, truncated, files, file
        }

        public init(from decoder: Decoder) throws {
            let c = try decoder.container(keyedBy: CodingKeys.self)
            id = try c.decode(String.self, forKey: .id)
            name = try c.decode(String.self, forKey: .name)
            summary = try c.decode(String.self, forKey: .summary)
            output = try c.decodeIfPresent(String.self, forKey: .output)
            isError = try c.decode(Bool.self, forKey: .isError, default: false)
            running = try c.decode(Bool.self, forKey: .running, default: false)
            truncated = try c.decode(Bool.self, forKey: .truncated, default: false)
            files = try c.decode([String].self, forKey: .files, default: [])
            file = try c.decodeIfPresent(String.self, forKey: .file)
        }

        public func encode(to encoder: Encoder) throws {
            var c = encoder.container(keyedBy: CodingKeys.self)
            try c.encode(id, forKey: .id)
            try c.encode(name, forKey: .name)
            try c.encode(summary, forKey: .summary)
            try c.encodeIfPresent(output, forKey: .output)
            try c.encode(isError, forKey: .isError)
            try c.encode(running, forKey: .running)
            try c.encode(truncated, forKey: .truncated)
            if !files.isEmpty { try c.encode(files, forKey: .files) }
            try c.encodeIfPresent(file, forKey: .file)
        }
    }

    public struct Permission: Codable, Sendable, Equatable {
        public var requestId: String
        public var toolName: String
        public var summary: String
        public var input: JSONValue
        public var reason: String?
        /// Whether "Always allow" is offered.
        public var canAlways: Bool
        /// The files it would edit, for `item.diff`. Since 1.7.
        public var files: [String]
        public var decision: Decision

        public init(
            requestId: String, toolName: String, summary: String, input: JSONValue, reason: String? = nil,
            canAlways: Bool = false, files: [String] = [], decision: Decision
        ) {
            self.requestId = requestId
            self.toolName = toolName
            self.summary = summary
            self.input = input
            self.reason = reason
            self.canAlways = canAlways
            self.files = files
            self.decision = decision
        }

        enum CodingKeys: String, CodingKey {
            case requestId = "request_id"
            case toolName = "tool_name"
            case summary, input, reason
            case canAlways = "can_always"
            case files, decision
        }

        public init(from decoder: Decoder) throws {
            let c = try decoder.container(keyedBy: CodingKeys.self)
            requestId = try c.decode(String.self, forKey: .requestId)
            toolName = try c.decode(String.self, forKey: .toolName)
            summary = try c.decode(String.self, forKey: .summary)
            // Serde reads a missing `Value` as null.
            input = try c.decode(JSONValue.self, forKey: .input, default: .null)
            reason = try c.decodeIfPresent(String.self, forKey: .reason)
            canAlways = try c.decode(Bool.self, forKey: .canAlways, default: false)
            files = try c.decode([String].self, forKey: .files, default: [])
            decision = try c.decode(Decision.self, forKey: .decision)
        }

        public func encode(to encoder: Encoder) throws {
            var c = encoder.container(keyedBy: CodingKeys.self)
            try c.encode(requestId, forKey: .requestId)
            try c.encode(toolName, forKey: .toolName)
            try c.encode(summary, forKey: .summary)
            try c.encode(input, forKey: .input)
            try c.encodeIfPresent(reason, forKey: .reason)
            try c.encode(canAlways, forKey: .canAlways)
            if !files.isEmpty { try c.encode(files, forKey: .files) }
            try c.encode(decision, forKey: .decision)
        }
    }

    public struct QuestionCard: Codable, Sendable, Equatable {
        public var requestId: String
        public var questions: [Question]
        public var answers: [String]
        public var decision: Decision

        public init(requestId: String, questions: [Question], answers: [String] = [], decision: Decision) {
            self.requestId = requestId
            self.questions = questions
            self.answers = answers
            self.decision = decision
        }

        enum CodingKeys: String, CodingKey {
            case requestId = "request_id"
            case questions, answers, decision
        }

        public init(from decoder: Decoder) throws {
            let c = try decoder.container(keyedBy: CodingKeys.self)
            requestId = try c.decode(String.self, forKey: .requestId)
            questions = try c.decode([Question].self, forKey: .questions)
            answers = try c.decode([String].self, forKey: .answers, default: [])
            decision = try c.decode(Decision.self, forKey: .decision)
        }
    }

    public struct Plan: Codable, Sendable, Equatable {
        public var requestId: String
        /// Markdown.
        public var plan: String
        public var decision: Decision

        public init(requestId: String, plan: String, decision: Decision) {
            self.requestId = requestId
            self.plan = plan
            self.decision = decision
        }

        enum CodingKeys: String, CodingKey {
            case requestId = "request_id"
            case plan, decision
        }
    }

    public struct Elicitation: Codable, Sendable, Equatable {
        public var requestId: String
        public var server: String
        public var message: String
        public var url: String?
        /// The JSON schema of the requested form.
        public var schema: JSONValue?
        /// The form's fields in the server's order; any others come after.
        /// Since 1.6.
        public var propertyOrder: [String]
        /// A heading the server gave the request. Since 1.6.
        public var title: String?
        public var decision: Decision

        public init(
            requestId: String, server: String, message: String, url: String? = nil, schema: JSONValue? = nil,
            propertyOrder: [String] = [], title: String? = nil, decision: Decision
        ) {
            self.requestId = requestId
            self.server = server
            self.message = message
            self.url = url
            self.schema = schema
            self.propertyOrder = propertyOrder
            self.title = title
            self.decision = decision
        }

        enum CodingKeys: String, CodingKey {
            case requestId = "request_id"
            case server, message, url, schema
            case propertyOrder = "property_order"
            case title, decision
        }

        public init(from decoder: Decoder) throws {
            let c = try decoder.container(keyedBy: CodingKeys.self)
            requestId = try c.decode(String.self, forKey: .requestId)
            server = try c.decode(String.self, forKey: .server)
            message = try c.decode(String.self, forKey: .message)
            url = try c.decodeIfPresent(String.self, forKey: .url)
            schema = try c.decodeNullable(forKey: .schema)
            propertyOrder = try c.decode([String].self, forKey: .propertyOrder, default: [])
            title = try c.decodeIfPresent(String.self, forKey: .title)
            decision = try c.decode(Decision.self, forKey: .decision)
        }

        public func encode(to encoder: Encoder) throws {
            var c = encoder.container(keyedBy: CodingKeys.self)
            try c.encode(requestId, forKey: .requestId)
            try c.encode(server, forKey: .server)
            try c.encode(message, forKey: .message)
            try c.encodeIfPresent(url, forKey: .url)
            try c.encodeIfPresent(schema, forKey: .schema)
            if !propertyOrder.isEmpty { try c.encode(propertyOrder, forKey: .propertyOrder) }
            try c.encodeIfPresent(title, forKey: .title)
            try c.encode(decision, forKey: .decision)
        }
    }

    public struct Review: Codable, Sendable, Equatable {
        /// `review:<ix>`, the id `card.respond` takes.
        public var requestId: String
        public var reviewer: String
        public var findings: [ReviewFinding]
        public var decision: Decision

        public init(requestId: String, reviewer: String, findings: [ReviewFinding], decision: Decision) {
            self.requestId = requestId
            self.reviewer = reviewer
            self.findings = findings
            self.decision = decision
        }

        enum CodingKeys: String, CodingKey {
            case requestId = "request_id"
            case reviewer, findings, decision
        }
    }

    public struct Result: Codable, Sendable, Equatable {
        public var isError: Bool
        public var text: String?
        public var durationMs: UInt64?
        public var costUsd: Double?

        public init(isError: Bool, text: String? = nil, durationMs: UInt64? = nil, costUsd: Double? = nil) {
            self.isError = isError
            self.text = text
            self.durationMs = durationMs
            self.costUsd = costUsd
        }

        enum CodingKeys: String, CodingKey {
            case isError = "is_error"
            case text
            case durationMs = "duration_ms"
            case costUsd = "cost_usd"
        }
    }

    enum CodingKeys: String, CodingKey {
        case text, level, label, actions
    }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        switch try decoder.tag("kind") {
        case "user": self = .user(try User(from: decoder))
        case "assistant": self = .assistant(text: try c.decode(String.self, forKey: .text))
        case "thinking": self = .thinking(text: try c.decode(String.self, forKey: .text))
        case "tool": self = .tool(try Tool(from: decoder))
        case "permission": self = .permission(try Permission(from: decoder))
        case "question": self = .question(try QuestionCard(from: decoder))
        case "plan": self = .plan(try Plan(from: decoder))
        case "elicitation": self = .elicitation(try Elicitation(from: decoder))
        case "result": self = .result(try Result(from: decoder))
        case "notice":
            self = .notice(
                level: try c.decode(NoticeLevel.self, forKey: .level),
                text: try c.decode(String.self, forKey: .text),
                actions: try c.decode([ItemAction].self, forKey: .actions, default: []))
        case "computer_access": self = .computerAccess(try ComputerAccess(from: decoder))
        case "mcp_request": self = .mcpRequest(try McpRequest(from: decoder))
        case "review": self = .review(try Review(from: decoder))
        case "other": self = .other(label: try c.decode(String.self, forKey: .label))
        default: self = .unknown
        }
    }

    public func encode(to encoder: Encoder) throws {
        var c = encoder.container(keyedBy: CodingKeys.self)
        let kind: String
        switch self {
        case .user(let user):
            kind = "user"
            try user.encode(to: encoder)
        case .assistant(let text):
            kind = "assistant"
            try c.encode(text, forKey: .text)
        case .thinking(let text):
            kind = "thinking"
            try c.encode(text, forKey: .text)
        case .tool(let tool):
            kind = "tool"
            try tool.encode(to: encoder)
        case .permission(let permission):
            kind = "permission"
            try permission.encode(to: encoder)
        case .question(let question):
            kind = "question"
            try question.encode(to: encoder)
        case .plan(let plan):
            kind = "plan"
            try plan.encode(to: encoder)
        case .elicitation(let elicitation):
            kind = "elicitation"
            try elicitation.encode(to: encoder)
        case .result(let result):
            kind = "result"
            try result.encode(to: encoder)
        case .notice(let level, let text, let actions):
            kind = "notice"
            try c.encode(level, forKey: .level)
            try c.encode(text, forKey: .text)
            if !actions.isEmpty { try c.encode(actions, forKey: .actions) }
        case .computerAccess(let access):
            kind = "computer_access"
            try access.encode(to: encoder)
        case .mcpRequest(let request):
            kind = "mcp_request"
            try request.encode(to: encoder)
        case .review(let review):
            kind = "review"
            try review.encode(to: encoder)
        case .other(let label):
            kind = "other"
            try c.encode(label, forKey: .label)
        case .unknown:
            kind = "unknown"
        }
        try encoder.encodeTag("kind", kind)
    }
}

public struct Question: Codable, Sendable, Equatable {
    public var question: String
    public var header: String
    public var multiSelect: Bool
    public var options: [QuestionOption]

    public init(question: String, header: String = "", multiSelect: Bool = false, options: [QuestionOption]) {
        self.question = question
        self.header = header
        self.multiSelect = multiSelect
        self.options = options
    }

    enum CodingKeys: String, CodingKey {
        case question, header
        case multiSelect = "multi_select"
        case options
    }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        question = try c.decode(String.self, forKey: .question)
        header = try c.decode(String.self, forKey: .header, default: "")
        multiSelect = try c.decode(Bool.self, forKey: .multiSelect, default: false)
        options = try c.decode([QuestionOption].self, forKey: .options)
    }
}

public struct QuestionOption: Codable, Sendable, Equatable {
    public var label: String
    public var description: String

    public init(label: String, description: String = "") {
        self.label = label
        self.description = description
    }

    enum CodingKeys: String, CodingKey {
        case label, description
    }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        label = try c.decode(String.self, forKey: .label)
        description = try c.decode(String.self, forKey: .description, default: "")
    }
}

public enum Decision: String, Codable, Sendable, Equatable {
    case pending, allowed
    case allowedAlways = "allowed_always"
    case denied, cancelled, unknown

    public init(from decoder: Decoder) throws {
        self = Self(rawValue: try decoder.singleValueContainer().decode(String.self)) ?? .unknown
    }
}

public enum NoticeLevel: String, Codable, Sendable, Equatable {
    case info, warning, error, unknown

    public init(from decoder: Decoder) throws {
        self = Self(rawValue: try decoder.singleValueContainer().decode(String.self)) ?? .unknown
    }
}

/// An answer to a card.
public enum Answer: Codable, Sendable, Equatable {
    /// `message` is told to the agent with a denial.
    case permission(choice: PermissionChoice, message: String?)
    /// One answer per question, in order; several labels of a multi-select
    /// question are joined with ", ".
    case questions(answers: [String])
    /// `mode` is the permission mode to continue in when approving;
    /// `feedback` goes to the agent with a rejection.
    case plan(approve: Bool, mode: String?, feedback: String?)
    case elicitation(action: ElicitationAction, content: JSONValue?)
    /// The findings as the user left them: the checked ones go to the agent
    /// with `send`; without it nothing is sent. Since 1.4.
    case review(findings: [ReviewFinding], send: Bool)

    enum CodingKeys: String, CodingKey {
        case choice, message, answers, approve, mode, feedback, action, content, findings, send
    }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        switch try decoder.tag("kind") {
        case "permission":
            self = .permission(
                choice: try c.decode(PermissionChoice.self, forKey: .choice),
                message: try c.decodeIfPresent(String.self, forKey: .message))
        case "questions":
            self = .questions(answers: try c.decode([String].self, forKey: .answers))
        case "plan":
            self = .plan(
                approve: try c.decode(Bool.self, forKey: .approve),
                mode: try c.decodeIfPresent(String.self, forKey: .mode),
                feedback: try c.decodeIfPresent(String.self, forKey: .feedback))
        case "elicitation":
            self = .elicitation(
                action: try c.decode(ElicitationAction.self, forKey: .action),
                content: try c.decodeNullable(forKey: .content))
        case "review":
            self = .review(
                findings: try c.decode([ReviewFinding].self, forKey: .findings),
                send: try c.decode(Bool.self, forKey: .send))
        case let kind:
            throw DecodingError.dataCorruptedError(
                forKey: .choice, in: c, debugDescription: "unknown answer kind \(kind)")
        }
    }

    public func encode(to encoder: Encoder) throws {
        var c = encoder.container(keyedBy: CodingKeys.self)
        let kind: String
        switch self {
        case .permission(let choice, let message):
            kind = "permission"
            try c.encode(choice, forKey: .choice)
            try c.encodeIfPresent(message, forKey: .message)
        case .questions(let answers):
            kind = "questions"
            try c.encode(answers, forKey: .answers)
        case .plan(let approve, let mode, let feedback):
            kind = "plan"
            try c.encode(approve, forKey: .approve)
            try c.encodeIfPresent(mode, forKey: .mode)
            try c.encodeIfPresent(feedback, forKey: .feedback)
        case .elicitation(let action, let content):
            kind = "elicitation"
            try c.encode(action, forKey: .action)
            try c.encodeIfPresent(content, forKey: .content)
        case .review(let findings, let send):
            kind = "review"
            try c.encode(findings, forKey: .findings)
            try c.encode(send, forKey: .send)
        }
        try encoder.encodeTag("kind", kind)
    }
}

/// One code review finding.
public struct ReviewFinding: Codable, Sendable, Equatable, Hashable {
    public var checked: Bool
    public var text: String
    /// `high`, `medium` or `low`.
    public var severity: String?

    public init(checked: Bool, text: String, severity: String? = nil) {
        self.checked = checked
        self.text = text
        self.severity = severity
    }
}

/// A picture sent from the device.
public struct ImageUpload: Codable, Sendable, Equatable {
    /// `image/jpeg` or `image/png`.
    public var mime: String
    public var data: Data

    public init(mime: String, data: Data) {
        self.mime = mime
        self.data = data
    }

    enum CodingKeys: String, CodingKey {
        case mime, data
    }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        mime = try c.decode(String.self, forKey: .mime)
        data = try c.decodeBase64(forKey: .data)
    }

    public func encode(to encoder: Encoder) throws {
        var c = encoder.container(keyedBy: CodingKeys.self)
        try c.encode(mime, forKey: .mime)
        try c.encodeBase64(data, forKey: .data)
    }
}

/// The answer to `ticket.get`.
public struct TicketDetail: Codable, Sendable, Equatable {
    public var ticket: TicketSummary
    /// Markdown; what the ticket's agent is asked to do.
    public var description: String
    public var attachments: [AttachmentInfo]
    /// Whether `ticket.edit` takes it: it hasn't started.
    public var editable: Bool
    /// Why `ticket.delete` would be refused right now.
    public var deleteBlock: String?

    public init(
        ticket: TicketSummary, description: String, attachments: [AttachmentInfo] = [], editable: Bool,
        deleteBlock: String? = nil
    ) {
        self.ticket = ticket
        self.description = description
        self.attachments = attachments
        self.editable = editable
        self.deleteBlock = deleteBlock
    }

    enum CodingKeys: String, CodingKey {
        case ticket, description, attachments, editable
        case deleteBlock = "delete_block"
    }
}

public struct AttachmentInfo: Codable, Sendable, Equatable, Hashable {
    public var name: String
    /// Whether `ticket.attachment` serves it.
    public var image: Bool

    public init(name: String, image: Bool) {
        self.name = name
        self.image = image
    }
}

/// A model, by its provider.
public struct ModelRef: Codable, Sendable, Equatable, Hashable {
    public var provider: String
    public var id: String

    public init(provider: String, id: String) {
        self.provider = provider
        self.id = id
    }
}

/// The answer to `session.options`.
public struct SessionOptions: Codable, Sendable, Equatable {
    public var models: [ModelOption]
    public var model: ModelRef?
    public var modes: [ModeOption]
    public var mode: String
    /// Why the model can't change here, such as an agent preset setting it.
    public var modelLocked: String?
    /// Why the mode can't change here, such as a ticket planning.
    public var modeLocked: String?
    /// The modes a plan card can be approved in, most autonomous first.
    /// Since 1.5; empty from older hosts.
    public var approveModes: [ModeOption]
    /// The one of `approveModes` to offer first: a ticket's execution mode
    /// while it plans. Since 1.5.
    public var approveMode: String?

    public init(
        models: [ModelOption], model: ModelRef? = nil, modes: [ModeOption], mode: String, modelLocked: String? = nil,
        modeLocked: String? = nil, approveModes: [ModeOption] = [], approveMode: String? = nil
    ) {
        self.models = models
        self.model = model
        self.modes = modes
        self.mode = mode
        self.modelLocked = modelLocked
        self.modeLocked = modeLocked
        self.approveModes = approveModes
        self.approveMode = approveMode
    }

    enum CodingKeys: String, CodingKey {
        case models, model, modes, mode
        case modelLocked = "model_locked"
        case modeLocked = "mode_locked"
        case approveModes = "approve_modes"
        case approveMode = "approve_mode"
    }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        models = try c.decode([ModelOption].self, forKey: .models)
        model = try c.decodeIfPresent(ModelRef.self, forKey: .model)
        modes = try c.decode([ModeOption].self, forKey: .modes)
        mode = try c.decode(String.self, forKey: .mode)
        modelLocked = try c.decodeIfPresent(String.self, forKey: .modelLocked)
        modeLocked = try c.decodeIfPresent(String.self, forKey: .modeLocked)
        approveModes = try c.decode([ModeOption].self, forKey: .approveModes, default: [])
        approveMode = try c.decodeIfPresent(String.self, forKey: .approveMode)
    }

    public func encode(to encoder: Encoder) throws {
        var c = encoder.container(keyedBy: CodingKeys.self)
        try c.encode(models, forKey: .models)
        try c.encodeIfPresent(model, forKey: .model)
        try c.encode(modes, forKey: .modes)
        try c.encode(mode, forKey: .mode)
        try c.encodeIfPresent(modelLocked, forKey: .modelLocked)
        try c.encodeIfPresent(modeLocked, forKey: .modeLocked)
        if !approveModes.isEmpty { try c.encode(approveModes, forKey: .approveModes) }
        try c.encodeIfPresent(approveMode, forKey: .approveMode)
    }
}

public struct ModelOption: Codable, Sendable, Equatable, Hashable {
    public var provider: String
    public var providerName: String
    public var id: String
    public var name: String

    public init(provider: String, providerName: String, id: String, name: String) {
        self.provider = provider
        self.providerName = providerName
        self.id = id
        self.name = name
    }

    public var ref: ModelRef { ModelRef(provider: provider, id: id) }

    enum CodingKeys: String, CodingKey {
        case provider
        case providerName = "provider_name"
        case id, name
    }
}

public struct ModeOption: Codable, Sendable, Equatable, Hashable {
    public var id: String
    public var label: String
    public var description: String

    public init(id: String, label: String, description: String = "") {
        self.id = id
        self.label = label
        self.description = description
    }

    enum CodingKeys: String, CodingKey {
        case id, label, description
    }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        id = try c.decode(String.self, forKey: .id)
        label = try c.decode(String.self, forKey: .label)
        description = try c.decode(String.self, forKey: .description, default: "")
    }

    public func encode(to encoder: Encoder) throws {
        var c = encoder.container(keyedBy: CodingKeys.self)
        try c.encode(id, forKey: .id)
        try c.encode(label, forKey: .label)
        if !description.isEmpty { try c.encode(description, forKey: .description) }
    }
}

public enum PermissionChoice: String, Codable, Sendable, Equatable {
    case allow
    case allowAlways = "allow_always"
    case deny
}

public enum ElicitationAction: String, Codable, Sendable, Equatable {
    case accept, decline, cancel
}

extension KeyedDecodingContainer {
    /// An optional `Value` field: serde reads both a missing key and `null`
    /// as `None`.
    func decodeNullable(forKey key: Key) throws -> JSONValue? {
        guard let value = try decodeIfPresent(JSONValue.self, forKey: key), value != .null else { return nil }
        return value
    }
}
