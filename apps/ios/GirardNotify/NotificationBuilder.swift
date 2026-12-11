import Foundation
import GirardKit
import UserNotifications

/// Turns the generic push APNs delivers into what it says, on this phone:
/// the sealed blob in `g` opens with one paired computer's push key. Also
/// compiled into the app's tests.
enum NotificationBuilder {
    /// The opened notification, or `content` as it came ("Something needs
    /// you") when there's no blob or no key opens it.
    static func content(for content: UNNotificationContent, hosts: [(HostId, Data)]) -> UNNotificationContent {
        guard let g = content.userInfo["g"] as? String,
            let push = try? Push.open(hosts: hosts, g: g),
            let opened = content.mutableCopy() as? UNMutableNotificationContent
        else { return content }
        apply(PushContent(body: push.1, host: push.0), to: opened)
        return opened
    }

    /// Writes `push` into `content`, replacing its `userInfo` so the blob
    /// isn't kept.
    static func apply(_ push: PushContent, to content: UNMutableNotificationContent) {
        content.title = push.title
        content.subtitle = push.subtitle
        content.body = push.body
        content.threadIdentifier = push.threadId
        content.categoryIdentifier = push.categoryId
        content.userInfo = push.userInfo
    }
}
