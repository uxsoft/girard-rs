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
    @MainActor func makeApp() async throws -> AppModel {
        let connections = FakeConnections { .serving(Fixtures(now: Date()), host: $0) }
        let keychain = GirardKeychain(store: InMemorySecretStore())
        try keychain.save(PairedHost.fixture())
        let deps = Dependencies(
            keychain: keychain, client: PeerInfo(name: "Girard for iOS", version: "1", platform: "ios"),
            makeConnection: { host, _, _ in connections.make(host) },
            pair: { _, _, _, _, _ in throw HostConnectionError.closed }, authenticator: FakeAuthenticator(),
            now: { Date() }, defaultDeviceName: "Jan’s iPhone")
        let app = AppModel(deps: deps, defaults: testDefaults())
        await app.hub.setActive(true)
        let host = try XCTUnwrap(app.hub.hosts.first)
        await eventually("the lists") { host.loaded }
        return app
    }

    @MainActor func testNeedsYou() async throws {
        let app = try await makeApp()
        defer { Task { await app.hub.setActive(false) } }
        app.tab = .needsYou
        try await shoot(app, "needs-you", MainTabs())
    }

    @MainActor func testProjectSessions() async throws {
        let app = try await makeApp()
        defer { Task { await app.hub.setActive(false) } }
        try await shoot(app, "project-sessions", NavigationStack { SessionsView(host: app.hub.hosts[0], projectId: "p-girard") })
    }

    @MainActor func testSession() async throws {
        let app = try await makeApp()
        defer { Task { await app.hub.setActive(false) } }
        let transcript = TranscriptModel(host: app.hub.hosts[0], sessionId: Fixtures.loginSession)
        await transcript.open()
        try await shoot(app, "session", NavigationStack { SessionView(model: transcript) })
    }

    @MainActor func testPermissionSheet() async throws {
        let app = try await makeApp()
        defer { Task { await app.hub.setActive(false) } }
        try await shootCard(app, "permission-sheet", session: Fixtures.loginSession, request: Fixtures.permissionRequest)
    }

    @MainActor func testQuestionSheet() async throws {
        let app = try await makeApp()
        defer { Task { await app.hub.setActive(false) } }
        try await shootCard(app, "question-sheet", session: Fixtures.runnersSession, request: Fixtures.questionRequest)
    }

    @MainActor func testPlanSheet() async throws {
        let app = try await makeApp()
        defer { Task { await app.hub.setActive(false) } }
        try await shootCard(app, "plan-sheet", session: Fixtures.searchSession, request: Fixtures.planRequest, sheet: false)
    }

    @MainActor func testPairScan() async throws {
        let app = try await makeApp()
        defer { Task { await app.hub.setActive(false) } }
        let pairing = PairingModel(deps: app.deps, keys: app.hub.keys, deviceName: "Jan’s iPhone") { _, _, _ in }
        try await shoot(app, "pair-scan", PairScanView(model: pairing, closable: false))
    }

    @MainActor func testPairConfirmCode() async throws {
        let app = try await makeApp()
        defer { Task { await app.hub.setActive(false) } }
        let pairing = PairingModel(deps: app.deps, keys: app.hub.keys, deviceName: "Jan’s iPhone") { _, _, _ in }
        pairing.show(.confirm(code: "482913"))
        try await shoot(app, "pair-confirm-code", PairConfirmView(model: pairing))
    }

    @MainActor func testPairDeclined() async throws {
        let app = try await makeApp()
        defer { Task { await app.hub.setActive(false) } }
        try await shoot(app, "pair-declined", PairFailedView(failure: .declined, closable: true) {})
    }

    @MainActor func testSettings() async throws {
        let app = try await makeApp()
        defer { Task { await app.hub.setActive(false) } }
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
