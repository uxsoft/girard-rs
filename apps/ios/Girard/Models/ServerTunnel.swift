import Foundation
import GirardKit
import Observation

/// A connection an app on this phone made to one of our ports.
protocol TunnelSocket: Sendable {
    /// The next bytes, at most ``TunnelLimits/chunk``; nil at the end.
    func receive() async throws -> Data?
    /// Returns once the other side can take more.
    func send(_ data: Data) async throws
    /// Closes after what was sent.
    func finish()
    func close()
}

/// A port of this phone's loopback interface.
@MainActor protocol LocalListener: AnyObject {
    var port: UInt16 { get }
    func cancel()
}

/// Listens on a port of this phone, or on any free one when it's taken.
typealias Listen =
    @MainActor (_ port: UInt16, _ accept: @escaping @MainActor (any TunnelSocket) -> Void) async throws -> any LocalListener

/// Carries connections to servers on the computer, each through a tunnel
/// of its own.
@MainActor final class ServerTunnels {
    private let host: HostModel
    private let sessionId: String
    private var incoming: [UInt32: AsyncStream<Data>.Continuation] = [:]
    private var running: [UUID: Task<Void, Never>] = [:]
    private var observer: UUID?

    init(host: HostModel, sessionId: String) {
        self.host = host
        self.sessionId = sessionId
        observer = host.observe { [weak self] in self?.handle($0) }
    }

    /// Closes every connection, for good.
    func close() {
        if let observer {
            host.removeObserver(observer)
        }
        observer = nil
        for task in running.values {
            task.cancel()
        }
        drop()
    }

    /// Carries `socket` to `port` until either side is done.
    func accept(_ socket: any TunnelSocket, port: UInt16) {
        guard observer != nil else {
            socket.close()
            return
        }
        let key = UUID()
        running[key] = Task { [weak self] in
            await withTaskCancellationHandler {
                await self?.carry(socket, port: port)
            } onCancel: {
                socket.close()
            }
            self?.running[key] = nil
        }
    }

    private func handle(_ signal: HostSignal) {
        switch signal {
        case .event(.tunnelData(let id, let data)): incoming[id]?.yield(data)
        case .event(.tunnelClosed(let id)): incoming[id]?.finish()
        // The computer closes a device's tunnels when it goes away.
        case .state(.reconnecting), .state(.closed), .newConnection: drop()
        default: break
        }
    }

    private func drop() {
        for continuation in incoming.values {
            continuation.finish()
        }
        incoming = [:]
    }

    private func carry(_ socket: any TunnelSocket, port: UInt16) async {
        guard case .tunnel(let id)? = try? await host.request(.tunnelOpen(sessionId: sessionId, port: port)) else {
            socket.close()
            return
        }
        let host = host
        let (data, continuation) = AsyncStream<Data>.makeStream()
        incoming[id] = continuation
        // The computer sends nothing until it hears the tunnel's id arrived.
        Task { try? await host.request(.tunnelAck(id: id, bytes: 0)) }
        let sending = Task {
            while let data = try? await socket.receive() {
                guard (try? await host.request(.tunnelWrite(id: id, data: data))) != nil else { break }
            }
            // The app hung up, or the server did.
            continuation.finish()
        }
        for await data in data {
            guard (try? await socket.send(data)) != nil else { break }
            Task { try? await host.request(.tunnelAck(id: id, bytes: UInt32(data.count))) }
        }
        if Task.isCancelled {
            socket.close()
        } else {
            socket.finish()
        }
        sending.cancel()
        incoming[id] = nil
        Task { try? await host.request(.tunnelClose(id: id)) }
    }
}

/// A server on the computer, opened as a page at this phone's own
/// `localhost`, so its addresses, cookies and live reload work unchanged.
@MainActor @Observable final class ServerModel {
    enum State: Equatable {
        case opening
        case open(URL)
        case failed(String)
    }

    let host: HostModel
    let sessionId: String
    let port: UInt16
    let path: String
    private(set) var state = State.opening
    /// Bumped to load the page again.
    private(set) var reloads = 0

    private let others: [UInt16]
    private let listen: Listen
    private var tunnels: ServerTunnels?
    private var listeners: [any LocalListener] = []
    /// Tells a start apart from the ones before it.
    private var attempt = 0

    /// `others` are the session's other servers: a page may call its API there.
    init(
        host: HostModel, sessionId: String, port: UInt16, path: String = "", others: [UInt16] = [],
        listen: @escaping Listen = LoopbackPort.listen
    ) {
        self.host = host
        self.sessionId = sessionId
        self.port = port
        self.path = path
        self.others = others.filter { $0 != port }
        self.listen = listen
    }

    /// Opens the page; again after ``stop()``, or when it failed.
    func start() async {
        stop()
        attempt += 1
        let attempt = attempt
        // A page that was open stays: back in front, it goes on where it was.
        if case .open = state {} else { state = .opening }
        do {
            // Says why now, rather than as a page that doesn't load.
            if case .tunnel(let id) = try await host.request(.tunnelOpen(sessionId: sessionId, port: port)) {
                _ = try? await host.request(.tunnelClose(id: id))
            }
        } catch {
            if attempt == self.attempt, !Task.isCancelled {
                state = .failed(TranscriptModel.message(error, host: host.name))
            }
            return
        }
        guard attempt == self.attempt else { return }
        let tunnels = ServerTunnels(host: host, sessionId: sessionId)
        self.tunnels = tunnels
        do {
            let page = try await listen(port) { tunnels.accept($0, port: self.port) }
            guard attempt == self.attempt else { return page.cancel() }
            listeners.append(page)
            for other in others {
                guard let listener = try? await listen(other, { tunnels.accept($0, port: other) }) else { continue }
                // Only its own number is any use to the page.
                guard attempt == self.attempt, listener.port == other else {
                    listener.cancel()
                    continue
                }
                listeners.append(listener)
            }
            guard attempt == self.attempt else { return }
            state = URL(string: "http://localhost:\(page.port)\(path.hasPrefix("/") ? path : "/" + path)")
                .map(State.open) ?? .failed("That isn’t an address.")
        } catch {
            if attempt == self.attempt {
                state = .failed("This iPhone couldn’t open a port for the page.")
            }
        }
    }

    func reload() async {
        if case .open = state {
            reloads += 1
        } else {
            await start()
        }
    }

    /// Closes the ports; nothing listens unless the page is in front.
    func stop() {
        attempt += 1
        for listener in listeners {
            listener.cancel()
        }
        listeners = []
        tunnels?.close()
        tunnels = nil
    }
}
