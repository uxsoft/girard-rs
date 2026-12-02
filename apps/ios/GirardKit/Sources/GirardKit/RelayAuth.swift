import Foundation

/// What a client says to the relay itself (`remote_protocol::relay`).
public enum Relay {
    public static let hostPath = "/v1/host"
    /// `/v1/connect/{host_id}`.
    public static func connectPath(host: HostId) -> String { "/v1/connect/\(host.rawValue)" }
    /// The largest binary frame on `/v1/connect`: one Noise message.
    public static let maxControllerFrame = Noise.maxMessage
    /// The largest binary frame on `/v1/host`: a channel id and one Noise message.
    public static let maxHostFrame = maxControllerFrame + 4
    /// The largest text frame either endpoint accepts.
    public static let maxControl = 64 * 1024

    /// Which endpoint a signature is for.
    public enum AuthRole: Sendable {
        case host, controller
    }

    /// The bytes an auth signature covers:
    /// `"girard-relay-auth/1" || 0x00 || ("h" | "c") || nonce (32) || host id`.
    /// For a controller, the host id is the host it asks for.
    public static func authMessage(role: AuthRole, nonce: Data, host: HostId) -> Data {
        "girard-relay-auth/1".utf8Data + Data([0]) + (role == .host ? "h" : "c").utf8Data + nonce
            + host.rawValue.utf8Data
    }
}

/// A binary frame on the host socket: `channel (u32, big-endian) || Noise message`.
public struct HostData: Sendable, Equatable {
    public var channel: UInt32
    public var message: Data

    public init(channel: UInt32, message: Data) {
        self.channel = channel
        self.message = message
    }

    public func encode() -> Data {
        var out = Data()
        out.appendBigEndian(channel)
        return out + message
    }

    public static func decode(_ frame: Data) throws -> HostData {
        let bytes = Data(frame)
        guard bytes.count >= 4, bytes.count <= Relay.maxHostFrame else {
            throw ProtocolError.malformed("host frame")
        }
        return HostData(channel: bytes.bigEndianUInt32, message: Data(bytes.dropFirst(4)))
    }
}
