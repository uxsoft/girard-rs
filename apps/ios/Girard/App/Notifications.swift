import GirardKit
import UIKit
import UserNotifications

/// iOS's notifications for the app: permission, the APNs token and the
/// categories the Notification Service Extension files pushes under.
struct SystemNotifications: PushPlatform {
    func requestAuthorization() async -> Bool {
        (try? await UNUserNotificationCenter.current().requestAuthorization(options: [.alert, .sound, .badge]))
            ?? false
    }

    func registerForRemoteNotifications() async {
        await MainActor.run { UIApplication.shared.registerForRemoteNotifications() }
    }

    func setCategories(lockOn: Bool) async {
        UNUserNotificationCenter.current().setNotificationCategories(Self.categories(lockOn: lockOn))
    }

    /// One category per kind; only a permission has actions. Both need the
    /// phone unlocked. With Girard's own lock on they open the app, which
    /// asks for Face ID before answering.
    static func categories(lockOn: Bool) -> Set<UNNotificationCategory> {
        let options: UNNotificationActionOptions = lockOn ? [.foreground, .authenticationRequired] : [.authenticationRequired]
        let allow = UNNotificationAction(identifier: NotificationCategory.allow, title: "Allow", options: options)
        let deny = UNNotificationAction(
            identifier: NotificationCategory.deny, title: "Deny", options: options.union(.destructive))
        return Set(
            NotificationCategory.kinds.map { kind in
                UNNotificationCategory(
                    identifier: NotificationCategory.id(kind), actions: kind == .permission ? [allow, deny] : [],
                    intentIdentifiers: [])
            })
    }
}

/// Owns the app model so notification taps and actions that start the app
/// in the background reach it, and hears the APNs token.
@MainActor final class AppDelegate: NSObject, UIApplicationDelegate, UNUserNotificationCenterDelegate {
    let app: AppModel

    override init() {
        app = AppModel.launch()
        super.init()
    }

    func application(
        _ application: UIApplication, didFinishLaunchingWithOptions launchOptions: [UIApplication.LaunchOptionsKey: Any]?
    ) -> Bool {
        UNUserNotificationCenter.current().delegate = self
        Task { await app.push.launch() }
        return true
    }

    func application(_ application: UIApplication, didRegisterForRemoteNotificationsWithDeviceToken deviceToken: Data) {
        Task { await app.push.received(token: deviceToken) }
    }

    func application(_ application: UIApplication, didFailToRegisterForRemoteNotificationsWithError error: any Error) {
        // No token, so nothing to tell the computers; the switch stays as set.
    }

    nonisolated func userNotificationCenter(
        _ center: UNUserNotificationCenter, willPresent notification: UNNotification
    ) async -> UNNotificationPresentationOptions {
        // The computer doesn't push a session this phone is looking at.
        [.banner, .list, .sound]
    }

    nonisolated func userNotificationCenter(
        _ center: UNUserNotificationCenter, didReceive response: UNNotificationResponse
    ) async {
        guard let route = PushRoute(userInfo: response.notification.request.content.userInfo) else { return }
        let action = response.actionIdentifier
        await handle(route, action: action)
    }

    private func handle(_ route: PushRoute, action: String) async {
        let choice: PermissionChoice? =
            switch action {
            case NotificationCategory.allow: .allow
            case NotificationCategory.deny: .deny
            default: nil
            }
        guard let choice else {
            app.openPush(route)
            return
        }
        if app.lock.isEnabled {
            // A foreground action: Girard is opening, and asks first.
            Task { await app.answerFromPush(route, choice: choice) }
        } else if let failure = await app.respondFromNotification(route, choice: choice) {
            await Self.tell("Couldn’t answer", failure, thread: route.sessionId)
        }
    }

    /// A local notification, for an answer from a notification that failed.
    private static func tell(_ title: String, _ body: String, thread: String) async {
        let content = UNMutableNotificationContent()
        content.title = title
        content.body = body
        content.threadIdentifier = thread
        try? await UNUserNotificationCenter.current().add(
            UNNotificationRequest(identifier: UUID().uuidString, content: content, trigger: nil))
    }
}
