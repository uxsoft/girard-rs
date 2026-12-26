import Foundation
import GirardKit

/// A scripted ``HostConnecting``: each request is answered by `handler`,
/// and the test drives events and connection states by hand.
public actor FakeHostConnection: HostConnecting {
    public typealias Handler = @Sendable (Call) async throws -> Reply

    public nonisolated let host: PairedHost
    public var role: Role?
    public var hostInfo: PeerInfo? = PeerInfo(name: "Jan’s workstation", version: "0.1.40", platform: "linux")
    public var hostProtocol: Version? = protocolVersion
    /// Every request, in order.
    public private(set) var calls: [Call] = []
    public private(set) var starts = 0
    public private(set) var closes = 0
    /// Thrown by ``start()`` when set.
    public var startError: (any Error)?
    private var handler: Handler
    private var eventStreams: [UUID: AsyncStream<Event>.Continuation] = [:]
    private var stateStreams: [UUID: AsyncStream<ConnectionState>.Continuation] = [:]

    public init(
        host: PairedHost = .fixture(), role: Role = .full, startError: (any Error)? = nil,
        handler: @escaping Handler = { _ in .done }
    ) {
        self.host = host
        self.role = role
        self.startError = startError
        self.handler = handler
    }

    /// A connection that answers from `fixtures` the way the desktop would.
    public static func serving(
        _ fixtures: Fixtures, host: PairedHost = .fixture(), role: Role = .full, startError: (any Error)? = nil
    ) -> FakeHostConnection {
        FakeHostConnection(host: host, role: role, startError: startError) { call in
            try LoopbackHost.answer(call, from: fixtures)
        }
    }

    public func setHandler(_ handler: @escaping Handler) {
        self.handler = handler
    }

    public func setStartError(_ error: (any Error)?) {
        startError = error
    }

    /// As if the host ran an older Girard.
    public func setProtocol(_ version: Version) {
        hostProtocol = version
    }

    public func setRole(_ role: Role) {
        self.role = role
    }

    public func start() async throws {
        starts += 1
        report(.connecting)
        if let startError {
            throw startError
        }
        report(.connected(role ?? .view))
    }

    public func close() async {
        closes += 1
        report(.closed(nil))
        for continuation in eventStreams.values {
            continuation.finish()
        }
        for continuation in stateStreams.values {
            continuation.finish()
        }
        eventStreams = [:]
        stateStreams = [:]
    }

    public func request(_ call: Call) async throws -> Reply {
        calls.append(call)
        return try await handler(call)
    }

    public func subscribe(sessionId: String, fromIx: UInt32?, limit: UInt32?) async throws -> Snapshot {
        guard case .snapshot(let snapshot) = try await request(
            .sessionSubscribe(sessionId: sessionId, fromIx: fromIx, limit: limit))
        else { throw HostConnectionError.unexpected("expected a snapshot") }
        return snapshot
    }

    public func unsubscribe(sessionId: String) async throws {
        _ = try await request(.sessionUnsubscribe(sessionId: sessionId))
    }

    public func events() -> AsyncStream<Event> {
        let (stream, continuation) = AsyncStream<Event>.makeStream()
        eventStreams[UUID()] = continuation
        return stream
    }

    public func states() -> AsyncStream<ConnectionState> {
        let (stream, continuation) = AsyncStream<ConnectionState>.makeStream()
        stateStreams[UUID()] = continuation
        return stream
    }

    /// Sends `event` to every ``events()`` stream.
    public func emit(_ event: Event) {
        for continuation in eventStreams.values {
            continuation.yield(event)
        }
    }

    /// Reports `state` to every ``states()`` stream.
    public func report(_ state: ConnectionState) {
        for continuation in stateStreams.values {
            continuation.yield(state)
        }
    }

    /// How many streams listen, so a test can wait for a model to attach.
    public var listeners: Int { eventStreams.count + stateStreams.count }
}
