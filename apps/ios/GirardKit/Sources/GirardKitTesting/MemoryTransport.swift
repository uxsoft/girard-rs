import Foundation
import GirardKit
import Synchronization

/// One end of an in-memory connection.
public final class MemoryTransport: FrameTransport {
    public let frames: AsyncThrowingStream<Data, Error>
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

    public static func pair() -> (MemoryTransport, MemoryTransport) {
        let (a, aIn) = AsyncThrowingStream<Data, Error>.makeStream()
        let (b, bIn) = AsyncThrowingStream<Data, Error>.makeStream()
        return (
            MemoryTransport(frames: a, incoming: aIn, peer: bIn),
            MemoryTransport(frames: b, incoming: bIn, peer: aIn)
        )
    }

    public func send(_ frame: Data) async throws {
        peer.yield(frame)
    }

    public func close() async {
        peer.finish()
        incoming.finish()
    }

    public struct Dropped: Error {
        public init() {}
    }

    /// Breaks the connection for both ends, as a lost network would.
    public func drop() {
        peer.finish(throwing: Dropped())
        incoming.finish(throwing: Dropped())
    }
}

/// Hands out connections: each `connect` makes a pair and queues the host
/// end for the test to accept.
public final class Switchboard: Sendable {
    public let hostEnds: AsyncStream<MemoryTransport>
    private let queue: AsyncStream<MemoryTransport>.Continuation
    private let count = Mutex(0)

    /// How many connections were made.
    public var connections: Int { count.withLock { $0 } }

    public init() {
        (hostEnds, queue) = AsyncStream<MemoryTransport>.makeStream()
    }

    public var connect: HostConnection.Connect {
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
public final class TestHost {
    public let transport: MemoryTransport
    private var frames: AsyncThrowingStream<Data, Error>.Iterator
    private var session: NoiseSession
    private var reassembler = Reassembler()

    private init(transport: MemoryTransport, frames: AsyncThrowingStream<Data, Error>.Iterator, session: NoiseSession) {
        self.transport = transport
        self.frames = frames
        self.session = session
    }

    public static func accept(_ transport: MemoryTransport, side: HandshakeSide, host: HostId) async throws -> TestHost {
        var frames = transport.frames.makeAsyncIterator()
        var handshake = try Handshake(side: side, host: host)
        guard let first = try await frames.next() else { throw MemoryTransport.Dropped() }
        _ = try handshake.read(first)
        try await transport.send(handshake.write())
        return TestHost(transport: transport, frames: frames, session: try handshake.intoSession())
    }

    public var handshakeHash: Data { session.handshakeHash }
    public var remoteStatic: Data? { session.remoteStatic }

    public func receive() async throws -> ControllerMessage {
        while true {
            guard let frame = try await frames.next() else { throw MemoryTransport.Dropped() }
            if let json = try reassembler.push(session.open(frame)) {
                return try ProtocolJSON.decode(ControllerMessage.self, from: json)
            }
        }
    }

    public struct NotARequest: Error {
        public let message: ControllerMessage
    }

    /// The next request, with its id.
    public func receiveRequest() async throws -> Request {
        let message = try await receive()
        guard case .request(let request) = message else { throw NotARequest(message: message) }
        return request
    }

    public func send(_ message: HostMessage) async throws {
        try await send(json: try ProtocolJSON.encode(message))
    }

    /// Sends any JSON, such as a message this version can't decode.
    public func send(json: Data) async throws {
        for frame in Framing.split(json) {
            try await transport.send(session.seal(frame))
        }
    }

    public func reply(_ id: UInt64, _ reply: Reply) async throws {
        try await send(.response(Response(id: id, ok: reply)))
    }
}
