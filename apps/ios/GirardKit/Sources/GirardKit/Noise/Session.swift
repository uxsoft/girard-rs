import Foundation

/// An established session: each message is sealed with the next nonce, so
/// messages must arrive in order, as they do over one WebSocket.
public struct NoiseSession: Sendable {
    private var send: CipherState
    private var receive: CipherState
    /// Identifies this session; the pairing code is derived from it.
    public let handshakeHash: Data
    public let remoteStatic: Data?

    init(send: CipherState, receive: CipherState, handshakeHash: Data, remoteStatic: Data?) {
        self.send = send
        self.receive = receive
        self.handshakeHash = handshakeHash
        self.remoteStatic = remoteStatic
    }

    public mutating func seal(_ plaintext: Data) throws -> Data {
        guard plaintext.count <= Noise.maxPlaintext else { throw ProtocolError.tooLarge }
        return try send.encrypt(ad: Data(), plaintext: plaintext)
    }

    public mutating func open(_ ciphertext: Data) throws -> Data {
        guard ciphertext.count <= Noise.maxMessage else { throw ProtocolError.decrypt }
        return try receive.decrypt(ad: Data(), ciphertext: ciphertext)
    }
}
