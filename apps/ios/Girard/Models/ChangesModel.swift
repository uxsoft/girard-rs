import Foundation
import GirardKit
import Observation

/// Lines added and removed, summed over files.
struct LineCounts: Equatable, Sendable {
    var added = 0
    var removed = 0

    init(_ files: [ChangedFile]) {
        for file in files {
            added += Int(file.added)
            removed += Int(file.removed)
        }
    }

    /// For VoiceOver: "310 lines added, 26 removed".
    var spoken: String { "\(added) \(added == 1 ? "line" : "lines") added, \(removed) removed" }
}

/// Words for changed files.
enum ChangesText {
    /// "1 file changed", "6 files changed".
    static func title(_ count: Int) -> String {
        count == 1 ? "1 file changed" : "\(count) files changed"
    }

    /// What the changes are measured against.
    static func scope(_ target: String?) -> String {
        target.map { "Compared with \($0)" } ?? "Not committed yet"
    }

    /// Short names for `paths`: the file's own name, with its folder where
    /// two files share one.
    static func names(_ paths: [String]) -> [String] {
        let last = paths.map { $0.split(separator: "/").suffix(1).joined(separator: "/") }
        return paths.enumerated().map { index, path in
            last.filter { $0 == last[index] }.count > 1
                ? path.split(separator: "/").suffix(2).joined(separator: "/") : last[index]
        }
    }
}

/// The files changed in a session's checkout, for the strip over the
/// composer: read on open, when a turn ends, and shortly after edits.
@MainActor @Observable final class ChangesModel {
    let host: HostModel
    let sessionId: String
    /// Nil until read, and when the computer has nothing to say.
    private(set) var changes: Changes?
    /// Bumped by every read, so an open diff follows along.
    private(set) var revision = 0

    private let interval: Duration
    private var observer: UUID?
    private var pending: Task<Void, Never>?
    private var lastRead: ContinuousClock.Instant?
    private var wasWorking = false

    /// Reads at most every `interval` while the agent edits.
    init(host: HostModel, sessionId: String, interval: Duration = .seconds(2)) {
        self.host = host
        self.sessionId = sessionId
        self.interval = interval
    }

    var files: [ChangedFile] { changes?.files ?? [] }
    var counts: LineCounts { LineCounts(files) }

    /// Starts following the session; again once the computer's version is known.
    func open() async {
        if observer == nil {
            wasWorking = host.sessions[sessionId]?.status == .working
            observer = host.observe { [weak self] in self?.handle($0) }
        }
        await load()
    }

    func close() {
        if let observer {
            host.removeObserver(observer)
        }
        observer = nil
        pending?.cancel()
        pending = nil
    }

    func load() async {
        guard host.hasWork, host.status.isConnected else { return }
        lastRead = .now
        do {
            guard case .changes(let changes) = try await host.request(.sessionChanges(sessionId: sessionId)) else {
                return
            }
            self.changes = changes
            revision += 1
        } catch HostConnectionError.rpc {
            // Its folder is gone, or it isn't in Git.
            changes = nil
            revision += 1
        } catch {}
    }

    private func handle(_ signal: HostSignal) {
        switch signal {
        case .event(.items(let sessionId, let upserts, _)) where sessionId == self.sessionId:
            if upserts.contains(where: { Self.isEdit($0.item) }) {
                schedule()
            }
        case .event(.sessionChanged(let session)) where session.id == sessionId:
            if wasWorking && session.status != .working {
                schedule()
            }
            wasWorking = session.status == .working
        case .state(.connected):
            schedule()
        default:
            break
        }
    }

    private static func isEdit(_ item: RemoteItem) -> Bool {
        if case .tool(let tool) = item {
            return !tool.files.isEmpty && !tool.running
        }
        return false
    }

    /// Reads soon, once `interval` has passed since the last read.
    private func schedule() {
        guard pending == nil else { return }
        let due = lastRead.map { $0 + interval }
        pending = Task { [weak self] in
            if let due {
                try? await Task.sleep(until: due, clock: .continuous)
            }
            guard !Task.isCancelled, let self else { return }
            self.pending = nil
            await self.load()
        }
    }
}

/// The lines behind some changed files, for the sheet and the edit card:
/// a session's changes, read a file at a time, or one edit's, read at once.
@MainActor @Observable final class DiffModel: Identifiable {
    private enum Source {
        case session(ChangesModel)
        case item(ix: UInt32, paths: [String])
    }

    let host: HostModel
    let sessionId: String
    private let source: Source
    private(set) var selected: String?
    private var diffs: [String: FileDiff] = [:]
    private(set) var loading = false
    private(set) var failure: String?
    /// Files whose every line was asked for.
    private var expanded: Set<String> = []
    private var version = 0

    /// Everything `changes` lists.
    init(changes: ChangesModel) {
        host = changes.host
        sessionId = changes.sessionId
        source = .session(changes)
        selected = changes.files.first?.path
    }

    /// The edit at `ix` in a session's transcript, to the files at `paths`.
    init(host: HostModel, sessionId: String, ix: UInt32, paths: [String]) {
        self.host = host
        self.sessionId = sessionId
        source = .item(ix: ix, paths: paths)
        selected = paths.first
    }

    var paths: [String] {
        switch source {
        case .session(let changes): changes.files.map(\.path)
        case .item(_, let paths): paths
        }
    }

    /// The files as far as they are read.
    var files: [ChangedFile] {
        switch source {
        case .session(let changes): changes.files
        case .item(_, let paths): paths.compactMap { diffs[$0]?.file }
        }
    }

    var counts: LineCounts { LineCounts(files) }

    /// What a session's changes are measured against; nil for an edit.
    var scope: String? {
        if case .session(let changes) = source {
            return ChangesText.scope(changes.changes?.target)
        }
        return nil
    }

    var diff: FileDiff? { selected.flatMap { diffs[$0] } }

    /// Changes when the shown file has to be read again.
    var revision: Int {
        if case .session(let changes) = source { return changes.revision }
        return 0
    }

    /// Lines left out that the phone can still ask for.
    var canShowMore: Bool {
        guard let selected, let diff else { return false }
        return diff.hidden > 0 && !expanded.contains(selected)
    }

    func select(_ path: String) async {
        selected = path
        failure = nil
        if diffs[path] == nil {
            await load()
        }
    }

    func showMore() async {
        guard let selected else { return }
        expanded.insert(selected)
        await load()
    }

    /// Reads the shown file again after more edits; the others when shown.
    func refresh() async {
        diffs = diffs.filter { $0.key == selected }
        await load()
    }

    /// Reads the shown file, or the whole edit.
    func load() async {
        if let selected, !paths.contains(selected) || selected.isEmpty {
            self.selected = paths.first
        }
        guard let path = selected ?? paths.first else { return }
        selected = path
        version += 1
        let read = version
        loading = true
        defer {
            if read == version {
                loading = false
            }
        }
        let all = expanded.contains(path)
        let call: Call =
            switch source {
            case .session: .sessionDiff(sessionId: sessionId, path: path, all: all)
            case .item(let ix, _): .itemDiff(sessionId: sessionId, ix: ix, all: all)
            }
        do {
            guard case .diffs(let found) = try await host.request(call) else { return }
            for diff in found {
                diffs[diff.file.path] = diff
            }
            if read == version {
                failure = diffs[path] == nil ? "The changes to this file can’t be shown." : nil
            }
        } catch {
            if read == version {
                failure = TranscriptModel.message(error, host: host.name)
            }
        }
    }
}

/// An agent's task list, read while its sheet is open.
@MainActor @Observable final class TasksModel {
    let host: HostModel
    let sessionId: String
    private(set) var tasks: [AgentTask]?
    private(set) var failure: String?

    init(host: HostModel, sessionId: String) {
        self.host = host
        self.sessionId = sessionId
    }

    var summary: SessionSummary? { host.sessions[sessionId] }
    var isWorking: Bool { summary?.status == .working }

    func load() async {
        do {
            if case .tasks(let tasks) = try await host.request(.sessionTasks(sessionId: sessionId)) {
                self.tasks = tasks
                failure = nil
            }
        } catch {
            failure = TranscriptModel.message(error, host: host.name)
        }
    }
}

extension TaskProgress {
    /// "3 of 7 done".
    var label: String { "\(done) of \(total) done" }
    var fraction: Double { total == 0 ? 0 : min(1, Double(done) / Double(total)) }
}
