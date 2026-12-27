import Foundation
import GirardKit
#if canImport(GirardKitTesting)
    import GirardKitTesting
#endif
import Testing

@testable import Girard

/// Code changes, task lists, Autopilot and who works on a ticket.
@MainActor @Suite(.timeLimit(.minutes(1))) struct WorkTests {
    func connect(
        _ fixtures: Fixtures = Fixtures(), role: Role = .full, version: Version = protocolVersion
    ) async throws -> (HostModel, FakeHostConnection) {
        let connections = FakeConnections { [fixtures] in .serving(fixtures, host: $0, role: role) }
        let hub = HostHub(deps: try testDeps(connections: connections))
        await hub.setActive(true)
        let host = try #require(hub.hosts.first)
        await eventually { host.loaded }
        let fake = try #require(connections.latest(host.id))
        if version != protocolVersion {
            await fake.setProtocol(version)
            await fake.report(.connected(role))
            await eventually { host.hostProtocol == version }
        }
        return (host, fake)
    }

    func count(_ fake: FakeHostConnection, _ matches: (Call) -> Bool) async -> Int {
        await fake.calls.filter(matches).count
    }

    func listings(_ fake: FakeHostConnection) async -> Int {
        await count(fake) { if case .sessionChanges = $0 { true } else { false } }
    }

    // MARK: Changes

    @Test func listsWhatASessionChanged() async throws {
        let (host, _) = try await connect()
        let changes = ChangesModel(host: host, sessionId: Fixtures.loginSession)
        await changes.open()
        #expect(changes.files.count == 4)
        #expect(changes.counts.added == 11 && changes.counts.removed == 2)
        #expect(ChangesText.title(changes.files.count) == "4 files changed")
        #expect(ChangesText.scope(changes.changes?.target) == "Compared with master")
        let other = ChangesModel(host: host, sessionId: Fixtures.searchSession)
        await other.open()
        #expect(other.files.isEmpty)
        changes.close()
    }

    @Test func anOlderComputerIsntAsked() async throws {
        let (host, fake) = try await connect(version: Version(major: 1, minor: 6))
        #expect(!host.hasWork)
        let changes = ChangesModel(host: host, sessionId: Fixtures.loginSession)
        await changes.open()
        let board = BoardModel(host: host, projectId: "p-girard")
        await board.open()
        let setup = TicketSetupModel(host: host, projectId: "p-girard")
        await setup.load()
        #expect(changes.changes == nil && board.autopilot == nil && setup.options == nil)
        let asked = await count(fake) {
            switch $0 {
            case .sessionChanges, .boardGet, .ticketOptions: true
            default: false
            }
        }
        #expect(asked == 0)
    }

    @Test func readsAgainAfterEditsAndWhenATurnEnds() async throws {
        let (host, fake) = try await connect()
        let changes = ChangesModel(host: host, sessionId: Fixtures.exportSession, interval: .milliseconds(100))
        await changes.open()
        #expect(await listings(fake) == 1)
        let edit = RemoteItem.tool(.init(id: "e", name: "Edit", summary: "a.rs", files: ["a.rs"]))
        for ix in 3..<8 {
            await fake.emit(
                .items(sessionId: Fixtures.exportSession, upserts: [ItemUpsert(ix: UInt32(ix), item: edit)], total: 8))
        }
        // Several edits at once are one read.
        await eventually { await self.listings(fake) == 2 }
        try await Task.sleep(for: .milliseconds(200))
        #expect(await listings(fake) == 2)
        var session = try #require(host.sessions[Fixtures.exportSession])
        session.status = .idle
        await fake.emit(.sessionChanged(session: session))
        await eventually { await self.listings(fake) == 3 }
        changes.close()
    }

    @Test func readsAFilesLinesAndTheRest() async throws {
        let (host, fake) = try await connect()
        let changes = ChangesModel(host: host, sessionId: Fixtures.loginSession)
        await changes.open()
        let model = DiffModel(changes: changes)
        await model.load()
        #expect(model.selected == "src/auth/callback.rs")
        #expect(model.diff?.hidden == 1 && model.canShowMore)
        await model.showMore()
        #expect(model.diff?.hidden == 0 && !model.canShowMore)
        await model.select("docs/sign-in.png")
        #expect(model.diff?.note == "Binary file")
        let before = await fake.calls.count
        await model.select("src/auth/callback.rs")
        #expect(await fake.calls.count == before)
    }

    @Test func anEditCardShowsItsLines() async throws {
        let (host, fake) = try await connect(.editing())
        let transcript = TranscriptModel(host: host, sessionId: Fixtures.loginSession)
        let card = CardModel(
            transcript: transcript, requestId: Fixtures.permissionRequest,
            lock: AppLock(settings: SettingsStore(defaults: testDefaults()), authenticator: FakeAuthenticator()))
        await card.load()
        guard case .permission(let permission) = card.card, let ix = card.cardIx else {
            Issue.record("expected a permission card")
            return
        }
        #expect(PermissionText.title(permission) == "Edit 2 files?")
        let model = DiffModel(host: host, sessionId: Fixtures.loginSession, ix: ix, paths: permission.files)
        await model.load()
        #expect(model.files.map(\.path) == permission.files)
        #expect(model.counts.added == 9)
        #expect(await fake.calls.last == .itemDiff(sessionId: Fixtures.loginSession, ix: ix))
        // A row that isn't an edit says why it has no lines.
        let none = DiffModel(host: host, sessionId: Fixtures.loginSession, ix: 0, paths: ["a.rs"])
        await none.load()
        #expect(none.diff == nil && none.failure == "That isn't an edit.")
    }

    @Test func groupsLinesIntoRuns() {
        let runs = DiffRun.runs([
            DiffLine(.context, old: 1, new: 1, "a"), DiffLine(.removed, old: 2, "b"), DiffLine(.added, new: 2, "c"),
            DiffLine(.added, new: 3, "d"),
        ])
        #expect(runs.map(\.spoken) == ["Unchanged line 1", "Removed line 2", "Added lines 2 to 3"])
        #expect(ChangesText.names(["a/mod.rs", "b/mod.rs", "c/lib.rs"]) == ["a/mod.rs", "b/mod.rs", "lib.rs"])
    }

    // MARK: Tasks

    @Test func readsTheTaskList() async throws {
        let (host, _) = try await connect()
        let model = TasksModel(host: host, sessionId: Fixtures.exportSession)
        await model.load()
        #expect(model.tasks?.count == 7)
        #expect(model.summary?.tasks?.label == "3 of 7 done")
        #expect(model.isWorking)
    }

    // MARK: Autopilot

    @Test func showsAndSwitchesAutopilot() async throws {
        let (host, fake) = try await connect()
        let board = BoardModel(host: host, projectId: "p-girard")
        await board.open()
        let autopilot = try #require(board.autopilot)
        #expect(AutopilotText.pill(autopilot) == "Implementing")
        let rows = AutopilotStepRow.rows(try #require(autopilot.current))
        #expect(rows.map(\.state) == [.done, .current, .ahead, .ahead, .ahead])
        // Planning ended when implementing began.
        #expect(rows[0].at == rows[1].at && rows[0].at != nil)
        let queued = try #require(board.tickets.first { $0.id == Fixtures.commentsTicket })
        #expect(board.queueLabel(for: queued) == "Next in queue")
        #expect(board.addingNote(.todo) == "It joins the queue. Autopilot starts it after 2 others.")

        #expect(await board.setAutopilot(false) == nil)
        #expect(await fake.calls.last == .boardSetAutopilot(projectId: "p-girard", on: false))
        #expect(board.autopilot.map(AutopilotText.pill) == "Manual")
        #expect(board.queueLabel(for: queued) == nil)

        await fake.emit(.boardChanged(projectId: "p-infra", board: Board(autopilot: true)))
        await fake.emit(.boardChanged(projectId: "p-girard", board: Board(paused: "“Pin” needs you.")))
        await eventually { board.autopilot?.paused == "“Pin” needs you." }
        #expect(board.autopilot?.autopilot == false)
        #expect([1, 2, 3, 4, 11, 12, 13, 21, 22].map(Format.ordinal) == [
            "1st", "2nd", "3rd", "4th", "11th", "12th", "13th", "21st", "22nd",
        ])
    }

    // MARK: Who works on it

    @Test func picksWhoWorksOnATicket() async throws {
        let (host, fake) = try await connect()
        let setup = TicketSetupModel(host: host, projectId: "p-girard")
        await setup.load()
        // What the computer would use isn't sent.
        #expect(setup.name == "Frontend" && setup.picked == nil && setup.modeName == "Auto")
        setup.choose(mode: "acceptEdits")
        let codex = try #require(setup.options?.harnesses.first { $0.id == "codex" })
        setup.choose(model: ModelRef(provider: "openai", id: "gpt-6"), harness: codex)
        // Codex has no such mode, so the computer picks one.
        #expect(setup.name == "GPT-6" && setup.modeName == "Default")
        setup.choose(mode: "full-access")
        let picked = TicketSetup(
            harness: "codex", model: ModelRef(provider: "openai", id: "gpt-6"), mode: "full-access")
        #expect(setup.picked == picked)

        let board = BoardModel(host: host, projectId: "p-girard")
        await board.open()
        var draft = TicketDraft(column: .todo)
        draft.title = "Pin sessions"
        draft.setup = setup.picked
        _ = await board.create(draft)
        #expect(
            await fake.calls.contains(
                .ticketCreate(
                    projectId: "p-girard", title: "Pin sessions", description: nil, stage: .todo, setup: picked)))

        let agent = try #require(setup.options?.agents.first { $0.id == "reviewer" })
        setup.choose(agent: agent)
        #expect(setup.name == "Reviewer" && setup.picked?.model == nil && setup.detail(agent) == "Codex · GPT-6")
    }
}
