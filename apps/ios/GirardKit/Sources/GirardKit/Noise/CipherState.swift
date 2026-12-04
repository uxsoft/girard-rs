import CryptoKit
import Foundation

/// Noise's CipherState for ChaChaPoly: a key and a counter used as the
/// nonce, encoded as 4 zero bytes then the counter, 64-bit little-endian.
struct CipherState: Sendable {
    private(set) var key: Data?
    private(set) var nonce: UInt64 = 0

    init(key: Data? = nil) {
        self.key = key
    }

    var hasKey: Bool { key != nil }

    private func chachaNonce() throws -> ChaChaPoly.Nonce {
        var bytes = Data(count: 4)
        bytes.appendLittleEndian(nonce)
        return try ChaChaPoly.Nonce(data: bytes)
    }

    /// `ciphertext || tag`, or `plaintext` unchanged before a key is set.
    mutating func encrypt(ad: Data, plaintext: Data) throws -> Data {
        guard let key else { return plaintext }
        // 2^64-1 is reserved by the spec.
        guard nonce < UInt64.max else { throw ProtocolError.noise("nonce exhausted") }
        let box = try ChaChaPoly.seal(plaintext, using: SymmetricKey(data: key), nonce: chachaNonce(), authenticating: ad)
        nonce += 1
        return box.ciphertext + box.tag
    }

    mutating func decrypt(ad: Data, ciphertext: Data) throws -> Data {
        guard let key else { return ciphertext }
        guard nonce < UInt64.max else { throw ProtocolError.noise("nonce exhausted") }
        guard ciphertext.count >= 16 else { throw ProtocolError.decrypt }
        let plaintext: Data
        do {
            let box = try ChaChaPoly.SealedBox(
                nonce: chachaNonce(),
                ciphertext: ciphertext.dropLast(16),
                tag: ciphertext.suffix(16))
            plaintext = try ChaChaPoly.open(box, using: SymmetricKey(data: key), authenticating: ad)
        } catch {
            throw ProtocolError.decrypt
        }
        // A failed decryption leaves the nonce as it was, as the spec says.
        nonce += 1
        return plaintext
    }
}
