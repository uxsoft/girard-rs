import Foundation
import Testing

@testable import GirardKit

/// A full session against a host run by the test itself.
@Suite struct HostConnectionTests {
    let hostKeys = DeviceKeys.generate()
    let deviceKeys = DeviceKeys.generate()
    let client = PeerInfo(name: "Girard for iOS", version: "1.0", platform: "ios")
    let hostInfo = PeerInfo(name: "Workstation", version: "0.1", platform: "linux")

    var paired: PairedHost {
        PairedHost(
            relay: "wss://relay.example.com", hostId: HostId(relayPublic: hostKeys.relay.publicKey),
            hostNoise: hostKeys.noise.publicKey, hostRelay: hostKeys.relay.publicKey, deviceId: deviceKeys.deviceId,
            role: .full, name: "Workstation", pairedAt: Date())
    }

    func session(_ id: String = "s1") -> SessionSummary {
        SessionSummary(id: id, title: "Fix it", kind: .chat, status: .working, harness: "claude", updatedAt: 1)
    }

    /// Accepts the next connection and answers its hello.
    func accept(_ hosts: inout AsyncStream<MemoryTransport>.Iterator, role: Role = .full) async throws -> TestHost {
        let transport = try #require(await hosts.next())
        let host = try await TestHost.accept(
            transport, side: .sessionHost(host: hostKeys.noise, devicePublic: deviceKeys.noise.publicKey),
            host: paired.hostId)
        guard case .hello(let hello) = try await host.receive() else {
            Issue.record("expected hello")
            throw MemoryTransport.Dropped()
        }
        #expect(hello.protocolVersion == protocolVersion)
        #expect(hello.client == client)
        #expect(hello.capabilities == ["push"])
        try await host.send(.welcome(.init(protocolVersion: protocolVersion, host: hostInfo, role: role)))
        return host
    }

    func connection(_ switchboard: Switchboard) -> HostConnection {
        HostConnection(
            host: paired, keys: deviceKeys, client: client, policy: .immediate, connect: switchboard.connect)
    }

    @Test func helloRequestsAndEvents() async throws {
        let switchboard = Switchboard()
        var hosts = switchboard.hostEnds.makeAsyncIterator()
        let connection = connection(switchboard)
        async let started: Void = connection.start()
        let host = try await accept(&hosts, role: .unknown)
        try await started
        #expect(await connection.role == .unknown)
        #expect(await connection.role?.effective == .view)
        #expect(await connection.hostInfo == hostInfo)

        // Two requests in flight, answered out of order, resolve by id.
        async let pong = connection.request(.ping)
        async let projects = connection.request(.projectsList)
        let first = try await host.receiveRequest()
        let second = try await host.receiveRequest()
        let list = [ProjectSummary(id: "p1", name: "Girard", folder: "girard")]
        for request in [second, first] {
            try await host.reply(request.id, request.call == .ping ? .pong : .projects(list))
        }
        #expect(try await pong == .pong)
        #expect(try await projects == .projects(list))

        // An older host's `unsupported` is surfaced as such.
        let newer = Task { try await connection.request(.sessionStop(sessionId: "s1")) }
        let request = try await host.receiveRequest()
        try await host.send(
            .response(Response(id: request.id, error: RPCError(code: .unsupported, message: "unknown variant"))))
        await #expect(throws: HostConnectionError.unsupported("unknown variant")) { try await newer.value }

        // Other errors carry their code.
        let conflict = Task { try await connection.request(.ticketMove(ticketId: "t", stage: .done)) }
        let move = try await host.receiveRequest()
        try await host.send(.response(Response(id: move.id, error: RPCError(code: .conflict, message: "no"))))
        await #expect(throws: HostConnectionError.rpc(RPCError(code: .conflict, message: "no"))) { try await conflict.value }

        // Events reach every stream; unknown ones too.
        let events = await connection.events()
        var iterator = events.makeAsyncIterator()
        try await host.send(.event(.sessionRemoved(sessionId: "s9")))
        try await host.send(.event(.unknown))
        #expect(await iterator.next() == .sessionRemoved(sessionId: "s9"))
        #expect(await iterator.next() == .unknown)

        // A message spanning several frames comes through whole.
        async let big = connection.request(.projectsList)
        let bigRequest = try await host.receiveRequest()
        let long = [ProjectSummary(id: "p", name: String(repeating: "x", count: 3 * Framing.maxChunk), folder: "f")]
        try await host.reply(bigRequest.id, .projects(long))
        #expect(try await big == .projects(long))

        await connection.close()
        await #expect(throws: HostConnectionError.closed) { try await connection.request(.ping) }
    }

    @Test func reconnectsAndRenewsSubscriptions() async throws {
        let switchboard = Switchboard()
        var hosts = switchboard.hostEnds.makeAsyncIterator()
        let connection = connection(switchboard)
        let states = await connection.states()
        var stateIterator = states.makeAsyncIterator()
        async let started: Void = connection.start()
        let host = try await accept(&hosts)
        try await started
        #expect(await stateIterator.next() == .connecting)
        #expect(await stateIterator.next() == .connected(.full))

        // Subscribe: items 0 to 2, then a streamed upsert of item 3.
        async let subscribed = connection.subscribe(sessionId: "s1", limit: 50)
        let subscribe = try await host.receiveRequest()
        #expect(subscribe.call == .sessionSubscribe(sessionId: "s1", fromIx: nil, limit: 50))
        let items: [RemoteItem] = [.assistant(text: "a"), .assistant(text: "b"), .assistant(text: "c")]
        let snapshot = Snapshot(session: session(), firstIx: 0, total: 3, items: items)
        try await host.reply(subscribe.id, .snapshot(snapshot))
        #expect(try await subscribed == snapshot)
        let events = await connection.events()
        var eventIterator = events.makeAsyncIterator()
        let upsert = Event.items(
            sessionId: "s1", upserts: [ItemUpsert(ix: 3, item: .assistant(text: "d"))], total: 4)
        try await host.send(.event(upsert))
        #expect(await eventIterator.next() == upsert)

        // The connection drops with a request in flight: it fails...
        let lost = Task { try await connection.request(.ping) }
        _ = try await host.receiveRequest()
        host.transport.drop()
        await #expect(throws: HostConnectionError.disconnected) { try await lost.value }
        #expect(await stateIterator.next() == .reconnecting(attempt: 1))

        // ...then it reconnects, says hello again, and renews the
        // subscription from the last item it saw.
        let again = try await accept(&hosts, role: .view)
        #expect(await stateIterator.next() == .connected(.view))
        let renew = try await again.receiveRequest()
        #expect(renew.call == .sessionSubscribe(sessionId: "s1", fromIx: 3, limit: nil))
        let rest = Snapshot(session: session(), firstIx: 3, total: 5, items: [.assistant(text: "d!"), .thinking(text: "e")])
        try await again.reply(renew.id, .snapshot(rest))
        #expect(await stateIterator.next() == .resubscribed(rest))
        #expect(await connection.role == .view)

        // Requests and events flow on the new session.
        async let pong = connection.request(.ping)
        let ping = try await again.receiveRequest()
        try await again.reply(ping.id, .pong)
        #expect(try await pong == .pong)
        try await again.send(.event(.sessionRemoved(sessionId: "s2")))
        #expect(await eventIterator.next() == .sessionRemoved(sessionId: "s2"))

        await connection.close()
    }

    @Test func aDifferentMajorVersionIsRefused() async throws {
        let switchboard = Switchboard()
        var hosts = switchboard.hostEnds.makeAsyncIterator()
        let connection = connection(switchboard)
        let started = Task { try await connection.start() }
        let transport = try #require(await hosts.next())
        let host = try await TestHost.accept(
            transport, side: .sessionHost(host: hostKeys.noise, devicePublic: deviceKeys.noise.publicKey),
            host: paired.hostId)
        _ = try await host.receive()
        let future = Version(major: 2, minor: 0)
        try await host.send(.welcome(.init(protocolVersion: future, host: hostInfo, role: .full)))
        await #expect(throws: HostConnectionError.incompatible(future)) { try await started.value }
    }

    @Test func pairingIsAcceptedWithMatchingCodes() async throws {
        let switchboard = Switchboard()
        var hosts = switchboard.hostEnds.makeAsyncIterator()
        let offer = PairingOffer(
            relay: "wss://relay.example.com", host: paired.hostId, hostNoise: hostKeys.noise.publicKey,
            hostRelay: hostKeys.relay.publicKey, secret: Data(repeating: 9, count: 32), expiresAt: 0)
        let codes = Collector<String>()
        let paired = Task { try await HostConnection.pair(
            offer: offer, keys: deviceKeys, deviceName: "Jan's iPhone", client: client,
            connect: switchboard.connect, onCode: { await codes.append($0) })
        }

        let host = try await TestHost.accept(
            try #require(await hosts.next()), side: .pairHost(host: hostKeys.noise, secret: offer.secret),
            host: offer.host)
        #expect(host.remoteStatic == deviceKeys.noise.publicKey)
        guard case .pair(let request) = try await host.receive() else {
            Issue.record("expected pair")
            return
        }
        #expect(request.deviceName == "Jan's iPhone")
        #expect(request.relayPublic == deviceKeys.relay.publicKey)
        let pushKey = Data(repeating: 0xe0, count: 32)
        try await host.send(
            .pairAccepted(.init(deviceId: deviceKeys.deviceId, role: .view, host: hostInfo, pushKey: pushKey)))

        let result = try await paired.value
        #expect(result.pushKey == pushKey)
        #expect(result.host.hostId == offer.host)
        #expect(result.host.hostNoise == offer.hostNoise)
        #expect(result.host.role == .view)
        #expect(result.host.name == "Workstation")
        #expect(await codes.values == [Pairing.confirmationCode(handshakeHash: host.handshakeHash)])
    }

    @Test func pairingCanBeRejected() async throws {
        let switchboard = Switchboard()
        var hosts = switchboard.hostEnds.makeAsyncIterator()
        let offer = PairingOffer(
            relay: "wss://relay.example.com", host: paired.hostId, hostNoise: hostKeys.noise.publicKey,
            hostRelay: hostKeys.relay.publicKey, secret: Data(repeating: 9, count: 32), expiresAt: 0)
        let paired = Task { try await HostConnection.pair(
            offer: offer, keys: deviceKeys, deviceName: "Phone", client: client, connect: switchboard.connect,
            onCode: { _ in })
        }
        let host = try await TestHost.accept(
            try #require(await hosts.next()), side: .pairHost(host: hostKeys.noise, secret: offer.secret),
            host: offer.host)
        _ = try await host.receive()
        try await host.send(.pairRejected(reason: "Declined on the desktop"))
        await #expect(throws: HostConnectionError.rejected("Declined on the desktop")) { try await paired.value }
    }
}
