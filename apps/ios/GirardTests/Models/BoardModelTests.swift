import Foundation
import GirardKit
#if canImport(GirardKitTesting)
    import GirardKitTesting
#endif
import Synchronization
import Testing

@testable import Girard

@MainActor @Suite(.timeLimit(.minutes(1))) struct BoardModelTests {
    /// The girard project's board on a connected computer.
    func board(role: Role = .full) async throws -> (BoardModel, FakeHostConnection) {
        let connections = FakeConnections { .serving(Fixtures(), host: $0, role: role) }
        let hub = HostHub(deps: try testDeps(connections: connections))
        await hub.setActive(true)
        let host = try #require(hub.hosts.first)
        await eventually { host.loaded }
        let board = BoardModel(host: host, projectId: "p-girard")
        await board.open()
        return (board, try #require(connections.latest(host.id)))
    }

    /// How many times the board was read.
    func lists(_ fake: FakeHostConnection) async -> Int {
        await fake.calls.filter {
            if case .ticketsList = $0 { return true }
            return false
        }.count
    }

    func ticket(_ id: String, in board: BoardModel) throws -> TicketSummary {
        try #require(board.tickets.first { $0.id == id })
    }

    @Test func groupsTicketsByColumnInBoardOrder() async throws {
        let (board, _) = try await board()
        #expect(board.loaded)
        #expect(BoardModel.stages == [.backlog, .todo, .planning, .inProgress, .codeReview, .merge, .done])
        #expect(board.tickets(in: .inProgress).map(\.id) == [Fixtures.loginTicket, "t-export", Fixtures.blockedTicket])
        #expect(BoardModel.stages.map { board.count(in: $0) } == [1, 1, 1, 3, 1, 0, 1])
        // Another project's tickets stay off this board.
        #expect(!board.tickets.contains { $0.id == "t-runners" })
        // It opens where work needs you.
        #expect(board.selected == .inProgress)
    }

    @Test func opensOnTheColumnThatNeedsYou() {
        func ticket(_ stage: Stage, flagged: Bool) -> TicketSummary {
            TicketSummary(id: UUID().uuidString, projectId: "p", title: "", stage: stage, flagged: flagged, canMoveTo: [])
        }
        #expect(BoardModel.opening([]) == .inProgress)
        #expect(BoardModel.opening([ticket(.todo, flagged: false)]) == .inProgress)
        #expect(BoardModel.opening([ticket(.planning, flagged: true), ticket(.codeReview, flagged: true)]) == .planning)
        #expect(BoardModel.opening([ticket(.planning, flagged: true), ticket(.inProgress, flagged: true)]) == .inProgress)
    }

    @Test func badgesFollowTheTicketAndItsSession() async throws {
        let (board, _) = try await board()
        #expect(board.badge(for: try ticket(Fixtures.loginTicket, in: board)) == .needsYou)
        #expect(board.badge(for: try ticket("t-export", in: board)) == .working)
        #expect(board.badge(for: try ticket("t-windows", in: board)) == .error)
        #expect(board.badge(for: try ticket(Fixtures.commentsTicket, in: board)) == nil)
        #expect(board.session(for: try ticket("t-export", in: board))?.id == Fixtures.exportSession)
    }

    @Test func followsTicketChanges() async throws {
        let (board, fake) = try await board()
        // Each re-read gets the board as it now is, so it agrees with the events.
        var fixtures = Fixtures()
        func served(_ fixtures: Fixtures) -> FakeHostConnection.Handler {
            { call in try LoopbackHost.answer(call, from: fixtures) }
        }

        var login = try ticket(Fixtures.loginTicket, in: board)
        login.title = "Fix the SSO login redirect"
        fixtures.tickets[fixtures.tickets.firstIndex { $0.id == login.id }!] = login
        await fake.setHandler(served(fixtures))
        await fake.emit(.ticketChanged(ticket: login))
        await eventually { board.tickets.contains { $0.title == "Fix the SSO login redirect" } }
        #expect(board.tickets(in: .inProgress).first?.id == login.id)

        // A move lands last in its new column.
        login.stage = .codeReview
        login.canMoveTo = [.merge]
        fixtures.tickets.removeAll { $0.id == login.id }
        fixtures.tickets.insert(login, at: fixtures.tickets.firstIndex { $0.id == "t-windows" }! + 1)
        await fake.setHandler(served(fixtures))
        await fake.emit(.ticketChanged(ticket: login))
        await eventually { board.tickets(in: .codeReview).map(\.id) == ["t-windows", login.id] }
        #expect(board.count(in: .inProgress) == 2)

        // A new ticket joins its column.
        let new = TicketSummary(
            id: "t-new", projectId: "p-girard", title: "Pin sessions", stage: .todo, flagged: false, canMoveTo: [.planning])
        await fake.emit(.ticketChanged(ticket: new))
        await eventually { board.tickets(in: .todo).last?.id == "t-new" }

        // Another project's ticket doesn't.
        let elsewhere = TicketSummary(
            id: "t-elsewhere", projectId: "p-infra", title: "Rotate keys", stage: .todo, flagged: false, canMoveTo: [])
        await fake.emit(.ticketChanged(ticket: elsewhere))
        try await Task.sleep(for: .milliseconds(50))
        #expect(!board.tickets.contains { $0.id == "t-elsewhere" })
    }

    @Test func aStaleEventIsCorrectedByReadingTheBoardAgain() async throws {
        let (board, fake) = try await board()
        var login = try ticket(Fixtures.loginTicket, in: board)
        login.canMoveTo = [.todo]  // as an event might carry it, stale
        let before = await lists(fake)
        await fake.emit(.ticketChanged(ticket: login))
        await eventually { await lists(fake) > before }
        await eventually { board.tickets.first { $0.id == Fixtures.loginTicket }?.canMoveTo == [.codeReview, .merge] }
    }

    @Test func aReadOvertakenByAChangeIsDropped() async throws {
        let (board, fake) = try await board()
        var moved = try ticket(Fixtures.loginTicket, in: board)
        moved.stage = .codeReview
        moved.canMoveTo = [.merge]
        var after = Fixtures()
        after.tickets.removeAll { $0.id == moved.id }
        after.tickets.append(moved)
        // The first read is slow and sees the board from before the move.
        let reads = Counter()
        let now = after
        await fake.setHandler { call in
            guard case .ticketsList = call else { return try LoopbackHost.answer(call, from: Fixtures()) }
            if reads.next() == 1 {
                try await Task.sleep(for: .milliseconds(200))
                return try LoopbackHost.answer(call, from: Fixtures())
            }
            return try LoopbackHost.answer(call, from: now)
        }
        let slow = Task { await board.refresh() }
        try await Task.sleep(for: .milliseconds(20))
        await fake.emit(.ticketChanged(ticket: moved))
        await eventually { board.tickets(in: .codeReview).contains { $0.id == moved.id } }
        await slow.value
        #expect(board.tickets(in: .codeReview).contains { $0.id == moved.id })
        #expect(!board.tickets(in: .inProgress).contains { $0.id == moved.id })
    }

    @Test func readsTheBoardAgainOnReconnecting() async throws {
        let (board, fake) = try await board()
        let before = await lists(fake)
        await fake.report(.connected(.full))
        await eventually { await lists(fake) > before }
    }

    @Test func offersExactlyTheAllowedMoves() async throws {
        let (board, _) = try await board()
        let login = try ticket(Fixtures.loginTicket, in: board)
        #expect(
            board.moves(for: login) == [
                MoveOption(stage: .codeReview, label: "Code Review", destructive: false),
                MoveOption(stage: .merge, label: "Merging (skip review)", destructive: true),
            ])
        let comments = try ticket(Fixtures.commentsTicket, in: board)
        #expect(
            board.moves(for: comments) == [
                MoveOption(stage: .planning, label: "Planning", destructive: false),
                MoveOption(stage: .backlog, label: "Back to Backlog", destructive: false),
            ])
        // Out of review, merging skips nothing.
        #expect(board.moves(for: try ticket("t-windows", in: board)).map(\.destructive) == [false])
        #expect(board.moves(for: try ticket("t-throughput", in: board)).isEmpty)
        var anything = login
        anything.canMoveTo = [.todo, .done]
        #expect(board.moves(for: anything).map(\.label) == ["Done (skip review)", "Back to To Do"])
    }

    @Test func aViewOnlyDeviceGetsNoMoves() async throws {
        let (board, _) = try await board(role: .view)
        #expect(!board.host.canWrite)
        #expect(board.tickets.allSatisfy { board.moves(for: $0).isEmpty })
    }

    @Test func movesAndReadsTheBoardAgain() async throws {
        let (board, fake) = try await board()
        let login = try ticket(Fixtures.loginTicket, in: board)
        let message = await board.move(login, to: .codeReview)
        #expect(message == nil)
        let calls = await fake.calls
        let index = try #require(calls.lastIndex(of: .ticketMove(ticketId: login.id, stage: .codeReview)))
        #expect(calls[(index + 1)...].contains(.ticketsList(projectId: "p-girard", stages: nil)))
        #expect(board.moving.isEmpty)
    }

    @Test func aRefusedMoveSaysWhyInTheHostsWords() async throws {
        let (board, _) = try await board()
        let blocked = try ticket(Fixtures.blockedTicket, in: board)
        #expect(await board.move(blocked, to: .codeReview) == Fixtures.blockedMessage)
    }

    @Test func closingStopsFollowing() async throws {
        let (board, fake) = try await board()
        board.close()
        let new = TicketSummary(
            id: "t-new", projectId: "p-girard", title: "Pin sessions", stage: .todo, flagged: false, canMoveTo: [])
        await fake.emit(.ticketChanged(ticket: new))
        try await Task.sleep(for: .milliseconds(50))
        #expect(!board.tickets.contains { $0.id == "t-new" })
    }

    @Test func addsATicketWithPictures() async throws {
        let (board, fake) = try await board()
        var draft = TicketDraft(column: .todo)
        #expect(draft.stage == .todo)
        #expect(TicketDraft(column: .inProgress).stage == .backlog)
        #expect(!draft.isValid)
        draft.title = "  Dark mode for the board  "
        draft.description = "Follow the system setting."
        let photo = PickedPhoto(upload: ImageUpload(mime: "image/png", data: Data([0x89, 0x50])))
        draft.photos = [photo]
        let outcome = await board.create(draft)
        guard case .created(let ticket, let notice) = outcome else {
            Issue.record("expected the ticket to be added, got \(outcome)")
            return
        }
        #expect(ticket.title == "Dark mode for the board")
        #expect(notice == nil)
        #expect(board.selected == .todo)
        #expect(
            await fake.calls.contains(
                .ticketCreate(
                    projectId: "p-girard", title: "Dark mode for the board", description: "Follow the system setting.",
                    stage: .todo, images: [photo.upload])))
    }

    @Test func picturesFitWhatTheTicketHasRoomFor() {
        var draft = TicketDraft()
        #expect(draft.room(kept: 0) == PhotoPrep.maxImages)
        #expect(draft.room(kept: 18) == 2)
        draft.photos = [PickedPhoto(upload: ImageUpload(mime: "image/png", data: Data()))]
        #expect(draft.room(kept: 0) == PhotoPrep.maxImages - 1)
        #expect(draft.room(kept: 18) == 1)
        #expect(draft.room(kept: 20) == 0)
        #expect(draft.room(kept: 25) == 0)
    }

    @Test func aViewOnlyDeviceAddsNothing() async throws {
        let (board, fake) = try await board(role: .view)
        var draft = TicketDraft()
        draft.title = "Nope"
        #expect(await board.create(draft) == .failed("This iPhone can only watch Jan’s workstation."))
        let calls = await fake.calls
        #expect(!calls.contains { if case .ticketCreate = $0 { true } else { false } })
    }

    @Test func readsATicketsDetails() async throws {
        let (board, _) = try await board()
        let backlog = try #require(board.tickets(in: .backlog).first)
        let detail = TicketDetailModel(host: board.host, ticketId: backlog.id)
        await detail.load()
        #expect(detail.ticket?.id == backlog.id)
        #expect(detail.canEdit)
        #expect(detail.canDelete)
        let started = TicketDetailModel(host: board.host, ticketId: Fixtures.loginTicket)
        await started.load()
        #expect(!started.canEdit)
        let missing = TicketDetailModel(host: board.host, ticketId: "t-gone")
        await missing.load()
        #expect(missing.deleted)
    }
}

/// Counts calls across tasks.
final class Counter: Sendable {
    private let count = Mutex(0)

    func next() -> Int {
        count.withLock {
            $0 += 1
            return $0
        }
    }
}
