import Foundation
import GirardKit
#if canImport(GirardKitTesting)
    import GirardKitTesting
#endif
import Testing

@testable import Girard

@MainActor @Suite(.timeLimit(.minutes(1))) struct NewProjectTests {
    func model(_ fixtures: Fixtures = Fixtures()) async throws -> (NewProjectModel, FakeHostConnection) {
        let connections = FakeConnections { [fixtures] in .serving(fixtures, host: $0) }
        let hub = HostHub(deps: try testDeps(connections: connections))
        await hub.setActive(true)
        let host = try #require(hub.hosts.first)
        await eventually { host.loaded }
        let model = NewProjectModel(host: host)
        await model.open()
        return (model, try #require(connections.latest(host.id)))
    }

    @Test func createsWithTheLastChoices() async throws {
        let (model, fake) = try await model()
        #expect(model.github && model.isPrivate && model.owner == "octocat" && model.account == "octocat")
        #expect(!model.canCreate)
        model.name = " notes "
        model.owner = "octocat/acme"
        #expect(model.canCreate)
        await model.create()
        #expect(
            await fake.calls.last
                == .projectCreate(name: "notes", github: NewRepo(owner: "octocat/acme", private: true)))
        #expect(model.isRunning && !model.canCreate)

        let id = try #require(model.job?.id)
        await fake.emit(.projectJob(ProjectJob(id: "other", name: "x", state: .failed(message: "no"))))
        await fake.emit(.projectJob(ProjectJob(id: id, name: "notes", state: .done(projectId: "p", warning: nil))))
        await eventually("the end") { model.job?.state == .done(projectId: "p", warning: nil) }
    }

    @Test func withoutGitHubItStaysLocal() async throws {
        let (model, fake) = try await model()
        model.name = "notes"
        model.github = false
        await model.create()
        #expect(await fake.calls.last == .projectCreate(name: "notes", github: nil))
    }

    @Test func aRefusalKeepsTheForm() async throws {
        let (model, fake) = try await model()
        await fake.setHandler { _ in
            throw HostConnectionError.rpc(RPCError(code: .conflict, message: "There's already a folder called notes."))
        }
        model.name = "notes"
        await model.create()
        #expect(model.job == nil && model.failure == "There's already a folder called notes.")
        #expect(model.name == "notes" && model.canCreate)
    }

    @Test func findsAndClones() async throws {
        let (model, fake) = try await model()
        model.query = "bill"
        await model.findRepos(pause: .zero)
        #expect(model.repos?.map(\.name) == ["acme/billing"])
        await model.clone(try #require(model.repos?.first))
        #expect(await fake.calls.last == .projectClone(account: "octocat", repo: "acme/billing"))
        #expect(model.isRunning)
        await model.cancel()
        #expect(await fake.calls.last == .projectCancel(jobId: "job-1"))
        #expect(model.cancelling)
    }

    @Test func picksUpAJobAfterAReconnect() async throws {
        var fixtures = Fixtures()
        fixtures.projectOptions.jobs = [
            ProjectJob(id: "old", name: "a", state: .failed(message: "no")),
            ProjectJob(id: "job-9", name: "b", state: .running(step: "Cloning")),
        ]
        let (model, fake) = try await model(fixtures)
        #expect(model.job?.id == "job-9" && model.isRunning)
        // It ended while the phone was away.
        fixtures.projectOptions.jobs[1].state = .done(projectId: "p-b", warning: "No push access")
        let later = fixtures
        await fake.setHandler { try LoopbackHost.answer($0, from: later) }
        await fake.report(.connected(.full))
        await eventually("the missed end") {
            model.job?.state == .done(projectId: "p-b", warning: "No push access")
        }
    }

    @Test func aRestartedComputerEndsTheJob() async throws {
        var fixtures = Fixtures()
        fixtures.projectOptions.jobs = [ProjectJob(id: "job-9", name: "b", state: .running(step: "Cloning"))]
        let (model, fake) = try await model(fixtures)
        await fake.setHandler { try LoopbackHost.answer($0, from: Fixtures()) }
        await fake.report(.connected(.full))
        await eventually("the lost job") { model.job != nil && !model.isRunning }
        model.again()
        #expect(model.job == nil)
    }
}
