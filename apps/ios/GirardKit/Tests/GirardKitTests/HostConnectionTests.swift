import Foundation
import Testing

@testable import GirardKit

/// A full session against a host run by the test itself.
// A regression here tends to wait forever rather than fail.
@Suite(.timeLimit(.minutes(1))) struct HostConnectionTests {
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

    func connection(
        _ switchboard: Switchboard, requestTimeout: Duration = .seconds(30), handshakeTimeout: Duration = .seconds(15)
    ) -> HostConnection {
        HostConnection(
            host: paired, keys: deviceKeys, client: client, policy: .immediate, requestTimeout: requestTimeout,
            handshakeTimeout: handshakeTimeout, connect: switchboard.connect)
    }

    /// Connects `connection` and subscribes to `s1`, whose items 0 to 2 the
    /// host sends.
    func connectAndSubscribe(
        _ connection: HostConnection, _ hosts: inout AsyncStream<MemoryTransport>.Iterator
    ) async throws -> TestHost {
        async let started: Void = connection.start()
        let host = try await accept(&hosts)
        try await started
        async let subscribed = connection.subscribe(sessionId: "s1", limit: 50)
        let subscribe = try await host.receiveRequest()
        let items: [RemoteItem] = [.assistant(text: "a"), .assistant(text: "b"), .assistant(text: "c")]
        try await host.reply(subscribe.id, .snapshot(Snapshot(session: session(), firstIx: 0, total: 3, items: items)))
        _ = try await subscribed
        return host
    }

    /// Waits until the connection reports a new link: a request sent
    /// before that fails with `.disconnected`.
    func connected(_ states: inout AsyncStream<ConnectionState>.Iterator) async {
        while let state = await states.next() {
            if case .connected = state {
                return
            }
        }
    }

    func renewal(fromIx: UInt32?) -> Call {
        .sessionSubscribe(sessionId: "s1", fromIx: fromIx, limit: fromIx == nil ? 50 : nil)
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

    @Test func aDropWhileRenewingReconnectsAgain() async throws {
        let switchboard = Switchboard()
        var hosts = switchboard.hostEnds.makeAsyncIterator()
        let connection = connection(switchboard)
        let states = await connection.states()
        var stateIterator = states.makeAsyncIterator()
        let host = try await connectAndSubscribe(connection, &hosts)
        #expect(await stateIterator.next() == .connecting)
        #expect(await stateIterator.next() == .connected(.full))

        host.transport.drop()
        #expect(await stateIterator.next() == .reconnecting(attempt: 1))
        let second = try await accept(&hosts)
        #expect(await stateIterator.next() == .connected(.full))
        #expect(try await second.receiveRequest().call == renewal(fromIx: 2))
        // Dropped again before the renewal is answered: the loop goes on.
        second.transport.drop()
        #expect(await stateIterator.next() == .reconnecting(attempt: 2))
        let third = try await accept(&hosts)
        #expect(await stateIterator.next() == .connected(.full))
        let renew = try await third.receiveRequest()
        #expect(renew.call == renewal(fromIx: 2))
        let snapshot = Snapshot(session: session(), firstIx: 2, total: 3, items: [.assistant(text: "c")])
        try await third.reply(renew.id, .snapshot(snapshot))
        #expect(await stateIterator.next() == .resubscribed(snapshot))
        await connection.close()
    }

    @Test func anEarlierPageKeepsTheRenewalPoint() async throws {
        let switchboard = Switchboard()
        var hosts = switchboard.hostEnds.makeAsyncIterator()
        let connection = connection(switchboard)
        let states = await connection.states()
        var stateIterator = states.makeAsyncIterator()
        let host = try await connectAndSubscribe(connection, &hosts)
        await connected(&stateIterator)

        // Paging back to items 0 and 1 doesn't move the renewal back.
        async let earlier = connection.subscribe(sessionId: "s1", fromIx: 0, limit: 2)
        let page = try await host.receiveRequest()
        #expect(page.call == .sessionSubscribe(sessionId: "s1", fromIx: 0, limit: 2))
        let items: [RemoteItem] = [.assistant(text: "a"), .assistant(text: "b")]
        try await host.reply(page.id, .snapshot(Snapshot(session: session(), firstIx: 0, total: 3, items: items)))
        _ = try await earlier

        host.transport.drop()
        let second = try await accept(&hosts)
        #expect(try await second.receiveRequest().call == renewal(fromIx: 2))
        await connection.close()
    }

    @Test func anUnreadableReplyFailsItsRequest() async throws {
        let switchboard = Switchboard()
        var hosts = switchboard.hostEnds.makeAsyncIterator()
        let connection = connection(switchboard)
        async let started: Void = connection.start()
        let host = try await accept(&hosts)
        try await started

        let sessions = Task { try await connection.request(.sessionsList(projectId: nil)) }
        let request = try await host.receiveRequest()
        let json = #"{"type":"response","id":\#(request.id),"ok":{"kind":"sessions","sessions":[{"id":1}]}}"#
        try await host.send(json: Data(json.utf8))
        do {
            _ = try await sessions.value
            Issue.record("expected an error")
        } catch HostConnectionError.unexpected {
        } catch {
            Issue.record("unexpected error \(error)")
        }
        // The session goes on.
        async let pong = connection.request(.ping)
        try await host.reply(try await host.receiveRequest().id, .pong)
        #expect(try await pong == .pong)
        await connection.close()
    }

    @Test func requestsTimeOutAndCanBeCancelled() async throws {
        let switchboard = Switchboard()
        var hosts = switchboard.hostEnds.makeAsyncIterator()
        let connection = connection(switchboard, requestTimeout: .milliseconds(200))
        async let started: Void = connection.start()
        let host = try await accept(&hosts)
        try await started

        let silent = Task { try await connection.request(.ping) }
        _ = try await host.receiveRequest()
        await #expect(throws: HostConnectionError.timeout) { try await silent.value }

        let cancelled = Task { try await connection.request(.projectsList) }
        let request = try await host.receiveRequest()
        cancelled.cancel()
        await #expect(throws: CancellationError.self) { try await cancelled.value }
        // A late answer to it is ignored, and the next request works.
        try await host.reply(request.id, .projects([]))
        async let pong = connection.request(.ping)
        try await host.reply(try await host.receiveRequest().id, .pong)
        #expect(try await pong == .pong)
        await connection.close()
    }

    @Test func aSilentHostTimesOutTheHandshake() async throws {
        let switchboard = Switchboard()
        var hosts = switchboard.hostEnds.makeAsyncIterator()
        // No answer to the handshake at all.
        let silent = connection(switchboard, handshakeTimeout: .milliseconds(200))
        let first = Task { try await silent.start() }
        let ignored = try #require(await hosts.next())
        await #expect(throws: HostConnectionError.timeout) { try await first.value }
        _ = ignored

        // A handshake, then no welcome.
        let quiet = connection(switchboard, handshakeTimeout: .milliseconds(200))
        let second = Task { try await quiet.start() }
        let host = try await TestHost.accept(
            try #require(await hosts.next()),
            side: .sessionHost(host: hostKeys.noise, devicePublic: deviceKeys.noise.publicKey), host: paired.hostId)
        _ = try await host.receive()
        await #expect(throws: HostConnectionError.timeout) { try await second.value }
    }

    @Test func startIsIdempotent() async throws {
        let switchboard = Switchboard()
        var hosts = switchboard.hostEnds.makeAsyncIterator()
        let connection = connection(switchboard)
        let states = await connection.states()
        var stateIterator = states.makeAsyncIterator()
        async let first: Void = connection.start()
        async let second: Void = connection.start()
        let host = try await accept(&hosts)
        try await first
        try await second
        try await connection.start()
        #expect(switchboard.connections == 1)

        // Nor does it race a reconnect.
        host.transport.drop()
        let again = try await accept(&hosts)
        try await connection.start()
        await connected(&stateIterator)  // the first connection
        await connected(&stateIterator)  // the reconnect
        async let pong = connection.request(.ping)
        try await again.reply(try await again.receiveRequest().id, .pong)
        #expect(try await pong == .pong)
        #expect(switchboard.connections == 2)
        await connection.close()
    }

    @Test func aNewerMajorOnReconnectFinishesTheStreams() async throws {
        let switchboard = Switchboard()
        var hosts = switchboard.hostEnds.makeAsyncIterator()
        let connection = connection(switchboard)
        let states = await connection.states()
        let events = await connection.events()
        async let started: Void = connection.start()
        let host = try await accept(&hosts)
        try await started

        host.transport.drop()
        let upgraded = try await TestHost.accept(
            try #require(await hosts.next()),
            side: .sessionHost(host: hostKeys.noise, devicePublic: deviceKeys.noise.publicKey), host: paired.hostId)
        _ = try await upgraded.receive()
        let future = Version(major: 2, minor: 0)
        try await upgraded.send(.welcome(.init(protocolVersion: future, host: hostInfo, role: .full)))

        var seen: [ConnectionState] = []
        for await state in states {
            seen.append(state)
        }
        #expect(seen.last == .closed("The computer runs protocol 2.0"))
        var eventIterator = events.makeAsyncIterator()
        #expect(await eventIterator.next() == nil)
        await connection.close()
        await #expect(throws: HostConnectionError.closed) { try await connection.request(.ping) }
    }

    @Test func unsubscribingWhileRenewingSticks() async throws {
        let switchboard = Switchboard()
        var hosts = switchboard.hostEnds.makeAsyncIterator()
        let connection = connection(switchboard)
        let states = await connection.states()
        var stateIterator = states.makeAsyncIterator()
        let host = try await connectAndSubscribe(connection, &hosts)

        host.transport.drop()
        let second = try await accept(&hosts)
        let renew = try await second.receiveRequest()
        #expect(renew.call == renewal(fromIx: 2))
        // The user leaves the transcript before the renewal is answered.
        async let unsubscribed: Void = connection.unsubscribe(sessionId: "s1")
        let unsubscribe = try await second.receiveRequest()
        #expect(unsubscribe.call == .sessionUnsubscribe(sessionId: "s1"))
        try await second.reply(unsubscribe.id, .done)
        try await unsubscribed
        try await second.reply(
            renew.id, .snapshot(Snapshot(session: session(), firstIx: 2, total: 3, items: [.assistant(text: "c")])))
        // Once that reply is in, a ping round trip has passed it.
        async let pong = connection.request(.ping)
        try await second.reply(try await second.receiveRequest().id, .pong)
        _ = try await pong

        // The next reconnect renews nothing.
        second.transport.drop()
        let third = try await accept(&hosts)
        for _ in 0..<3 {  // the first connection, the second, the third
            await connected(&stateIterator)
        }
        async let again = connection.request(.ping)
        let next = try await third.receiveRequest()
        #expect(next.call == .ping)
        try await third.reply(next.id, .pong)
        _ = try await again
        await connection.close()
    }
}
