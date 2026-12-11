import Foundation
import Testing

@testable import GirardKit

#if canImport(Security)
    import Security
#endif

/// `swift test` has no keychain entitlement, so the logic runs on the
/// in-memory store and the keychain's queries are checked as built.
@Suite struct KeychainTests {
    func pairing(_ id: String, pairedAt: TimeInterval) -> PairingResult {
        let keys = DeviceKeys.generate()
        return PairingResult(
            host: PairedHost(
                relay: "wss://relay.example.com", hostId: HostId(id), hostNoise: keys.noise.publicKey,
                hostRelay: keys.relay.publicKey, deviceId: DeviceId("d"), role: .full, name: id,
                pairedAt: Date(timeIntervalSince1970: pairedAt)),
            pushKey: Data(repeating: UInt8(pairedAt), count: 32))
    }

    @Test func anUnreadableHostDoesNotHideTheOthers() throws {
        let store = InMemorySecretStore()
        let keychain = GirardKeychain(store: store)
        let good = pairing("good", pairedAt: 1)
        try keychain.save(good)
        try store.write(Data("{\"relay\":1}".utf8), account: "host.bad")
        #expect(try keychain.hosts() == [good.host])
        try keychain.remove(HostId("bad"))
        #expect(try store.read("host.bad") == nil)
    }

    @Test func deviceKeysAreMadeOnce() throws {
        let keychain = GirardKeychain(store: InMemorySecretStore())
        let keys = try keychain.deviceKeys()
        #expect(try keychain.deviceKeys() == keys)
    }

    @Test func hostsAndPushKeys() throws {
        let keychain = GirardKeychain(store: InMemorySecretStore())
        let a = pairing("aaaa", pairedAt: 2)
        let b = pairing("bbbb", pairedAt: 1)
        try keychain.save(a)
        try keychain.save(b)
        #expect(try keychain.hosts() == [b.host, a.host])
        #expect(try keychain.host(HostId("aaaa")) == a.host)
        #expect(try keychain.pushKey(for: HostId("aaaa")) == a.pushKey)
        #expect(Set(try keychain.pushKeys()) == [a.pushKey, b.pushKey])
        let byHost = try keychain.pushKeysByHost()
        #expect(byHost.map(\.0) == [HostId("bbbb"), HostId("aaaa")])
        #expect(byHost.map(\.1) == [b.pushKey, a.pushKey])
        try keychain.remove(HostId("aaaa"))
        #expect(try keychain.hosts() == [b.host])
        #expect(try keychain.pushKeys() == [b.pushKey])
        #expect(try keychain.host(HostId("aaaa")) == nil)
    }

    #if canImport(Security)
        @Test func itemsStayOnThisDeviceInTheSharedGroup() {
            let store = KeychainStore(accessGroup: "TEAMID.cz.uxsoft.girard")
            let query = store.query(account: "device.noise")
            #expect(query[kSecAttrAccessGroup as String] as? String == "TEAMID.cz.uxsoft.girard")
            #expect(query[kSecAttrService as String] as? String == KeychainStore.service)
            #expect(query[kSecAttrAccount as String] as? String == "device.noise")
            #expect(query[kSecAttrSynchronizable as String] as? Bool == false)
            #expect(query[kSecUseDataProtectionKeychain as String] as? Bool == true)
            let attributes = store.attributes(Data([1]))
            #expect(
                attributes[kSecAttrAccessible as String] as? String
                    == kSecAttrAccessibleAfterFirstUnlockThisDeviceOnly as String)
            #expect(!KeychainStore(accessGroup: nil).query().keys.contains(kSecAttrAccessGroup as String))
        }
    #endif
}
