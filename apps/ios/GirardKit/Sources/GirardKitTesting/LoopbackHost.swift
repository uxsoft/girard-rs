import Foundation
import GirardKit

/// A Girard desktop in memory: it shows a pairing offer, answers pairing
/// the way its user is scripted to, and serves ``Fixtures`` over regular
/// sessions, keeping track of sends, card answers and renames. The app's
/// UI tests run against it (`-girard-test-host`), so the whole pairing and
/// answering path runs without a relay.
public final class LoopbackHost: Sendable {
    /// What the desktop's user does with a pairing request.
    public enum PairingAnswer: Sendable, Equatable {
        /// Allows it with `role`, after `delay`.
        case accept(Role, after: Duration = .milliseconds(1500))
        case decline
        /// Never answers.
        case silent
    }

    public static let hostName = "Jan’s workstation"
    public static let pushKey = Data(repeating: 3, count: 32)

    public let noise: NoiseKeypair
    public let relayKey: RelayKey
    public let hostId: HostId
    public let secret: Data
    private let state: State

    public init(pairing: PairingAnswer = .accept(.full), fixtures: Fixtures = Fixtures()) {
        // Fixed keys, so a UI test can build the same offer as the app's host.
        noise = try! NoiseKeypair(privateKey: Data(repeating: 7, count: 32))
        relayKey = try! RelayKey(seed: Data(repeating: 9, count: 32))
        hostId = HostId(relayPublic: relayKey.publicKey)
        secret = Data(repeating: 5, count: 32)
        state = State(pairing: pairing, fixtures: fixtures)
    }

    /// The offer the desktop shows, as a pairing link.
    public func offer(expiresAt: Int64) -> PairingOffer {
        PairingOffer(
            relay: "ws://127.0.0.1:9", host: hostId, hostNoise: noise.publicKey, hostRelay: relayKey.publicKey,
            secret: secret, expiresAt: expiresAt)
    }

    /// The link the UI tests paste: `offer(expiresAt:)` for 1 Jan 2100.
    public static let uiTestLink = "girard-pair:v1?relay=ws%3A%2F%2F127.0.0.1%3A9&host=vanlsyjmxkrvvhqd6hikhcf6de&hk=E75P6uryBMf9M1j8nAByGIHRdCeBKCJ-xnTzf3_pe20&hr=_RckOFqgx1tk-3jNYC-h2ZH96_drE8WO1wLqyDXp9hg&s=BQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQU&exp=4102444800"

    /// A link valid for an hour from now.
    public func offerURI(now: Date = Date()) -> String {
        offer(expiresAt: Int64(now.timeIntervalSince1970) + 3600).uri
    }

    /// Connects a pairing controller, as `HostConnection.pair(connect:)` takes.
    public var pairConnect: HostConnection.Connect {
        { [self] in
            let (controller, host) = MemoryTransport.pair()
            Task { await self.servePairing(host) }
            return controller
        }
    }

    /// Connects the device with Noise key `devicePublic` for a regular session.
    public func connect(devicePublic: Data) -> HostConnection.Connect {
        { [self] in
            let (controller, host) = MemoryTransport.pair()
            Task { await self.serveSession(host, devicePublic: devicePublic) }
            return controller
        }
    }

    /// The name a paired device goes by here, after any rename.
    public func deviceName(noisePublic: Data) async -> String? {
        await state.devices[noisePublic]?.name
    }

    /// Changes what the user does with the next pairing request.
    public func setPairing(_ answer: PairingAnswer) async {
        await state.setPairing(answer)
    }

    public var peerInfo: PeerInfo { PeerInfo(name: Self.hostName, version: "0.1.40", platform: "linux") }

    // MARK: Pairing

    private func servePairing(_ transport: MemoryTransport) async {
        do {
            let end = try await TestHost.accept(transport, side: .pairHost(host: noise, secret: secret), host: hostId)
            guard case .pair(let request) = try await end.receive(), let devicePublic = end.remoteStatic else {
                await transport.close()
                return
            }
            switch await state.pairing {
            case .accept(let role, let delay):
                try await Task.sleep(for: delay)
                await state.register(noisePublic: devicePublic, name: request.deviceName, role: role)
                try await end.send(
                    .pairAccepted(
                        .init(
                            deviceId: DeviceId(relayPublic: request.relayPublic), role: role, host: peerInfo,
                            pushKey: Self.pushKey)))
                await transport.close()
            case .decline:
                try await end.send(.pairRejected(reason: "declined"))
                await transport.close()
            case .silent:
                break
            }
        } catch {
            await transport.close()
        }
    }

    // MARK: Sessions

    private func serveSession(_ transport: MemoryTransport, devicePublic: Data) async {
        guard let device = await state.devices[devicePublic] else {
            // The relay answers `unavailable` for a device the host forgot.
            transport.drop()
            return
        }
        var frames = transport.frames.makeAsyncIterator()
        do {
            var handshake = try Handshake(side: .sessionHost(host: noise, devicePublic: devicePublic), host: hostId)
            guard let first = try await frames.next() else { return }
            _ = try handshake.read(first)
            try await transport.send(handshake.write())
            var reading = try handshake.intoSession()
            let link = Link(transport: transport, session: reading)
            var reassembler = Reassembler()
            var hello = false
            while let frame = try await frames.next() {
                guard let json = try reassembler.push(reading.open(frame)) else { continue }
                switch try ProtocolJSON.decode(ControllerMessage.self, from: json) {
                case .hello:
                    hello = true
                    link.send(.welcome(.init(protocolVersion: protocolVersion, host: peerInfo, role: device.role)))
                    await state.attach(link)
                case .request(let request) where hello:
                    let response = await state.handle(request, device: devicePublic)
                    link.send(.response(response))
                default:
                    break
                }
            }
        } catch {}
        await state.detach(transport)
        await transport.close()
    }

    /// Answers a call from `fixtures` without changing them: what a host
    /// that never changes would say. Throws ``HostConnectionError/rpc(_:)``
    /// for an error answer.
    public static func answer(_ call: Call, from fixtures: Fixtures) throws -> Reply {
        switch call {
        case .ping:
            return .pong
        case .projectsList:
            return .projects(fixtures.projects)
        case .sessionsList(let projectId):
            return .sessions(fixtures.sessions.filter { projectId == nil || $0.projectId == projectId })
        case .attentionList:
            return .attention(fixtures.attention)
        case .sessionSubscribe(let sessionId, let fromIx, let limit):
            guard let session = fixtures.session(sessionId) else {
                throw HostConnectionError.rpc(RPCError(code: .notFound, message: "There's no such session."))
            }
            return .snapshot(
                page(session: session, items: fixtures.transcripts[sessionId] ?? [], fromIx: fromIx, limit: limit))
        case .cardRespond(_, let requestId, _) where requestId == Fixtures.answeredRequest:
            throw HostConnectionError.rpc(RPCError(code: .conflict, message: "The card was already answered."))
        case .ticketsList(let projectId, let stages):
            guard fixtures.projects.contains(where: { $0.id == projectId }) else {
                throw HostConnectionError.rpc(RPCError(code: .notFound, message: "There's no such project."))
            }
            let stages = stages ?? []
            return .tickets(
                fixtures.tickets.filter {
                    $0.projectId == projectId && (stages.isEmpty || stages.contains($0.stage))
                })
        case .ticketMove(let ticketId, _) where ticketId == Fixtures.blockedTicket:
            throw HostConnectionError.rpc(RPCError(code: .conflict, message: Fixtures.blockedMessage))
        case .unknown(let method):
            throw HostConnectionError.unsupported("Unknown method \(method)")
        case .sessionUnsubscribe, .sessionSend, .sessionStop, .cardRespond, .ticketMove, .deviceSetPush,
            .deviceRename:
            return .done
        }
    }

    /// A page of a transcript, as the desktop cuts it.
    public static func page(session: SessionSummary, items: [RemoteItem], fromIx: UInt32?, limit: UInt32?)
        -> Snapshot
    {
        let total = items.count
        let limit = Int(min(max(limit ?? 50, 1), 500))
        let first = fromIx.map { min(Int($0), total) } ?? max(total - limit, 0)
        let last = min(first + limit, total)
        return Snapshot(
            session: session, firstIx: UInt32(first), total: UInt32(total), items: Array(items[first..<last]))
    }
}

/// One regular session's sending side. Frames are sealed in order and
/// queued, so messages never interleave.
final class Link: Sendable {
    let transport: MemoryTransport
    private let queue: AsyncStream<Data>.Continuation
    private let sealer: SealBox

    init(transport: MemoryTransport, session: NoiseSession) {
        self.transport = transport
        sealer = SealBox(session)
        let (stream, queue) = AsyncStream<Data>.makeStream()
        self.queue = queue
        Task {
            for await frame in stream {
                try? await transport.send(frame)
            }
        }
    }

    func send(_ message: HostMessage) {
        guard let json = try? ProtocolJSON.encode(message) else { return }
        for frame in sealer.seal(Framing.split(json)) {
            queue.yield(frame)
        }
    }
}

/// The sealing half of a Noise session behind a lock.
final class SealBox: @unchecked Sendable {
    private var session: NoiseSession
    private let lock = NSLock()

    init(_ session: NoiseSession) {
        self.session = session
    }

    func seal(_ plaintexts: [Data]) -> [Data] {
        lock.withLock { plaintexts.compactMap { try? session.seal($0) } }
    }
}

extension LoopbackHost {
    struct Device: Sendable {
        var name: String
        var role: Role
    }

    /// What the desktop knows, and the sessions to tell when it changes.
    actor State {
        private(set) var pairing: PairingAnswer
        private(set) var fixtures: Fixtures
        private(set) var devices: [Data: Device] = [:]
        private var links: [ObjectIdentifier: Link] = [:]

        init(pairing: PairingAnswer, fixtures: Fixtures) {
            self.pairing = pairing
            self.fixtures = fixtures
        }

        func setPairing(_ answer: PairingAnswer) {
            pairing = answer
        }

        func register(noisePublic: Data, name: String, role: Role) {
            devices[noisePublic] = Device(name: name, role: role)
        }

        func attach(_ link: Link) {
            links[ObjectIdentifier(link.transport)] = link
        }

        func detach(_ transport: MemoryTransport) {
            links[ObjectIdentifier(transport)] = nil
        }

        private func broadcast(_ event: Event) {
            for link in links.values {
                link.send(.event(event))
            }
        }

        func handle(_ request: Request, device key: Data) -> Response {
            guard let device = devices[key] else {
                return Response(id: request.id, error: RPCError(code: .forbidden, message: "Not paired."))
            }
            if device.role.effective == .view && !request.call.isReadOnly {
                return Response(
                    id: request.id, error: RPCError(code: .forbidden, message: "This device can only watch."))
            }
            do {
                return Response(id: request.id, ok: try reply(to: request.call, device: key))
            } catch HostConnectionError.rpc(let error) {
                return Response(id: request.id, error: error)
            } catch HostConnectionError.unsupported(let message) {
                return Response(id: request.id, error: RPCError(code: .unsupported, message: message))
            } catch {
                return Response(id: request.id, error: RPCError(code: .internal, message: "\(error)"))
            }
        }

        private func reply(to call: Call, device key: Data) throws -> Reply {
            switch call {
            case .deviceRename(let name):
                let name = name.trimmingCharacters(in: .whitespaces)
                guard (1...64).contains(name.count) else {
                    throw HostConnectionError.rpc(
                        RPCError(code: .invalid, message: "A device name has 1 to 64 characters."))
                }
                devices[key]?.name = name
                return .done
            case .sessionSend(let sessionId, let text):
                guard var items = fixtures.transcripts[sessionId] else { return try missing() }
                items.append(.user(.init(text: text, sender: devices[key]?.name)))
                fixtures.transcripts[sessionId] = items
                broadcast(
                    .items(
                        sessionId: sessionId, upserts: [ItemUpsert(ix: UInt32(items.count - 1), item: items.last!)],
                        total: UInt32(items.count)))
                setStatus(sessionId, .working)
                return .done
            case .sessionStop(let sessionId):
                setStatus(sessionId, .idle)
                return .done
            case .cardRespond(let sessionId, let requestId, let answer):
                return try respond(sessionId: sessionId, requestId: requestId, answer: answer)
            default:
                return try LoopbackHost.answer(call, from: fixtures)
            }
        }

        private func missing() throws -> Reply {
            throw HostConnectionError.rpc(RPCError(code: .notFound, message: "There's no such session."))
        }

        private func respond(sessionId: String, requestId: String, answer: Answer) throws -> Reply {
            let conflict = HostConnectionError.rpc(
                RPCError(code: .conflict, message: "The card was already answered."))
            guard var items = fixtures.transcripts[sessionId],
                let ix = items.firstIndex(where: { $0.pendingRequest == requestId })
            else { throw conflict }
            switch (items[ix], answer) {
            case (.permission(var card), .permission(let choice, _)):
                card.decision =
                    switch choice {
                    case .allow: .allowed
                    case .allowAlways: .allowedAlways
                    case .deny: .denied
                    }
                items[ix] = .permission(card)
            case (.question(var card), .questions(let answers)):
                card.answers = answers
                card.decision = .allowed
                items[ix] = .question(card)
            case (.plan(var card), .plan(let approve, _, _)):
                card.decision = approve ? .allowed : .denied
                items[ix] = .plan(card)
            default:
                throw HostConnectionError.rpc(RPCError(code: .invalid, message: "That answer doesn't fit the card."))
            }
            fixtures.transcripts[sessionId] = items
            broadcast(
                .items(
                    sessionId: sessionId, upserts: [ItemUpsert(ix: UInt32(ix), item: items[ix])],
                    total: UInt32(items.count)))
            fixtures.attention.removeAll { $0.requestId == requestId }
            broadcast(.attentionChanged(items: fixtures.attention))
            setStatus(sessionId, .working)
            return .done
        }

        private func setStatus(_ sessionId: String, _ status: SessionStatus) {
            guard let ix = fixtures.sessions.firstIndex(where: { $0.id == sessionId }) else { return }
            fixtures.sessions[ix].status = status
            fixtures.sessions[ix].attention = nil
            fixtures.sessions[ix].updatedAt = Int64(Date().timeIntervalSince1970 * 1000)
            broadcast(.sessionChanged(session: fixtures.sessions[ix]))
        }
    }
}

extension RemoteItem {
    /// The request id of a card still waiting for an answer.
    public var pendingRequest: String? {
        switch self {
        case .permission(let card) where card.decision == .pending: card.requestId
        case .question(let card) where card.decision == .pending: card.requestId
        case .plan(let card) where card.decision == .pending: card.requestId
        case .elicitation(let card) where card.decision == .pending: card.requestId
        default: nil
        }
    }
}
