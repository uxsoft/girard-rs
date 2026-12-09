import Foundation
import Observation

/// Checks that the owner is holding the phone: Face ID, Touch ID or the
/// passcode. `LocalAuthentication` in the app, scripted in tests.
protocol Authenticator: Sendable {
    /// Whether this device can authenticate at all.
    var isAvailable: Bool { get }
    func authenticate(reason: String) async -> Bool
}

/// The optional lock: when on, Girard opens locked and locks again when it
/// goes to the background, and every card answer needs the owner again.
@MainActor @Observable final class AppLock {
    private let settings: SettingsStore
    private let authenticator: any Authenticator
    private(set) var isLocked: Bool
    private(set) var isAuthenticating = false

    init(settings: SettingsStore, authenticator: any Authenticator) {
        self.settings = settings
        self.authenticator = authenticator
        isLocked = settings.requireFaceID
    }

    var isEnabled: Bool { settings.requireFaceID }
    var isAvailable: Bool { authenticator.isAvailable }

    /// Locks when the app leaves the foreground.
    func didEnterBackground() {
        if isEnabled {
            isLocked = true
        }
    }

    func unlock() async {
        guard isLocked, !isAuthenticating else { return }
        isAuthenticating = true
        defer { isAuthenticating = false }
        if await authenticator.authenticate(reason: "Unlock Girard") {
            isLocked = false
        }
    }

    /// Asks for the owner before an answer goes to a computer, when the lock is on.
    func authorize(_ reason: String) async -> Bool {
        guard isEnabled else { return true }
        return await authenticator.authenticate(reason: reason)
    }

    /// Turns the lock on or off; both need the owner, so a borrowed phone
    /// can't switch it off.
    func setEnabled(_ on: Bool) async {
        guard on != isEnabled else { return }
        guard await authenticator.authenticate(reason: on ? "Turn on Face ID for Girard" : "Turn off Face ID for Girard")
        else { return }
        settings.requireFaceID = on
    }
}
