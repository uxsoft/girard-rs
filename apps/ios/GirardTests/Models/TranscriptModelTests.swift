import Foundation
import GirardKit
#if canImport(GirardKitTesting)
    import GirardKitTesting
#endif
import Testing

@testable import Girard

@MainActor @Suite(.timeLimit(.minutes(1))) struct TranscriptModelTests {
    /// A connected computer whose login session has `count` items.
    func connected(count: Int = 120, role: Role = .full) async throws -> (HostModel, FakeConnections) {
        var fixtures = Fixtures()
        fixtures.transcripts[Fixtures.loginSession] = (0..<count).map { .assistant(text: "item \($0)") }
        let served = fixtures
        let connections = FakeConnections { .serving(served, host: $0, role: role) }
        let hub = HostHub(deps: try testDeps(connections: connections))
        await hub.setActive(true)
        let host = try #require(hub.hosts.first)
        await eventually { host.loaded }
        return (host, connections)
    }

    @Test func opensOnTheLatestPageAndPagesBack() async throws {
        let (host, connections) = try await connected()
        let transcript = TranscriptModel(host: host, sessionId: Fixtures.loginSession)
        await transcript.open()
        #expect(transcript.loaded)
        #expect(transcript.firstIx == 70 && transcript.items.count == 50 && transcript.total == 120)
        #expect(transcript.hasEarlier)

        await transcript.loadEarlier()
        #expect(transcript.firstIx == 20 && transcript.items.count == 100)
        #expect(transcript.rows.first?.item == .assistant(text: "item 20"))
        await transcript.loadEarlier()
        #expect(transcript.firstIx == 0 && transcript.items.count == 120 && !transcript.hasEarlier)

        let fake = try #require(connections.latest(host.id))
        #expect(
            await fake.calls.suffix(2) == [
                .sessionSubscribe(sessionId: Fixtures.loginSession, fromIx: 20, limit: 50),
                .sessionSubscribe(sessionId: Fixtures.loginSession, fromIx: 0, limit: 20),
            ])
        await transcript.close()
        #expect(await fake.calls.last == .sessionUnsubscribe(sessionId: Fixtures.loginSession))
    }

    @Test func followsStreamingUpsertsAndRewinds() async throws {
        let (host, connections) = try await connected(count: 3)
        let fake = try #require(connections.latest(host.id))
        let transcript = TranscriptModel(host: host, sessionId: Fixtures.loginSession)
        await transcript.open()
        #expect(transcript.items.count == 3)

        // A reply streams: the same index, growing.
        await fake.emit(.items(sessionId: Fixtures.loginSession, upserts: [.init(ix: 3, item: .assistant(text: "He"))], total: 4))
        await eventually { transcript.items.count == 4 }
        await fake.emit(
            .items(sessionId: Fixtures.loginSession, upserts: [.init(ix: 3, item: .assistant(text: "Hello"))], total: 4))
        await eventually { transcript.items.last == .assistant(text: "Hello") }
        // Another session's items don't land here.
        await fake.emit(.items(sessionId: "other", upserts: [.init(ix: 4, item: .assistant(text: "x"))], total: 5))
        // The conversation was rewound to two items.
        await fake.emit(.items(sessionId: Fixtures.loginSession, upserts: [], total: 2))
        await eventually { transcript.items.count == 2 }
        #expect(transcript.total == 2)
    }

    @Test func aResubscriptionMergesAndANewConnectionSubscribesAgain() async throws {
        let (host, connections) = try await connected(count: 3)
        let fake = try #require(connections.latest(host.id))
        let transcript = TranscriptModel(host: host, sessionId: Fixtures.loginSession)
        await transcript.open()
        let session = try #require(host.sessions[Fixtures.loginSession])
        await fake.report(
            .resubscribed(
                Snapshot(session: session, firstIx: 2, total: 4, items: [.assistant(text: "c!"), .assistant(text: "d")])))
        await eventually { transcript.items.count == 4 }
        #expect(transcript.items[2] == .assistant(text: "c!"))

        // The app went to the background and back: a new connection.
        await host.stop()
        host.start()
        await eventually("a new subscription") {
            let calls = await connections.latest(host.id)?.calls ?? []
            return calls.contains(.sessionSubscribe(sessionId: Fixtures.loginSession, fromIx: nil, limit: 50))
        }
        await transcript.close()
    }

    @Test func sendsStopsAndClearsTheDraft() async throws {
        let (host, connections) = try await connected(count: 3)
        let fake = try #require(connections.latest(host.id))
        let transcript = TranscriptModel(host: host, sessionId: Fixtures.loginSession)
        #expect(!transcript.canSend)
        transcript.draft = "  Use the staging cookie  "
        #expect(transcript.canSend)
        await transcript.send()
        #expect(transcript.draft.isEmpty)
        await transcript.stop()
        #expect(
            await fake.calls.suffix(2) == [
                .sessionSend(sessionId: Fixtures.loginSession, text: "Use the staging cookie"),
                .sessionStop(sessionId: Fixtures.loginSession),
            ])

        // An error keeps the draft and says why.
        await fake.setHandler { _ in
            throw HostConnectionError.rpc(RPCError(code: .forbidden, message: "no"))
        }
        transcript.draft = "Again"
        await transcript.send()
        #expect(transcript.draft == "Again")
        #expect(transcript.sendError == "This iPhone can only watch Jan’s workstation.")
    }

    @Test func aViewOnlyDeviceCannotWrite() async throws {
        let (host, _) = try await connected(count: 3, role: .view)
        let transcript = TranscriptModel(host: host, sessionId: Fixtures.loginSession)
        transcript.draft = "Hi"
        #expect(!transcript.canWrite)
        #expect(!transcript.canSend)
    }

    @Test func sendsPicturesWithOrWithoutWords() async throws {
        let (host, connections) = try await connected(count: 3)
        let fake = try #require(connections.latest(host.id))
        let transcript = TranscriptModel(host: host, sessionId: Fixtures.loginSession)
        let photo = PickedPhoto(upload: ImageUpload(mime: "image/jpeg", data: Data([0xFF, 0xD8, 0xFF])))
        transcript.photos = [photo]
        // A picture alone is a message.
        #expect(transcript.canSend)
        await transcript.send()
        #expect(transcript.photos.isEmpty)
        #expect(
            await fake.calls.last
                == .sessionSend(sessionId: Fixtures.loginSession, text: "", images: [photo.upload]))
        transcript.photos = Array(repeating: photo, count: PhotoPrep.maxImages)
        #expect(!transcript.canAddPhoto)
    }

    @Test func switchesModeAndModelAsTheComputerOffers() async throws {
        let (host, connections) = try await connected(count: 3)
        let fake = try #require(connections.latest(host.id))
        let controls = SessionControls(host: host, sessionId: Fixtures.loginSession)
        await controls.load()
        let options = try #require(controls.options)
        #expect(options == Fixtures().options)
        #expect(controls.canChange)
        #expect(!controls.providers.isEmpty)
        await controls.choose(mode: "plan")
        #expect(await fake.calls.contains(.sessionConfigure(sessionId: Fixtures.loginSession, model: nil, mode: "plan")))
        let model = try #require(options.models.last)
        await controls.choose(model: model.ref)
        #expect(
            await fake.calls.contains(.sessionConfigure(sessionId: Fixtures.loginSession, model: model.ref, mode: nil)))
    }
}
