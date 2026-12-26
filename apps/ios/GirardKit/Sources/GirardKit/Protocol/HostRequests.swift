import Foundation

// What an agent asks of the computer itself, and the buttons on a row. All
// since 1.6.

/// A button on a row, pressed with `item.act`.
public struct ItemAction: Codable, Sendable, Equatable, Hashable, Identifiable {
    public var id: String
    public var label: String
    /// Ask before pressing it.
    public var destructive: Bool

    public init(id: String, label: String, destructive: Bool = false) {
        self.id = id
        self.label = label
        self.destructive = destructive
    }

    enum CodingKeys: String, CodingKey {
        case id, label, destructive
    }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        id = try c.decode(String.self, forKey: .id)
        label = try c.decode(String.self, forKey: .label)
        destructive = try c.decode(Bool.self, forKey: .destructive, default: false)
    }
}

/// An app an agent asks to control.
public struct AccessApp: Codable, Sendable, Equatable, Hashable {
    public var name: String
    /// What allowing it gives beyond the app itself.
    public var warning: String?

    public init(name: String, warning: String? = nil) {
        self.name = name
        self.warning = warning
    }
}

public enum McpAction: String, Codable, Sendable, Equatable {
    case create, update, delete, secrets
    case signIn = "sign_in"
    case unknown

    public init(from decoder: Decoder) throws {
        self = Self(rawValue: try decoder.singleValueContainer().decode(String.self)) ?? .unknown
    }
}

/// One changed field of an MCP server, as text.
public struct FieldChange: Codable, Sendable, Equatable, Hashable {
    public var field: String
    public var before: String
    public var after: String

    public init(field: String, before: String, after: String) {
        self.field = field
        self.before = before
        self.after = after
    }
}

extension RemoteItem {
    /// An agent asking to see and control apps on the computer.
    public struct ComputerAccess: Codable, Sendable, Equatable {
        public var requestId: String
        public var apps: [AccessApp]
        public var reason: String
        /// The computer can't keep the agent to these apps: allowing gives
        /// it the whole screen, mouse and keyboard.
        public var wholeDesktop: Bool
        /// Apps the agent has already and keeps.
        public var kept: [String]
        public var decision: Decision

        public init(
            requestId: String, apps: [AccessApp], reason: String, wholeDesktop: Bool = false, kept: [String] = [],
            decision: Decision
        ) {
            self.requestId = requestId
            self.apps = apps
            self.reason = reason
            self.wholeDesktop = wholeDesktop
            self.kept = kept
            self.decision = decision
        }

        enum CodingKeys: String, CodingKey {
            case requestId = "request_id"
            case apps, reason
            case wholeDesktop = "whole_desktop"
            case kept, decision
        }

        public init(from decoder: Decoder) throws {
            let c = try decoder.container(keyedBy: CodingKeys.self)
            requestId = try c.decode(String.self, forKey: .requestId)
            apps = try c.decode([AccessApp].self, forKey: .apps)
            reason = try c.decode(String.self, forKey: .reason)
            wholeDesktop = try c.decode(Bool.self, forKey: .wholeDesktop, default: false)
            kept = try c.decode([String].self, forKey: .kept, default: [])
            decision = try c.decode(Decision.self, forKey: .decision)
        }

        public func encode(to encoder: Encoder) throws {
            var c = encoder.container(keyedBy: CodingKeys.self)
            try c.encode(requestId, forKey: .requestId)
            try c.encode(apps, forKey: .apps)
            try c.encode(reason, forKey: .reason)
            try c.encode(wholeDesktop, forKey: .wholeDesktop)
            if !kept.isEmpty { try c.encode(kept, forKey: .kept) }
            try c.encode(decision, forKey: .decision)
        }
    }

    /// An agent's change to the computer's MCP servers.
    public struct McpRequest: Codable, Sendable, Equatable {
        public var requestId: String
        public var action: McpAction
        public var serverId: String
        public var name: String
        /// `stdio`, where `target` is a command the computer will run, or
        /// `http`, where it is a URL.
        public var transport: String
        public var target: String
        public var changes: [FieldChange]
        /// Names of the secrets it needs, entered on the computer.
        public var secrets: [String]
        /// Whether the user signs in to it, on the computer.
        public var oauth: Bool
        public var reason: String?
        /// Why only the computer can allow it; it can still be denied.
        public var desktopOnly: String?
        public var decision: Decision

        public init(
            requestId: String, action: McpAction, serverId: String, name: String, transport: String, target: String,
            changes: [FieldChange] = [], secrets: [String] = [], oauth: Bool = false, reason: String? = nil,
            desktopOnly: String? = nil, decision: Decision
        ) {
            self.requestId = requestId
            self.action = action
            self.serverId = serverId
            self.name = name
            self.transport = transport
            self.target = target
            self.changes = changes
            self.secrets = secrets
            self.oauth = oauth
            self.reason = reason
            self.desktopOnly = desktopOnly
            self.decision = decision
        }

        enum CodingKeys: String, CodingKey {
            case requestId = "request_id"
            case action
            case serverId = "server_id"
            case name, transport, target, changes, secrets, oauth, reason
            case desktopOnly = "desktop_only"
            case decision
        }

        public init(from decoder: Decoder) throws {
            let c = try decoder.container(keyedBy: CodingKeys.self)
            requestId = try c.decode(String.self, forKey: .requestId)
            action = try c.decode(McpAction.self, forKey: .action)
            serverId = try c.decode(String.self, forKey: .serverId)
            name = try c.decode(String.self, forKey: .name)
            transport = try c.decode(String.self, forKey: .transport)
            target = try c.decode(String.self, forKey: .target)
            changes = try c.decode([FieldChange].self, forKey: .changes, default: [])
            secrets = try c.decode([String].self, forKey: .secrets, default: [])
            oauth = try c.decode(Bool.self, forKey: .oauth, default: false)
            reason = try c.decodeIfPresent(String.self, forKey: .reason)
            desktopOnly = try c.decodeIfPresent(String.self, forKey: .desktopOnly)
            decision = try c.decode(Decision.self, forKey: .decision)
        }

        public func encode(to encoder: Encoder) throws {
            var c = encoder.container(keyedBy: CodingKeys.self)
            try c.encode(requestId, forKey: .requestId)
            try c.encode(action, forKey: .action)
            try c.encode(serverId, forKey: .serverId)
            try c.encode(name, forKey: .name)
            try c.encode(transport, forKey: .transport)
            try c.encode(target, forKey: .target)
            if !changes.isEmpty { try c.encode(changes, forKey: .changes) }
            if !secrets.isEmpty { try c.encode(secrets, forKey: .secrets) }
            try c.encode(oauth, forKey: .oauth)
            try c.encodeIfPresent(reason, forKey: .reason)
            try c.encodeIfPresent(desktopOnly, forKey: .desktopOnly)
            try c.encode(decision, forKey: .decision)
        }
    }
}
