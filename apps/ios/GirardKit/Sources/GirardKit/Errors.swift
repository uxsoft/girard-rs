/// Why a protocol operation failed; mirrors `remote_protocol::Error`.
public enum ProtocolError: Error, Equatable, Sendable {
    /// Malformed input; the associated value names what was wrong.
    case malformed(String)
    /// The pairing offer has expired.
    case expired
    /// A message over a size limit.
    case tooLarge
    /// Decryption or authentication failed.
    case decrypt
    /// A bad Ed25519 signature.
    case signature
    /// A Noise handshake used out of turn, or a nonce ran out.
    case noise(String)
}
