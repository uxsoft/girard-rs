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

    /// The device's role on the host, as of the last `welcome`.
    public private(set) var role: Role?
    /// The host, as of the last `welcome`.
    public private(set) var hostInfo: PeerInfo?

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
    private var closing = false
    private var nextId: UInt64 = 1
    private var pending: [UInt64: CheckedContinuation<Reply, Error>] = [:]
    private var subscriptions: [String: Subscription] = [:]
    private var eventStreams: [UUID: AsyncStream<Event>.Continuation] = [:]
    private var stateStreams: [UUID: AsyncStream<ConnectionState>.Continuation] = [:]
    private var reconnecting: Task<Void, Never>?

    public init(
        host: PairedHost, keys: DeviceKeys, client: PeerInfo, capabilities: [String] = ["push"],
        policy: ReconnectPolicy = ReconnectPolicy(), connect: @escaping Connect
    ) {
        self.host = host
        self.keys = keys
        self.client = client
        self.capabilities = capabilities
        self.policy = policy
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
    public func start() async throws {
        guard link == nil, !closing else { return }
        report(.connecting)
        try await establish()
    }

    /// Closes the session and stops reconnecting.
    public func close() async {
        guard !closing else { return }
        closing = true
        reconnecting?.cancel()
        let transport = tearDown(.closed)
        await transport?.close()
        report(.closed(nil))
        for continuation in eventStreams.values {
            continuation.finish()
        }
        for continuation in stateStreams.values {
            continuation.finish()
        }
    }

    /// Connects, runs the KK handshake and `hello`, and waits for `welcome`.
    private func establish() async throws {
        let transport = try await connect()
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
            role = welcome.role
            hostInfo = welcome.host
            install(transport: transport, session: session, reassembler: reassembler, frames: frames)
            report(.connected(welcome.role))
        } catch {
            await transport.close()
            throw error
        }
    }

    private func install(
        transport: any FrameTransport, session: NoiseSession, reassembler: Reassembler,
        frames: AsyncThrowingStream<Data, Error>.Iterator
    ) {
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
                while let frame = try await frames.next() {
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
        let waiting = pending
        pending = [:]
        for continuation in waiting.values {
            continuation.resume(throwing: error)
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
                report(.closed("The computer runs protocol \(version.major).\(version.minor)"))
                closing = true
                return
            } catch {
                continue
            }
            await resubscribe()
            return
        }
    }

    /// Renews every subscription after a reconnect, from the last item seen.
    private func resubscribe() async {
        for (sessionId, subscription) in subscriptions {
            let call = Call.sessionSubscribe(
                sessionId: sessionId, fromIx: subscription.lastIx,
                limit: subscription.lastIx == nil ? subscription.limit : nil)
            do {
                guard case .snapshot(let snapshot) = try await request(call) else { continue }
                note(snapshot: snapshot, limit: subscription.limit)
                report(.resubscribed(snapshot))
            } catch HostConnectionError.rpc(let error) where error.code == .notFound {
                subscriptions[sessionId] = nil
            } catch {
                // Disconnected again: the next reconnect retries.
                return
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
        guard let json, let message = try? ProtocolJSON.decode(HostMessage.self, from: json) else { return }
        switch message {
        case .response(let response):
            guard let continuation = pending.removeValue(forKey: response.id) else { return }
            if let error = response.error {
                continuation.resume(
                    throwing: error.code == .unsupported
                        ? HostConnectionError.unsupported(error.message) : HostConnectionError.rpc(error))
            } else if let reply = response.ok {
                continuation.resume(returning: reply)
            } else {
                continuation.resume(throwing: HostConnectionError.unexpected("a response without ok or error"))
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
    /// the method, and ``HostConnectionError/disconnected`` when the
    /// connection drops first.
    public func request(_ call: Call) async throws -> Reply {
        guard !closing else { throw HostConnectionError.closed }
        let id = nextId
        nextId += 1
        return try await withCheckedThrowingContinuation { continuation in
            do {
                try enqueue(.request(Request(id: id, call: call)))
                pending[id] = continuation
            } catch {
                continuation.resume(throwing: error)
            }
        }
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

    private func note(snapshot: Snapshot, limit: UInt32?) {
        let count = UInt32(snapshot.items.count)
        subscriptions[snapshot.session.id] = Subscription(
            lastIx: count > 0 ? snapshot.firstIx + count - 1 : nil, limit: limit)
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
    public static func pair(
        offer: PairingOffer, keys: DeviceKeys, deviceName: String, client: PeerInfo,
        connect: Connect? = nil, onCode: @Sendable (String) async -> Void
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
                over: transport, offer: offer, keys: keys, deviceName: deviceName, client: client, onCode: onCode)
            await transport.close()
            return result
        } catch {
            await transport.close()
            throw error
        }
    }

    private static func pair(
        over transport: any FrameTransport, offer: PairingOffer, keys: DeviceKeys, deviceName: String,
        client: PeerInfo, onCode: @Sendable (String) async -> Void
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
        await onCode(Pairing.confirmationCode(handshakeHash: session.handshakeHash))

        var reassembler = Reassembler()
        while true {
            guard let frame = try await frames.next() else { throw HostConnectionError.disconnected }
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
