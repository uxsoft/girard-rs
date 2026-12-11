import Foundation
import GirardKit
#if canImport(GirardKitTesting)
    import GirardKitTesting
#endif
import Testing

@testable import Girard

@MainActor @Suite(.timeLimit(.minutes(1))) struct PairingModelTests {
    let loopback = LoopbackHost(pairing: .accept(.full, after: .zero))

    func app(
        pairing answer: LoopbackHost.PairingAnswer = .accept(.full, after: .zero),
        connections: FakeConnections = FakeConnections(), store: any SecretStore = InMemorySecretStore()
    ) async throws -> AppModel {
        await loopback.setPairing(answer)
        let loopback = loopback
        let deps = try testDeps(hosts: [], connections: connections, store: store) { offer, keys, name, client, onCode in
            try await HostConnection.pair(
                offer: offer, keys: keys, deviceName: name, client: client, connect: loopback.pairConnect,
                onCode: onCode)
        }
        return AppModel(deps: deps, defaults: testDefaults())
    }

    var link: String { loopback.offerURI(now: fixedNow) }

    @Test func pairsAndRenamesWhenTheNameChangedWhileWaiting() async throws {
        let app = try await app(pairing: .accept(.full, after: .milliseconds(300)))
        #expect(app.needsPairing)
        app.startPairing()
        let pairing = try #require(app.pairing)
        #expect(pairing.deviceName == "iPhone")
        pairing.submit(link)
        await eventually("the code") {
            if case .confirm(let code) = pairing.step { return code.count == 6 }
            return false
        }
        pairing.deviceName = "Jan’s iPhone"
        await eventually("paired") { pairing.step == .paired(hostName: LoopbackHost.hostName) }
        #expect(!app.needsPairing)
        let host = try #require(app.hub.hosts.first)
        #expect(host.pendingRename == "Jan’s iPhone")
        // Settings keep the sent name until the computer takes the new one.
        #expect(app.settings.deviceName(on: host.id) == "iPhone")
        await app.hub.setActive(true)
        await eventually("renamed") { app.settings.deviceName(on: host.id) == "Jan’s iPhone" }
        #expect(host.pendingRename == nil)
    }

    @Test func anOlderComputerKeepsTheFirstName() async throws {
        let connections = FakeConnections { host in
            FakeHostConnection(host: host) { call in
                if case .deviceRename = call {
                    throw HostConnectionError.unsupported("Unknown method device.rename")
                }
                return try LoopbackHost.answer(call, from: Fixtures())
            }
        }
        let app = try await app(pairing: .accept(.full, after: .milliseconds(300)), connections: connections)
        app.startPairing(link: link)
        let pairing = try #require(app.pairing)
        await eventually("the code") {
            if case .confirm = pairing.step { return true }
            return false
        }
        pairing.deviceName = "Jan’s iPhone"
        await eventually("paired") { pairing.step == .paired(hostName: LoopbackHost.hostName) }
        let host = try #require(app.hub.hosts.first)
        await app.hub.setActive(true)
        await eventually("the rename given up") { host.loaded && host.pendingRename == nil }
        #expect(app.settings.deviceName(on: host.id) == "iPhone")
    }

    @Test func aComputerThatCantBeSavedIsNotShownAsPaired() async throws {
        let app = try await app(store: HostRefusingStore())
        app.startPairing(link: link)
        let pairing = try #require(app.pairing)
        await eventually("the failure") { pairing.step == .failed(.notSaved) }
        #expect(app.needsPairing)
    }

    @Test func anEmptyNameIsNotARename() async throws {
        let app = try await app()
        app.startPairing(link: link)
        await eventually("paired") { !app.needsPairing }
        let host = try #require(app.hub.hosts.first)
        await #expect(throws: HostConnectionError.self) { try await app.rename(on: host, to: "  \n") }
        #expect(app.settings.deviceName(on: host.id) == "iPhone")
    }

    @Test func aDeclineSaysSo() async throws {
        let app = try await app(pairing: .decline)
        app.startPairing(link: link)
        let pairing = try #require(app.pairing)
        await eventually("declined") { pairing.step == .failed(.declined) }
        #expect(app.needsPairing)
        pairing.retry()
        #expect(pairing.step == .scanning)
    }

    @Test func linksAreCheckedFirst() async throws {
        let app = try await app()
        app.startPairing()
        let pairing = try #require(app.pairing)
        pairing.submit("https://example.com")
        #expect(pairing.step == .failed(.invalidLink))
        let expired = loopback.offer(expiresAt: Int64(fixedNow.timeIntervalSince1970) - 1).uri
        pairing.submit(expired)
        #expect(pairing.step == .failed(.expired))
        let insecure = link.replacingOccurrences(of: "ws%3A%2F%2F127.0.0.1", with: "ws%3A%2F%2Frelay.example")
        pairing.submit(insecure)
        #expect(pairing.step == .failed(.insecureRelay))
    }

    @Test func failuresMapToWhatTheUserCanDo() {
        #expect(PairingFailure.from(HostConnectionError.timeout, sawCode: true) == .expired)
        #expect(PairingFailure.from(HostConnectionError.timeout, sawCode: false) == .unreachable)
        #expect(PairingFailure.from(HostConnectionError.disconnected, sawCode: false) == .wrongHost)
        #expect(PairingFailure.from(RelayClientError.timeout, sawCode: false) == .unreachable)
        #expect(PairingFailure.from(URLError(.notConnectedToInternet), sawCode: false) == .unreachable)
        #expect(PairingFailure.from(HostConnectionError.rejected("declined"), sawCode: true) == .declined)
        #expect(PairingFailure.from(ProtocolError.decrypt, sawCode: false) == .wrongHost)
    }
}
