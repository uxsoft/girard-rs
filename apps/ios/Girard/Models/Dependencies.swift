import Foundation
import GirardKit

/// What the app reaches the outside world through: the keychain, the
/// relay, the clock and the owner check. Tests and the UI-test mode swap
/// in-memory versions.
struct Dependencies: Sendable {
    typealias Pair = @Sendable (
        _ offer: PairingOffer, _ keys: DeviceKeys, _ deviceName: String, _ client: PeerInfo,
        _ onCode: @Sendable (String) async -> Void
    ) async throws -> PairingResult

    var keychain: GirardKeychain
    var client: PeerInfo
    var makeConnection: @Sendable (PairedHost, DeviceKeys, PeerInfo) -> any HostConnecting
    var pair: Pair
    var authenticator: any Authenticator
    var now: @Sendable () -> Date
    /// What this phone is called before the user names it.
    var defaultDeviceName: String
    /// How long to wait before retrying a computer that couldn't be reached.
    var retry: ReconnectPolicy = ReconnectPolicy(maximum: .seconds(60))
    /// iOS's notifications.
    var push: any PushPlatform = NoPush()

    /// Through the relay each pairing offer and host names.
    static func live(
        keychain: GirardKeychain, client: PeerInfo, authenticator: any Authenticator, defaultDeviceName: String,
        push: any PushPlatform
    ) -> Dependencies {
        Dependencies(
            keychain: keychain, client: client,
            makeConnection: { host, keys, client in HostConnection(host: host, keys: keys, client: client) },
            pair: { offer, keys, name, client, onCode in
                try await HostConnection.pair(
                    offer: offer, keys: keys, deviceName: name, client: client, onCode: onCode)
            },
            authenticator: authenticator, now: { Date() }, defaultDeviceName: defaultDeviceName, push: push)
    }
}
