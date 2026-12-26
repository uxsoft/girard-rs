import Foundation

/// A host this device has paired with: what it needs to reach it again.
public struct PairedHost: Codable, Sendable, Equatable {
    /// The relay's base URL, `wss://…`.
    public var relay: String
    public var hostId: HostId
    /// The host's Noise static key.
    public var hostNoise: Data
    /// The host's relay key.
    public var hostRelay: Data
    /// This device's id on that host.
    public var deviceId: DeviceId
    /// The role granted at pairing; ``HostConnection/role`` has the current one.
    public var role: Role
    /// The host's name when it was paired.
    public var name: String
    public var pairedAt: Date

    public init(
        relay: String, hostId: HostId, hostNoise: Data, hostRelay: Data, deviceId: DeviceId, role: Role, name: String,
        pairedAt: Date
    ) {
        self.relay = relay
        self.hostId = hostId
        self.hostNoise = hostNoise
        self.hostRelay = hostRelay
        self.deviceId = deviceId
        self.role = role
        self.name = name
        self.pairedAt = pairedAt
    }
}

/// What pairing hands back: the host to save, and the key its pushes are
/// sealed with.
public struct PairingResult: Sendable, Equatable {
    public var host: PairedHost
    public var pushKey: Data

    public init(host: PairedHost, pushKey: Data) {
        self.host = host
        self.pushKey = pushKey
    }
}

public enum HostConnectionError: Error, Equatable, Sendable {
    /// The connection dropped before an answer came; retry once reconnected.
    case disconnected
    /// ``HostConnection/close()`` was called.
    case closed
    /// The host speaks another major version.
    case incompatible(Version)
    /// The host sent something out of place.
    case unexpected(String)
    /// The host declined the pairing.
    case rejected(String)
    /// The host doesn't know the method: it runs an older version.
    case unsupported(String)
    /// The host answered with an error.
    case rpc(RPCError)
    /// No answer came in time: to a request, or to the handshake.
    case timeout
}

/// The state of a ``HostConnection``, as ``HostConnection/states()`` reports it.
public enum ConnectionState: Sendable, Equatable {
    case connecting
    /// Connected, with the role the host gave this device.
    case connected(Role)
    /// Lost; reconnect attempt `attempt` is on its way.
    case reconnecting(attempt: Int)
    /// A subscription renewed after a reconnect, with the items missed.
    case resubscribed(Snapshot)
    /// Closed for good, with why when it wasn't asked for.
    case closed(String?)
}

/// One Noise KK session to a host, kept up across reconnects.
///
/// ``start()`` connects, runs the handshake and `hello`/`welcome`. Requests
/// are matched to responses by id; events go to every ``events()`` stream.
/// When the connection drops, pending requests fail with
/// ``HostConnectionError/disconnected``, and it reconnects with backoff and
/// renews each subscription from the last item it saw.
public actor HostConnection {
    public typealias Connect = @Sendable () async throws -> any FrameTransport

    public nonisolated let host: PairedHost
    private let keys: DeviceKeys
    private let client: PeerInfo
    private let capabilities: [String]
    private let connect: Connect
    private let policy: ReconnectPolicy
    private let requestTimeout: Duration
    private let handshakeTimeout: Duration

    /// The device's role on the host, as of the last `welcome`.
    public private(set) var role: Role?
    /// The host, as of the last `welcome`.
    public private(set) var hostInfo: PeerInfo?
    /// The protocol the host speaks, as of the last `welcome`.
    public private(set) var hostProtocol: Version?

    private struct Link {
        let generation: Int
        let transport: any FrameTransport
        var session: NoiseSession
        var reassembler = Reassembler()
        let outgoing: AsyncStream<Data>.Continuation
        var tasks: [Task<Void, Never>] = []
    }

    private struct Subscription {
        /// The last item index seen. A streaming reply re-sends its index,
        /// so a renewal starts there rather than after it.
        var lastIx: UInt32?
        var limit: UInt32?
    }

    private var link: Link?
    private var generation = 0
    /// An `establish()` is under way, from `start()` or a reconnect.
    private var establishing = false
    private var closing = false
    /// `finish(reason:)` ran: the streams are finished.
    private var finished = false
    private var nextId: UInt64 = 1
    private var pending: [UInt64: CheckedContinuation<Reply, Error>] = [:]
    private var timeouts: [UInt64: Task<Void, Never>] = [:]
    private var subscriptions: [String: Subscription] = [:]
    private var eventStreams: [UUID: AsyncStream<Event>.Continuation] = [:]
    private var stateStreams: [UUID: AsyncStream<ConnectionState>.Continuation] = [:]
    private var reconnecting: Task<Void, Never>?

    /// `requestTimeout` bounds each request; `handshakeTimeout` bounds the
    /// handshake and `welcome` of each connection attempt.
    public init(
        host: PairedHost, keys: DeviceKeys, client: PeerInfo, capabilities: [String] = ["push"],
        policy: ReconnectPolicy = ReconnectPolicy(), requestTimeout: Duration = .seconds(30),
        handshakeTimeout: Duration = .seconds(15), connect: @escaping Connect
    ) {
        self.host = host
        self.keys = keys
        self.client = client
        self.capabilities = capabilities
        self.policy = policy
        self.requestTimeout = requestTimeout
        self.handshakeTimeout = handshakeTimeout
        self.connect = connect
    }

    /// Connects through the host's relay.
    public init(host: PairedHost, keys: DeviceKeys, client: PeerInfo, policy: ReconnectPolicy = ReconnectPolicy()) {
        let relay = RelayClient(relay: host.relay, host: host.hostId, key: keys.relay)
        self.init(host: host, keys: keys, client: client, policy: policy) { try await relay.connect() }
    }

    // MARK: Streams

    /// Events from the host, from now on.
    public func events() -> AsyncStream<Event> {
        let (stream, continuation) = AsyncStream<Event>.makeStream()
        let id = UUID()
        eventStreams[id] = continuation
        continuation.onTermination = { _ in Task { await self.dropEventStream(id) } }
        return stream
    }

    /// Connection state changes, from now on.
    public func states() -> AsyncStream<ConnectionState> {
        let (stream, continuation) = AsyncStream<ConnectionState>.makeStream()
        let id = UUID()
        stateStreams[id] = continuation
        continuation.onTermination = { _ in Task { await self.dropStateStream(id) } }
        return stream
    }

    private func dropEventStream(_ id: UUID) {
        eventStreams[id] = nil
    }

    private func dropStateStream(_ id: UUID) {
        stateStreams[id] = nil
    }

    private func report(_ state: ConnectionState) {
        for continuation in stateStreams.values {
            continuation.yield(state)
        }
    }

    // MARK: Lifecycle

    /// Connects and says hello. Throws if this first attempt fails; after
    /// that, a dropped connection is retried until ``close()``.
    /// Does nothing while connected, connecting or reconnecting.
    public func start() async throws {
        guard !closing, link == nil, reconnecting == nil, !establishing else { return }
        report(.connecting)
        try await establish()
    }

    /// Closes the session and stops reconnecting.
    public func close() async {
        await finish(reason: nil)
    }

    /// Closes for good: stops reconnecting, drops the link, reports
    /// `.closed(reason)` and finishes every stream.
    private func finish(reason: String?) async {
        guard !finished else { return }
        finished = true
        closing = true
        reconnecting?.cancel()
        let transport = tearDown(.closed)
        await transport?.close()
        report(.closed(reason))
        for continuation in eventStreams.values {
            continuation.finish()
        }
        for continuation in stateStreams.values {
            continuation.finish()
        }
    }

    /// Connects, runs the KK handshake and `hello`, and waits for `welcome`,
    /// all within `handshakeTimeout`.
    private func establish() async throws {
        establishing = true
        defer { establishing = false }
        let transport = try await connect()
        // A host that takes the channel but never answers would hold this
        // attempt forever while the relay keeps the socket alive.
        let watchdog = watch(transport, for: handshakeTimeout)
        do {
            var frames = transport.frames.makeAsyncIterator()
            var handshake = try Handshake(
                side: .sessionController(device: keys.noise, hostPublic: host.hostNoise), host: host.hostId)
            try await transport.send(handshake.write())
            guard let reply = try await frames.next() else { throw HostConnectionError.disconnected }
            _ = try handshake.read(reply)
            var session = try handshake.intoSession()

            let hello = ControllerMessage.hello(
                .init(protocolVersion: protocolVersion, client: client, capabilities: capabilities))
            for frame in Framing.split(try ProtocolJSON.encode(hello)) {
                try await transport.send(session.seal(frame))
            }
            var reassembler = Reassembler()
            let welcome: HostMessage.Welcome
            waiting: while true {
                guard let frame = try await frames.next() else { throw HostConnectionError.disconnected }
                guard let json = try reassembler.push(session.open(frame)) else { continue }
                switch try? ProtocolJSON.decode(HostMessage.self, from: json) {
                case .welcome(let message):
                    welcome = message
                    break waiting
                case .unknown, nil:
                    continue
                default:
                    throw HostConnectionError.unexpected("expected welcome")
                }
            }
            guard welcome.protocolVersion.major == protocolVersion.major else {
                throw HostConnectionError.incompatible(welcome.protocolVersion)
            }
            if closing {
                throw HostConnectionError.closed
            }
            watchdog.cancel()
            guard await !watchdog.value else { throw HostConnectionError.timeout }
            role = welcome.role
            hostInfo = welcome.host
            hostProtocol = welcome.protocolVersion
            install(transport: transport, session: session, reassembler: reassembler, frames: frames)
            report(.connected(welcome.role))
        } catch {
            watchdog.cancel()
            await transport.close()
            throw await watchdog.value ? HostConnectionError.timeout : error
        }
    }

    private func install(
        transport: any FrameTransport, session: NoiseSession, reassembler: Reassembler,
        frames: AsyncThrowingStream<Data, Error>.Iterator
    ) {
        // Only one link at a time; `start()` and reconnects don't overlap,
        // but a stray one must not leak.
        if let old = tearDown(.disconnected) {
            Task { await old.close() }
        }
        generation += 1
        let generation = generation
        let (outgoing, continuation) = AsyncStream<Data>.makeStream()
        link = Link(
            generation: generation, transport: transport, session: session, reassembler: reassembler,
            outgoing: continuation)
        // One writer keeps sealed frames in nonce order.
        let writer = Task {
            for await frame in outgoing {
                do {
                    try await transport.send(frame)
                } catch {
                    await self.linkFailed(generation)
                    return
                }
            }
        }
        let reader = Task { [frames] in
            var frames = frames
            do {
                // On this actor: the iterator came in from it, and a plain
                // `next()` would send it away (an error since Swift 6.2).
                while let frame = try await frames.next(isolation: self) {
                    await self.receive(frame, generation: generation)
                }
            } catch {}
            await self.linkFailed(generation)
        }
        link?.tasks = [writer, reader]
    }

    /// Drops the current link, failing pending requests with `error`.
    /// Returns its transport for the caller to close.
    private func tearDown(_ error: HostConnectionError) -> (any FrameTransport)? {
        guard let link else { return nil }
        self.link = nil
        link.outgoing.finish()
        for task in link.tasks {
            task.cancel()
        }
        for id in Array(pending.keys) {
            finishRequest(id, .failure(error))
        }
        return link.transport
    }

    private func linkFailed(_ generation: Int) async {
        guard link?.generation == generation else { return }
        let transport = tearDown(.disconnected)
        await transport?.close()
        guard !closing, reconnecting == nil else { return }
        reconnecting = Task { await self.reconnect() }
    }

    private func reconnect() async {
        defer { reconnecting = nil }
        var attempt = 0
        while !closing && !Task.isCancelled {
            attempt += 1
            report(.reconnecting(attempt: attempt))
            try? await Task.sleep(for: policy.delay(attempt: attempt))
            guard !closing && !Task.isCancelled else { return }
            do {
                try await establish()
            } catch HostConnectionError.incompatible(let version) {
                await finish(reason: "The computer runs protocol \(version.major).\(version.minor)")
                return
            } catch {
                continue
            }
            await resubscribe()
            // A link that dropped while renewing was left to this loop:
            // `linkFailed` doesn't start a second one.
            if link != nil {
                return
            }
        }
    }

    /// Renews every subscription after a reconnect, from the last item seen.
    private func resubscribe() async {
        for (sessionId, subscription) in subscriptions {
            let call = Call.sessionSubscribe(
                sessionId: sessionId, fromIx: subscription.lastIx,
                limit: subscription.lastIx == nil ? subscription.limit : nil)
            do {
                guard case .snapshot(let snapshot) = try await request(call),
                    // Unsubscribed while the renewal was on its way.
                    subscriptions[sessionId] != nil
                else { continue }
                note(snapshot: snapshot, limit: subscription.limit)
                report(.resubscribed(snapshot))
            } catch HostConnectionError.rpc(let error) where error.code == .notFound {
                subscriptions[sessionId] = nil
            } catch HostConnectionError.disconnected {
                // The reconnect loop tries again.
                return
            } catch {
                // Kept, so the next reconnect renews it.
                continue
            }
        }
    }

    // MARK: Messages

    private func receive(_ frame: Data, generation: Int) async {
        guard var link, link.generation == generation else { return }
        let json: Data?
        do {
            json = try link.reassembler.push(link.session.open(frame))
        } catch ProtocolError.tooLarge {
            // Refused once; the rest of that message is dropped.
            json = nil
        } catch {
            // A frame that doesn't open or a broken stream: the session is over.
            self.link = link
            await linkFailed(generation)
            return
        }
        self.link = link
        guard let json else { return }
        let message: HostMessage
        do {
            message = try ProtocolJSON.decode(HostMessage.self, from: json)
        } catch {
            // A reply this version can't read still answers its request.
            if let head = try? ProtocolJSON.decode(ResponseHead.self, from: json), head.type == "response" {
                finishRequest(head.id, .failure(HostConnectionError.unexpected("an unreadable reply: \(error)")))
            }
            return
        }
        switch message {
        case .response(let response):
            if let error = response.error {
                finishRequest(
                    response.id,
                    .failure(
                        error.code == .unsupported
                            ? HostConnectionError.unsupported(error.message) : HostConnectionError.rpc(error)))
            } else if let reply = response.ok {
                finishRequest(response.id, .success(reply))
            } else {
                finishRequest(response.id, .failure(HostConnectionError.unexpected("a response without ok or error")))
            }
        case .event(let event):
            if case .items(let sessionId, let upserts, let total) = event, var subscription = subscriptions[sessionId] {
                if let last = upserts.map(\.ix).max() {
                    subscription.lastIx = max(subscription.lastIx ?? 0, last)
                }
                if let total, let lastIx = subscription.lastIx, lastIx >= total {
                    subscription.lastIx = total > 0 ? total - 1 : nil
                }
                subscriptions[sessionId] = subscription
            }
            for continuation in eventStreams.values {
                continuation.yield(event)
            }
        default:
            break
        }
    }

    /// Seals `message` and queues its frames, in order.
    private func enqueue(_ message: ControllerMessage) throws {
        guard var link else { throw HostConnectionError.disconnected }
        for frame in Framing.split(try ProtocolJSON.encode(message)) {
            link.outgoing.yield(try link.session.seal(frame))
        }
        self.link = link
    }

    // MARK: Requests

    /// Sends a request and waits for its reply. Throws
    /// ``HostConnectionError/rpc(_:)`` for an error answer,
    /// ``HostConnectionError/unsupported(_:)`` when the host is too old for
    /// the method, ``HostConnectionError/disconnected`` when the connection
    /// drops first, ``HostConnectionError/timeout`` after `requestTimeout`,
    /// and `CancellationError` when the calling task is cancelled.
    public func request(_ call: Call) async throws -> Reply {
        guard !closing else { throw HostConnectionError.closed }
        let id = nextId
        nextId += 1
        return try await withTaskCancellationHandler {
            try await withCheckedThrowingContinuation { continuation in
                guard !Task.isCancelled else {
                    continuation.resume(throwing: CancellationError())
                    return
                }
                do {
                    try enqueue(.request(Request(id: id, call: call)))
                } catch {
                    continuation.resume(throwing: error)
                    return
                }
                pending[id] = continuation
                timeouts[id] = Task { [requestTimeout] in
                    try? await Task.sleep(for: requestTimeout)
                    guard !Task.isCancelled else { return }
                    self.expire(id)
                }
            }
        } onCancel: {
            Task { await self.cancel(id) }
        }
    }

    private func expire(_ id: UInt64) {
        finishRequest(id, .failure(HostConnectionError.timeout))
    }

    private func cancel(_ id: UInt64) {
        finishRequest(id, .failure(CancellationError()))
    }

    /// Resumes request `id`'s caller, if it still waits.
    private func finishRequest(_ id: UInt64, _ result: Result<Reply, Error>) {
        timeouts.removeValue(forKey: id)?.cancel()
        pending.removeValue(forKey: id)?.resume(with: result)
    }

    /// `session.subscribe`: the transcript's snapshot, then `items` and
    /// `session_changed` events. The subscription is renewed after a
    /// reconnect.
    public func subscribe(sessionId: String, fromIx: UInt32? = nil, limit: UInt32? = nil) async throws -> Snapshot {
        let reply = try await request(.sessionSubscribe(sessionId: sessionId, fromIx: fromIx, limit: limit))
        guard case .snapshot(let snapshot) = reply else {
            throw HostConnectionError.unexpected("expected a snapshot")
        }
        note(snapshot: snapshot, limit: limit)
        return snapshot
    }

    /// Remembers where a subscription is. An earlier page doesn't move it
    /// back: the renewal after a reconnect starts from the latest item seen.
    private func note(snapshot: Snapshot, limit: UInt32?) {
        let count = UInt32(snapshot.items.count)
        var lastIx = count > 0 ? snapshot.firstIx + count - 1 : nil
        var limit = limit
        if let existing = subscriptions[snapshot.session.id] {
            if let seen = existing.lastIx {
                lastIx = max(lastIx ?? seen, seen)
            }
            limit = existing.limit ?? limit
        }
        // Items from `total` on are gone.
        if let last = lastIx, last >= snapshot.total {
            lastIx = snapshot.total > 0 ? snapshot.total - 1 : nil
        }
        subscriptions[snapshot.session.id] = Subscription(lastIx: lastIx, limit: limit)
    }

    public func unsubscribe(sessionId: String) async throws {
        subscriptions[sessionId] = nil
        _ = try await request(.sessionUnsubscribe(sessionId: sessionId))
    }

    // MARK: Pairing

    /// Pairs with the host that showed `offer`: runs IKpsk2 with its secret,
    /// reports the six-digit code to show while the desktop approves, sends
    /// `pair`, and waits for the answer. Throws
    /// ``HostConnectionError/rejected(_:)`` when the desktop declines.
    /// The handshake must finish within `handshakeTimeout`; the desktop's
    /// answer must come before the offer would expire.
    public static func pair(
        offer: PairingOffer, keys: DeviceKeys, deviceName: String, client: PeerInfo,
        connect: Connect? = nil, handshakeTimeout: Duration = .seconds(15),
        approvalTimeout: Duration = .seconds(PairingOffer.ttlSeconds),
        onCode: @Sendable (String) async -> Void
    ) async throws -> PairingResult {
        let connect =
            connect ?? {
                try await RelayClient(
                    relay: offer.relay, host: offer.host, key: keys.relay, pairingToken: offer.tokenHash
                ).connect()
            }
        let transport = try await connect()
        do {
            let result = try await pair(
                over: transport, offer: offer, keys: keys, deviceName: deviceName, client: client,
                handshakeTimeout: handshakeTimeout, approvalTimeout: approvalTimeout, onCode: onCode)
            await transport.close()
            return result
        } catch {
            await transport.close()
            throw error
        }
    }

    private static func pair(
        over transport: any FrameTransport, offer: PairingOffer, keys: DeviceKeys, deviceName: String,
        client: PeerInfo, handshakeTimeout: Duration, approvalTimeout: Duration,
        onCode: @Sendable (String) async -> Void
    ) async throws -> PairingResult {
        let watchdog = watch(transport, for: handshakeTimeout)
        do {
            return try await pairSession(
                over: transport, offer: offer, keys: keys, deviceName: deviceName, client: client,
                approvalTimeout: approvalTimeout, handshakeWatchdog: watchdog, onCode: onCode)
        } catch {
            watchdog.cancel()
            throw await watchdog.value ? HostConnectionError.timeout : error
        }
    }

    private static func pairSession(
        over transport: any FrameTransport, offer: PairingOffer, keys: DeviceKeys, deviceName: String,
        client: PeerInfo, approvalTimeout: Duration, handshakeWatchdog: Task<Bool, Never>,
        onCode: @Sendable (String) async -> Void
    ) async throws -> PairingResult {
        var frames = transport.frames.makeAsyncIterator()
        var handshake = try Handshake(
            side: .pairController(device: keys.noise, hostPublic: offer.hostNoise, secret: offer.secret),
            host: offer.host)
        try await transport.send(handshake.write())
        guard let reply = try await frames.next() else { throw HostConnectionError.disconnected }
        _ = try handshake.read(reply)
        var session = try handshake.intoSession()

        let pair = ControllerMessage.pair(
            PairRequest(
                protocolVersion: protocolVersion, client: client, deviceName: deviceName,
                relayPublic: keys.relay.publicKey))
        for frame in Framing.split(try ProtocolJSON.encode(pair)) {
            try await transport.send(session.seal(frame))
        }
        handshakeWatchdog.cancel()
        guard await !handshakeWatchdog.value else { throw HostConnectionError.timeout }
        // The desktop's user decides now; the offer's lifetime bounds that.
        let approval = watch(transport, for: approvalTimeout)
        defer { approval.cancel() }
        await onCode(Pairing.confirmationCode(handshakeHash: session.handshakeHash))

        var reassembler = Reassembler()
        while true {
            guard let frame = try await frames.next() else {
                approval.cancel()
                throw await approval.value ? HostConnectionError.timeout : HostConnectionError.disconnected
            }
            guard let json = try reassembler.push(session.open(frame)) else { continue }
            switch try? ProtocolJSON.decode(HostMessage.self, from: json) {
            case .pairAccepted(let accepted):
                let host = PairedHost(
                    relay: offer.relay, hostId: offer.host, hostNoise: offer.hostNoise, hostRelay: offer.hostRelay,
                    deviceId: accepted.deviceId, role: accepted.role, name: accepted.host.name, pairedAt: Date())
                return PairingResult(host: host, pushKey: accepted.pushKey)
            case .pairRejected(let reason):
                throw HostConnectionError.rejected(reason)
            case .unknown, nil:
                continue
            default:
                throw HostConnectionError.unexpected("expected the pairing answer")
            }
        }
    }
}

/// Closes `transport` after `limit` unless cancelled first; its value says
/// whether it did, so a caller can tell a timeout from a dropped connection.
private func watch(_ transport: any FrameTransport, for limit: Duration) -> Task<Bool, Never> {
    Task {
        try? await Task.sleep(for: limit)
        guard !Task.isCancelled else { return false }
        await transport.close()
        return true
    }
}

/// Just enough of a host message to answer the request a reply belongs to.
private struct ResponseHead: Decodable {
    let type: String
    let id: UInt64
}
