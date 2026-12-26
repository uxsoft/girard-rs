import Foundation

/// What the app needs from a session to a host. ``HostConnection`` is the
/// real one; `GirardKitTesting.FakeHostConnection` scripts one for tests.
public protocol HostConnecting: AnyObject, Sendable {
    /// The host this connects to.
    var host: PairedHost { get }
    /// The device's role on the host, as of the last `welcome`.
    var role: Role? { get async }
    /// The host, as of the last `welcome`.
    var hostInfo: PeerInfo? { get async }
    /// The protocol the host speaks, as of the last `welcome`.
    var hostProtocol: Version? { get async }
    /// Connects and says hello; see ``HostConnection/start()``.
    func start() async throws
    /// Closes for good.
    func close() async
    /// Sends a request and waits for its reply.
    func request(_ call: Call) async throws -> Reply
    /// `session.subscribe`, renewed after a reconnect.
    func subscribe(sessionId: String, fromIx: UInt32?, limit: UInt32?) async throws -> Snapshot
    func unsubscribe(sessionId: String) async throws
    /// Events from the host, from now on.
    func events() async -> AsyncStream<Event>
    /// Connection state changes, from now on.
    func states() async -> AsyncStream<ConnectionState>
}

extension HostConnection: HostConnecting {}
