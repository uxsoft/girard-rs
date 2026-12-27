import Foundation
import GirardKit
import Observation

/// How a computer is reachable right now.
enum HostStatus: Equatable, Sendable {
    case disconnected
    case connecting
    case connected(Role)
    case reconnecting(attempt: Int)
    /// Couldn't be reached; retrying. `reason` is for the user.
    case offline(String)

    var isConnected: Bool {
        if case .connected = self { return true }
        return false
    }

    /// The words after the computer's name: "connected", "offline".
    var label: String {
        switch self {
        case .disconnected: "not connected"
        case .connecting: "connecting…"
        case .connected: "connected"
        case .reconnecting: "reconnecting…"
        case .offline: "offline"
        }
    }
}

/// What a transcript hears from its computer.
enum HostSignal: Sendable {
    case event(Event)
    case state(ConnectionState)
    /// A new connection replaced the old one: subscriptions are gone.
    case newConnection
}

/// One paired computer: its connection, and the sidebar it shows. Lists
/// are read on connect and kept current from events.
@MainActor @Observable final class HostModel: Identifiable {
    private(set) var host: PairedHost
    private(set) var status: HostStatus = .disconnected {
        didSet { settleWaiters() }
    }
    /// The role this device has there, as of the last `welcome`.
    private(set) var role: Role
    private(set) var platform: String?
    /// The protocol the computer speaks, as of the last `welcome`.
    private(set) var hostProtocol: Version?
    private(set) var projects: [ProjectSummary] = []
    private(set) var sessions: [String: SessionSummary] = [:]
    private(set) var attention: [Attention] = []
    /// When each working session was first seen working.
    private(set) var workingSince: [String: Date] = [:]
    /// When the computer was last reachable, while it isn't.
    private(set) var offlineSince: Date?
    /// The computer runs a version without a method this app used.
    private(set) var needsUpdate = false
    /// Whether the lists have been read since connecting.
    private(set) var loaded = false
    /// Bumped for every new connection object.
    private(set) var generation = 0

    /// Runs each time it connects, after the lists are read.
    var onConnected: (@MainActor (HostModel) async -> Void)?

    private let deps: Dependencies
    private let keys: DeviceKeys
    private var connection: (any HostConnecting)?
    private var task: Task<Void, Never>?
    private var observers: [UUID: @MainActor (HostSignal) -> Void] = [:]

    nonisolated var id: HostId { hostId }
    private nonisolated let hostId: HostId

    init(host: PairedHost, keys: DeviceKeys, deps: Dependencies) {
        self.host = host
        hostId = host.hostId
        role = host.role
        self.keys = keys
        self.deps = deps
    }

    var name: String { host.name }
    var canWrite: Bool { role.effective == .full }
    /// Whether projects can be created there right now; older computers
    /// can't take it from a phone.
    var canCreateProjects: Bool {
        status.isConnected && canWrite && hostProtocol?.has(1, 6) == true
    }

    /// Whether it can show code changes, task lists and Autopilot, and take
    /// who works on a ticket.
    var hasWork: Bool { hostProtocol?.has(1, 7) == true }

    /// Whether it can show a session's files.
    var hasFiles: Bool { hostProtocol?.has(1, 8) == true }

    /// Whether this iPhone may open servers running there.
    var hasServers: Bool { hasFiles && canWrite }

    /// The kinds the phone answers with a sheet; the rest open the session.
    /// A computer older than 1.6 doesn't describe the last two.
    func answersWithSheet(_ kind: AttentionKind) -> Bool {
        switch kind {
        case .permission, .question, .plan, .review, .elicitation: true
        case .computerAccess, .mcpRequest: hostProtocol?.has(1, 6) ?? true
        case .error, .finished, .unknown: false
        }
    }

    var orderedSessions: [SessionSummary] {
        sessions.values.sorted { $0.updatedAt > $1.updatedAt }
    }

    func sessions(in projectId: String?) -> [SessionSummary] {
        orderedSessions.filter { $0.projectId == projectId }
    }

    func project(_ id: String?) -> ProjectSummary? {
        projects.first { $0.id == id }
    }

    // MARK: Lifecycle

    /// Connects, unless already connected or connecting.
    func start() {
        guard connection == nil else { return }
        let connection = deps.makeConnection(host, keys, deps.client)
        self.connection = connection
        generation += 1
        status = .connecting
        notify(.newConnection)
        task = Task {
            // Listen before connecting, so `.connected` isn't missed. The
            // streams end when the connection closes.
            let states = await connection.states()
            let events = await connection.events()
            async let followingStates: Void = follow(states, from: connection)
            async let followingEvents: Void = follow(events, from: connection)
            async let connecting: Void = connect(connection)
            _ = await (followingStates, followingEvents, connecting)
        }
    }

    /// Disconnects; the lists stay as they were.
    func stop() async {
        task?.cancel()
        task = nil
        let connection = self.connection
        self.connection = nil
        status = .disconnected
        loaded = false
        await connection?.close()
    }

    private func follow(_ states: AsyncStream<ConnectionState>, from connection: any HostConnecting) async {
        for await state in states {
            handle(state, from: connection)
        }
    }

    private func follow(_ events: AsyncStream<Event>, from connection: any HostConnecting) async {
        for await event in events {
            handle(event, from: connection)
        }
    }

    /// Tries until it's connected; ``HostConnection`` retries by itself
    /// after that.
    private func connect(_ connection: any HostConnecting) async {
        var attempt = 0
        while !Task.isCancelled, self.connection === connection {
            do {
                try await connection.start()
                return
            } catch {
                guard self.connection === connection else { return }
                attempt += 1
                offlineSince = offlineSince ?? deps.now()
                status = .offline(Self.reason(error))
                try? await Task.sleep(for: deps.retry.delay(attempt: attempt))
            }
        }
    }

    static func reason(_ error: any Error) -> String {
        switch error {
        case HostConnectionError.incompatible(let version):
            "It runs protocol \(version.major).\(version.minor); update Girard on both."
        case HostConnectionError.timeout:
            "It didn't answer in time."
        case RelayClientError.refused:
            "It's asleep, Girard isn't running there, or it removed this iPhone."
        case is URLError, RelayClientError.timeout:
            "The relay can't be reached."
        default:
            "It can't be reached."
        }
    }

    private func handle(_ state: ConnectionState, from connection: any HostConnecting) {
        guard self.connection === connection else { return }
        switch state {
        case .connecting:
            if !status.isConnected {
                status = .connecting
            }
        case .connected(let role):
            self.role = role
            status = .connected(role)
            offlineSince = nil
            Task {
                platform = await connection.hostInfo?.platform
                hostProtocol = await connection.hostProtocol
                await refresh()
                await sendPendingRename()
                await onConnected?(self)
            }
        case .reconnecting(let attempt):
            status = .reconnecting(attempt: attempt)
            offlineSince = offlineSince ?? deps.now()
        case .resubscribed:
            break
        case .closed(let reason):
            if let reason {
                status = .offline(reason)
                offlineSince = offlineSince ?? deps.now()
            }
        }
        notify(.state(state))
    }

    private func handle(_ event: Event, from connection: any HostConnecting) {
        guard self.connection === connection else { return }
        switch event {
        case .projectsChanged(let projects):
            self.projects = projects
        case .sessionChanged(let session):
            upsert(session)
        case .sessionRemoved(let sessionId):
            sessions[sessionId] = nil
            workingSince[sessionId] = nil
        case .attentionChanged(let items):
            attention = items
        case .items, .ticketChanged, .projectJob, .boardChanged, .tunnelData, .tunnelClosed, .unknown:
            // Only open transcripts, boards, sheets and tunnels care; they hear it below.
            break
        }
        notify(.event(event))
    }

    /// Reads the projects, sessions and what waits, as the desktop sidebar has them.
    func refresh() async {
        do {
            if case .projects(let projects) = try await request(.projectsList) {
                self.projects = projects
            }
            if case .sessions(let list) = try await request(.sessionsList(projectId: nil)) {
                replaceSessions(list)
            }
            if case .attention(let items) = try await request(.attentionList) {
                attention = items
            }
            loaded = true
        } catch {
            noteFailure(error)
        }
    }

    private func replaceSessions(_ list: [SessionSummary]) {
        let ids = Set(list.map(\.id))
        for id in sessions.keys where !ids.contains(id) {
            sessions[id] = nil
            workingSince[id] = nil
        }
        for session in list {
            upsert(session)
        }
    }

    private func upsert(_ session: SessionSummary) {
        let old = sessions[session.id]
        sessions[session.id] = session
        if session.status == .working {
            if old?.status != .working || workingSince[session.id] == nil {
                // A session already working when listed started at its last
                // update at the latest; one seen to start, now.
                workingSince[session.id] = old == nil ? Date(unixMs: session.updatedAt) : deps.now()
            }
        } else {
            workingSince[session.id] = nil
        }
    }

    // MARK: Waiting

    private var waiters: [UUID: CheckedContinuation<Bool, Never>] = [:]

    /// Whether it's connected, or connects within `timeout`; false as soon
    /// as it turns out offline, or if it already is.
    func connected(within timeout: Duration) async -> Bool {
        switch status {
        case .connected: return true
        case .offline: return false
        default: break
        }
        let id = UUID()
        let timer = Task {
            try? await Task.sleep(for: timeout)
            settle(id, false)
        }
        defer { timer.cancel() }
        return await withCheckedContinuation { waiters[id] = $0 }
    }

    private func settleWaiters() {
        switch status {
        case .connected: for id in waiters.keys { settle(id, true) }
        case .offline: for id in waiters.keys { settle(id, false) }
        default: break
        }
    }

    private func settle(_ id: UUID, _ connected: Bool) {
        waiters.removeValue(forKey: id)?.resume(returning: connected)
    }

    // MARK: Requests

    func request(_ call: Call) async throws -> Reply {
        guard let connection else { throw HostConnectionError.disconnected }
        do {
            return try await connection.request(call)
        } catch {
            noteFailure(error)
            throw error
        }
    }

    func subscribe(sessionId: String, fromIx: UInt32?, limit: UInt32?) async throws -> Snapshot {
        guard let connection else { throw HostConnectionError.disconnected }
        return try await connection.subscribe(sessionId: sessionId, fromIx: fromIx, limit: limit)
    }

    func unsubscribe(sessionId: String) async {
        try? await connection?.unsubscribe(sessionId: sessionId)
    }

    private func noteFailure(_ error: any Error) {
        if case HostConnectionError.unsupported = error {
            needsUpdate = true
        }
    }

    /// A name to give this device there once connected.
    private(set) var pendingRename: String?
    /// Told the name once the rename went through.
    private var renamed: (@MainActor (String) -> Void)?

    /// Renames this device there.
    func rename(device name: String) async throws {
        _ = try await request(.deviceRename(name: name))
    }

    /// Renames this device there now if connected, else on connecting;
    /// `done` hears the name once the computer took it.
    func renameWhenConnected(_ name: String, done: (@MainActor (String) -> Void)? = nil) {
        pendingRename = name
        renamed = done
        if status.isConnected {
            Task { await sendPendingRename() }
        }
    }

    private func sendPendingRename() async {
        guard let name = pendingRename else { return }
        do {
            try await rename(device: name)
            if pendingRename == name {
                pendingRename = nil
                renamed?(name)
                renamed = nil
            }
        } catch HostConnectionError.unsupported {
            // An older computer keeps the first name.
            pendingRename = nil
            renamed = nil
        } catch {}
    }

    // MARK: Observers

    /// Calls `handler` with every event and state change until removed.
    func observe(_ handler: @escaping @MainActor (HostSignal) -> Void) -> UUID {
        let id = UUID()
        observers[id] = handler
        return id
    }

    func removeObserver(_ id: UUID) {
        observers[id] = nil
    }

    private func notify(_ signal: HostSignal) {
        for observer in observers.values {
            observer(signal)
        }
    }
}
