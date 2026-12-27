import Foundation
import GirardKit
#if canImport(GirardKitTesting)
    import GirardKitTesting
#endif
import Testing

@testable import Girard

@Suite struct FormattingTests {
    @Test func times() {
        let now = Date(timeIntervalSince1970: 1_000_000)
        let ms = { (seconds: Double) in Int64((1_000_000 - seconds) * 1000) }
        #expect(Format.age(sinceMs: ms(5), now: now) == "now")
        #expect(Format.age(sinceMs: ms(120), now: now) == "2m")
        #expect(Format.age(sinceMs: ms(3 * 3600), now: now) == "3h")
        #expect(Format.age(sinceMs: ms(30 * 3600), now: now) == "Yesterday")
        #expect(Format.age(sinceMs: ms(3 * 86_400), now: now) == "3d")
        #expect(Format.elapsed(72) == "1:12")
        #expect(Format.elapsed(3725) == "1:02:05")
    }

    @Test func codesAndFingerprints() {
        #expect(Format.code("482913") == "482 913")
        #expect(Format.fingerprint("ndx56faouk6d3ik6sh2xqzwjsu") == "ndx5 6fao uk6d 3ik6 sh2x qzwj su")
    }

    @Test func sessionsGroupLikeTheSidebar() {
        let fixtures = Fixtures(now: fixedNow)
        let girard = fixtures.sessions.filter { $0.projectId == "p-girard" }
        let groups = SessionGroup.group(girard)
        #expect(groups.map(\.group) == [.needsYou, .working, .idle])
        #expect(groups[0].sessions.map(\.title) == ["Fix the login redirect", "Search across sessions"])
        #expect(groups[2].sessions.first?.title == "Windows build and release")
        #expect(SessionGroup.group(girard, matching: "export").flatMap(\.sessions).map(\.title) == [
            "Export a transcript as Markdown"
        ])
        #expect(SessionGroup.group(girard, matching: "codex").count == 1)
        #expect(SessionGroup.meta(girard[0]) == "Ticket · permission · Claude Code")
        #expect(SessionGroup.meta(girard[3]) == "Ticket · failed · Claude Code")
    }

    @MainActor @Test func theLockAsksBeforeTurningOff() async {
        let authenticator = FakeAuthenticator(answer: true)
        let settings = SettingsStore(defaults: testDefaults())
        settings.lockAfter = .immediately
        let lock = AppLock(settings: settings, authenticator: authenticator)
        #expect(!lock.isLocked && !lock.isEnabled)
        #expect(await lock.authorize("x"))
        #expect(authenticator.asks == 0)
        await lock.setEnabled(true)
        #expect(lock.isEnabled && authenticator.asks == 1)
        lock.didEnterBackground()
        #expect(lock.isLocked)
        authenticator.set(false)
        await lock.unlock()
        #expect(lock.isLocked)
        await lock.setEnabled(false)
        #expect(lock.isEnabled)
        authenticator.set(true)
        await lock.unlock()
        #expect(!lock.isLocked)
    }
}
