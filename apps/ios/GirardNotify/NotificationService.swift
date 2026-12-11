import GirardKit
import UserNotifications

/// Opens a sealed push with the push keys the app keeps in the shared
/// keychain group, so the relay and Apple only ever carry the generic alert.
final class NotificationService: UNNotificationServiceExtension {
    private var contentHandler: ((UNNotificationContent) -> Void)?
    private var original: UNNotificationContent?

    override func didReceive(
        _ request: UNNotificationRequest, withContentHandler contentHandler: @escaping (UNNotificationContent) -> Void
    ) {
        self.contentHandler = contentHandler
        original = request.content
        // The app's default keychain group, which this extension shares.
        let keys = (try? GirardKeychain(store: KeychainStore(accessGroup: nil)).pushKeysByHost()) ?? []
        deliver(NotificationBuilder.content(for: request.content, hosts: keys))
    }

    override func serviceExtensionTimeWillExpire() {
        if let original {
            deliver(original)
        }
    }

    private func deliver(_ content: UNNotificationContent) {
        contentHandler?(content)
        contentHandler = nil
    }
}
