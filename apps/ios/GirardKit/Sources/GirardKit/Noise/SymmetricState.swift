import CryptoKit
import Foundation

/// Noise's SymmetricState with SHA-256: the chaining key, the handshake
/// hash and the current CipherState.
struct SymmetricState: Sendable {
    private(set) var chainingKey: Data
    private(set) var hash: Data
    private(set) var cipher = CipherState()

    init(protocolName: String) {
        let name = protocolName.utf8Data
        if name.count <= 32 {
            hash = name + Data(count: 32 - name.count)
        } else {
            hash = Data(SHA256.hash(data: name))
        }
        chainingKey = hash
    }

    mutating func mixHash(_ data: Data) {
        hash = Data(SHA256.hash(data: hash + data))
    }

    mutating func mixKey(_ input: Data) {
        let (ck, key) = hkdf2(chainingKey, input)
        chainingKey = ck
        cipher = CipherState(key: key)
    }

    mutating func mixKeyAndHash(_ input: Data) {
        let (ck, temp, key) = hkdf3(chainingKey, input)
        chainingKey = ck
        mixHash(temp)
        cipher = CipherState(key: key)
    }

    mutating func encryptAndHash(_ plaintext: Data) throws -> Data {
        let ciphertext = try cipher.encrypt(ad: hash, plaintext: plaintext)
        mixHash(ciphertext)
        return ciphertext
    }

    mutating func decryptAndHash(_ ciphertext: Data) throws -> Data {
        let plaintext = try cipher.decrypt(ad: hash, ciphertext: ciphertext)
        mixHash(ciphertext)
        return plaintext
    }

    /// The two transport CipherStates: the initiator sends with the first.
    func split() -> (CipherState, CipherState) {
        let (first, second) = hkdf2(chainingKey, Data())
        return (CipherState(key: first), CipherState(key: second))
    }
}

private func hmac(_ key: Data, _ data: Data) -> Data {
    Data(HMAC<SHA256>.authenticationCode(for: data, using: SymmetricKey(data: key)))
}

/// Noise's HKDF (spec §4.3): HMAC-SHA256 extract, then expand to two or
/// three 32-byte outputs.
private func hkdf2(_ chainingKey: Data, _ input: Data) -> (Data, Data) {
    let temp = hmac(chainingKey, input)
    let first = hmac(temp, Data([1]))
    let second = hmac(temp, first + Data([2]))
    return (first, second)
}

private func hkdf3(_ chainingKey: Data, _ input: Data) -> (Data, Data, Data) {
    let temp = hmac(chainingKey, input)
    let first = hmac(temp, Data([1]))
    let second = hmac(temp, first + Data([2]))
    let third = hmac(temp, second + Data([3]))
    return (first, second, third)
}
