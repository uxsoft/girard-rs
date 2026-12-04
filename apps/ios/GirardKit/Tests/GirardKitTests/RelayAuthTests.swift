import Foundation
import Testing

@testable import GirardKit

@Suite struct RelayAuthTests {
    /// CryptoKit's Ed25519 signatures are randomized, so ours can't equal the
    /// vector's deterministic ones byte for byte. What must match: the signed
    /// message exactly, the vector's signature verifying, and ours verifying.
    @Test func vectors() throws {
        let vector = try Vectors.load("relay_auth.json")
        let keys = try Vectors.Keys(vector)
        let nonce = try hex(vector["nonce"])
        for (role, name, key) in [
            (Relay.AuthRole.host, "host", try keys.host().relay),
            (Relay.AuthRole.controller, "controller", try keys.device().relay),
        ] {
            let entry = try #require(vector[name] as? [String: Any])
            let message = Relay.authMessage(role: role, nonce: nonce, host: keys.hostId)
            #expect(message.hex == entry["message"] as? String, "\(name)")
            try verifySignature(publicKey: key.publicKey, message: message, signature: hex(entry["signature"]))
            try verifySignature(publicKey: key.publicKey, message: message, signature: key.sign(message))
            #expect(throws: ProtocolError.signature) {
                try verifySignature(
                    publicKey: key.publicKey, message: message + Data([0]), signature: hex(entry["signature"]))
            }
        }

        let frame = try #require(vector["host_frame"] as? [String: Any])
        let data = HostData(channel: try #require(frame["channel"] as? UInt32), message: try hex(frame["message"]))
        #expect(data.encode().hex == frame["frame"] as? String)
        #expect(try HostData.decode(hex(frame["frame"])) == data)
        #expect(throws: ProtocolError.self) { try HostData.decode(Data([1, 2])) }
        #expect(throws: ProtocolError.self) { try HostData.decode(Data(count: Relay.maxHostFrame + 1)) }
    }

    @Test func theConnectURLNamesTheHost() {
        let client = RelayClient(relay: "wss://relay.example.com/girard/", host: HostId("abc"), key: .generate())
        #expect(client.url?.absoluteString == "wss://relay.example.com/girard/v1/connect/abc")
        // A query stays a query, after the path.
        let regional = RelayClient(relay: "wss://relay.example.com/?region=eu#x", host: HostId("abc"), key: .generate())
        #expect(regional.url?.absoluteString == "wss://relay.example.com/v1/connect/abc?region=eu")
        let bare = RelayClient(relay: "wss://relay.example.com", host: HostId("abc"), key: .generate())
        #expect(bare.url?.absoluteString == "wss://relay.example.com/v1/connect/abc")
    }

    @Test func backoffGrowsToItsCap() {
        let policy = ReconnectPolicy(jitter: 0)
        #expect(policy.delay(attempt: 1) == .seconds(1))
        #expect(policy.delay(attempt: 2) == .seconds(2))
        #expect(policy.delay(attempt: 4) == .seconds(8))
        #expect(policy.delay(attempt: 20) == .seconds(30))
        let jittered = ReconnectPolicy().delay(attempt: 3)
        #expect(jittered >= .seconds(3.2) && jittered <= .seconds(4.8))
    }
}
