import Foundation
import Synchronization
import Testing

@testable import Girard

/// A clock the test moves.
final class TestClock: Sendable {
    private let time = Mutex(fixedNow)
    var now: Date { time.withLock { $0 } }
    func advance(_ seconds: TimeInterval) { time.withLock { $0 += seconds } }
}

@MainActor @Suite struct AppLockTests {
    func lock(after: LockAfter, enabled: Bool = true) -> (AppLock, SettingsStore, TestClock) {
        let settings = SettingsStore(defaults: testDefaults())
        settings.requireFaceID = enabled
        settings.lockAfter = after
        let clock = TestClock()
        return (AppLock(settings: settings, authenticator: FakeAuthenticator(), now: { clock.now }), settings, clock)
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
}
