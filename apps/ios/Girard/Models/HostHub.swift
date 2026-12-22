import Foundation
import GirardKit
import Observation

/// A session on a given computer: what navigation and lists carry.
struct SessionRef: Hashable, Sendable, Identifiable {
    var hostId: HostId
    var sessionId: String
    var id: String { "\(hostId.rawValue)/\(sessionId)" }
}

/// One thing waiting, with the computer it's on.
struct AttentionItem: Identifiable {
    let host: HostModel
    let item: Attention
    var id: String { "\(host.id.rawValue)/\(item.sessionId)/\(item.requestId ?? item.kind.rawValue)" }
    var ref: SessionRef { SessionRef(hostId: host.id, sessionId: item.sessionId) }
    @MainActor var project: ProjectSummary? { host.project(item.projectId) }
    /// Whether the phone answers this one with a sheet.
    var isAnswerable: Bool {
        item.requestId != nil && Self.answersWithSheet(item.kind)
    }

    /// The kinds the phone answers with a sheet; the rest open the session.
    static func answersWithSheet(_ kind: AttentionKind) -> Bool {
        [.permission, .question, .plan, .review].contains(kind)
    }
}

/// A working session, with the computer it's on.
struct WorkingItem: Identifiable {
    let host: HostModel
    let session: SessionSummary
    let since: Date
    var id: String { ref.id }
    var ref: SessionRef { SessionRef(hostId: host.id, sessionId: session.id) }
}

/// Every paired computer, connected while the app is in the foreground.
@MainActor @Observable final class HostHub {
    private(set) var hosts: [HostModel] = []
    private(set) var isActive = false
    private(set) var keysError: String?
    let deps: Dependencies
    private(set) var keys: DeviceKeys?
    /// Runs on every computer each time it connects (push registration).
    var onConnected: (@MainActor (HostModel) async -> Void)? {
        didSet {
            for host in hosts {
                host.onConnected = onConnected
            }
        }
    }

    init(deps: Dependencies) {
        self.deps = deps
        do {
            let keys = try deps.keychain.deviceKeys()
            self.keys = keys
            hosts = try deps.keychain.hosts().map { HostModel(host: $0, keys: keys, deps: deps) }
        } catch {
            keysError = "Girard couldn't read its keys from the keychain."
        }
    }

    func host(_ id: HostId) -> HostModel? {
        hosts.first { $0.id == id }
    }

    /// Connects every computer when `active`, disconnects them otherwise.
    /// A later call wins: a disconnect still under way stops as soon as the
    /// app comes back, so it can't stop what the reconnect started.
    func setActive(_ active: Bool) async {
        isActive = active
        for host in hosts {
            guard isActive == active else { return }
            if active {
                host.start()
            } else {
                await host.stop()
            }
        }
    }

    /// Adds a freshly paired computer, replacing one with the same id.
    @discardableResult
    func add(_ result: PairingResult) throws -> HostModel {
        try deps.keychain.save(result)
        guard let keys else { throw HostConnectionError.closed }
        if let old = host(result.host.hostId) {
            Task { await old.stop() }
            hosts.removeAll { $0 === old }
        }
        let model = HostModel(host: result.host, keys: keys, deps: deps)
        model.onConnected = onConnected
        hosts.append(model)
        if isActive {
            model.start()
        }
        return model
    }

    /// Forgets a computer on this phone, first telling it to stop pushing
    /// here if it's connected. Revoking it is done on the computer.
    func forget(_ id: HostId) async throws {
        guard let model = host(id) else { return }
        if model.status.isConnected {
            _ = try? await model.request(.deviceSetPush(apnsToken: nil, finished: false))
        }
        await model.stop()
        try deps.keychain.remove(id)
        hosts.removeAll { $0 === model }
    }

    var showsHostNames: Bool { hosts.count > 1 }

    /// Everything waiting, on every computer, newest first.
    var attention: [AttentionItem] {
        hosts.flatMap { host in host.attention.map { AttentionItem(host: host, item: $0) } }
            .sorted { $0.item.since > $1.item.since }
    }

    var badgeCount: Int {
        hosts.reduce(0) { $0 + $1.attention.count }
    }

    /// Every working session, longest running first.
    var working: [WorkingItem] {
        hosts.flatMap { host in
            host.sessions.values.filter { $0.status == .working }.map {
                WorkingItem(host: host, session: $0, since: host.workingSince[$0.id] ?? Date(unixMs: $0.updatedAt))
            }
        }
        .sorted { $0.since < $1.since }
    }

    /// The headline: the one computer's state, or a count.
    var summary: (name: String, status: HostStatus)? {
        if hosts.count == 1 {
            return (hosts[0].name, hosts[0].status)
        }
        return nil
    }

    var connectedCount: Int {
        hosts.filter { $0.status.isConnected }.count
    }
}
