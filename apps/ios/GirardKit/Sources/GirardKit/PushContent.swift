import Foundation

/// What an opened push shows, before it becomes a
/// `UNMutableNotificationContent`: kept free of UserNotifications so it is
/// tested with the protocol vectors.
public struct PushContent: Sendable, Equatable {
    /// The session's title.
    public var title: String
    /// "<project> · <kind>", e.g. "girard · Permission".
    public var subtitle: String
    public var body: String
    /// The session id, so one session's notifications group together.
    public var threadId: String
    public var categoryId: String
    /// What a tap or an action needs: see ``PushContent/Key``.
    public var userInfo: [String: String]

    public init(body push: PushBody, host: HostId) {
        title = push.title
        let kind = NotificationCategory.label(push.kind)
        subtitle = push.project.isEmpty ? kind : "\(push.project) · \(kind)"
        body = push.text
        threadId = push.sessionId
        categoryId = NotificationCategory.id(push.kind)
        var info = [
            Key.host: host.rawValue,
            Key.session: push.sessionId,
            Key.kind: push.kind.rawValue,
        ]
        info[Key.request] = push.requestId
        userInfo = info
    }

    /// The `userInfo` keys of an opened push.
    public enum Key {
        public static let host = "girard.host"
        public static let session = "girard.session"
        public static let request = "girard.request"
        public static let kind = "girard.kind"
    }
}

/// The notification categories, one per kind, and their actions. Only a
/// permission is answered from the notification; the rest open the app.
public enum NotificationCategory {
    public static let allow = "girard.allow"
    public static let deny = "girard.deny"

    public static let kinds: [AttentionKind] = [
        .permission, .question, .plan, .elicitation, .mcpRequest, .computerAccess, .review, .error, .finished,
        .unknown,
    ]

    public static func id(_ kind: AttentionKind) -> String {
        "girard.\(kind.rawValue)"
    }

    public static func label(_ kind: AttentionKind) -> String {
        switch kind {
        case .permission: "Permission"
        case .question: "Question"
        case .plan: "Plan"
        case .elicitation: "Input needed"
        case .mcpRequest: "MCP request"
        case .computerAccess: "Computer access"
        case .review: "Review"
        case .error: "Error"
        case .finished: "Finished"
        case .unknown: "Needs you"
        }
    }
}
