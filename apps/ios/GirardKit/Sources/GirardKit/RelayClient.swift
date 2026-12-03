import Foundation

#if canImport(FoundationNetworking)
    import FoundationNetworking
#endif

/// A connection that carries Noise messages, one per frame, in order.
/// ``RelayConnection`` is the real one; tests use an in-memory pair.
public protocol FrameTransport: Sendable {
    /// Sends one Noise message.
    func send(_ frame: Data) async throws
    /// The other side's Noise messages, in order. The stream finishes when
    /// the connection closes, or throws why it broke. Iterate it once.
    var frames: AsyncThrowingStream<Data, Error> { get }
    func close() async
}

public enum RelayClientError: Error, Equatable, Sendable {
    /// The relay refused the connection, e.g. `unavailable` when the host is
    /// offline or this device isn't allowed.
    case refused(RelayError, String)
    /// The relay didn't challenge and accept this client in time.
    case timeout
    /// The relay broke the protocol.
    case protocolViolation(String)
    case badURL
}

/// Dials `/v1/connect/{host}` on a relay: answers its challenge with this
/// device's relay key, then carries binary frames.
public struct RelayClient: Sendable {
    /// How long the challenge, the answer and `ready` may take together.
    public static let authTimeout: Duration = .seconds(10)
    public static let pingInterval: Duration = .seconds(20)

    /// The relay's base URL from the pairing offer, `wss://…`.
    public var relay: String
    public var host: HostId
    public var key: RelayKey
    /// The pairing token hash, when pairing.
    public var pairingToken: Data?
    public var session: URLSession

    public init(relay: String, host: HostId, key: RelayKey, pairingToken: Data? = nil, session: URLSession = .shared) {
        self.relay = relay
        self.host = host
        self.key = key
        self.pairingToken = pairingToken
        self.session = session
    }

    /// `/v1/connect/{host}` under the relay's base path, keeping its query.
    public var url: URL? {
        guard var components = URLComponents(string: relay) else { return nil }
        var path = components.path
        while path.hasSuffix("/") {
            path.removeLast()
        }
        components.path = path + Relay.connectPath(host: host)
        components.fragment = nil
        return components.url
    }

    /// Connects and authenticates; returns once the relay says `ready`.
    public func connect() async throws -> RelayConnection {
        guard let url else { throw RelayClientError.badURL }
        try checkRelay(relay)
        let task = session.webSocketTask(with: url)
        task.maximumMessageSize = Relay.maxControl + Relay.maxControllerFrame
        task.resume()
        do {
            try await withTimeout(Self.authTimeout, cancelling: task) { [host, key, pairingToken] in
                try await Self.authenticate(task, host: host, key: key, pairingToken: pairingToken)
            }
            return RelayConnection(task: task)
        } catch {
            task.cancel(with: .goingAway, reason: nil)
            throw error
        }
    }

    /// Answers the relay's challenge and waits for `ready`.
    private static func authenticate(
        _ task: URLSessionWebSocketTask, host: HostId, key: RelayKey, pairingToken: Data?
    ) async throws {
        guard case .challenge(let nonce, _) = try await receiveControl(task) else {
            throw RelayClientError.protocolViolation("expected a challenge")
        }
        let message = Relay.authMessage(role: .controller, nonce: nonce, host: host)
        let auth = ClientMessage.authController(
            relayPublic: key.publicKey, signature: try key.sign(message), pairingToken: pairingToken)
        let json = try ProtocolJSON.encode(auth)
        try await task.send(.string(String(decoding: json, as: UTF8.self)))
        while true {
            switch try await receiveControl(task) {
            case .ready:
                return
            case .error(let code, let message):
                throw RelayClientError.refused(code, message)
            case .unknown:
                continue
            default:
                throw RelayClientError.protocolViolation("expected ready")
            }
        }
    }

    /// The next control message; a binary frame before `ready` is a
    /// protocol violation.
    private static func receiveControl(_ task: URLSessionWebSocketTask) async throws -> RelayMessage {
        switch try await task.receive() {
        case .string(let text):
            return try ProtocolJSON.decode(RelayMessage.self, from: Data(text.utf8))
        case .data:
            throw RelayClientError.protocolViolation("data before ready")
        @unknown default:
            throw RelayClientError.protocolViolation("unknown frame")
        }
    }
}

/// An authenticated relay socket: binary frames both ways, pinged every
/// ``RelayClient/pingInterval``.
public final class RelayConnection: FrameTransport {
    private let task: URLSessionWebSocketTask
    private let continuation: AsyncThrowingStream<Data, Error>.Continuation
    private let receiver: Task<Void, Never>
    private let pinger: Task<Void, Never>
    public let frames: AsyncThrowingStream<Data, Error>

    init(task: URLSessionWebSocketTask) {
        self.task = task
        let (frames, continuation) = AsyncThrowingStream<Data, Error>.makeStream()
        self.frames = frames
        self.continuation = continuation
        receiver = Task {
            do {
                while true {
                    switch try await task.receive() {
                    case .data(let frame):
                        guard frame.count <= Relay.maxControllerFrame else {
                            throw ProtocolError.malformed("frame over the limit")
                        }
                        continuation.yield(frame)
                    case .string(let text):
                        // Control messages after `ready`: only a refusal matters.
                        if case .error(let code, let message) = try? ProtocolJSON.decode(
                            RelayMessage.self, from: Data(text.utf8))
                        {
                            throw RelayClientError.refused(code, message)
                        }
                    @unknown default:
                        break
                    }
                }
            } catch {
                continuation.finish(throwing: error)
            }
            task.cancel(with: .goingAway, reason: nil)
        }
        pinger = Task {
            while !Task.isCancelled {
                do {
                    try await Task.sleep(for: RelayClient.pingInterval)
                    try await withCheckedThrowingContinuation { (done: CheckedContinuation<Void, Error>) in
                        task.sendPing { error in
                            if let error {
                                done.resume(throwing: error)
                            } else {
                                done.resume()
                            }
                        }
                    }
                } catch {
                    // A failed ping ends the connection; the receiver reports it.
                    if !Task.isCancelled {
                        task.cancel(with: .goingAway, reason: nil)
                    }
                    return
                }
            }
        }
    }

    public func send(_ frame: Data) async throws {
        guard frame.count <= Relay.maxControllerFrame else { throw ProtocolError.tooLarge }
        try await task.send(.data(frame))
    }

    public func close() async {
        pinger.cancel()
        receiver.cancel()
        task.cancel(with: .normalClosure, reason: nil)
        continuation.finish()
    }
}

/// How long to wait before each reconnect: exponential backoff with jitter.
public struct ReconnectPolicy: Sendable {
    public var initial: Duration
    public var multiplier: Double
    public var maximum: Duration
    /// The fraction each delay may vary by, either way.
    public var jitter: Double

    public init(initial: Duration = .seconds(1), multiplier: Double = 2, maximum: Duration = .seconds(30), jitter: Double = 0.2) {
        self.initial = initial
        self.multiplier = multiplier
        self.maximum = maximum
        self.jitter = jitter
    }

    /// Reconnects at once; for tests.
    public static let immediate = ReconnectPolicy(initial: .zero, multiplier: 1, maximum: .zero, jitter: 0)

    /// The delay before reconnect attempt `attempt` (1-based).
    public func delay(attempt: Int) -> Duration {
        let base = initial.seconds * pow(multiplier, Double(max(attempt - 1, 0)))
        let capped = min(base, maximum.seconds)
        let factor = jitter > 0 ? Double.random(in: (1 - jitter)...(1 + jitter)) : 1
        return .seconds(min(capped * factor, maximum.seconds * (1 + jitter)))
    }
}

extension Duration {
    var seconds: Double {
        let (seconds, attoseconds) = components
        return Double(seconds) + Double(attoseconds) / 1e18
    }
}

/// Runs `operation`, cancelling `task` and throwing ``RelayClientError/timeout``
/// if it takes longer than `limit`.
private func withTimeout<T: Sendable>(
    _ limit: Duration, cancelling task: URLSessionWebSocketTask, _ operation: @escaping @Sendable () async throws -> T
) async throws -> T {
    try await withThrowingTaskGroup(of: T?.self, returning: T.self) { group in
        group.addTask { try await operation() }
        group.addTask {
            try await Task.sleep(for: limit)
            return nil
        }
        defer { group.cancelAll() }
        guard let first = try await group.next(), let value = first else {
            task.cancel(with: .goingAway, reason: nil)
            throw RelayClientError.timeout
        }
        return value
    }
}
