import Foundation
import Observation

/// Checks that the owner is holding the phone: Face ID, Touch ID or the
/// passcode. `LocalAuthentication` in the app, scripted in tests.
protocol Authenticator: Sendable {
    /// Whether this device can authenticate at all.
    var isAvailable: Bool { get }
    func authenticate(reason: String) async -> Bool
}

/// The optional lock: when on, Girard opens locked, locks again when it
/// comes back after ``SettingsStore/lockAfter`` in the background, and
/// every card answer needs the owner again.
@MainActor @Observable final class AppLock {
    private let settings: SettingsStore
    private let authenticator: any Authenticator
    /// Time away is measured on a clock that keeps counting while the phone
    /// sleeps and that changing the date can't move.
    private let clock: @Sendable () -> ContinuousClock.Instant
    private(set) var isLocked: Bool
    /// Face ID or the passcode is on screen, for any of the lock's asks.
    var isAuthenticating: Bool { prompts > 0 }
    private var prompts = 0
    /// The unlock under way, which a second unlock waits for.
    private var unlocking: Task<Void, Never>?
    /// When the app last left the foreground, until it comes back.
    private var backgroundedAt: ContinuousClock.Instant?

    init(
        settings: SettingsStore, authenticator: any Authenticator,
        clock: @escaping @Sendable () -> ContinuousClock.Instant = { .now }
    ) {
        self.settings = settings
        self.authenticator = authenticator
        self.clock = clock
        isLocked = settings.requireFaceID
    }

    var isEnabled: Bool { settings.requireFaceID }
    var isAvailable: Bool { authenticator.isAvailable }

    /// Notes when the app left the foreground; locks at once when it should
    /// lock immediately, so the app switcher's snapshot is the lock.
    func didEnterBackground() {
        backgroundedAt = backgroundedAt ?? clock()
        if isEnabled && settings.lockAfter == .immediately {
            isLocked = true
        }
    }

    /// Locks when the app was away at least ``SettingsStore/lockAfter``.
    func willEnterForeground() {
        defer { backgroundedAt = nil }
        guard isEnabled, let backgroundedAt else { return }
        if backgroundedAt.duration(to: clock()) >= .seconds(settings.lockAfter.rawValue) {
            isLocked = true
        }
    }

    /// Asks the owner to unlock. A call while an unlock is already asking
    /// waits for that one, so both see how it ended.
    func unlock() async {
        guard isLocked else { return }
        if let unlocking {
            await unlocking.value
            return
        }
        let task = Task {
            if await ask("Unlock Girard") {
                isLocked = false
            }
        }
        unlocking = task
        await task.value
        unlocking = nil
    }

    /// Asks for the owner before an answer goes to a computer, when the lock is on.
    func authorize(_ reason: String) async -> Bool {
        guard isEnabled else { return true }
        return await ask(reason)
    }

    /// Turns the lock on or off; both need the owner, so a borrowed phone
    /// can't switch it off.
    func setEnabled(_ on: Bool) async {
        guard on != isEnabled else { return }
        guard await ask(on ? "Turn on Face ID for Girard" : "Turn off Face ID for Girard") else { return }
        settings.requireFaceID = on
    }

    private func ask(_ reason: String) async -> Bool {
        prompts += 1
        defer { prompts -= 1 }
        return await authenticator.authenticate(reason: reason)
    }
}
