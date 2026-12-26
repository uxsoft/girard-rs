import Foundation
import GirardKit
#if canImport(GirardKitTesting)
    import GirardKitTesting
#endif
import Testing

@testable import Girard

@MainActor @Suite(.timeLimit(.minutes(1))) struct PushRegistrationTests {
    let token = Data([0xab, 0xcd, 0x01])

    func setPushes(_ fake: FakeHostConnection) async -> [Call] {
        await fake.calls.filter {
            if case .deviceSetPush = $0 { return true }
            return false
        }
    }

    func connected(
        hosts: [PairedHost] = [.fixture()], push: FakePush = FakePush(), connections: FakeConnections = FakeConnections()
    ) async throws -> AppModel {
        let app = AppModel(
            deps: try testDeps(hosts: hosts, connections: connections, push: push), defaults: testDefaults())
        await app.hub.setActive(true)
        await eventually("connected") { app.hub.hosts.allSatisfy(\.loaded) }
        return app
    }

    @Test func registersAndTellsEveryComputer() async throws {
        let push = FakePush()
        let connections = FakeConnections()
        let app = try await connected(hosts: [.fixture(), otherHost], push: push, connections: connections)
        let fakes = try app.hub.hosts.map { try #require(connections.latest($0.id)) }
        // Off by default: each computer hears there's no token.
        for fake in fakes {
            await eventually("the first state") { await setPushes(fake).count == 1 }
            #expect(await setPushes(fake) == [.deviceSetPush(apnsToken: nil, finished: false)])
        }
        #expect(push.asks == 0 && push.registrations == 0)

        await app.push.setNeedsMe(true)
        #expect(push.asks == 1 && push.registrations == 1)
        #expect(app.settings.notifyNeedsMe)
        await app.push.received(token: token)
        #expect(app.push.token == "abcd01")
        for fake in fakes {
            #expect(await setPushes(fake).last == .deviceSetPush(apnsToken: "abcd01", finished: false))
        }

        await app.push.setFinished(true)
        for fake in fakes {
            #expect(await setPushes(fake).last == .deviceSetPush(apnsToken: "abcd01", finished: true))
        }

        // The same token again changes nothing.
        let before = await setPushes(fakes[0]).count
        await app.push.received(token: token)
        #expect(await setPushes(fakes[0]).count == before)

        await app.push.setNeedsMe(false)
        for fake in fakes {
            #expect(await setPushes(fake).last == .deviceSetPush(apnsToken: nil, finished: false))
        }
    }

    @Test func aComputerThatConnectsLaterHearsTheCurrentState() async throws {
        let connections = FakeConnections()
        let app = AppModel(deps: try testDeps(connections: connections, push: FakePush()), defaults: testDefaults())
        await app.push.setNeedsMe(true)
        await app.push.received(token: token)
        await app.hub.setActive(true)
        let host = try #require(app.hub.hosts.first)
        let fake = try #require(connections.latest(host.id))
        await eventually("the token") { await setPushes(fake) == [.deviceSetPush(apnsToken: "abcd01", finished: false)] }

        // Reconnecting sends it again, in case the computer lost it.
        await app.hub.setActive(false)
        await app.hub.setActive(true)
        let again = try #require(connections.latest(host.id))
        await eventually("the token again") { await setPushes(again).count == 1 }
    }

    @Test func theTokenOutlivesALaunch() async throws {
        let defaults = testDefaults()
        let deps = try testDeps(push: FakePush())
        let first = AppModel(deps: deps, defaults: defaults)
        await first.push.setNeedsMe(true)
        await first.push.received(token: token)
        let push = FakePush(authorization: .allowed)
        let second = AppModel(deps: try testDeps(push: push), defaults: defaults)
        #expect(second.push.token == "abcd01")
        await second.push.launch()
        // A fresh token is asked for at every launch while it's on.
        #expect(push.registrations == 1)
        #expect(push.categories == [false])
    }

    @Test func aSwitchOnWithoutIOSPermissionGoesOff() async throws {
        // On from a version that didn't ask iOS: nothing would show.
        let defaults = testDefaults()
        defaults.set(true, forKey: SettingsStore.Keys.needsMe)
        let push = FakePush(authorization: .notAsked)
        let connections = FakeConnections()
        let app = AppModel(deps: try testDeps(connections: connections, push: push), defaults: defaults)
        #expect(app.settings.notifyNeedsMe)
        await app.push.launch()
        #expect(!app.settings.notifyNeedsMe)
        #expect(!app.push.denied)
        #expect(push.registrations == 0)

        // Turned on again, and later turned off in iOS Settings.
        await app.push.setNeedsMe(true)
        await app.push.received(token: token)
        await app.setForeground(true)
        let host = try #require(app.hub.hosts.first)
        let fake = try #require(connections.latest(host.id))
        await eventually("the token") { await setPushes(fake).last == .deviceSetPush(apnsToken: "abcd01", finished: false) }
        push.set(.denied)
        await app.setForeground(false)
        await app.setForeground(true)
        #expect(!app.settings.notifyNeedsMe)
        #expect(app.push.denied)
        let again = try #require(connections.latest(host.id))
        await eventually("no token") { await setPushes(again).last == .deviceSetPush(apnsToken: nil, finished: false) }
    }

    @Test func refusedPermissionSendsNothing() async throws {
        let push = FakePush(allow: false)
        let connections = FakeConnections()
        let app = try await connected(push: push, connections: connections)
        let host = try #require(app.hub.hosts.first)
        let fake = try #require(connections.latest(host.id))
        await eventually("the first state") { await setPushes(fake).count == 1 }
        await app.push.setNeedsMe(true)
        #expect(!app.settings.notifyNeedsMe)
        #expect(app.push.denied)
        #expect(push.registrations == 0)
        #expect(await setPushes(fake).count == 1)
    }

    @Test func forgettingAComputerClearsItsToken() async throws {
        let connections = FakeConnections()
        let app = try await connected(push: FakePush(), connections: connections)
        await app.push.setNeedsMe(true)
        await app.push.received(token: token)
        let host = try #require(app.hub.hosts.first)
        let fake = try #require(connections.latest(host.id))
        try await app.hub.forget(host.id)
        #expect(await setPushes(fake).last == .deviceSetPush(apnsToken: nil, finished: false))
        #expect(app.hub.hosts.isEmpty)
    }

    @Test func turningTheLockOnMakesActionsOpenGirard() async throws {
        let push = FakePush()
        let app = AppModel(deps: try testDeps(push: push), defaults: testDefaults())
        await app.setLockEnabled(true)
        await app.setLockEnabled(false)
        #expect(push.categories == [true, false])
    }
}

@MainActor @Suite(.timeLimit(.minutes(1))) struct NotificationRouteTests {
    let route = PushRoute(
        hostId: PairedHost.fixture().hostId, sessionId: Fixtures.loginSession, requestId: Fixtures.permissionRequest,
        kind: .permission)

    func cardResponds(_ fake: FakeHostConnection) async -> [Call] {
        await fake.calls.filter {
            if case .cardRespond = $0 { return true }
            return false
        }
    }

    @Test func readsWhatTheExtensionWrote() {
        let content = PushContent(
            body: PushBody(
                sessionId: route.sessionId, project: "girard", title: "t", kind: .permission,
                requestId: route.requestId, text: "x"),
            host: route.hostId)
        #expect(PushRoute(userInfo: content.userInfo) == route)
        // The generic alert, unopened, leads nowhere in particular.
        #expect(PushRoute(userInfo: ["g": "AQAB"]) == nil)
    }

    @Test func aPermissionWithoutARequestIdOnlyOpens() async throws {
        let connections = FakeConnections()
        let app = AppModel(deps: try testDeps(connections: connections), defaults: testDefaults())
        var older = route
        older.requestId = nil
        #expect(await app.act(on: older, action: NotificationCategory.allow) == nil)
        #expect(app.needsYouPath == [route.ref])
        #expect(connections.latest(route.hostId) == nil)
    }

    @Test func aBackgroundActionAfterTheLockWentOnDoesNotAnswer() async throws {
        let connections = FakeConnections()
        let authenticator = FakeAuthenticator()
        let app = AppModel(
            deps: try testDeps(connections: connections, authenticator: authenticator), defaults: testDefaults())
        // Registered as a background action, but the lock is on by now.
        app.settings.requireFaceID = true
        let failure = await app.act(on: route, action: NotificationCategory.allow)
        #expect(failure == "Face ID is on for Girard: open it to answer.")
        #expect(connections.latest(route.hostId) == nil)
        #expect(authenticator.asks == 0)
        #expect(PushRoute(userInfo: route.userInfo) == route)
    }

    @Test func anAnswerThatOpenedGirardJoinsTheLockScreensFaceID() async throws {
        let connections = FakeConnections()
        let authenticator = FakeAuthenticator(delay: .milliseconds(50))
        let defaults = testDefaults()
        defaults.set(true, forKey: SettingsStore.Keys.faceID)
        let app = AppModel(
            deps: try testDeps(connections: connections, authenticator: authenticator), defaults: defaults)
        #expect(app.lock.isLocked)
        // The lock screen starts asking as Girard opens for the action.
        let lockScreen = Task { await app.lock.unlock() }
        await eventually("the lock screen asks") { app.lock.isAuthenticating }
        await app.setForeground(true)
        let failure = await app.act(on: route, action: NotificationCategory.allowInApp)
        #expect(failure == nil)
        await lockScreen.value
        #expect(authenticator.asks == 1)
        let fake = try #require(connections.latest(route.hostId))
        #expect(
            await cardResponds(fake) == [
                .cardRespond(
                    sessionId: Fixtures.loginSession, requestId: Fixtures.permissionRequest,
                    answer: .permission(choice: .allow, message: nil))
            ])
        #expect(app.cardError == nil)
    }

    @Test func anUnreachableComputerFailsAtOnce() async throws {
        let connections = FakeConnections { .serving(Fixtures(), host: $0, startError: HostConnectionError.timeout) }
        let app = AppModel(deps: try testDeps(connections: connections), defaults: testDefaults())
        app.settings.requireFaceID = true
        await app.hub.setActive(true)
        let started = ContinuousClock.now
        await app.answerFromPush(route, choice: .allow)
        #expect(started.duration(to: .now) < AppModel.answerTimeout)
        #expect(app.cardError == "Jan’s workstation can’t be reached, so the answer wasn’t sent.")
    }

    @Test func aTapOpensTheSessionAndItsCard() async throws {
        let app = AppModel(deps: try testDeps(), defaults: testDefaults())
        app.tab = .settings
        app.openPush(route)
        #expect(app.tab == .needsYou)
        #expect(app.needsYouPath == [route.ref])
        #expect(app.card?.requestId == Fixtures.permissionRequest)

        // An error has no card: just the session.
        app.openPush(PushRoute(hostId: route.hostId, sessionId: "s-other", requestId: nil, kind: .error))
        #expect(app.needsYouPath == [SessionRef(hostId: route.hostId, sessionId: "s-other")])
        #expect(app.card == nil)
    }

    @Test func allowWithTheLockOffAnswersInTheBackground() async throws {
        let connections = FakeConnections()
        let authenticator = FakeAuthenticator()
        let app = AppModel(
            deps: try testDeps(connections: connections, authenticator: authenticator), defaults: testDefaults())
        // Not in the foreground: a connection of its own, closed after.
        let failure = await app.respondFromNotification(route, choice: .allow)
        #expect(failure == nil)
        let fake = try #require(connections.latest(route.hostId))
        #expect(
            await cardResponds(fake) == [
                .cardRespond(
                    sessionId: Fixtures.loginSession, requestId: Fixtures.permissionRequest,
                    answer: .permission(choice: .allow, message: nil))
            ])
        #expect(await fake.closes == 1)
        #expect(authenticator.asks == 0)
    }

    @Test func aFailedAnswerSaysWhy() async throws {
        let connections = FakeConnections { host in
            FakeHostConnection(host: host) { _ in
                throw HostConnectionError.rpc(RPCError(code: .conflict, message: "This card was already answered."))
            }
        }
        let app = AppModel(deps: try testDeps(connections: connections), defaults: testDefaults())
        let failure = await app.respondFromNotification(route, choice: .deny)
        #expect(failure == "Already answered on Jan’s workstation.")
    }

    @Test func withTheLockOnTheOwnerIsAskedFirst() async throws {
        let connections = FakeConnections()
        let authenticator = FakeAuthenticator(answer: false)
        let app = AppModel(
            deps: try testDeps(connections: connections, authenticator: authenticator), defaults: testDefaults())
        app.settings.requireFaceID = true
        await app.hub.setActive(true)
        let host = try #require(app.hub.hosts.first)
        await eventually("connected") { host.loaded }
        let fake = try #require(connections.latest(host.id))

        // Refused: nothing is sent.
        await app.answerFromPush(route, choice: .allow)
        #expect(authenticator.asks == 1)
        #expect(await cardResponds(fake).isEmpty)
        #expect(app.needsYouPath == [route.ref])

        authenticator.set(true)
        await app.answerFromPush(route, choice: .allow)
        #expect(authenticator.asks == 2)
        #expect(await cardResponds(fake).count == 1)
    }
}
