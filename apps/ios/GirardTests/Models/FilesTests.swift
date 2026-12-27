import Foundation
import GirardKit
#if canImport(GirardKitTesting)
    import GirardKitTesting
#endif
import Synchronization
import Testing

@testable import Girard

/// A session's files, their previews, and the servers it runs.
@MainActor @Suite(.timeLimit(.minutes(1))) struct FilesTests {
    func connect(
        role: Role = .full, version: Version = protocolVersion
    ) async throws -> (HostModel, FakeHostConnection) {
        let connections = FakeConnections { .serving(.documented(), host: $0, role: role) }
        let hub = HostHub(deps: try testDeps(connections: connections))
        await hub.setActive(true)
        let host = try #require(hub.hosts.first)
        await eventually { host.loaded && host.hostProtocol != nil }
        let fake = try #require(connections.latest(host.id))
        if version != protocolVersion {
            await fake.setProtocol(version)
            await fake.report(.connected(role))
            await eventually { host.hostProtocol == version }
        }
        return (host, fake)
    }

    func files(_ host: HostModel) -> FilesModel { FilesModel(host: host, sessionId: Fixtures.exportSession) }

    @Test func whoSeesWhat() async throws {
        let (host, _) = try await connect()
        #expect(host.hasFiles && host.hasServers)
        let (watching, fake) = try await connect(role: .view)
        #expect(watching.hasFiles && !watching.hasServers)
        let model = files(watching)
        await model.loadServers()
        #expect(model.servers.isEmpty)
        #expect(await !fake.calls.contains(.serversList(sessionId: Fixtures.exportSession)))
        let (older, _) = try await connect(version: Version(major: 1, minor: 7))
        #expect(older.hasWork && !older.hasFiles && !older.hasServers)
    }

    @Test func browsesFolders() async throws {
        let (host, _) = try await connect()
        let model = files(host)
        #expect(model.root == "girard")
        await model.load("")
        let root = try #require(model.folders[""])
        #expect(root.entries.map(\.name) == ["crates", "docs", "reports", "scripts", "Cargo.toml", "README.md"])
        #expect(root.entries.map { FilesText.changed($0.changed) }.prefix(3) == ["1 changed", "2 changed", "2 changed"])
        await model.load("docs")
        #expect(model.folders["docs"]?.entries.map(FilesText.badge) == ["New", "Changed"])
        await model.load("nowhere")
        #expect(model.folders["nowhere"] == nil && model.failures["nowhere"] != nil)
        await model.loadServers()
        #expect(model.servers == [LocalServer(port: 5173, process: "node")])
    }

    @Test func searches() async throws {
        let (host, fake) = try await connect()
        let model = files(host)
        model.query = " bench "
        await model.search(after: .zero)
        #expect(model.found?.entries.map(\.path) == ["reports/benchmark.html"])
        // Typing on cancels the search before it is asked.
        let before = await fake.calls.count
        let typed = Task { await model.search(after: .seconds(5)) }
        typed.cancel()
        await typed.value
        #expect(await fake.calls.count == before && model.searchFailure == nil)
        model.query = ""
        await model.search()
        #expect(model.found == nil)
    }

    @Test func showsAFile() async throws {
        let (host, fake) = try await connect()
        let model = files(host)
        // Named by the end of its path only.
        let ref = FileRef(path: "export.md")
        #expect(model.folder(of: ref) == "")
        let preview = PreviewModel(files: model, ref: ref)
        await preview.load()
        #expect(preview.file?.path == "docs/export.md" && model.folder(of: ref) == "docs" && preview.folder == "docs")
        guard case .markdown(let blocks)? = preview.content else {
            Issue.record("expected Markdown")
            return
        }
        #expect(blocks.first == .heading(level: 1, text: [MarkdownInline(text: "Exporting a transcript")]))
        // The copy for other apps goes with the preview.
        let url = try #require(preview.shared?.url)
        #expect(url.lastPathComponent == "export.md" && FileManager.default.fileExists(atPath: url.path))
        // Unchanged files don't redraw.
        await preview.load()
        #expect(preview.version == 1)
        await fake.setHandler { _ in .file(name: "docs/export.md", mime: "text/markdown", data: Data("new".utf8)) }
        await preview.load()
        #expect(preview.version == 2)
        #expect(!FileManager.default.fileExists(atPath: url.path))
        // While the computer is away it stays; once deleted it goes.
        await fake.setHandler { _ in throw HostConnectionError.disconnected }
        await preview.load()
        #expect(preview.content != nil && preview.failure != nil)
        await fake.setHandler { _ in throw HostConnectionError.rpc(RPCError(code: .notFound, message: "Gone.")) }
        await preview.load()
        #expect(preview.content == nil && preview.failure == "Gone.")
    }

    @Test func picksAPreview() {
        func content(_ mime: String, _ data: Data) -> PreviewModel.Content {
            PreviewModel.content(of: RemoteFile(path: "a", mime: mime, data: data))
        }
        #expect(content("text/html", Data("<p>".utf8)) == .web && content("image/svg+xml", Data()) == .web)
        #expect(content("image/png", Data([1])) == .image(Data([1])))
        #expect(content("text/x-rust", Data("a\r\n\nb\n".utf8)) == .text(["a", "", "b"]))
        #expect(content("application/json", Data("{}".utf8)) == .text(["{}"]))
        #expect(content("application/octet-stream", Data([0, 1])) == .other)
        #expect(content("text/markdown", Data([0xFF, 0xFE])) == .other)
        #expect(content("text/markdown", Data(repeating: 97, count: 2 << 20)) == .text([String(repeating: "a", count: 2 << 20)]))
    }

    @Test func pageAddresses() throws {
        let url = PageAddress.url("reports/a b#1.html")
        #expect(PageAddress.path(url) == "reports/a b#1.html")
        #expect(PageAddress.path(try #require(URL(string: "style.css?v=2", relativeTo: url)).absoluteURL) == "reports/style.css")
        #expect(PageAddress.path(try #require(URL(string: "../../../x.js", relativeTo: url)).absoluteURL) == "x.js")
        #expect(PageAddress.path(try #require(URL(string: "https://session/a"))) == nil)
        #expect(PageAddress.path(try #require(URL(string: "girard-file://other/a"))) == nil)
        let headers = PageAddress.headers(for: RemoteFile(path: "a", mime: "text/css", data: Data([1, 2])))
        #expect(headers["Content-Type"] == "text/css; charset=utf-8" && headers["Content-Length"] == "2")
        #expect(headers["Content-Security-Policy"]?.contains("connect-src 'self'") == true)
    }

    @Test func typedPorts() {
        for (text, port, path) in [
            ("5173", 5173, ""), (" :3000 ", 3000, ""), ("localhost:8080/app", 8080, "/app"), ("http://127.0.0.1:81", 81, ""),
        ] as [(String, UInt16, String)] {
            let found = FilesText.port(text)
            #expect(found?.port == port && found?.path == path, "\(text)")
        }
        for text in ["", "0", "70000", "example.com:80", "abc"] {
            #expect(FilesText.port(text) == nil, "\(text)")
        }
    }

    // MARK: Servers

    @Test func carriesAConnection() async throws {
        let (host, fake) = try await connect()
        let tunnels = ServerTunnels(host: host, sessionId: Fixtures.exportSession)
        let socket = FakeSocket()
        tunnels.accept(socket, port: 5173)
        socket.type(Data("GET /".utf8))
        await eventually { await fake.calls.contains(.tunnelWrite(id: 1, data: Data("GET /".utf8))) }
        let calls = await fake.calls
        let open = try #require(calls.firstIndex(of: .tunnelOpen(sessionId: Fixtures.exportSession, port: 5173)))
        #expect(calls[open...].contains(.tunnelAck(id: 1, bytes: 0)))
        for part in ["one", "two", "three"] {
            await fake.emit(.tunnelData(id: 1, data: Data(part.utf8)))
        }
        await fake.emit(.tunnelData(id: 9, data: Data("another's".utf8)))
        await fake.emit(.tunnelClosed(id: 1))
        await eventually { socket.finished }
        #expect(socket.sent == Data("onetwothree".utf8))
        await eventually { await fake.calls.contains(.tunnelClose(id: 1)) }
        let acked = await fake.calls.reduce(0) { if case .tunnelAck(_, let bytes) = $1 { $0 + Int(bytes) } else { $0 } }
        #expect(acked == 11)
        tunnels.close()
    }

    @Test func connectionsEndWithTheTunnel() async throws {
        let (host, fake) = try await connect()
        let tunnels = ServerTunnels(host: host, sessionId: Fixtures.exportSession)
        // Nothing listens there.
        let refused = FakeSocket()
        tunnels.accept(refused, port: 1)
        await eventually { refused.closed }
        // The app hangs up.
        let quitting = FakeSocket()
        tunnels.accept(quitting, port: 5173)
        await eventually { await fake.calls.contains(.tunnelAck(id: 1, bytes: 0)) }
        quitting.hangUp()
        await eventually { await fake.calls.contains(.tunnelClose(id: 1)) }
        // The computer goes away.
        let dropped = FakeSocket()
        tunnels.accept(dropped, port: 5173)
        await eventually { await fake.calls.filter { $0 == .tunnelAck(id: 1, bytes: 0) }.count == 2 }
        await fake.report(.reconnecting(attempt: 1))
        await eventually { dropped.finished }
        // The page closes.
        let open = FakeSocket()
        tunnels.accept(open, port: 5173)
        await eventually { await fake.calls.filter { $0 == .tunnelAck(id: 1, bytes: 0) }.count == 3 }
        tunnels.close()
        await eventually { open.closed }
        let late = FakeSocket()
        tunnels.accept(late, port: 5173)
        #expect(late.closed)
    }

    @Test func opensAServersPage() async throws {
        let (host, _) = try await connect()
        let ports = FakePorts(taken: [5173])
        let model = ServerModel(
            host: host, sessionId: Fixtures.exportSession, port: 5173, path: "/app?x=1", others: [5173, 8080],
            listen: ports.listen)
        await model.start()
        // Another app has the port, so the page gets another.
        #expect(model.state == .open(try #require(URL(string: "http://localhost:50000/app?x=1"))))
        #expect(ports.open == [50000, 8080])
        await model.reload()
        #expect(model.reloads == 1)
        model.stop()
        #expect(ports.open.isEmpty)

        let missing = ServerModel(host: host, sessionId: Fixtures.exportSession, port: 4000, listen: ports.listen)
        await missing.start()
        #expect(missing.state == .failed("Nothing answers on port 4000.") && ports.open.isEmpty)
    }
}

/// An app's connection, typed by the test.
final class FakeSocket: TunnelSocket {
    private struct State {
        var sent = Data()
        var finished = false
        var closed = false
    }

    private let state = Mutex(State())
    private let typed: AsyncStream<Data>
    private let typing: AsyncStream<Data>.Continuation

    init() {
        (typed, typing) = AsyncStream.makeStream()
    }

    var sent: Data { state.withLock { $0.sent } }
    var finished: Bool { state.withLock { $0.finished } }
    var closed: Bool { state.withLock { $0.closed } }

    func type(_ data: Data) { typing.yield(data) }
    func hangUp() { typing.finish() }

    func receive() async throws -> Data? {
        for await data in typed { return data }
        return nil
    }

    func send(_ data: Data) async throws { state.withLock { $0.sent += data } }
    func finish() { state.withLock { $0.finished = true } }

    func close() {
        state.withLock { $0.closed = true }
        typing.finish()
    }
}

/// This phone's ports, some of them taken.
@MainActor final class FakePorts {
    final class Listener: LocalListener {
        let port: UInt16
        private let ports: FakePorts

        init(_ port: UInt16, _ ports: FakePorts) {
            self.port = port
            self.ports = ports
        }

        func cancel() { ports.open.removeAll { $0 == port } }
    }

    fileprivate(set) var open: [UInt16] = []
    private let taken: Set<UInt16>

    init(taken: Set<UInt16>) {
        self.taken = taken
    }

    var listen: Listen {
        { [self] port, _ in
            let port = taken.contains(port) ? 50000 : port
            open.append(port)
            return Listener(port, self)
        }
    }
}
