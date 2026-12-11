import Foundation
import Synchronization
import Testing

@testable import Girard

/// A monotonic clock the test moves.
final class TestClock: Sendable {
    private let time = Mutex(ContinuousClock.now)
    var now: ContinuousClock.Instant { time.withLock { $0 } }
    func advance(_ seconds: Int) { time.withLock { $0 = $0.advanced(by: .seconds(seconds)) } }
}

@MainActor @Suite struct AppLockTests {
    func lock(after: LockAfter, enabled: Bool = true) -> (AppLock, SettingsStore, TestClock) {
        let settings = SettingsStore(defaults: testDefaults())
        settings.requireFaceID = enabled
        settings.lockAfter = after
        let clock = TestClock()
        return (AppLock(settings: settings, authenticator: FakeAuthenticator(), clock: { clock.now }), settings, clock)
    }

    @Test func opensLockedAndFiveMinutesIsTheDefault() async {
        let settings = SettingsStore(defaults: testDefaults())
        #expect(settings.lockAfter == .fiveMinutes)
        settings.requireFaceID = true
        let lock = AppLock(settings: settings, authenticator: FakeAuthenticator())
        #expect(lock.isLocked)
    }

    @Test func locksOnlyAfterItsTimeAway() async {
        let (lock, _, clock) = lock(after: .fiveMinutes)
        await lock.unlock()
        #expect(!lock.isLocked)

        lock.didEnterBackground()
        #expect(!lock.isLocked)
        clock.advance(299)
        lock.willEnterForeground()
        #expect(!lock.isLocked)

        // Each time away counts from when it left.
        lock.didEnterBackground()
        clock.advance(300)
        lock.willEnterForeground()
        #expect(lock.isLocked)
    }

    @Test func immediatelyLocksOnLeaving() async {
        let (lock, _, _) = lock(after: .immediately)
        await lock.unlock()
        lock.didEnterBackground()
        #expect(lock.isLocked)
    }

    @Test func offNeverLocks() {
        let (lock, _, clock) = lock(after: .oneMinute, enabled: false)
        lock.didEnterBackground()
        clock.advance(3600)
        lock.willEnterForeground()
        #expect(!lock.isLocked)
    }

    @Test func theChoiceIsKept() {
        let defaults = testDefaults()
        SettingsStore(defaults: defaults).lockAfter = .fifteenMinutes
        #expect(SettingsStore(defaults: defaults).lockAfter == .fifteenMinutes)
    }

    @Test func aLockTurnedOnBeforeItHadADelayStillLocksOnLeaving() {
        let defaults = testDefaults()
        defaults.set(true, forKey: SettingsStore.Keys.faceID)
        #expect(SettingsStore(defaults: defaults).lockAfter == .immediately)
        // Kept, so turning it off and on again doesn't change it.
        defaults.set(false, forKey: SettingsStore.Keys.faceID)
        #expect(SettingsStore(defaults: defaults).lockAfter == .immediately)
    }

    @Test func aSecondUnlockWaitsForTheFirst() async {
        let settings = SettingsStore(defaults: testDefaults())
        settings.requireFaceID = true
        let authenticator = FakeAuthenticator(delay: .milliseconds(50))
        let lock = AppLock(settings: settings, authenticator: authenticator)
        // The lock screen asks as it appears; an answer from a notification
        // asks too. One Face ID, and both see the app unlocked.
        let first = Task { await lock.unlock() }
        await eventually("the first ask") { lock.isAuthenticating }
        await lock.unlock()
        #expect(!lock.isLocked)
        await first.value
        #expect(authenticator.asks == 1)
        #expect(!lock.isAuthenticating)
    }
}
