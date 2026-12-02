import CryptoKit
import Foundation

// The end-to-end Noise sessions between a controller and its host
// (`remote_protocol::noise`). Pairing runs IKpsk2 with the QR code's secret
// as the PSK; every later connection runs KK. The prologue binds a session
// to its purpose and to the host id the relay routed it to.

public enum Noise {
    public static let pairPattern = "Noise_IKpsk2_25519_ChaChaPoly_SHA256"
    public static let sessionPattern = "Noise_KK_25519_ChaChaPoly_SHA256"
    /// A Noise message's limit; ciphertext includes a 16-byte tag.
    public static let maxMessage = 65535
    public static let tagLength = 16
    /// The most plaintext one transport message carries.
    public static let maxPlaintext = maxMessage - tagLength

    /// `"girard-pair/1" || 0x00 || host id` for pairing,
    /// `"girard-remote/1" || 0x00 || host id` for sessions.
    public static func prologue(pairing: Bool, host: HostId) -> Data {
        (pairing ? "girard-pair/1" : "girard-remote/1").utf8Data + Data([0]) + host.rawValue.utf8Data
    }
}

/// What a handshake is for, and the keys each side brings to it.
public enum HandshakeSide: Sendable {
    case pairController(device: NoiseKeypair, hostPublic: Data, secret: Data)
    case pairHost(host: NoiseKeypair, secret: Data)
    case sessionController(device: NoiseKeypair, hostPublic: Data)
    case sessionHost(host: NoiseKeypair, devicePublic: Data)
}

/// A Noise handshake in progress: KK or IKpsk2, two messages, the
/// controller first.
public struct Handshake: Sendable {
    private enum Token { case e, s, ee, es, se, ss, psk }

    private let messages: [[Token]]
    private let initiator: Bool
    private let psk: Data?
    private let localStatic: NoiseKeypair
    private var localEphemeral: NoiseKeypair?
    private let fixedEphemeral: Data?
    private var remoteEphemeral: Data?
    private(set) public var remoteStatic: Data?
    private var symmetric: SymmetricState
    private var index = 0

    public init(side: HandshakeSide, host: HostId) throws {
        try self.init(side: side, host: host, ephemeral: nil)
    }

    /// With a fixed ephemeral private key, for test vectors only.
    init(side: HandshakeSide, host: HostId, ephemeral: Data?) throws {
        let pairing: Bool
        let preInitiator: Data?
        let preResponder: Data
        switch side {
        case let .pairController(device, hostPublic, secret):
            (pairing, initiator, localStatic, remoteStatic, psk) = (true, true, device, hostPublic, secret)
            (preInitiator, preResponder) = (nil, hostPublic)
        case let .pairHost(host, secret):
            (pairing, initiator, localStatic, remoteStatic, psk) = (true, false, host, nil, secret)
            (preInitiator, preResponder) = (nil, host.publicKey)
        case let .sessionController(device, hostPublic):
            (pairing, initiator, localStatic, remoteStatic, psk) = (false, true, device, hostPublic, nil)
            (preInitiator, preResponder) = (device.publicKey, hostPublic)
        case let .sessionHost(host, devicePublic):
            (pairing, initiator, localStatic, remoteStatic, psk) = (false, false, host, devicePublic, nil)
            (preInitiator, preResponder) = (devicePublic, host.publicKey)
        }
        for key in [remoteStatic, psk].compactMap({ $0 }) where key.count != 32 {
            throw ProtocolError.malformed("key length")
        }
        messages = pairing ? [[.e, .es, .s, .ss], [.e, .ee, .se, .psk]] : [[.e, .es, .ss], [.e, .ee, .se]]
        fixedEphemeral = ephemeral
        symmetric = SymmetricState(protocolName: pairing ? Noise.pairPattern : Noise.sessionPattern)
        symmetric.mixHash(Noise.prologue(pairing: pairing, host: host))
        if let preInitiator {
            symmetric.mixHash(preInitiator)
        }
        symmetric.mixHash(preResponder)
    }

    public var isFinished: Bool { index == messages.count }

    public var handshakeHash: Data { symmetric.hash }

    private var isMyTurn: Bool { (index % 2 == 0) == initiator }

    /// The next handshake message, carrying `payload`.
    public mutating func write(_ payload: Data = Data()) throws -> Data {
        guard !isFinished, isMyTurn else { throw ProtocolError.noise("not our turn to write") }
        var out = Data()
        for token in messages[index] {
            switch token {
            case .e:
                let ephemeral = try fixedEphemeral.map(NoiseKeypair.init(privateKey:)) ?? NoiseKeypair.generate()
                localEphemeral = ephemeral
                out += ephemeral.publicKey
                symmetric.mixHash(ephemeral.publicKey)
                if psk != nil {
                    symmetric.mixKey(ephemeral.publicKey)
                }
            case .s:
                out += try symmetric.encryptAndHash(localStatic.publicKey)
            case .psk:
                symmetric.mixKeyAndHash(psk!)
            default:
                try mixDH(token)
            }
        }
        out += try symmetric.encryptAndHash(payload)
        guard out.count <= Noise.maxMessage else { throw ProtocolError.tooLarge }
        index += 1
        return out
    }

    /// Reads the other side's handshake message, returning its payload.
    public mutating func read(_ message: Data) throws -> Data {
        guard !isFinished, !isMyTurn else { throw ProtocolError.noise("not our turn to read") }
        guard message.count <= Noise.maxMessage else { throw ProtocolError.tooLarge }
        var rest = Data(message)
        func take(_ count: Int) throws -> Data {
            guard rest.count >= count else { throw ProtocolError.malformed("handshake message") }
            let head = Data(rest.prefix(count))
            rest = Data(rest.dropFirst(count))
            return head
        }
        for token in messages[index] {
            switch token {
            case .e:
                let ephemeral = try take(32)
                remoteEphemeral = ephemeral
                symmetric.mixHash(ephemeral)
                if psk != nil {
                    symmetric.mixKey(ephemeral)
                }
            case .s:
                let length = 32 + (symmetric.cipher.hasKey ? Noise.tagLength : 0)
                remoteStatic = try symmetric.decryptAndHash(take(length))
            case .psk:
                symmetric.mixKeyAndHash(psk!)
            default:
                try mixDH(token)
            }
        }
        let payload = try symmetric.decryptAndHash(rest)
        index += 1
        return payload
    }

    /// `es`, `se`, `ee`, `ss`: the first letter is the initiator's key, the
    /// second the responder's.
    private mutating func mixDH(_ token: Token) throws {
        let (initiatorKey, responderKey): (Character, Character) =
            switch token {
            case .ee: ("e", "e")
            case .es: ("e", "s")
            case .se: ("s", "e")
            default: ("s", "s")
            }
        let (mine, theirs) = initiator ? (initiatorKey, responderKey) : (responderKey, initiatorKey)
        let local = mine == "e" ? localEphemeral?.privateKey : localStatic.privateKey
        let remote = theirs == "e" ? remoteEphemeral : remoteStatic
        guard let local, let remote else { throw ProtocolError.noise("missing key") }
        symmetric.mixKey(try dh(local, remote))
    }

    public func intoSession() throws -> NoiseSession {
        guard isFinished else { throw ProtocolError.noise("handshake not finished") }
        let (first, second) = symmetric.split()
        return NoiseSession(
            send: initiator ? first : second,
            receive: initiator ? second : first,
            handshakeHash: symmetric.hash,
            remoteStatic: remoteStatic)
    }
}

private func dh(_ privateKey: Data, _ publicKey: Data) throws -> Data {
    do {
        let local = try Curve25519.KeyAgreement.PrivateKey(rawRepresentation: privateKey)
        let remote = try Curve25519.KeyAgreement.PublicKey(rawRepresentation: publicKey)
        return try local.sharedSecretFromKeyAgreement(with: remote).withUnsafeBytes { Data($0) }
    } catch {
        throw ProtocolError.decrypt
    }
}
