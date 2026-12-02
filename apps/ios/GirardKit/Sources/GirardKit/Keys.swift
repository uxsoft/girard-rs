import CryptoKit
import Foundation

// The two keys every host and controller holds (`remote_protocol::keys`):
// the Noise static key (X25519) is the end-to-end identity; the relay key
// (Ed25519) only proves to the relay who a socket belongs to.

/// An X25519 key pair for Noise.
public struct NoiseKeypair: Sendable, Equatable {
    public let privateKey: Data
    public let publicKey: Data

    public static func generate() -> NoiseKeypair {
        let key = Curve25519.KeyAgreement.PrivateKey()
        return NoiseKeypair(privateKey: key.rawRepresentation, publicKey: key.publicKey.rawRepresentation)
    }

    public init(privateKey: Data) throws {
        let key = try Curve25519.KeyAgreement.PrivateKey(rawRepresentation: privateKey)
        self.init(privateKey: key.rawRepresentation, publicKey: key.publicKey.rawRepresentation)
    }

    private init(privateKey: Data, publicKey: Data) {
        self.privateKey = privateKey
        self.publicKey = publicKey
    }
}

/// An Ed25519 key that signs the relay's challenges.
public struct RelayKey: Sendable, Equatable {
    public let seed: Data

    public static func generate() -> RelayKey {
        RelayKey(validSeed: Curve25519.Signing.PrivateKey().rawRepresentation)
    }

    public init(seed: Data) throws {
        _ = try Curve25519.Signing.PrivateKey(rawRepresentation: seed)
        self.seed = seed
    }

    private init(validSeed: Data) {
        seed = validSeed
    }

    private var key: Curve25519.Signing.PrivateKey {
        // The seed was checked when this value was made.
        try! Curve25519.Signing.PrivateKey(rawRepresentation: seed)
    }

    public var publicKey: Data { key.publicKey.rawRepresentation }

    /// Signs `message`. CryptoKit's Ed25519 signatures are randomized, so
    /// they differ from Rust's deterministic ones but verify the same.
    public func sign(_ message: Data) throws -> Data {
        try key.signature(for: message)
    }
}

/// This device's two keys.
public struct DeviceKeys: Sendable, Equatable {
    public var noise: NoiseKeypair
    public var relay: RelayKey

    public init(noise: NoiseKeypair, relay: RelayKey) {
        self.noise = noise
        self.relay = relay
    }

    public static func generate() -> DeviceKeys {
        DeviceKeys(noise: .generate(), relay: .generate())
    }

    /// The id a host knows this device by.
    public var deviceId: DeviceId { DeviceId(relayPublic: relay.publicKey) }
}

/// Checks an Ed25519 signature made by a relay key.
public func verifySignature(publicKey: Data, message: Data, signature: Data) throws {
    guard let key = try? Curve25519.Signing.PublicKey(rawRepresentation: publicKey),
        key.isValidSignature(signature, for: message)
    else { throw ProtocolError.signature }
}

/// The 26-character id the relay knows a party by: lowercase base32 of the
/// first 16 bytes of `SHA-256("girard-id/1" || relay public key)`.
func idOf(relayPublic: Data) -> String {
    var hash = SHA256()
    hash.update(data: "girard-id/1".utf8Data)
    hash.update(data: relayPublic)
    return Data(hash.finalize()).prefix(16).base32Lowercase
}

/// A Girard host, as the relay and its devices know it.
public struct HostId: Hashable, Sendable, Codable, CustomStringConvertible {
    public let rawValue: String

    public init(_ rawValue: String) {
        self.rawValue = rawValue
    }

    public init(relayPublic: Data) {
        rawValue = idOf(relayPublic: relayPublic)
    }

    public var description: String { rawValue }

    public init(from decoder: Decoder) throws {
        rawValue = try decoder.singleValueContainer().decode(String.self)
    }

    public func encode(to encoder: Encoder) throws {
        var container = encoder.singleValueContainer()
        try container.encode(rawValue)
    }
}

/// A paired controller device.
public struct DeviceId: Hashable, Sendable, Codable, CustomStringConvertible {
    public let rawValue: String

    public init(_ rawValue: String) {
        self.rawValue = rawValue
    }

    public init(relayPublic: Data) {
        rawValue = idOf(relayPublic: relayPublic)
    }

    public var description: String { rawValue }

    public init(from decoder: Decoder) throws {
        rawValue = try decoder.singleValueContainer().decode(String.self)
    }

    public func encode(to encoder: Encoder) throws {
        var container = encoder.singleValueContainer()
        try container.encode(rawValue)
    }
}
