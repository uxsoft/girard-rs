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
        #expect(body.requestId == "toolu_01")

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

    @Test func aPushFindsItsHost() throws {
        let vector = try Vectors.load("push.json")
        let key = try hex(vector["key"])
        let g = try hex(vector["sealed"]).base64URL
        let mine = HostId("mine"), other = HostId("other")
        let (host, body) = try Push.open(hosts: [(other, Data(repeating: 7, count: 32)), (mine, key)], g: g)
        #expect(host == mine)
        #expect(body.sessionId == "5b1c0a8e-0000-4000-8000-000000000001")
        #expect(throws: ProtocolError.decrypt) { try Push.open(hosts: [(other, Data(repeating: 7, count: 32))], g: g) }
        #expect(throws: ProtocolError.malformed("push")) { try Push.open(hosts: [(mine, key)], g: "!") }
    }

    @Test func aBodyWithoutARequestIdStillReads() throws {
        let json = #"{"session_id":"s1","project":"p","title":"t","kind":"error","text":"x"}"#
        let body = try JSONDecoder().decode(PushBody.self, from: Data(json.utf8))
        #expect(body.requestId == nil)
        #expect(body.kind == .error)
    }

    @Test func theVectorBuildsItsNotification() throws {
        let vector = try Vectors.load("push.json")
        let g = try hex(vector["sealed"]).base64URL
        let host = HostId("h")
        let (from, body) = try Push.open(hosts: [(host, try hex(vector["key"]))], g: g)
        let content = PushContent(body: body, host: from)
        #expect(content.title == "Fix the login redirect")
        #expect(content.subtitle == "girard · Permission")
        #expect(content.body == "Bash: cargo nextest run")
        #expect(content.threadId == "5b1c0a8e-0000-4000-8000-000000000001")
        #expect(content.categoryId == "girard.permission")
        #expect(
            content.userInfo == [
                PushContent.Key.host: "h",
                PushContent.Key.session: "5b1c0a8e-0000-4000-8000-000000000001",
                PushContent.Key.request: "toolu_01",
                PushContent.Key.kind: "permission",
            ])
    }

    @Test func everyKindHasItsOwnCategory() {
        let ids = NotificationCategory.kinds.map(NotificationCategory.id)
        #expect(Set(ids).count == ids.count)
        let error = PushContent(
            body: PushBody(sessionId: "s", project: "", title: "t", kind: .error, text: "Failed"), host: HostId("h"))
        #expect(error.subtitle == "Error")
        #expect(error.userInfo[PushContent.Key.request] == nil)
        #expect(!ids.contains(NotificationCategory.openOnly))
    }

    @Test func aPermissionWithoutARequestIdHasNoActions() {
        // An older computer, or an id too long to send.
        let content = PushContent(
            body: PushBody(sessionId: "s", project: "girard", title: "t", kind: .permission, text: "Bash"),
            host: HostId("h"))
        #expect(content.categoryId == NotificationCategory.openOnly)
        #expect(content.subtitle == "girard · Permission")
    }

    @Test func actionsSayWhatTheyAnswerAndHow() {
        let allow = NotificationCategory.choice(NotificationCategory.allow)
        #expect(allow?.choice == .allow && allow?.inApp == false)
        let deny = NotificationCategory.choice(NotificationCategory.denyInApp)
        #expect(deny?.choice == .deny && deny?.inApp == true)
        #expect(NotificationCategory.choice("com.apple.UNNotificationDefaultActionIdentifier") == nil)
    }
}
