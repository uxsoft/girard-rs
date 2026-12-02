import Foundation

// The JSON control messages on the relay's text frames
// (`remote_protocol::relay`). The relay speaks first with a challenge; the
// client answers with a signed auth message, then waits for `ready`.

/// From the relay to a host or controller.
public enum RelayMessage: Codable, Sendable, Equatable {
    /// `relay` is the relay's version, for diagnostics.
    case challenge(nonce: Data, relay: String)
    /// Authentication succeeded; data may flow.
    case ready
    /// To a host: a controller opened a session on `channel`.
    case opened(channel: UInt32, peer: Peer)
    /// To a host: that controller's socket closed.
    case closed(channel: UInt32)
    /// The outcome of a host's push.
    case pushResult(id: UInt64, ok: Bool, reason: String?)
    /// A refusal; the relay closes the socket after it.
    case error(code: RelayError, message: String)
    /// A message from a newer relay; ignore it.
    case unknown

    enum CodingKeys: String, CodingKey {
        case nonce, relay, channel, peer, id, ok, reason, code, message
    }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        switch try decoder.tag("type") {
        case "challenge":
            self = .challenge(
                nonce: try c.decodeBase64(forKey: .nonce, length: 32),
                relay: try c.decode(String.self, forKey: .relay))
        case "ready":
            self = .ready
        case "opened":
            self = .opened(
                channel: try c.decode(UInt32.self, forKey: .channel),
                peer: try c.decode(Peer.self, forKey: .peer))
        case "closed":
            self = .closed(channel: try c.decode(UInt32.self, forKey: .channel))
        case "push_result":
            self = .pushResult(
                id: try c.decode(UInt64.self, forKey: .id),
                ok: try c.decode(Bool.self, forKey: .ok),
                reason: try c.decodeIfPresent(String.self, forKey: .reason))
        case "error":
            self = .error(
                code: try c.decode(RelayError.self, forKey: .code),
                message: try c.decode(String.self, forKey: .message))
        default:
            self = .unknown
        }
    }

    public func encode(to encoder: Encoder) throws {
        var c = encoder.container(keyedBy: CodingKeys.self)
        let type: String
        switch self {
        case .challenge(let nonce, let relay):
            type = "challenge"
            try c.encodeBase64(nonce, forKey: .nonce)
            try c.encode(relay, forKey: .relay)
        case .ready:
            type = "ready"
        case .opened(let channel, let peer):
            type = "opened"
            try c.encode(channel, forKey: .channel)
            try c.encode(peer, forKey: .peer)
        case .closed(let channel):
            type = "closed"
            try c.encode(channel, forKey: .channel)
        case .pushResult(let id, let ok, let reason):
            type = "push_result"
            try c.encode(id, forKey: .id)
            try c.encode(ok, forKey: .ok)
            try c.encodeIfPresent(reason, forKey: .reason)
        case .error(let code, let message):
            type = "error"
            try c.encode(code, forKey: .code)
            try c.encode(message, forKey: .message)
        case .unknown:
            type = "unknown"
        }
        try encoder.encodeTag("type", type)
    }
}

/// Who opened a channel, as far as the relay knows.
public struct Peer: Codable, Sendable, Equatable {
    /// The controller's relay public key.
    public var relayPublic: Data
    /// Let through by a pairing token rather than the allow-list.
    public var pairing: Bool

    public init(relayPublic: Data, pairing: Bool) {
        self.relayPublic = relayPublic
        self.pairing = pairing
    }

    enum CodingKeys: String, CodingKey {
        case relayPublic = "relay_public"
        case pairing
    }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        relayPublic = try c.decodeBase64(forKey: .relayPublic, length: 32)
        pairing = try c.decode(Bool.self, forKey: .pairing)
    }

    public func encode(to encoder: Encoder) throws {
        var c = encoder.container(keyedBy: CodingKeys.self)
        try c.encodeBase64(relayPublic, forKey: .relayPublic)
        try c.encode(pairing, forKey: .pairing)
    }
}

public enum RelayError: String, Codable, Sendable, Equatable {
    /// Unknown host, host offline, or a controller that isn't allowed.
    case unavailable
    /// A bad signature or a malformed auth message.
    case unauthorized
    /// Too many connections or messages.
    case rateLimited = "rate_limited"
    /// A frame over the limits, or a message out of place.
    case `protocol`
    /// Push isn't configured on this relay.
    case pushUnavailable = "push_unavailable"
    /// A code from a newer relay.
    case unknown

    public init(from decoder: Decoder) throws {
        self = Self(rawValue: try decoder.singleValueContainer().decode(String.self)) ?? .unknown
    }
}

/// From a host or controller to the relay.
public enum ClientMessage: Codable, Sendable, Equatable {
    /// On `/v1/host`: signed over `authMessage(.host, nonce, own id)`.
    case authHost(relayPublic: Data, signature: Data)
    /// On `/v1/connect/{host}`: signed over `authMessage(.controller, nonce,
    /// host)`, with the scanned secret's token hash when pairing.
    case authController(relayPublic: Data, signature: Data, pairingToken: Data?)
    /// Host only: replaces who may connect.
    case allow(devices: [Data], pairing: [PendingPairing])
    /// Host only: closes a controller's socket.
    case close(channel: UInt32)
    /// Host only: send a sealed push through APNs.
    case push(id: UInt64, apnsToken: String, sealed: Data, collapseId: String?)
    /// A message from a newer client; the relay ignores it.
    case unknown

    enum CodingKeys: String, CodingKey {
        case relayPublic = "relay_public"
        case signature
        case pairingToken = "pairing_token"
        case devices, pairing, channel, id
        case apnsToken = "apns_token"
        case sealed
        case collapseId = "collapse_id"
    }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        switch try decoder.tag("type") {
        case "auth_host":
            self = .authHost(
                relayPublic: try c.decodeBase64(forKey: .relayPublic, length: 32),
                signature: try c.decodeBase64(forKey: .signature, length: 64))
        case "auth_controller":
            self = .authController(
                relayPublic: try c.decodeBase64(forKey: .relayPublic, length: 32),
                signature: try c.decodeBase64(forKey: .signature, length: 64),
                pairingToken: try c.decodeBase64IfPresent(forKey: .pairingToken, length: 32))
        case "allow":
            self = .allow(
                devices: try c.decodeBase64Array(forKey: .devices, length: 32),
                pairing: try c.decode([PendingPairing].self, forKey: .pairing))
        case "close":
            self = .close(channel: try c.decode(UInt32.self, forKey: .channel))
        case "push":
            self = .push(
                id: try c.decode(UInt64.self, forKey: .id),
                apnsToken: try c.decode(String.self, forKey: .apnsToken),
                sealed: try c.decodeBase64(forKey: .sealed),
                collapseId: try c.decodeIfPresent(String.self, forKey: .collapseId))
        default:
            self = .unknown
        }
    }

    public func encode(to encoder: Encoder) throws {
        var c = encoder.container(keyedBy: CodingKeys.self)
        let type: String
        switch self {
        case .authHost(let relayPublic, let signature):
            type = "auth_host"
            try c.encodeBase64(relayPublic, forKey: .relayPublic)
            try c.encodeBase64(signature, forKey: .signature)
        case .authController(let relayPublic, let signature, let pairingToken):
            type = "auth_controller"
            try c.encodeBase64(relayPublic, forKey: .relayPublic)
            try c.encodeBase64(signature, forKey: .signature)
            try c.encodeBase64IfPresent(pairingToken, forKey: .pairingToken)
        case .allow(let devices, let pairing):
            type = "allow"
            try c.encodeBase64Array(devices, forKey: .devices)
            try c.encode(pairing, forKey: .pairing)
        case .close(let channel):
            type = "close"
            try c.encode(channel, forKey: .channel)
        case .push(let id, let apnsToken, let sealed, let collapseId):
            type = "push"
            try c.encode(id, forKey: .id)
            try c.encode(apnsToken, forKey: .apnsToken)
            try c.encodeBase64(sealed, forKey: .sealed)
            try c.encodeIfPresent(collapseId, forKey: .collapseId)
        case .unknown:
            type = "unknown"
        }
        try encoder.encodeTag("type", type)
    }
}

/// A pairing token the relay accepts once, until `expiresAt` (unix seconds).
public struct PendingPairing: Codable, Sendable, Equatable {
    public var tokenHash: Data
    public var expiresAt: Int64

    public init(tokenHash: Data, expiresAt: Int64) {
        self.tokenHash = tokenHash
        self.expiresAt = expiresAt
    }

    enum CodingKeys: String, CodingKey {
        case tokenHash = "token_hash"
        case expiresAt = "expires_at"
    }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        tokenHash = try c.decodeBase64(forKey: .tokenHash, length: 32)
        expiresAt = try c.decode(Int64.self, forKey: .expiresAt)
    }

    public func encode(to encoder: Encoder) throws {
        var c = encoder.container(keyedBy: CodingKeys.self)
        try c.encodeBase64(tokenHash, forKey: .tokenHash)
        try c.encode(expiresAt, forKey: .expiresAt)
    }
}
