import Foundation
import GirardKit
import Testing
import UserNotifications

@testable import Girard

/// The Notification Service Extension's work, on the protocol's push vector.
@Suite struct NotificationBuilderTests {
    /// `crates/remote_protocol/testdata/push.json`.
    func vector() throws -> [String: Any] {
        let root = URL(filePath: #filePath)
            .deletingLastPathComponent().deletingLastPathComponent().deletingLastPathComponent()
            .deletingLastPathComponent().deletingLastPathComponent()
        let data = try Data(contentsOf: root.appending(path: "crates/remote_protocol/testdata/push.json"))
        return try #require(try JSONSerialization.jsonObject(with: data) as? [String: Any])
    }

    func hex(_ value: Any?) throws -> Data {
        let text = try #require(value as? String)
        var bytes = Data()
        var index = text.startIndex
        while index < text.endIndex {
            let next = text.index(index, offsetBy: 2)
            bytes.append(try #require(UInt8(text[index..<next], radix: 16)))
            index = next
        }
        return bytes
    }

    /// What APNs delivers: the relay's generic alert and the blob.
    func delivered(_ vector: [String: Any]) throws -> UNMutableNotificationContent {
        let payload = try #require(vector["apns_payload"] as? [String: Any])
        let content = UNMutableNotificationContent()
        content.title = "Girard"
        content.body = "Something needs you"
        content.userInfo = payload
        return content
    }

    @Test func opensThePushAndBuildsItsContent() throws {
        let vector = try vector()
        let host = HostId("hostfixture0000000000000000")
        let keys = [(HostId("other"), Data(repeating: 7, count: 32)), (host, try hex(vector["key"]))]
        let content = NotificationBuilder.content(for: try delivered(vector), hosts: keys)
        #expect(content.title == "Fix the login redirect")
        #expect(content.subtitle == "girard · Permission")
        #expect(content.body == "Bash: cargo nextest run")
        #expect(content.threadIdentifier == "5b1c0a8e-0000-4000-8000-000000000001")
        #expect(content.categoryIdentifier == "girard.permission")
        #expect(content.userInfo["g"] == nil)
        #expect(
            PushRoute(userInfo: content.userInfo)
                == PushRoute(
                    hostId: host, sessionId: "5b1c0a8e-0000-4000-8000-000000000001", requestId: "toolu_01",
                    kind: .permission))
    }

    @Test func aPushNoKeyOpensStaysGeneric() throws {
        let vector = try vector()
        let delivered = try delivered(vector)
        let content = NotificationBuilder.content(
            for: delivered, hosts: [(HostId("other"), Data(repeating: 7, count: 32))])
        #expect(content.title == "Girard")
        #expect(content.body == "Something needs you")
        #expect(content.categoryIdentifier.isEmpty)

        delivered.userInfo = ["g": "not base64url!"]
        #expect(NotificationBuilder.content(for: delivered, hosts: []).body == "Something needs you")
    }

    @Test func permissionsAloneHaveActions() {
        for lockOn in [false, true] {
            let categories = SystemNotifications.categories(lockOn: lockOn)
            #expect(categories.count == NotificationCategory.kinds.count + 1)
            let permission = categories.first { $0.identifier == "girard.permission" }
            #expect(
                permission?.actions.map(\.identifier)
                    == (lockOn
                        ? [NotificationCategory.allowInApp, NotificationCategory.denyInApp]
                        : [NotificationCategory.allow, NotificationCategory.deny]))
            #expect(permission?.actions.allSatisfy { $0.options.contains(.authenticationRequired) } == true)
            #expect(permission?.actions.allSatisfy { $0.options.contains(.foreground) } == lockOn)
            #expect(categories.filter { !$0.actions.isEmpty }.count == 1)
            #expect(categories.first { $0.identifier == NotificationCategory.openOnly }?.actions.isEmpty == true)
        }
    }
}
