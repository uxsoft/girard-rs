import Foundation
import Synchronization
import Testing

@testable import GirardKit

/// One end of an in-memory connection.
final class MemoryTransport: FrameTransport {
    let frames: AsyncThrowingStream<Data, Error>
    private let incoming: AsyncThrowingStream<Data, Error>.Continuation
    private let peer: AsyncThrowingStream<Data, Error>.Continuation

    private init(
        frames: AsyncThrowingStream<Data, Error>, incoming: AsyncThrowingStream<Data, Error>.Continuation,
        peer: AsyncThrowingStream<Data, Error>.Continuation
    ) {
        self.frames = frames
        self.incoming = incoming
        self.peer = peer
    }

    static func pair() -> (MemoryTransport, MemoryTransport) {
        let (a, aIn) = AsyncThrowingStream<Data, Error>.makeStream()
        let (b, bIn) = AsyncThrowingStream<Data, Error>.makeStream()
        return (
            MemoryTransport(frames: a, incoming: aIn, peer: bIn),
            MemoryTransport(frames: b, incoming: bIn, peer: aIn)
        )
    }

    func send(_ frame: Data) async throws {
        peer.yield(frame)
    }

    func close() async {
        peer.finish()
        incoming.finish()
    }

    struct Dropped: Error {}

    /// Breaks the connection for both ends, as a lost network would.
    func drop() {
        peer.finish(throwing: Dropped())
        incoming.finish(throwing: Dropped())
    }
}

/// Hands out connections: each `connect` makes a pair and queues the host
/// end for the test to accept.
final class Switchboard: Sendable {
    let hostEnds: AsyncStream<MemoryTransport>
    private let queue: AsyncStream<MemoryTransport>.Continuation
    private let count = Mutex(0)

    /// How many connections were made.
    var connections: Int { count.withLock { $0 } }

    init() {
        (hostEnds, queue) = AsyncStream<MemoryTransport>.makeStream()
    }

    var connect: HostConnection.Connect {
        { [queue, self] in
            count.withLock { $0 += 1 }
            let (controller, host) = MemoryTransport.pair()
            queue.yield(host)
            return controller
        }
    }
}

/// The host side of a session, driven by one test: runs the responder
/// handshake, then reads controller messages and sends host messages.
final class TestHost {
    let transport: MemoryTransport
    private var frames: AsyncThrowingStream<Data, Error>.Iterator
    private var session: NoiseSession
    private var reassembler = Reassembler()

    private init(transport: MemoryTransport, frames: AsyncThrowingStream<Data, Error>.Iterator, session: NoiseSession) {
        self.transport = transport
        self.frames = frames
        self.session = session
    }

    static func accept(_ transport: MemoryTransport, side: HandshakeSide, host: HostId) async throws -> TestHost {
        var frames = transport.frames.makeAsyncIterator()
        var handshake = try Handshake(side: side, host: host)
        guard let first = try await frames.next() else { throw MemoryTransport.Dropped() }
        _ = try handshake.read(first)
        try await transport.send(handshake.write())
        return TestHost(transport: transport, frames: frames, session: try handshake.intoSession())
    }

    var handshakeHash: Data { session.handshakeHash }
    var remoteStatic: Data? { session.remoteStatic }

    func receive() async throws -> ControllerMessage {
        while true {
            guard let frame = try await frames.next() else { throw MemoryTransport.Dropped() }
            if let json = try reassembler.push(session.open(frame)) {
                return try ProtocolJSON.decode(ControllerMessage.self, from: json)
            }
        }
    }

    /// The next request, with its id.
    func receiveRequest() async throws -> Request {
        guard case .request(let request) = try await receive() else {
            Issue.record("expected a request")
            throw MemoryTransport.Dropped()
        }
        return request
    }

    func send(_ message: HostMessage) async throws {
        try await send(json: try ProtocolJSON.encode(message))
    }

    /// Sends any JSON, such as a message this version can't decode.
    func send(json: Data) async throws {
        for frame in Framing.split(json) {
            try await transport.send(session.seal(frame))
        }
    }

    func reply(_ id: UInt64, _ reply: Reply) async throws {
        try await send(.response(Response(id: id, ok: reply)))
    }
}

/// Collects values from a `@Sendable` callback.
actor Collector<T: Sendable> {
    private(set) var values: [T] = []

    func append(_ value: T) {
        values.append(value)
    }
}
