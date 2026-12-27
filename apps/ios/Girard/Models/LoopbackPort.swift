import Foundation
import GirardKit
import Network

/// A port open to this phone only, on 127.0.0.1.
@MainActor final class LoopbackPort: LocalListener {
    let port: UInt16
    private let listener: NWListener

    private init(port: UInt16, listener: NWListener) {
        self.port = port
        self.listener = listener
    }

    static let listen: Listen = { port, accept in
        do {
            return try await open(port, accept)
        } catch {
            // Another app has it.
            return try await open(0, accept)
        }
    }

    private static func open(
        _ port: UInt16, _ accept: @escaping @MainActor (any TunnelSocket) -> Void
    ) async throws -> LoopbackPort {
        let parameters = NWParameters.tcp
        parameters.allowLocalEndpointReuse = true
        parameters.requiredLocalEndpoint = .hostPort(host: .ipv4(.loopback), port: NWEndpoint.Port(rawValue: port) ?? .any)
        let listener = try NWListener(using: parameters)
        listener.newConnectionHandler = { connection in
            let socket = LoopbackSocket(connection)
            Task { @MainActor in accept(socket) }
        }
        let (states, continuation) = AsyncStream<NWListener.State>.makeStream()
        listener.stateUpdateHandler = { continuation.yield($0) }
        listener.start(queue: .global(qos: .userInitiated))
        for await state in states {
            switch state {
            case .ready:
                return LoopbackPort(port: listener.port?.rawValue ?? port, listener: listener)
            case .failed(let error), .waiting(let error):
                listener.cancel()
                throw error
            default: continue
            }
        }
        listener.cancel()
        throw CancellationError()
    }

    func cancel() {
        listener.cancel()
    }
}

private final class LoopbackSocket: TunnelSocket {
    private let connection: NWConnection

    init(_ connection: NWConnection) {
        self.connection = connection
        connection.start(queue: .global(qos: .userInitiated))
    }

    func receive() async throws -> Data? {
        try await withCheckedThrowingContinuation { continuation in
            connection.receive(minimumIncompleteLength: 1, maximumLength: TunnelLimits.chunk) { data, _, _, error in
                if let data, !data.isEmpty {
                    continuation.resume(returning: data)
                } else if let error {
                    continuation.resume(throwing: error)
                } else {
                    continuation.resume(returning: nil)
                }
            }
        }
    }

    func send(_ data: Data) async throws {
        try await withCheckedThrowingContinuation { (continuation: CheckedContinuation<Void, any Error>) in
            connection.send(
                content: data,
                completion: .contentProcessed { error in
                    if let error {
                        continuation.resume(throwing: error)
                    } else {
                        continuation.resume()
                    }
                })
        }
    }

    func finish() {
        connection.send(
            content: nil, contentContext: .finalMessage, isComplete: true,
            completion: .contentProcessed { [connection] _ in connection.cancel() })
    }

    func close() {
        connection.cancel()
    }
}
