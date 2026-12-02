import CryptoKit
import Foundation

/// The pairing offer a host shows as a QR code (`remote_protocol::pairing`):
///
/// ```text
/// girard-pair:v1?relay=<url>&host=<host id>&hk=<host noise key>&hr=<host relay key>&s=<secret>&exp=<unix seconds>
/// ```
///
/// Keys and the secret are base64url without padding; `relay` is
/// percent-encoded. ``parse(_:now:)`` enforces both rules a controller must
/// follow: an expired offer is refused, and so is a relay that isn't
/// `wss://` (``checkRelay(_:)``).
public struct PairingOffer: Sendable, Equatable {
    public static let scheme = "girard-pair"
    /// How long an offer is valid.
    public static let ttlSeconds: Int64 = 300

    /// The relay's base URL, `wss://…`.
    public var relay: String
    public var host: HostId
    public var hostNoise: Data
    public var hostRelay: Data
    /// The Noise pre-shared key; it never goes to the relay.
    public var secret: Data
    /// Unix seconds.
    public var expiresAt: Int64

    public init(relay: String, host: HostId, hostNoise: Data, hostRelay: Data, secret: Data, expiresAt: Int64) {
        self.relay = relay
        self.host = host
        self.hostNoise = hostNoise
        self.hostRelay = hostRelay
        self.secret = secret
        self.expiresAt = expiresAt
    }

    /// Reads an offer scanned at `now` (unix seconds). Refuses a malformed
    /// or tampered offer, an expired one (``ProtocolError/expired``) and a
    /// relay that isn't `wss://`.
    public static func parse(_ uri: String, now: Int64) throws -> PairingOffer {
        let prefix = scheme + ":v1?"
        guard uri.hasPrefix(prefix) else { throw ProtocolError.malformed("pairing URI") }
        var fields: [String: String] = [:]
        for pair in uri.dropFirst(prefix.count).split(separator: "&", omittingEmptySubsequences: true) {
            let parts = pair.split(separator: "=", maxSplits: 1, omittingEmptySubsequences: false)
            guard let key = formDecode(parts[0]), let value = formDecode(parts.count > 1 ? parts[1] : "")
            else { throw ProtocolError.malformed("pairing URI") }
            fields[key] = value
        }
        func get(_ key: String) throws -> String {
            guard let value = fields[key] else { throw ProtocolError.malformed(key) }
            return value
        }
        func key32(_ key: String) throws -> Data {
            guard let data = Data(base64URL: try get(key)), data.count == 32 else {
                throw ProtocolError.malformed(key)
            }
            return data
        }
        let relay = try get("relay")
        try checkRelay(relay)
        let hostRelay = try key32("hr")
        let host = HostId(try get("host"))
        // The id is derived from the key, so a QR can't name one host and
        // carry another's key.
        guard host == HostId(relayPublic: hostRelay) else { throw ProtocolError.malformed("host") }
        guard let expiresAt = Int64(try get("exp")) else { throw ProtocolError.malformed("exp") }
        if now > expiresAt {
            throw ProtocolError.expired
        }
        return PairingOffer(
            relay: relay, host: host, hostNoise: try key32("hk"), hostRelay: hostRelay,
            secret: try key32("s"), expiresAt: expiresAt)
    }

    /// The offer as a URI, encoded as the host encodes it.
    public var uri: String {
        let query = [
            ("relay", relay), ("host", host.rawValue), ("hk", hostNoise.base64URL),
            ("hr", hostRelay.base64URL), ("s", secret.base64URL), ("exp", String(expiresAt)),
        ]
        .map { formEncode($0) + "=" + formEncode($1) }
        .joined(separator: "&")
        return "\(Self.scheme):v1?\(query)"
    }

    /// What the relay is told about this offer's secret.
    public var tokenHash: Data { Pairing.tokenHash(secret: secret) }
}

public enum Pairing {
    /// `SHA-256("girard-pair-token/1" || secret)`.
    public static func tokenHash(secret: Data) -> Data {
        var hash = SHA256()
        hash.update(data: "girard-pair-token/1".utf8Data)
        hash.update(data: secret)
        return Data(hash.finalize())
    }

    /// The six digits both screens show while pairing: the first four bytes
    /// of `SHA-256("girard-pair-code/1" || handshake hash)`, big-endian,
    /// modulo 10⁶.
    public static func confirmationCode(handshakeHash: Data) -> String {
        var hash = SHA256()
        hash.update(data: "girard-pair-code/1".utf8Data)
        hash.update(data: handshakeHash)
        let n = Data(hash.finalize()).bigEndianUInt32 % 1_000_000
        let digits = String(n)
        return String(repeating: "0", count: 6 - digits.count) + digits
    }
}

/// Whether a relay URL may be used: `wss://` to any host, or plain `ws://`
/// only to this device (`localhost`, `127.0.0.0/8`, `::1`) for development,
/// since a plaintext relay would see who pairs with whom.
public func checkRelay(_ relay: String) throws {
    guard let url = URLComponents(string: relay), let scheme = url.scheme?.lowercased(),
        var host = url.host, !host.isEmpty
    else { throw ProtocolError.malformed("relay") }
    if host.hasPrefix("["), host.hasSuffix("]") {
        host = String(host.dropFirst().dropLast())
    }
    switch scheme {
    case "wss":
        return
    case "ws" where isLoopback(host):
        return
    default:
        throw ProtocolError.malformed("relay")
    }
}

private func isLoopback(_ host: String) -> Bool {
    if host.lowercased() == "localhost" {
        return true
    }
    let octets = host.split(separator: ".", omittingEmptySubsequences: false)
    if octets.count == 4, octets.allSatisfy({ !$0.isEmpty && $0.allSatisfy(\.isASCII) && UInt8($0) != nil }) {
        return octets[0] == "127"
    }
    return ipv6Groups(host) == [0, 0, 0, 0, 0, 0, 0, 1]
}

/// The eight groups of an IPv6 address in text form, or `nil`.
private func ipv6Groups(_ text: String) -> [UInt16]? {
    func groups(_ part: Substring) -> [UInt16]? {
        if part.isEmpty { return [] }
        var out: [UInt16] = []
        for group in part.split(separator: ":", omittingEmptySubsequences: false) {
            guard (1...4).contains(group.count), let value = UInt16(group, radix: 16) else { return nil }
            out.append(value)
        }
        return out
    }
    let halves = text.components(separatedBy: "::")
    switch halves.count {
    case 1:
        guard let all = groups(Substring(text)), all.count == 8 else { return nil }
        return all
    case 2:
        guard let head = groups(Substring(halves[0])), let tail = groups(Substring(halves[1])),
            head.count + tail.count < 8
        else { return nil }
        return head + Array(repeating: 0, count: 8 - head.count - tail.count) + tail
    default:
        return nil
    }
}

/// `application/x-www-form-urlencoded` decoding: `+` is a space, then
/// percent-decoding.
private func formDecode(_ text: Substring) -> String? {
    text.replacingOccurrences(of: "+", with: " ").removingPercentEncoding
}

/// `application/x-www-form-urlencoded` encoding as the `url` crate does it:
/// alphanumerics and `*-._` stay, a space becomes `+`, the rest is
/// percent-encoded.
private func formEncode(_ text: String) -> String {
    var out = ""
    for byte in text.utf8 {
        switch byte {
        case UInt8(ascii: "a")...UInt8(ascii: "z"), UInt8(ascii: "A")...UInt8(ascii: "Z"),
            UInt8(ascii: "0")...UInt8(ascii: "9"), UInt8(ascii: "*"), UInt8(ascii: "-"),
            UInt8(ascii: "."), UInt8(ascii: "_"):
            out.append(Character(UnicodeScalar(byte)))
        case UInt8(ascii: " "):
            out.append("+")
        default:
            out += String(format: "%%%02X", byte)
        }
    }
    return out
}
