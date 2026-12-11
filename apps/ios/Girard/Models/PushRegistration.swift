import Foundation
import GirardKit
import Observation

/// What the app asks of iOS's notifications: UserNotifications and UIKit
/// in the app, scripted in tests.
protocol PushPlatform: Sendable {
    /// Whether alerts are allowed now, as iOS Settings has it.
    func authorization() async -> PushAuthorization
    /// Asks the user to allow alerts; whether they did.
    func requestAuthorization() async -> Bool
    /// Asks APNs for a token, which arrives at ``PushRegistration/received(token:)``.
    func registerForRemoteNotifications() async
    /// One category per kind. With the lock on, Allow and Deny open Girard
    /// so it can ask for Face ID; with it off they answer in the background.
    func setCategories(lockOn: Bool) async
}

enum PushAuthorization: Sendable {
    case allowed, denied, notAsked
}

/// No notifications: the UI-test mode and previews.
struct NoPush: PushPlatform {
    func authorization() async -> PushAuthorization { .notAsked }
    func requestAuthorization() async -> Bool { false }
    func registerForRemoteNotifications() async {}
    func setCategories(lockOn: Bool) async {}
}

/// This phone's push token, and telling every paired computer about it
/// (`device.set_push`): the token while "Notify when something needs me" is
/// on, none while it's off, and whether finished turns push too.
@MainActor @Observable final class PushRegistration {
    private let settings: SettingsStore
    private let hub: HostHub
    private let platform: any PushPlatform
    private let defaults: UserDefaults
    /// The APNs token, hex, once iOS gave one.
    private(set) var token: String?
    /// iOS doesn't allow Girard's notifications: refused when asked, or
    /// turned off in iOS Settings since.
    private(set) var denied = false

    /// iOS's "allow notifications?" alert is up.
    private(set) var isAsking = false

    static let tokenKey = "apnsToken"

    init(settings: SettingsStore, hub: HostHub, platform: any PushPlatform, defaults: UserDefaults) {
        self.settings = settings
        self.hub = hub
        self.platform = platform
        self.defaults = defaults
        token = defaults.string(forKey: Self.tokenKey)
        hub.onConnected = { [weak self] host in
            await self?.send(to: host)
        }
    }

    /// What every computer should have for this phone.
    var desired: (token: String?, finished: Bool) {
        (settings.notifyNeedsMe ? token : nil, settings.notifyNeedsMe && settings.notifyFinished)
    }

    /// At launch: categories, and a fresh token when notifications are on,
    /// since APNs may have changed it.
    func launch() async {
        await platform.setCategories(lockOn: settings.requireFaceID)
        await refreshAuthorization()
        if settings.notifyNeedsMe {
            await platform.registerForRemoteNotifications()
        }
    }

    /// Matches the switch to iOS: one that's on while iOS doesn't allow
    /// alerts (turned off in iOS Settings, or turned on before turning it
    /// on asked iOS) goes off, and the computers stop pushing. At launch
    /// and each time Girard comes to the front.
    func refreshAuthorization() async {
        let authorization = await platform.authorization()
        denied = authorization == .denied
        guard settings.notifyNeedsMe, authorization != .allowed else { return }
        settings.notifyNeedsMe = false
        await sync()
    }

    /// The "Notify when something needs me" switch. Turning it on asks iOS
    /// first and stays off if refused.
    func setNeedsMe(_ on: Bool) async {
        if on {
            isAsking = true
            let allowed = await platform.requestAuthorization()
            isAsking = false
            guard allowed else {
                denied = true
                settings.notifyNeedsMe = false
                return
            }
            denied = false
            settings.notifyNeedsMe = true
            await platform.registerForRemoteNotifications()
        } else {
            settings.notifyNeedsMe = false
        }
        await sync()
    }

    /// The "Notify when a turn finishes" switch.
    func setFinished(_ on: Bool) async {
        settings.notifyFinished = on
        await sync()
    }

    /// The token APNs gave this app.
    func received(token data: Data) async {
        let hex = data.hex
        guard hex != token else { return }
        token = hex
        defaults.set(hex, forKey: Self.tokenKey)
        await sync()
    }

    /// Tells every connected computer; the others hear on connecting.
    func sync() async {
        for host in hub.hosts where host.status.isConnected {
            await send(to: host)
        }
    }

    /// Sends `desired` to one computer. The computer only records a change,
    /// so sending it on every connect is cheap.
    func send(to host: HostModel) async {
        let desired = desired
        _ = try? await host.request(.deviceSetPush(apnsToken: desired.token, finished: desired.finished))
    }
}

/// Where a notification leads, from the `userInfo` the Notification
/// Service Extension wrote (``PushContent``).
struct PushRoute: Hashable, Sendable {
    var hostId: HostId
    var sessionId: String
    var requestId: String?
    var kind: AttentionKind

    var ref: SessionRef { SessionRef(hostId: hostId, sessionId: sessionId) }

    /// As ``PushContent`` writes it, for a notification of Girard's own
    /// that leads to the same place.
    var userInfo: [String: String] {
        var info = [
            PushContent.Key.host: hostId.rawValue, PushContent.Key.session: sessionId,
            PushContent.Key.kind: kind.rawValue,
        ]
        info[PushContent.Key.request] = requestId
        return info
    }

    init(hostId: HostId, sessionId: String, requestId: String?, kind: AttentionKind) {
        self.hostId = hostId
        self.sessionId = sessionId
        self.requestId = requestId
        self.kind = kind
    }

    /// Nil for a push the extension couldn't open: it only says something
    /// needs you.
    init?(userInfo: [AnyHashable: Any]) {
        guard let host = userInfo[PushContent.Key.host] as? String,
            let session = userInfo[PushContent.Key.session] as? String
        else { return nil }
        hostId = HostId(host)
        sessionId = session
        requestId = userInfo[PushContent.Key.request] as? String
        kind = (userInfo[PushContent.Key.kind] as? String).flatMap(AttentionKind.init(rawValue:)) ?? .unknown
    }
}
