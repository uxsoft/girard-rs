import Foundation
import Testing

@testable import GirardKit

/// The in-memory desktop the app's UI tests pair with.
@Suite(.timeLimit(.minutes(1))) struct LoopbackHostTests {
    let keys = DeviceKeys.generate()
    let client = PeerInfo(name: "Girard for iOS", version: "1.0", platform: "ios")

    func pair(_ loopback: LoopbackHost, name: String = "Test iPhone") async throws -> PairingResult {
        let offer = try PairingOffer.parse(loopback.offerURI(), now: Int64(Date().timeIntervalSince1970))
        let codes = Collector<String>()
        let result = try await HostConnection.pair(
            offer: offer, keys: keys, deviceName: name, client: client, connect: loopback.pairConnect
        ) { await codes.append($0) }
        #expect(await codes.values.count == 1)
        return result
    }

    func connect(_ loopback: LoopbackHost, _ host: PairedHost) -> HostConnection {
        HostConnection(
            host: host, keys: keys, client: client, policy: .immediate,
            connect: loopback.connect(devicePublic: keys.noise.publicKey))
    }

    @Test func pairsListsAndAnswersACard() async throws {
        let loopback = LoopbackHost(pairing: .accept(.full, after: .zero))
        let result = try await pair(loopback)
        #expect(result.host.name == LoopbackHost.hostName)
        #expect(result.host.role == .full)
        #expect(result.pushKey == LoopbackHost.pushKey)

        let connection = connect(loopback, result.host)
        let events = await connection.events()
        try await connection.start()
        #expect(await connection.role == .full)
        guard case .attention(let items) = try await connection.request(.attentionList) else {
            Issue.record("expected attention")
            return
        }
        #expect(items.count == 3)
        let snapshot = try await connection.subscribe(sessionId: Fixtures.loginSession, fromIx: nil, limit: 50)
        #expect(snapshot.items.last?.pendingRequest == Fixtures.permissionRequest)

        let reply = try await connection.request(
            .cardRespond(
                sessionId: Fixtures.loginSession, requestId: Fixtures.permissionRequest,
                answer: .permission(choice: .allow, message: nil)))
        #expect(reply == .done)
        var seenAttention = false
        for await event in events {
            if case .attentionChanged(let items) = event {
                #expect(items.count == 2)
                seenAttention = true
                break
            }
        }
        #expect(seenAttention)
        // Answering it again is a conflict, as on the desktop.
        await #expect(throws: HostConnectionError.self) {
            try await connection.request(
                .cardRespond(
                    sessionId: Fixtures.loginSession, requestId: Fixtures.permissionRequest,
                    answer: .permission(choice: .allow, message: nil)))
        }
        #expect(try await connection.request(.deviceRename(name: " Kitchen ")) == .done)
        #expect(await loopback.deviceName(noisePublic: keys.noise.publicKey) == "Kitchen")
        await connection.close()
    }

    @Test func declines() async throws {
        let loopback = LoopbackHost(pairing: .decline)
        await #expect(throws: HostConnectionError.rejected("declined")) { try await pair(loopback) }
    }

    @Test func aViewOnlyDeviceIsRefusedWrites() async throws {
        let loopback = LoopbackHost(pairing: .accept(.view, after: .zero))
        let result = try await pair(loopback)
        let connection = connect(loopback, result.host)
        try await connection.start()
        await #expect(throws: HostConnectionError.rpc(RPCError(code: .forbidden, message: "This device can only watch."))) {
            try await connection.request(.sessionSend(sessionId: Fixtures.loginSession, text: "Hi"))
        }
        await connection.close()
    }

    /// GirardUITests pastes this link as a literal; it must stay the host's.
    @Test func theUITestLinkIsTheLoopbackHosts() throws {
        #expect(LoopbackHost().offer(expiresAt: 4_102_444_800).uri == LoopbackHost.uiTestLink)
        _ = try PairingOffer.parse(LoopbackHost.uiTestLink, now: 1_800_000_000)
    }

    @Test func pagesLikeTheDesktop() {
        let session = Fixtures().sessions[0]
        let items = (0..<120).map { RemoteItem.assistant(text: "\($0)") }
        let latest = LoopbackHost.page(session: session, items: items, fromIx: nil, limit: 50)
        #expect(latest.firstIx == 70 && latest.items.count == 50 && latest.total == 120)
        let earlier = LoopbackHost.page(session: session, items: items, fromIx: 20, limit: 50)
        #expect(earlier.firstIx == 20 && earlier.items.count == 50)
    }

    @Test func aFakeConnectionAnswersFromFixtures() async throws {
        let fake = FakeHostConnection.serving(Fixtures())
        let states = await fake.states()
        try await fake.start()
        var iterator = states.makeAsyncIterator()
        #expect(await iterator.next() == .connecting)
        #expect(await iterator.next() == .connected(.full))
        guard case .projects(let projects) = try await fake.request(.projectsList) else {
            Issue.record("expected projects")
            return
        }
        #expect(projects.map(\.name) == ["girard", "infra"])
        await #expect(throws: HostConnectionError.self) {
            try await fake.request(
                .cardRespond(
                    sessionId: Fixtures.loginSession, requestId: Fixtures.answeredRequest,
                    answer: .permission(choice: .deny, message: nil)))
        }
        #expect(await fake.calls.count == 2)
    }

    @Test func listsAndMovesTicketsLikeTheDesktop() throws {
        let fixtures = Fixtures()
        guard case .tickets(let board) = try LoopbackHost.answer(.ticketsList(projectId: "p-girard", stages: nil), from: fixtures)
        else {
            Issue.record("expected tickets")
            return
        }
        #expect(board.allSatisfy { $0.projectId == "p-girard" })
        #expect(board.contains { $0.id == Fixtures.loginTicket })
        guard
            case .tickets(let working) = try LoopbackHost.answer(
                .ticketsList(projectId: "p-girard", stages: [.inProgress]), from: fixtures)
        else {
            Issue.record("expected tickets")
            return
        }
        #expect(!working.isEmpty && working.allSatisfy { $0.stage == .inProgress })
        #expect(throws: HostConnectionError.rpc(RPCError(code: .notFound, message: "There's no such project."))) {
            try LoopbackHost.answer(.ticketsList(projectId: "nope", stages: nil), from: fixtures)
        }
        #expect(try LoopbackHost.answer(.ticketMove(ticketId: Fixtures.loginTicket, stage: .codeReview), from: fixtures) == .done)
        #expect(throws: HostConnectionError.rpc(RPCError(code: .conflict, message: Fixtures.blockedMessage))) {
            try LoopbackHost.answer(.ticketMove(ticketId: Fixtures.blockedTicket, stage: .codeReview), from: fixtures)
        }
    }

    @Test func showsWhatASessionChangedAndWhatAnEditWould() throws {
        let fixtures = Fixtures.editing()
        guard
            case .changes(let changes) = try LoopbackHost.answer(
                .sessionChanges(sessionId: Fixtures.loginSession), from: fixtures),
            case .changes(let none) = try LoopbackHost.answer(
                .sessionChanges(sessionId: Fixtures.searchSession), from: fixtures)
        else {
            Issue.record("expected changes")
            return
        }
        #expect(changes.target == "master" && changes.files.count == 4)
        #expect(none.files.isEmpty)
        let path = changes.files[0].path
        let read = { (all: Bool) in
            try LoopbackHost.answer(.sessionDiff(sessionId: Fixtures.loginSession, path: path, all: all), from: fixtures)
        }
        guard case .diffs(let short) = try read(false), case .diffs(let long) = try read(true) else {
            Issue.record("expected diffs")
            return
        }
        #expect(short[0].hidden == 1 && long[0].hidden == 0)
        let ix = UInt32(fixtures.transcripts[Fixtures.loginSession]!.count - 1)
        guard case .diffs(let edit) = try LoopbackHost.answer(.itemDiff(sessionId: Fixtures.loginSession, ix: ix), from: fixtures)
        else {
            Issue.record("expected diffs")
            return
        }
        #expect(edit.map(\.file.path) == ["src/auth/callback.rs", "src/auth/session.rs"])
        #expect(throws: HostConnectionError.self) {
            try LoopbackHost.answer(.itemDiff(sessionId: Fixtures.loginSession, ix: 0), from: fixtures)
        }
    }

    @Test func switchesAutopilotAndTakesATicketsAgent() async throws {
        let loopback = LoopbackHost(pairing: .accept(.full, after: .zero))
        let result = try await pair(loopback)
        let connection = connect(loopback, result.host)
        let events = await connection.events()
        try await connection.start()
        guard case .board(let off) = try await connection.request(.boardSetAutopilot(projectId: "p-girard", on: false))
        else {
            Issue.record("expected a board")
            return
        }
        #expect(!off.autopilot && off.current == nil)
        for await event in events {
            if case .boardChanged(let projectId, let board) = event {
                #expect(projectId == "p-girard" && board == off)
                break
            }
        }
        let setup = TicketSetup(harness: "codex", model: ModelRef(provider: "openai", id: "gpt-6"), mode: "auto")
        guard
            case .ticket(let ticket, _) = try await connection.request(
                .ticketCreate(projectId: "p-girard", title: "Pin", description: nil, stage: .todo, setup: setup)),
            case .board(let board) = try await connection.request(.boardGet(projectId: "p-girard"))
        else {
            Issue.record("expected a ticket and a board")
            return
        }
        #expect(ticket.agent == "GPT-6")
        #expect(board.queue == [Fixtures.commentsTicket, ticket.id])
        await connection.close()
    }
}
