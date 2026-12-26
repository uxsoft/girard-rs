import Foundation
import GirardKit
import Observation

/// Creating or cloning a project on a computer. The work runs there as a
/// job, so it goes on when the phone sleeps or the sheet closes; opening
/// the sheet again picks it up.
@MainActor @Observable final class NewProjectModel {
    enum Way: Hashable, CaseIterable {
        case create, clone
    }

    let host: HostModel
    var way: Way = .create
    private(set) var options: ProjectOptions?
    private(set) var loadError: String?

    // A new project.
    var name = ""
    var github = false
    var isPrivate = true
    var owner: String?

    // A clone.
    var account: String?
    var query = ""
    private(set) var repos: [RepoSummary]?
    /// There are more matches than listed.
    private(set) var more = false
    private(set) var repoError: String?

    /// The job on screen, running or ended.
    private(set) var job: ProjectJob?
    private(set) var starting = false
    private(set) var cancelling = false
    private(set) var failure: String?

    private var observer: UUID?
    /// Jobs heard of, since one can move on before its call answers.
    private var heard: [String: ProjectJob] = [:]
    /// The search the latest answer has to belong to.
    private var search = 0

    init(host: HostModel) {
        self.host = host
    }

    var trimmedName: String { name.trimmingCharacters(in: .whitespacesAndNewlines) }
    var isRunning: Bool {
        if case .running = job?.state { return true }
        return false
    }
    var canCreate: Bool {
        !trimmedName.isEmpty && !starting && !isRunning && options != nil && (!github || owner != nil)
    }

    // MARK: Lifecycle

    func open() async {
        if observer == nil {
            observer = host.observe { [weak self] signal in self?.handle(signal) }
        }
        await load()
    }

    func close() {
        if let observer {
            host.removeObserver(observer)
        }
        observer = nil
    }

    private func handle(_ signal: HostSignal) {
        switch signal {
        case .event(.projectJob(let job)):
            heard[job.id] = job
            if self.job?.id == job.id {
                show(job)
            }
        case .state(.connected):
            Task { await load() }
        default:
            break
        }
    }

    /// Reads what the computer offers, and any job this phone missed the
    /// end of while it was away.
    private func load() async {
        do {
            guard case .projectOptions(let loaded) = try await host.request(.projectOptions) else { return }
            let first = options == nil
            options = loaded
            loadError = nil
            if first {
                github = loaded.github && !loaded.owners.isEmpty
                isPrivate = loaded.private
                owner = loaded.owners.first { $0.id == loaded.owner }?.id ?? loaded.owners.first?.id
                account = loaded.accounts.first
            }
            if let current = job {
                if let now = loaded.jobs.first(where: { $0.id == current.id }) {
                    show(now)
                } else if isRunning {
                    // Girard restarted there, which ends its jobs.
                    show(
                        ProjectJob(
                            id: current.id, name: current.name,
                            state: .failed(message: "\(host.name) stopped before it finished.")))
                }
            } else if !starting, let running = loaded.jobs.last(where: \.isRunning) {
                show(running)
            }
        } catch {
            if options == nil {
                loadError = TranscriptModel.message(error, host: host.name)
            }
        }
    }

    private func show(_ job: ProjectJob) {
        self.job = job
        if !job.isRunning {
            cancelling = false
        }
    }

    // MARK: Repositories

    /// Finds repositories for the account and query, after a pause in typing.
    func findRepos(pause: Duration = .milliseconds(300)) async {
        guard let account else { return }
        search += 1
        let current = search
        try? await Task.sleep(for: pause)
        guard !Task.isCancelled, current == search else { return }
        let words = query.trimmingCharacters(in: .whitespacesAndNewlines)
        do {
            let reply = try await host.request(.githubRepos(account: account, query: words.isEmpty ? nil : words))
            guard current == search, case .repos(let found, let more) = reply else { return }
            repos = found
            self.more = more
            repoError = nil
        } catch {
            guard current == search else { return }
            repoError = TranscriptModel.message(error, host: host.name)
        }
    }

    /// Another account's repositories replace the list at once.
    func pick(account: String) {
        guard account != self.account else { return }
        self.account = account
        repos = nil
        repoError = nil
    }

    // MARK: Jobs

    func create() async {
        guard canCreate else { return }
        let repo = github ? owner.map { NewRepo(owner: $0, private: isPrivate) } : nil
        await start(.projectCreate(name: trimmedName, github: repo))
    }

    func clone(_ repo: RepoSummary) async {
        guard let account, !starting, !isRunning else { return }
        await start(.projectClone(account: account, repo: repo.name))
    }

    private func start(_ call: Call) async {
        starting = true
        failure = nil
        defer { starting = false }
        do {
            guard case .projectJob(let started) = try await host.request(call) else { return }
            show(heard[started.id] ?? started)
        } catch {
            failure = TranscriptModel.message(error, host: host.name)
        }
    }

    func cancel() async {
        guard let job, isRunning, !cancelling else { return }
        cancelling = true
        do {
            _ = try await host.request(.projectCancel(jobId: job.id))
        } catch {
            cancelling = false
            failure = TranscriptModel.message(error, host: host.name)
        }
    }

    /// Back to the form after a failure, with what was typed.
    func again() {
        guard !isRunning else { return }
        job = nil
        failure = nil
    }
}

extension ProjectJob {
    var isRunning: Bool {
        if case .running = state { return true }
        return false
    }
}
