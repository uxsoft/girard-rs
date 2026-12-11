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
        categoryId = NotificationCategory.id(push.kind, answerable: push.requestId != nil)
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
    /// Allow and Deny answered in the background (Girard's lock off)…
    public static let allow = "girard.allow"
    public static let deny = "girard.deny"
    /// …or by opening Girard, which asks for Face ID first (lock on). The
    /// identifier, not the lock's state when it's tapped, says which: it's
    /// what the action was registered as.
    public static let allowInApp = "girard.allow.app"
    public static let denyInApp = "girard.deny.app"
    /// A push that can't be answered from the notification, such as a
    /// permission from a computer that doesn't send its request id.
    public static let openOnly = "girard.open"

    /// What an action identifier answers, and whether it opened Girard.
    public static func choice(_ action: String) -> (choice: PermissionChoice, inApp: Bool)? {
        switch action {
        case allow: (.allow, false)
        case deny: (.deny, false)
        case allowInApp: (.allow, true)
        case denyInApp: (.deny, true)
        default: nil
        }
    }

    /// The category for a push of `kind`: its own, unless it has actions
    /// but no request id to answer by.
    public static func id(_ kind: AttentionKind, answerable: Bool) -> String {
        kind == .permission && !answerable ? openOnly : id(kind)
    }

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
