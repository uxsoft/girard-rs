import Foundation
import Synchronization

#if canImport(Security)
    import Security
#endif

/// Where secrets live: the keychain in the app, memory in tests.
public protocol SecretStore: Sendable {
    func read(_ account: String) throws -> Data?
    func write(_ data: Data, account: String) throws
    func delete(_ account: String) throws
    func accounts() throws -> [String]
}

/// A store that forgets everything; for tests and previews.
public final class InMemorySecretStore: SecretStore {
    private let items = Mutex<[String: Data]>([:])

    public init() {}

    public func read(_ account: String) throws -> Data? {
        items.withLock { $0[account] }
    }

    public func write(_ data: Data, account: String) throws {
        items.withLock { $0[account] = data }
    }

    public func delete(_ account: String) throws {
        _ = items.withLock { $0.removeValue(forKey: account) }
    }

    public func accounts() throws -> [String] {
        items.withLock { Array($0.keys) }
    }
}

#if canImport(Security)
    public struct KeychainError: Error, Equatable, Sendable {
        public let status: OSStatus
    }

    /// Generic-password items, readable after the first unlock, never synced
    /// and never migrated to another device, in an access group the app
    /// shares with its Notification Service Extension.
    public struct KeychainStore: SecretStore {
        public static let service = "cz.uxsoft.girard.remote"

        /// The keychain access group, `<team id>.<group>`, or `nil` for the
        /// app's default group.
        public let accessGroup: String?

        public init(accessGroup: String?) {
            self.accessGroup = accessGroup
        }

        /// The attributes that pick this store's items (and `account`'s).
        func query(account: String? = nil) -> [String: Any] {
            var query: [String: Any] = [
                kSecClass as String: kSecClassGenericPassword,
                kSecAttrService as String: Self.service,
                kSecAttrSynchronizable as String: false,
                kSecUseDataProtectionKeychain as String: true,
            ]
            if let accessGroup {
                query[kSecAttrAccessGroup as String] = accessGroup
            }
            if let account {
                query[kSecAttrAccount as String] = account
            }
            return query
        }

        /// The attributes a new item is written with.
        func attributes(_ data: Data) -> [String: Any] {
            [
                kSecValueData as String: data,
                kSecAttrAccessible as String: kSecAttrAccessibleAfterFirstUnlockThisDeviceOnly,
            ]
        }

        public func read(_ account: String) throws -> Data? {
            var query = query(account: account)
            query[kSecReturnData as String] = true
            query[kSecMatchLimit as String] = kSecMatchLimitOne
            var result: CFTypeRef?
            let status = SecItemCopyMatching(query as CFDictionary, &result)
            switch status {
            case errSecSuccess: return result as? Data
            case errSecItemNotFound: return nil
            default: throw KeychainError(status: status)
            }
        }

        public func write(_ data: Data, account: String) throws {
            let query = query(account: account)
            let attributes = attributes(data)
            var status = SecItemUpdate(query as CFDictionary, attributes as CFDictionary)
            if status == errSecItemNotFound {
                status = SecItemAdd(query.merging(attributes) { $1 } as CFDictionary, nil)
            }
            guard status == errSecSuccess else { throw KeychainError(status: status) }
        }

        public func delete(_ account: String) throws {
            let status = SecItemDelete(query(account: account) as CFDictionary)
            guard status == errSecSuccess || status == errSecItemNotFound else {
                throw KeychainError(status: status)
            }
        }

        public func accounts() throws -> [String] {
            var query = query()
            query[kSecReturnAttributes as String] = true
            query[kSecMatchLimit as String] = kSecMatchLimitAll
            var result: CFTypeRef?
            let status = SecItemCopyMatching(query as CFDictionary, &result)
            switch status {
            case errSecSuccess:
                let items = result as? [[String: Any]] ?? []
                return items.compactMap { $0[kSecAttrAccount as String] as? String }
            case errSecItemNotFound:
                return []
            default:
                throw KeychainError(status: status)
            }
        }
    }
#endif

/// Girard's secrets on this device: its keys, the hosts it paired with, and
/// each host's push key (which the Notification Service Extension reads).
public struct GirardKeychain: Sendable {
    static let deviceNoise = "device.noise"
    static let deviceRelay = "device.relay"
    static let hostPrefix = "host."
    static let pushPrefix = "push."

    public let store: any SecretStore

    public init(store: any SecretStore) {
        self.store = store
    }

    /// This device's keys, made and saved on first use.
    public func deviceKeys() throws -> DeviceKeys {
        if let noise = try store.read(Self.deviceNoise), let relay = try store.read(Self.deviceRelay) {
            return DeviceKeys(noise: try NoiseKeypair(privateKey: noise), relay: try RelayKey(seed: relay))
        }
        let keys = DeviceKeys.generate()
        try store.write(keys.noise.privateKey, account: Self.deviceNoise)
        try store.write(keys.relay.seed, account: Self.deviceRelay)
        return keys
    }

    public func save(_ result: PairingResult) throws {
        try save(result.host)
        try store.write(result.pushKey, account: Self.pushPrefix + result.host.hostId.rawValue)
    }

    public func save(_ host: PairedHost) throws {
        try store.write(try JSONEncoder().encode(host), account: Self.hostPrefix + host.hostId.rawValue)
    }

    public func host(_ id: HostId) throws -> PairedHost? {
        try store.read(Self.hostPrefix + id.rawValue).map { try JSONDecoder().decode(PairedHost.self, from: $0) }
    }

    /// Every paired host, oldest first. An entry that doesn't decode (from
    /// another version, or damaged) is skipped rather than hiding the rest;
    /// ``remove(_:)`` still deletes it.
    public func hosts() throws -> [PairedHost] {
        try store.accounts()
            .filter { $0.hasPrefix(Self.hostPrefix) }
            .compactMap { try store.read($0) }
            .compactMap { try? JSONDecoder().decode(PairedHost.self, from: $0) }
            .sorted { $0.pairedAt < $1.pairedAt }
    }

    /// Forgets a host and its push key.
    public func remove(_ id: HostId) throws {
        try store.delete(Self.hostPrefix + id.rawValue)
        try store.delete(Self.pushPrefix + id.rawValue)
    }

    public func pushKey(for id: HostId) throws -> Data? {
        try store.read(Self.pushPrefix + id.rawValue)
    }

    /// Every host's push key, for opening a push that doesn't say whose it is.
    public func pushKeys() throws -> [Data] {
        try store.accounts()
            .filter { $0.hasPrefix(Self.pushPrefix) }
            .compactMap { try store.read($0) }
    }

    /// Every paired host's push key, by host, so the Notification Service
    /// Extension can tell whose push it opened.
    public func pushKeysByHost() throws -> [(HostId, Data)] {
        try hosts().compactMap { host in
            try pushKey(for: host.hostId).map { (host.hostId, $0) }
        }
    }
}
