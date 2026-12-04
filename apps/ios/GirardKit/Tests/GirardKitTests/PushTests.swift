import Foundation
import Testing

@testable import GirardKit

@Suite struct PushTests {
    @Test func vectors() throws {
        let vector = try Vectors.load("push.json")
        let key = try hex(vector["key"])
        let sealed = try hex(vector["sealed"])
        #expect(Push.aad.hex == vector["aad"] as? String)

        let body = try ProtocolJSON.decode(PushBody.self, from: jsonData(try #require(vector["body"])))
        #expect(try Push.open(key: key, sealed: sealed) == body)
        #expect(body.kind == .permission)

        // Sealing the host's exact JSON with the fixed nonce gives its bytes.
        let json = Data(try #require(vector["body_json"] as? String).utf8)
        #expect(try Push.seal(key: key, nonce: hex(vector["nonce"]), json: json) == sealed)

        let apns = try #require(vector["apns_payload"] as? [String: Any])
        let g = try #require(apns["g"] as? String)
        #expect(g == sealed.base64URL)
        let other = Data(repeating: 7, count: 32)
        #expect(try Push.open(keys: [other, key], g: g) == body)
    }

    @Test func pushesOpenWithTheirKeyOnly() throws {
        let vector = try Vectors.load("push.json")
        let key = try hex(vector["key"])
        let sealed = try hex(vector["sealed"])
        #expect(throws: ProtocolError.decrypt) { try Push.open(key: Data(repeating: 6, count: 32), sealed: sealed) }
        var tampered = sealed
        tampered[tampered.index(before: tampered.endIndex)] ^= 1
        #expect(throws: ProtocolError.decrypt) { try Push.open(key: key, sealed: tampered) }
        var version = sealed
        version[version.startIndex] = 2
        #expect(throws: ProtocolError.malformed("push")) { try Push.open(key: key, sealed: version) }
        #expect(throws: ProtocolError.decrypt) { try Push.open(keys: [], sealed: sealed) }
    }
}
