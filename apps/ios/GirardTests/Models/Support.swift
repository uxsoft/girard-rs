import Foundation
import GirardKit
#if canImport(GirardKitTesting)
    import GirardKitTesting
#endif
import Synchronization
import Testing

@testable import Girard

/// Makes a fake connection per host and keeps them for the test.
final class FakeConnections: Sendable {
    private let made = Mutex<[String: FakeHostConnection]>([:])
    private let build: @Sendable (PairedHost) -> FakeHostConnection

    init(_ build: @escaping @Sendable (PairedHost) -> FakeHostConnection = { .serving(Fixtures(), host: $0) }) {
        self.build = build
    }

    func make(_ host: PairedHost) -> FakeHostConnection {
        let connection = build(host)
        made.withLock { $0[host.hostId.rawValue] = connection }
        return connection
    }

    /// The latest connection made for `host`.
    func latest(_ host: HostId) -> FakeHostConnection? {
        made.withLock { $0[host.rawValue] }
    }
}

/// An owner check that answers as told, optionally after a while, and
/// counts the asks.
final class FakeAuthenticator: Authenticator {
    private let state: Mutex<(answer: Bool, asks: Int)>
    private let delay: Duration

    init(answer: Bool = true, delay: Duration = .zero) {
        state = Mutex((answer, 0))
        self.delay = delay
    }

    var isAvailable: Bool { true }
    var asks: Int { state.withLock { $0.asks } }

    func set(_ answer: Bool) {
        state.withLock { $0.answer = answer }
    }

    func authenticate(reason: String) async -> Bool {
        state.withLock { $0.asks += 1 }
        if delay > .zero {
            try? await Task.sleep(for: delay)
        }
        return state.withLock { $0.answer }
    }
}

let fixedNow = Date(timeIntervalSince1970: 1_796_000_000)

func testDeps(
    hosts: [PairedHost] = [.fixture()], connections: FakeConnections = FakeConnections(),
    authenticator: FakeAuthenticator = FakeAuthenticator(), store: any SecretStore = InMemorySecretStore(),
    push: any PushPlatform = NoPush(),
    pair: @escaping Dependencies.Pair = { _, _, _, _, _ in throw HostConnectionError.closed }
) throws -> Dependencies {
    let keychain = GirardKeychain(store: store)
    for host in hosts {
        try keychain.save(host)
    }
    return Dependencies(
        keychain: keychain, client: PeerInfo(name: "Girard for iOS", version: "1", platform: "ios"),
        makeConnection: { host, _, _ in connections.make(host) }, pair: pair, authenticator: authenticator,
        now: { fixedNow }, defaultDeviceName: "iPhone",
        retry: ReconnectPolicy(initial: .milliseconds(10), multiplier: 1, maximum: .milliseconds(10), jitter: 0),
        push: push)
}

/// iOS's notifications, scripted: whether the user allows them, and what
/// the app asked for.
final class FakePush: PushPlatform {
    private let state = Mutex<
        (allow: Bool, authorization: PushAuthorization, asks: Int, registrations: Int, categories: [Bool])
    >((true, .notAsked, 0, 0, []))

    init(allow: Bool = true, authorization: PushAuthorization = .notAsked) {
        state.withLock {
            $0.allow = allow
            $0.authorization = authorization
        }
    }

    var asks: Int { state.withLock { $0.asks } }
    var registrations: Int { state.withLock { $0.registrations } }
    /// `lockOn` for each time the categories were set.
    var categories: [Bool] { state.withLock { $0.categories } }

    /// As if changed in iOS Settings.
    func set(_ authorization: PushAuthorization) {
        state.withLock { $0.authorization = authorization }
    }

    func authorization() async -> PushAuthorization {
        state.withLock { $0.authorization }
    }

    func requestAuthorization() async -> Bool {
        state.withLock {
            $0.asks += 1
            $0.authorization = $0.allow ? .allowed : .denied
            return $0.allow
        }
    }

    func registerForRemoteNotifications() async {
        state.withLock { $0.registrations += 1 }
    }

    func setCategories(lockOn: Bool) async {
        state.withLock { $0.categories.append(lockOn) }
    }
}

func testDefaults() -> UserDefaults {
    let name = "girard-tests-\(UUID().uuidString)"
    let defaults = UserDefaults(suiteName: name)!
    defaults.removePersistentDomain(forName: name)
    return defaults
}

/// Waits up to two seconds for `condition`.
@MainActor func eventually(
    _ what: String = "condition", _ condition: @MainActor () async -> Bool, sourceLocation: SourceLocation = #_sourceLocation
) async {
    for _ in 0..<200 {
        if await condition() {
            return
        }
        try? await Task.sleep(for: .milliseconds(10))
    }
    Issue.record("timed out waiting for \(what)", sourceLocation: sourceLocation)
}

/// A keychain that refuses to save computers, as a locked or full one does.
final class HostRefusingStore: SecretStore {
    let inner = InMemorySecretStore()
    struct Refused: Error {}

    func read(_ account: String) throws -> Data? { try inner.read(account) }
    func delete(_ account: String) throws { try inner.delete(account) }
    func accounts() throws -> [String] { try inner.accounts() }
    func write(_ data: Data, account: String) throws {
        if account.hasPrefix("host.") {
            throw Refused()
        }
        try inner.write(data, account: account)
    }
}

/// A second computer.
let otherHost = PairedHost.fixture(name: "MacBook Pro", id: "hostfixture1111111111111111")
