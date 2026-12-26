import Foundation
import GirardKit
import LocalAuthentication
import UIKit

/// Face ID, Touch ID or the passcode.
struct DeviceOwnerAuthenticator: Authenticator {
    var isAvailable: Bool {
        LAContext().canEvaluatePolicy(.deviceOwnerAuthentication, error: nil)
    }

    func authenticate(reason: String) async -> Bool {
        let context = LAContext()
        guard context.canEvaluatePolicy(.deviceOwnerAuthentication, error: nil) else { return false }
        return (try? await context.evaluatePolicy(.deviceOwnerAuthentication, localizedReason: reason)) ?? false
    }
}

/// Lets everything through, for the UI-test mode.
struct AlwaysAuthenticator: Authenticator {
    var isAvailable: Bool { true }
    func authenticate(reason: String) async -> Bool { true }
}

extension AppModel {
    static var client: PeerInfo {
        let version = Bundle.main.object(forInfoDictionaryKey: "CFBundleShortVersionString") as? String ?? "0"
        return PeerInfo(name: "Girard for iOS", version: version, platform: "ios")
    }

    /// The app as launched: through the relay, or, in a debug build started
    /// with `-girard-test-host <accept|edit|view|decline|silent>`, against an
    /// in-memory desktop.
    static func launch() -> AppModel {
        #if DEBUG
            if let mode = UserDefaults.standard.string(forKey: "girard-test-host") {
                return testHost(mode)
            }
        #endif
        let group = Bundle.main.object(forInfoDictionaryKey: "GirardAppGroup") as? String
        let deps = Dependencies.live(
            keychain: GirardKeychain(store: KeychainStore(accessGroup: nil)), client: client,
            authenticator: DeviceOwnerAuthenticator(), defaultDeviceName: UIDevice.current.name,
            push: SystemNotifications())
        return AppModel(deps: deps, defaults: group.flatMap { UserDefaults(suiteName: $0) } ?? .standard)
    }

    #if DEBUG
        /// Runs against the loopback desktop the UI tests pair with; `edit`
        /// has it ask to edit files rather than to run a command.
        static func testHost(_ mode: String) -> AppModel {
            let loopback = LoopbackHost(
                pairing: .accept(.full, after: .seconds(20)), fixtures: mode == "edit" ? .editing() : Fixtures())
            let answer: LoopbackHost.PairingAnswer =
                switch mode {
                case "view": .accept(.view, after: .seconds(20))
                case "decline": .decline
                case "silent": .silent
                default: .accept(.full, after: .seconds(20))
                }
            Task { await loopback.setPairing(answer) }
            let deps = Dependencies(
                keychain: GirardKeychain(store: InMemorySecretStore()), client: client,
                makeConnection: { host, keys, client in
                    HostConnection(
                        host: host, keys: keys, client: client,
                        connect: loopback.connect(devicePublic: keys.noise.publicKey))
                },
                pair: { offer, keys, name, client, onCode in
                    try await HostConnection.pair(
                        offer: offer, keys: keys, deviceName: name, client: client, connect: loopback.pairConnect,
                        onCode: onCode)
                },
                authenticator: AlwaysAuthenticator(), now: { Date() }, defaultDeviceName: "iPhone")
            let suite = "girard-test-host"
            UserDefaults().removePersistentDomain(forName: suite)
            return AppModel(deps: deps, defaults: UserDefaults(suiteName: suite) ?? .standard)
        }
    #endif
}
