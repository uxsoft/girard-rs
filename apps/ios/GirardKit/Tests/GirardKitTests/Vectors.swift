import Foundation
import Testing

@testable import GirardKit

/// The test vectors in `crates/remote_protocol/testdata`, read from the
/// repository rather than copied, so a protocol change that breaks Swift
/// fails these tests.
enum Vectors {
    static let directory = URL(fileURLWithPath: #filePath)
        .deletingLastPathComponent()  // GirardKitTests
        .deletingLastPathComponent()  // Tests
        .deletingLastPathComponent()  // GirardKit
        .deletingLastPathComponent()  // ios
        .deletingLastPathComponent()  // apps
        .deletingLastPathComponent()  // the repository
        .appendingPathComponent("crates/remote_protocol/testdata")

    static func load(_ name: String) throws -> [String: Any] {
        let data = try Data(contentsOf: directory.appendingPathComponent(name))
        return try #require(try JSONSerialization.jsonObject(with: data) as? [String: Any])
    }

    /// The fixture keys every vector file shares.
    struct Keys {
        let raw: [String: String]

        init(_ vector: [String: Any]) throws {
            raw = try #require(vector["keys"] as? [String: String])
        }

        func bytes(_ name: String) throws -> Data {
            let text = try #require(raw[name])
            return try #require(Data(hex: text))
        }

        var hostId: HostId { HostId(raw["host_id"] ?? "") }
        var deviceId: DeviceId { DeviceId(raw["device_id"] ?? "") }

        func device() throws -> DeviceKeys {
            DeviceKeys(
                noise: try NoiseKeypair(privateKey: bytes("device_noise_private")),
                relay: try RelayKey(seed: bytes("device_relay_seed")))
        }

        func host() throws -> DeviceKeys {
            DeviceKeys(
                noise: try NoiseKeypair(privateKey: bytes("host_noise_private")),
                relay: try RelayKey(seed: bytes("host_relay_seed")))
        }
    }
}

func hex(_ value: Any?) throws -> Data {
    let text = try #require(value as? String)
    return try #require(Data(hex: text))
}

/// `value` as JSON with sorted keys, so two documents compare regardless
/// of key order.
func canonicalJSON(_ value: Any) throws -> String {
    let data = try JSONSerialization.data(withJSONObject: value, options: [.sortedKeys, .fragmentsAllowed])
    return String(decoding: data, as: UTF8.self)
}

func canonicalJSON(data: Data) throws -> String {
    try canonicalJSON(try JSONSerialization.jsonObject(with: data, options: [.fragmentsAllowed]))
}

func jsonData(_ value: Any) throws -> Data {
    try JSONSerialization.data(withJSONObject: value, options: [.fragmentsAllowed])
}
