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
        case .ticketGet(let ticketId):
            guard let ticket = fixtures.tickets.first(where: { $0.id == ticketId }) else {
                throw HostConnectionError.rpc(RPCError(code: .notFound, message: "There's no such ticket."))
            }
            let unstarted = ticket.stage == .backlog || ticket.stage == .todo
            return .ticketDetail(
                TicketDetail(
                    ticket: ticket, description: fixtures.description(ticketId), editable: unstarted,
                    deleteBlock: ticket.stage == .inProgress ? "Stop the agent first" : nil))
        case .ticketAttachment:
            throw HostConnectionError.rpc(RPCError(code: .notFound, message: "There's no such attachment."))
        case .sessionOptions(let sessionId):
            guard fixtures.session(sessionId) != nil else {
                throw HostConnectionError.rpc(RPCError(code: .notFound, message: "There's no such session."))
            }
            return .sessionOptions(fixtures.options)
        case .projectOptions:
            return .projectOptions(fixtures.projectOptions)
        case .githubRepos(_, let query):
            let query = (query ?? "").lowercased()
            return .repos(
                fixtures.repos.filter { query.isEmpty || $0.name.lowercased().contains(query) }, more: false)
        case .projectCreate(let name, _):
            return .projectJob(ProjectJob(id: "job-1", name: name, state: .running(step: "Creating \(name)")))
        case .projectClone(_, let repo):
            return .projectJob(
                ProjectJob(id: "job-1", name: Self.repoName(repo), state: .running(step: "Cloning \(repo)")))
        case .unknown(let method):
            throw HostConnectionError.unsupported("Unknown method \(method)")
        case .ticketCreate(let projectId, let title, _, let stage, _, let setup):
            return .ticket(
                TicketSummary(
                    id: "t-new", projectId: projectId, title: title, stage: stage, flagged: false,
                    canMoveTo: [.todo, .planning], agent: fixtures.agent(setup ?? fixtures.ticketOptions.setup)),
                notice: nil)
        case .sessionChanges(let sessionId):
            guard fixtures.session(sessionId) != nil else {
                throw HostConnectionError.rpc(RPCError(code: .notFound, message: "There's no such session."))
            }
            return .changes(fixtures.changes[sessionId] ?? Changes(files: []))
        case .sessionDiff(let sessionId, let path, let all):
            guard let diff = fixtures.diffs[sessionId]?.first(where: { $0.file.path == path }) else {
                throw HostConnectionError.rpc(RPCError(code: .notFound, message: "That file didn't change."))
            }
            return .diffs([all ? diff : Fixtures.cut(diff, to: Fixtures.shownLines)])
        case .itemDiff(let sessionId, let ix, let all):
            let items = fixtures.transcripts[sessionId] ?? []
            let files: [String] =
                switch items.indices.contains(Int(ix)) ? items[Int(ix)] : .unknown {
                case .tool(let tool): tool.files
                case .permission(let card): card.files
                default: []
                }
            guard !files.isEmpty else {
                throw HostConnectionError.rpc(RPCError(code: .notFound, message: "That isn't an edit."))
            }
            return .diffs(
                files.compactMap { path in fixtures.diffs[sessionId]?.first { $0.file.path == path } }
                    .map { all ? $0 : Fixtures.cut($0, to: Fixtures.shownLines) })
        case .sessionTasks(let sessionId):
            return .tasks(fixtures.tasks[sessionId] ?? [])
        case .boardGet(let projectId):
            return .board(fixtures.boards[projectId] ?? Board())
        case .boardSetAutopilot(let projectId, let on):
            return .board(Self.switched(fixtures.boards[projectId] ?? Board(), on: on))
        case .ticketOptions:
            return .ticketOptions(fixtures.ticketOptions)
        case .filesList(let sessionId, let path):
            guard let entries = fixtures.entries(sessionId, in: path) else {
                throw HostConnectionError.rpc(
                    RPCError(code: .notFound, message: "This folder isn't there, or Git ignores it."))
            }
            return .files(entries, more: false)
        case .filesFind(let sessionId, let query):
            let paths = (fixtures.files[sessionId] ?? [:]).keys.sorted()
            return .files(
                paths.filter { $0.lowercased().contains(query.lowercased()) }.map { fixtures.entry(sessionId, $0) },
                more: false)
        case .fileRead(let sessionId, let path, let exact):
            let files = fixtures.files[sessionId] ?? [:]
            let found = files[path] != nil ? path : exact ? nil : files.keys.sorted().first { $0.hasSuffix("/" + path) }
            guard let found, let data = files[found] else {
                throw HostConnectionError.rpc(
                    RPCError(
                        code: .notFound, message: "This file isn't in the session's folder, or Git ignores it."))
            }
            return .file(name: found, mime: Fixtures.mime(found), data: data)
        case .serversList(let sessionId):
            return .servers(fixtures.servers[sessionId] ?? [])
        case .tunnelOpen(let sessionId, let port):
            guard fixtures.servers[sessionId]?.contains(where: { $0.port == port }) == true else {
                throw HostConnectionError.rpc(
                    RPCError(code: .unavailable, message: "Nothing answers on port \(port)."))
            }
            return .tunnel(id: 1)
        case .sessionUnsubscribe, .tunnelWrite, .tunnelAck, .tunnelClose, .sessionSend, .sessionStop, .cardRespond, .ticketMove, .deviceSetPush,
            .deviceRename, .ticketEdit, .ticketDelete, .sessionConfigure, .itemAct, .projectCancel:
            return .done
        }
    }

    /// `board` after the switch: Manual lets go of the ticket.
    static func switched(_ board: Board, on: Bool) -> Board {
        var board = board
        board.autopilot = on
        if on {
            board.paused = nil
        } else {
            board.current = nil
        }
        return board
    }

    /// `name` of `owner/name`.
    static func repoName(_ repo: String) -> String {
        repo.split(separator: "/").last.map(String.init) ?? repo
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
            case .sessionSend(let sessionId, let text, let images):
                guard var items = fixtures.transcripts[sessionId] else { return try missing() }
                items.append(.user(.init(text: text, images: UInt32(images.count), sender: devices[key]?.name)))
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
            case .ticketCreate(let projectId, let title, let description, let stage, _, let setup):
                guard fixtures.projects.contains(where: { $0.id == projectId }) else {
                    throw HostConnectionError.rpc(RPCError(code: .notFound, message: "There's no such project."))
                }
                let title = title.trimmingCharacters(in: .whitespacesAndNewlines)
                guard !title.isEmpty else {
                    throw HostConnectionError.rpc(RPCError(code: .invalid, message: "Give the ticket a title."))
                }
                let ticket = TicketSummary(
                    id: "t-\(fixtures.tickets.count + 1)", projectId: projectId, title: title, stage: stage,
                    flagged: false, canMoveTo: stage == .backlog ? [.todo, .planning] : [.backlog, .planning],
                    agent: fixtures.agent(setup ?? fixtures.ticketOptions.setup))
                // New tickets go first in their column.
                let at = fixtures.tickets.firstIndex { $0.projectId == projectId && $0.stage == stage }
                fixtures.tickets.insert(ticket, at: at ?? fixtures.tickets.endIndex)
                fixtures.descriptions[ticket.id] = description ?? ""
                broadcast(.ticketChanged(ticket: ticket))
                if stage == .todo, var board = fixtures.boards[projectId] {
                    board.queue.append(ticket.id)
                    setBoard(projectId, board)
                }
                return .ticket(ticket, notice: nil)
            case .boardSetAutopilot(let projectId, let on):
                let board = LoopbackHost.switched(fixtures.boards[projectId] ?? Board(), on: on)
                setBoard(projectId, board)
                return .board(board)
            case .ticketEdit(let ticketId, let title, let description, _, _, let setup):
                guard let ix = fixtures.tickets.firstIndex(where: { $0.id == ticketId }) else {
                    throw HostConnectionError.rpc(RPCError(code: .notFound, message: "There's no such ticket."))
                }
                guard [.backlog, .todo].contains(fixtures.tickets[ix].stage) else {
                    throw HostConnectionError.rpc(RPCError(code: .conflict, message: "The ticket has started."))
                }
                if let title { fixtures.tickets[ix].title = title }
                if let description { fixtures.descriptions[ticketId] = description }
                if let setup { fixtures.tickets[ix].agent = fixtures.agent(setup) }
                broadcast(.ticketChanged(ticket: fixtures.tickets[ix]))
                return .ticket(fixtures.tickets[ix], notice: nil)
            case .ticketDelete(let ticketId):
                guard let ticket = fixtures.tickets.first(where: { $0.id == ticketId }) else {
                    throw HostConnectionError.rpc(RPCError(code: .notFound, message: "There's no such ticket."))
                }
                if ticket.stage == .inProgress {
                    throw HostConnectionError.rpc(RPCError(code: .conflict, message: "Stop the agent first"))
                }
                fixtures.tickets.removeAll { $0.id == ticketId }
                return .done
            case .sessionConfigure(let sessionId, let model, let mode):
                guard let ix = fixtures.sessions.firstIndex(where: { $0.id == sessionId }) else { return try missing() }
                if let model {
                    fixtures.options.model = model
                    fixtures.sessions[ix].model = model.id
                }
                if let mode {
                    fixtures.options.mode = mode
                    fixtures.sessions[ix].mode = mode
                }
                broadcast(.sessionChanged(session: fixtures.sessions[ix]))
                return .done
            case .itemAct(let sessionId, let ix, let action):
                guard var items = fixtures.transcripts[sessionId] else { return try missing() }
                guard items.indices.contains(Int(ix)), case .notice(let level, let text, let actions) = items[Int(ix)],
                    actions.contains(where: { $0.id == action })
                else {
                    throw HostConnectionError.rpc(RPCError(code: .conflict, message: "That's no longer possible."))
                }
                items[Int(ix)] = .notice(level: level, text: text, actions: [])
                fixtures.transcripts[sessionId] = items
                broadcast(
                    .items(
                        sessionId: sessionId, upserts: [ItemUpsert(ix: ix, item: items[Int(ix)])],
                        total: UInt32(items.count)))
                setStatus(sessionId, .working)
                return .done
            case .projectCreate(let name, _):
                return try startProject(name: name, step: "Creating \(name)")
            case .projectClone(_, let repo):
                return try startProject(name: LoopbackHost.repoName(repo), step: "Cloning \(repo)")
            case .projectCancel(let jobId):
                guard let job = fixtures.projectOptions.jobs.first(where: { $0.id == jobId }) else {
                    throw HostConnectionError.rpc(RPCError(code: .notFound, message: "There's no such job."))
                }
                if case .running = job.state {
                    setJob(ProjectJob(id: jobId, name: job.name, state: .failed(message: "Cancelled.")))
                }
                return .done
            default:
                return try LoopbackHost.answer(call, from: fixtures)
            }
        }

        /// Starts a project that is there a moment later.
        private func startProject(name: String, step: String) throws -> Reply {
            guard !fixtures.projects.contains(where: { $0.folder == name }) else {
                throw HostConnectionError.rpc(
                    RPCError(code: .conflict, message: "There's already a folder called \(name)."))
            }
            let job = ProjectJob(
                id: "job-\(fixtures.projectOptions.jobs.count + 1)", name: name, state: .running(step: step))
            setJob(job)
            Task {
                try? await Task.sleep(for: .milliseconds(800))
                finishProject(job)
            }
            return .projectJob(job)
        }

        private func finishProject(_ job: ProjectJob) {
            guard case .running? = fixtures.projectOptions.jobs.first(where: { $0.id == job.id })?.state else {
                return
            }
            let project = ProjectSummary(id: "p-\(job.name)", name: job.name, folder: job.name)
            fixtures.projects.append(project)
            broadcast(.projectsChanged(projects: fixtures.projects))
            setJob(ProjectJob(id: job.id, name: job.name, state: .done(projectId: project.id, warning: nil)))
        }

        private func setBoard(_ projectId: String, _ board: Board) {
            fixtures.boards[projectId] = board
            broadcast(.boardChanged(projectId: projectId, board: board))
        }

        private func setJob(_ job: ProjectJob) {
            fixtures.projectOptions.jobs.removeAll { $0.id == job.id }
            fixtures.projectOptions.jobs.append(job)
            broadcast(.projectJob(job))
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
            case (.review(var card), .review(let findings, let send)):
                card.findings = findings
                card.decision = send && findings.contains(where: \.checked) ? .allowed : .denied
                items[ix] = .review(card)
            case (.elicitation(var card), .elicitation(let action, _)):
                card.decision =
                    switch action {
                    case .accept: .allowed
                    case .decline: .denied
                    default: .cancelled
                    }
                items[ix] = .elicitation(card)
            case (.computerAccess(var card), .permission(let choice, _)) where choice != .allowAlways:
                card.decision = choice == .allow ? .allowed : .denied
                items[ix] = .computerAccess(card)
            case (.mcpRequest(var card), .permission(let choice, _)) where choice != .allowAlways:
                if choice == .allow, let why = card.desktopOnly {
                    throw HostConnectionError.rpc(RPCError(code: .forbidden, message: why))
                }
                card.decision = choice == .allow ? .allowed : .denied
                items[ix] = .mcpRequest(card)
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
        case .review(let card) where card.decision == .pending: card.requestId
        case .computerAccess(let card) where card.decision == .pending: card.requestId
        case .mcpRequest(let card) where card.decision == .pending: card.requestId
        default: nil
        }
    }
}
