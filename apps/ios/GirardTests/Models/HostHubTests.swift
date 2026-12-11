import Foundation
import GirardKit
#if canImport(GirardKitTesting)
    import GirardKitTesting
#endif
import Testing

@testable import Girard

@MainActor @Suite(.timeLimit(.minutes(1))) struct HostHubTests {
    @Test func connectsListsAndFollowsEvents() async throws {
        let connections = FakeConnections()
        let hub = HostHub(deps: try testDeps(connections: connections))
        #expect(hub.hosts.count == 1)
        await hub.setActive(true)
        let host = try #require(hub.hosts.first)
        await eventually("the lists") { host.loaded }
        #expect(host.status == .connected(.full))
        #expect(host.platform == "linux")
        #expect(host.projects.map(\.name) == ["girard", "infra"])
        #expect(hub.attention.map(\.item.kind) == [.permission, .question, .plan])
        #expect(hub.badgeCount == 3)
        #expect(Set(hub.working.map(\.session.id)) == [Fixtures.exportSession, Fixtures.auditSession])
        #expect(!hub.showsHostNames)

        let fake = try #require(connections.latest(host.id))
        var export = try #require(host.sessions[Fixtures.exportSession])
        export.status = .idle
        await fake.emit(.sessionChanged(session: export))
        await eventually("the session to stop") { hub.working.count == 1 }
        await fake.emit(.attentionChanged(items: []))
        await eventually("nothing waiting") { hub.badgeCount == 0 }
        await fake.emit(.sessionRemoved(sessionId: Fixtures.orchestratorSession))
        await eventually("the removal") { host.sessions[Fixtures.orchestratorSession] == nil }

        await hub.setActive(false)
        #expect(await fake.closes == 1)
        #expect(host.status == .disconnected)
        // Back in the foreground: a new connection.
        await hub.setActive(true)
        await eventually("a new connection") { host.status.isConnected }
        #expect(host.generation == 2)
    }

    @Test func mergesEveryComputer() async throws {
        let hub = HostHub(deps: try testDeps(hosts: [.fixture(), otherHost]))
        await hub.setActive(true)
        await eventually("both computers") { hub.hosts.allSatisfy(\.loaded) }
        #expect(hub.showsHostNames)
        #expect(hub.badgeCount == 6)
        #expect(Set(hub.attention.map(\.id)).count == 6)
        #expect(hub.attention.map(\.item.since) == hub.attention.map(\.item.since).sorted(by: >))
        #expect(hub.summary == nil)
        #expect(hub.connectedCount == 2)
    }

    @Test func comingBackWhileDisconnectingKeepsEveryComputerConnected() async throws {
        let hub = HostHub(deps: try testDeps(hosts: [.fixture(), otherHost]))
        await hub.setActive(true)
        await eventually("both connected") { hub.connectedCount == 2 }
        // Backgrounded, and back before the disconnect finished.
        let leaving = Task { await hub.setActive(false) }
        await Task.yield()
        await hub.setActive(true)
        await leaving.value
        #expect(hub.isActive)
        await eventually("both connected again") { hub.connectedCount == 2 }
    }

    @Test func anUnreachableComputerIsRetried() async throws {
        let connections = FakeConnections { host in
            .serving(Fixtures(), host: host, startError: RelayClientError.timeout)
        }
        let hub = HostHub(deps: try testDeps(connections: connections))
        await hub.setActive(true)
        let host = try #require(hub.hosts.first)
        let fake = try #require(connections.latest(host.id))
        await eventually("offline") {
            if case .offline = host.status { return true }
            return false
        }
        #expect(host.offlineSince == fixedNow)
        await fake.setStartError(nil)
        await eventually("connected after a retry") { host.status.isConnected }
        #expect(await fake.starts >= 2)
        #expect(host.offlineSince == nil)
    }

    @Test func reconnectingAndClosedStatesShow() async throws {
        let connections = FakeConnections()
        let hub = HostHub(deps: try testDeps(connections: connections))
        await hub.setActive(true)
        let host = try #require(hub.hosts.first)
        await eventually { host.loaded }
        let fake = try #require(connections.latest(host.id))
        await fake.report(.reconnecting(attempt: 2))
        await eventually("reconnecting") { host.status == .reconnecting(attempt: 2) }
        await fake.report(.connected(.view))
        await eventually("view only") { host.status == .connected(.view) }
        #expect(!host.canWrite)
        await fake.report(.closed("The computer runs protocol 2.0"))
        await eventually("closed") { host.status == .offline("The computer runs protocol 2.0") }
    }

    @Test func aSessionSeenStartingIsTimedFromThen() async throws {
        let connections = FakeConnections()
        let hub = HostHub(deps: try testDeps(connections: connections))
        await hub.setActive(true)
        let host = try #require(hub.hosts.first)
        await eventually { host.loaded }
        // Listed working: from its last update.
        let export = try #require(host.sessions[Fixtures.exportSession])
        #expect(host.workingSince[export.id] == Date(unixMs: export.updatedAt))
        // Seen to start: from now.
        var idle = try #require(host.sessions[Fixtures.orchestratorSession])
        idle.status = .working
        await connections.latest(host.id)?.emit(.sessionChanged(session: idle))
        await eventually { host.workingSince[idle.id] == fixedNow }
    }

    @Test func pairingAddsAndForgettingRemoves() async throws {
        let deps = try testDeps(hosts: [])
        let hub = HostHub(deps: deps)
        await hub.setActive(true)
        let host = try hub.add(PairingResult(host: otherHost, pushKey: Data(repeating: 1, count: 32)))
        await eventually("the new computer connects") { host.status.isConnected }
        #expect(try deps.keychain.hosts().map(\.hostId) == [otherHost.hostId])
        #expect(try deps.keychain.pushKey(for: otherHost.hostId) != nil)
        try await hub.forget(otherHost.hostId)
        #expect(hub.hosts.isEmpty)
        #expect(try deps.keychain.hosts().isEmpty)
    }
}
