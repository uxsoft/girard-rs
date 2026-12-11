import CryptoKit
import Foundation

/// Push notifications that only their device can read (`remote_protocol::push`).
///
/// The host seals a ``PushBody`` under the device's push key; APNs carries
/// it base64url in the payload's `g` field as
/// `0x01 || nonce (12) || ChaCha20-Poly1305(key, nonce, aad = "girard-push/1", json)`.
/// The Notification Service Extension opens it.
public enum Push {
    public static let version: UInt8 = 1
    public static let aad = "girard-push/1".utf8Data

    /// Opens a sealed push with the device's push key for that host.
    public static func open(key: Data, sealed: Data) throws -> PushBody {
        let json = try openJSON(key: key, sealed: sealed)
        do {
            return try JSONDecoder().decode(PushBody.self, from: json)
        } catch {
            throw ProtocolError.malformed("push body")
        }
    }

    /// Opens a sealed push with whichever of `keys` it was sealed for: the
    /// payload doesn't say which host sent it.
    public static func open(keys: [Data], sealed: Data) throws -> PushBody {
        for key in keys {
            if let body = try? open(key: key, sealed: sealed) {
                return body
            }
        }
        throw ProtocolError.decrypt
    }

    /// Opens the `g` field of an APNs payload.
    public static func open(keys: [Data], g: String) throws -> PushBody {
        try open(keys: keys, sealed: sealed(g))
    }

    /// Opens the `g` field of an APNs payload with whichever host's key it
    /// was sealed for, and says which host that is.
    public static func open(hosts: [(HostId, Data)], g: String) throws -> (HostId, PushBody) {
        let sealed = try sealed(g)
        for (host, key) in hosts {
            if let body = try? open(key: key, sealed: sealed) {
                return (host, body)
            }
        }
        throw ProtocolError.decrypt
    }

    static func sealed(_ g: String) throws -> Data {
        guard let sealed = Data(base64URL: g) else { throw ProtocolError.malformed("push") }
        return sealed
    }

    static func openJSON(key: Data, sealed: Data) throws -> Data {
        let bytes = Data(sealed)
        guard key.count == 32, bytes.count >= 1 + 12 + 16, bytes[0] == version else {
            throw ProtocolError.malformed("push")
        }
        do {
            let box = try ChaChaPoly.SealedBox(
                nonce: ChaChaPoly.Nonce(data: bytes[1..<13]),
                ciphertext: bytes[13..<(bytes.count - 16)],
                tag: bytes.suffix(16))
            return try ChaChaPoly.open(box, using: SymmetricKey(data: key), authenticating: aad)
        } catch {
            throw ProtocolError.decrypt
        }
    }

    /// Seals `json` as a host would, with a given nonce; tests use it.
    static func seal(key: Data, nonce: Data, json: Data) throws -> Data {
        let box = try ChaChaPoly.seal(
            json, using: SymmetricKey(data: key), nonce: ChaChaPoly.Nonce(data: nonce), authenticating: aad)
        return Data([version]) + nonce + box.ciphertext + box.tag
    }
}

/// What the notification says once opened.
public struct PushBody: Codable, Sendable, Equatable {
    public var sessionId: String
    public var project: String
    public var title: String
    public var kind: AttentionKind
    /// The card's request id, to answer or open it by; absent for errors,
    /// finished turns, review findings and older hosts.
    public var requestId: String?
    /// A short line such as the tool asking for permission.
    public var text: String

    public init(
        sessionId: String, project: String, title: String, kind: AttentionKind, requestId: String? = nil,
        text: String
    ) {
        self.sessionId = sessionId
        self.project = project
        self.title = title
        self.kind = kind
        self.requestId = requestId
        self.text = text
    }

    enum CodingKeys: String, CodingKey {
        case sessionId = "session_id"
        case requestId = "request_id"
        case project, title, kind, text
    }
}

/// `POST /v1/push`: a sealed push handed to a service that holds the APNs key.
public struct ForwardPush: Codable, Sendable, Equatable {
    /// The device's APNs token, hex.
    public var apnsToken: String
    public var sealed: Data
    public var collapseId: String?

    public init(apnsToken: String, sealed: Data, collapseId: String? = nil) {
        self.apnsToken = apnsToken
        self.sealed = sealed
        self.collapseId = collapseId
    }

    enum CodingKeys: String, CodingKey {
        case apnsToken = "apns_token"
        case sealed
        case collapseId = "collapse_id"
    }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        apnsToken = try c.decode(String.self, forKey: .apnsToken)
        sealed = try c.decodeBase64(forKey: .sealed)
        collapseId = try c.decodeIfPresent(String.self, forKey: .collapseId)
    }

    public func encode(to encoder: Encoder) throws {
        var c = encoder.container(keyedBy: CodingKeys.self)
        try c.encode(apnsToken, forKey: .apnsToken)
        try c.encodeBase64(sealed, forKey: .sealed)
        try c.encodeIfPresent(collapseId, forKey: .collapseId)
    }
}

/// The answer to a ``ForwardPush``.
public struct ForwardResult: Codable, Sendable, Equatable {
    public var ok: Bool
    public var reason: String?

    public init(ok: Bool, reason: String? = nil) {
        self.ok = ok
        self.reason = reason
    }
}
