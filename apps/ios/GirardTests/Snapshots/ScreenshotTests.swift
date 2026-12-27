import GirardKit
#if canImport(GirardKitTesting)
    import GirardKitTesting
#endif
import SwiftUI
import UIKit
import XCTest

@testable import Girard

/// Renders each screen of the design canvas, light and dark, from the
/// fixtures. The PNGs are attached to the results and, when
/// `SNAPSHOT_DIR` is set (`TEST_RUNNER_SNAPSHOT_DIR` for xcodebuild),
/// written there. Nothing is compared: they are for looking at.
final class ScreenshotTests: XCTestCase {
    /// An app connected to a fake computer serving the fixtures.
    @MainActor func makeApp(_ fixtures: Fixtures = Fixtures(now: Date())) async throws -> AppModel {
        let connections = FakeConnections { [fixtures] in .serving(fixtures, host: $0) }
        let keychain = GirardKeychain(store: InMemorySecretStore())
        try keychain.save(PairedHost.fixture())
        let deps = Dependencies(
            keychain: keychain, client: PeerInfo(name: "Girard for iOS", version: "1", platform: "ios"),
            makeConnection: { host, _, _ in connections.make(host) },
            pair: { _, _, _, _, _ in throw HostConnectionError.closed }, authenticator: AlwaysAuthenticator(),
            now: { Date() }, defaultDeviceName: "Jan’s iPhone")
        let app = AppModel(deps: deps, defaults: testDefaults())
        await app.hub.setActive(true)
        let host = try XCTUnwrap(app.hub.hosts.first)
        for _ in 0..<200 where !host.loaded {
            try await Task.sleep(for: .milliseconds(10))
        }
        XCTAssertTrue(host.loaded, "the lists didn't load")
        return app
    }

    @MainActor func testNeedsYou() async throws {
        let app = try await makeApp()
        app.tab = .needsYou
        try await shoot(app, "needs-you", MainTabs())
    }

    @MainActor func testBoard() async throws {
        let app = try await makeApp()
        app.tab = .boards
        try await shoot(app, "board", MainTabs())
    }

    @MainActor func testProjectSessions() async throws {
        let app = try await makeApp()
        try await shoot(app, "project-sessions", NavigationStack { SessionsView(host: app.hub.hosts[0], projectId: "p-girard") })
    }

    @MainActor func testSession() async throws {
        let app = try await makeApp()
        let transcript = TranscriptModel(host: app.hub.hosts[0], sessionId: Fixtures.loginSession)
        await transcript.open()
        try await shoot(app, "session", NavigationStack { SessionView(model: transcript) })
    }

    @MainActor func testPermissionSheet() async throws {
        let app = try await makeApp()
        try await shootCard(app, "permission-sheet", session: Fixtures.loginSession, request: Fixtures.permissionRequest)
    }

    @MainActor func testChanges() async throws {
        let app = try await makeApp(.editing())
        let host = app.hub.hosts[0]
        try await shootCard(app, "edit-permission", session: Fixtures.loginSession, request: Fixtures.permissionRequest)
        let changes = ChangesModel(host: host, sessionId: Fixtures.loginSession)
        await changes.open()
        try await shoot(app, "changes", SheetBackdrop { ChangesSheet(model: DiffModel(changes: changes)) })
    }

    @MainActor func testMarkdownAndFiles() async throws {
        let app = try await makeApp(.documented())
        let host = app.hub.hosts[0]
        let transcript = TranscriptModel(host: host, sessionId: Fixtures.exportSession)
        await transcript.open()
        try await shoot(app, "session-markdown", NavigationStack { SessionView(model: transcript) })
        for (name, path) in [
            ("files", []), ("files-folder", [.folder("docs")]),
            ("file-markdown", [.file(FileRef(path: "docs/export.md"))]),
            ("file-web", [.file(FileRef(path: "reports/benchmark.html"))]),
            ("file-code", [.file(FileRef(path: "crates/girard/src/export.rs", line: 4))]),
            ("file-missing", [.file(FileRef(path: "docs/gone.md"))]),
            ("server-missing", [.server(port: 4000, path: "")]),
        ] as [(String, [FilesRoute])] {
            let files = FilesModel(host: host, sessionId: Fixtures.exportSession)
            try await shoot(app, name, SheetBackdrop { FilesSheet(files: files, path: path) })
        }
        let block = try XCTUnwrap(
            MarkdownParser.blocks("| Format | Size | Opens in |\n|---|--:|---|\n| **HTML** | 212 KB | Browser |").first)
        guard case .table(let table) = block else { return XCTFail("expected a table") }
        try await shoot(
            app, "markdown-reader",
            MarkdownReader(title: "Table", copied: "") { _ in MarkdownTableView(table: table, style: .document) })
    }

    @MainActor func testTasks() async throws {
        let app = try await makeApp()
        let host = app.hub.hosts[0]
        let transcript = TranscriptModel(host: host, sessionId: Fixtures.exportSession)
        await transcript.open()
        try await shoot(app, "session-working", NavigationStack { SessionView(model: transcript) })
        try await shoot(
            app, "tasks", SheetBackdrop { TasksSheet(model: TasksModel(host: host, sessionId: Fixtures.exportSession)) })
    }

    @MainActor func testAutopilotAndAgents() async throws {
        let app = try await makeApp()
        let host = app.hub.hosts[0]
        let board = BoardModel(host: host, projectId: "p-girard")
        await board.open()
        try await shoot(app, "autopilot", SheetBackdrop { AutopilotSheet(model: board) { _ in } })
        board.selected = .todo
        try await shoot(
            app, "board-todo", BoardColumns(model: board, open: { _ in }, openTicket: { _ in }).background(Theme.background))
        let setup = TicketSetupModel(host: host, projectId: "p-girard")
        await setup.load()
        var draft = TicketDraft(column: .todo)
        draft.title = "Keep drafts when the app closes"
        draft.description = "Save what’s typed in each session’s composer and put it back when it opens again."
        try await shoot(
            app, "new-ticket",
            TicketEditorSheet(
                kind: .create, draft: draft, projectName: "girard", setup: setup, note: { board.addingNote($0) }
            ) { _ in nil })
        try await shoot(app, "agent-picker", AgentPickerSheet(setup: setup))
    }

    @MainActor func testQuestionSheet() async throws {
        let app = try await makeApp()
        try await shootCard(app, "question-sheet", session: Fixtures.runnersSession, request: Fixtures.questionRequest)
    }

    @MainActor func testPlanSheet() async throws {
        let app = try await makeApp()
        try await shootCard(app, "plan-sheet", session: Fixtures.searchSession, request: Fixtures.planRequest, sheet: false)
    }

    @MainActor func testFormSheet() async throws {
        let app = try await makeApp()
        try await shootCard(app, "form-sheet", session: Fixtures.auditSession, request: Fixtures.formRequest)
    }

    @MainActor func testComputerAccessSheet() async throws {
        let app = try await makeApp()
        try await shootCard(
            app, "computer-access-sheet", session: Fixtures.orchestratorSession, request: Fixtures.computerRequest)
    }

    @MainActor func testMcpRequestSheets() async throws {
        let app = try await makeApp()
        try await shootCard(app, "mcp-request-sheet", session: Fixtures.orchestratorSession, request: Fixtures.mcpRequest)
        try await shootCard(
            app, "mcp-secrets-sheet", session: Fixtures.orchestratorSession, request: Fixtures.secretsRequest)
    }

    @MainActor func testCardsInTheTranscript() async throws {
        let app = try await makeApp()
        for (name, session) in [
            ("session-requests", Fixtures.orchestratorSession), ("session-notice", Fixtures.commentsSession),
        ] {
            let transcript = TranscriptModel(host: app.hub.hosts[0], sessionId: session)
            await transcript.open()
            try await shoot(app, name, NavigationStack { SessionView(model: transcript) })
        }
    }

    @MainActor func testProjects() async throws {
        let app = try await makeApp()
        app.tab = .projects
        try await shoot(app, "projects", MainTabs())
        try await shoot(app, "new-project", NewProjectSheet(host: app.hub.hosts[0]) { _ in })
        try await shoot(app, "clone-project", NewProjectSheet(host: app.hub.hosts[0], way: .clone) { _ in })
        let running = ProjectJob(id: "job-1", name: "website", state: .running(step: "Receiving objects: 42% (1234/2938)"))
        try await shoot(
            app, "project-job",
            ProjectJobView(model: NewProjectModel(host: app.hub.hosts[0]), job: running) { _ in }.background(Theme.surface))
    }

    @MainActor func testPairScan() async throws {
        let app = try await makeApp()
        let pairing = PairingModel(deps: app.deps, keys: app.hub.keys, deviceName: "Jan’s iPhone") { _, _, _ in }
        try await shoot(app, "pair-scan", PairScanView(model: pairing, closable: false))
    }

    @MainActor func testPairConfirmCode() async throws {
        let app = try await makeApp()
        let pairing = PairingModel(deps: app.deps, keys: app.hub.keys, deviceName: "Jan’s iPhone") { _, _, _ in }
        pairing.show(.confirm(code: "482913"))
        try await shoot(app, "pair-confirm-code", PairConfirmView(model: pairing))
    }

    @MainActor func testPairDeclined() async throws {
        let app = try await makeApp()
        try await shoot(app, "pair-declined", PairFailedView(failure: .declined, closable: true) {})
    }

    @MainActor func testSettings() async throws {
        let app = try await makeApp()
        // As the design has it: the lock and "needs me" on, with the lock's delay.
        app.settings.requireFaceID = true
        app.settings.notifyNeedsMe = true
        app.tab = .settings
        try await shoot(app, "settings", MainTabs())
    }

    // MARK: Rendering

    @MainActor func shootCard(
        _ app: AppModel, _ name: String, session: String, request: String, sheet: Bool = true
    ) async throws {
        app.openCard(host: app.hub.hosts[0], sessionId: session, requestId: request)
        let card = try XCTUnwrap(app.card)
        await card.load()
        let content = CardSheet(model: card)
        if sheet {
            try await shoot(app, name, SheetBackdrop { content })
        } else {
            try await shoot(app, name, content)
        }
        await card.close()
    }

    /// Renders `view` in a phone-sized window in both appearances.
    @MainActor func shoot(_ app: AppModel, _ name: String, _ view: some View) async throws {
        for style in [UIUserInterfaceStyle.light, .dark] {
            let scene = try XCTUnwrap(UIApplication.shared.connectedScenes.first as? UIWindowScene)
            let window = UIWindow(windowScene: scene)
            window.frame = CGRect(x: 0, y: 0, width: 390, height: 844)
            window.overrideUserInterfaceStyle = style
            window.rootViewController = UIHostingController(rootView: view.environment(app))
            window.makeKeyAndVisible()
            // Let tasks load and layout settle.
            try await Task.sleep(for: .milliseconds(800))
            window.layoutIfNeeded()
            let image = UIGraphicsImageRenderer(bounds: window.bounds).image { _ in
                window.drawHierarchy(in: window.bounds, afterScreenUpdates: true)
            }
            window.isHidden = true
            let file = "\(name)-\(style == .dark ? "dark" : "light").png"
            let attachment = XCTAttachment(image: image)
            attachment.name = file
            attachment.lifetime = .keepAlways
            add(attachment)
            if let dir = ProcessInfo.processInfo.environment["SNAPSHOT_DIR"], let png = image.pngData() {
                let url = URL(fileURLWithPath: dir, isDirectory: true)
                try FileManager.default.createDirectory(at: url, withIntermediateDirectories: true)
                try png.write(to: url.appendingPathComponent(file))
            }
        }
    }
}

/// A sheet as it shows over the screen under it.
struct SheetBackdrop<Content: View>: View {
    @ViewBuilder let content: Content

    var body: some View {
        VStack(spacing: 0) {
            Spacer(minLength: 120)
            VStack(spacing: 0) {
                Capsule().fill(Theme.faint).frame(width: 36, height: 5).padding(.top, 8)
                content
            }
            .background(Theme.surface)
            .clipShape(UnevenRoundedRectangle(topLeadingRadius: 22, topTrailingRadius: 22))
        }
        .background(Color.black.opacity(0.45))
        .ignoresSafeArea(edges: .bottom)
    }
}
