import Foundation
import GirardKit
import Observation

extension RemoteItem {
    /// The request id of a card, answered or not.
    var cardRequestId: String? {
        switch self {
        case .permission(let card): card.requestId
        case .question(let card): card.requestId
        case .plan(let card): card.requestId
        case .elicitation(let card): card.requestId
        case .review(let card): card.requestId
        case .computerAccess(let card): card.requestId
        case .mcpRequest(let card): card.requestId
        default: nil
        }
    }

    /// A card's decision.
    var cardDecision: Decision? {
        switch self {
        case .permission(let card): card.decision
        case .question(let card): card.decision
        case .plan(let card): card.decision
        case .elicitation(let card): card.decision
        case .review(let card): card.decision
        case .computerAccess(let card): card.decision
        case .mcpRequest(let card): card.decision
        default: nil
        }
    }
}

/// What the user picked on a question card, one entry per question.
struct QuestionDraft: Equatable, Sendable {
    var selected: [Set<String>]
    var other: [String]

    init(questions: [Question]) {
        selected = Array(repeating: [], count: questions.count)
        other = Array(repeating: "", count: questions.count)
    }

    /// Picks `label` for question `index`: replaces the choice, or toggles
    /// it on a multi-select question.
    mutating func pick(_ label: String, question index: Int, multiSelect: Bool) {
        if multiSelect {
            if selected[index].contains(label) {
                selected[index].remove(label)
            } else {
                selected[index].insert(label)
            }
        } else {
            selected[index] = [label]
            other[index] = ""
        }
    }

    /// Whether question `index` has an answer.
    func isAnswered(_ index: Int) -> Bool {
        !selected[index].isEmpty || !other[index].trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
    }

    /// The answers, in the options' order, with the user's own words last;
    /// several on one question are joined with ", ".
    func answers(for questions: [Question]) -> [String] {
        questions.enumerated().map { index, question in
            let own = other[index].trimmingCharacters(in: .whitespacesAndNewlines)
            if !question.multiSelect && !own.isEmpty {
                return own
            }
            var parts = question.options.map(\.label).filter { selected[index].contains($0) }
            if !own.isEmpty {
                parts.append(own)
            }
            return parts.joined(separator: ", ")
        }
    }
}

/// A code review's findings as the user leaves them: checked or not,
/// reworded, or added. Only checked ones reach the agent.
struct ReviewDraft: Equatable, Sendable {
    struct Row: Identifiable, Equatable, Sendable {
        let id: Int
        var finding: ReviewFinding
        /// Added on the phone rather than by the reviewer.
        var added = false
    }

    private(set) var rows: [Row]
    private var nextId: Int

    init(findings: [ReviewFinding]) {
        rows = findings.enumerated().map { Row(id: $0.offset, finding: $0.element) }
        nextId = findings.count
    }

    var checkedCount: Int { rows.filter { $0.finding.checked && !Self.isBlank($0.finding.text) }.count }

    mutating func toggle(_ id: Int) {
        guard let ix = rows.firstIndex(where: { $0.id == id }) else { return }
        rows[ix].finding.checked.toggle()
    }

    mutating func setText(_ text: String, of id: Int) {
        guard let ix = rows.firstIndex(where: { $0.id == id }) else { return }
        rows[ix].finding.text = text
    }

    /// Adds a checked, empty finding and returns its id, to focus it.
    @discardableResult mutating func add() -> Int {
        let id = nextId
        nextId += 1
        rows.append(Row(id: id, finding: ReviewFinding(checked: true, text: ""), added: true))
        return id
    }

    mutating func remove(_ id: Int) {
        rows.removeAll { $0.id == id && $0.added }
    }

    /// What `card.respond` sends: every finding with words, trimmed.
    var findings: [ReviewFinding] {
        rows.compactMap { row in
            let text = row.finding.text.trimmingCharacters(in: .whitespacesAndNewlines)
            guard !text.isEmpty else { return nil }
            return ReviewFinding(checked: row.finding.checked, text: text, severity: row.finding.severity)
        }
    }

    private static func isBlank(_ text: String) -> Bool {
        text.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
    }
}

/// One card, answered from a sheet: finds it in the session's transcript
/// and sends the answer, after Face ID when the lock is on.
@MainActor @Observable final class CardModel: Identifiable {
    enum Outcome: Equatable {
        case answered
        /// Already answered somewhere else, or the answer can't be sent.
        case failed(String)
    }

    /// What a refused answer tells the user: "already answered" names the
    /// computer; any other refusal, such as a plan that isn't ready, is the
    /// host's own reason.
    nonisolated static func conflict(_ error: RPCError, host: String) -> String {
        alreadyAnswered(error) ? "Already answered on \(host)." : error.message
    }

    /// Whether a conflict means the card was answered somewhere else.
    nonisolated static func alreadyAnswered(_ error: RPCError) -> Bool {
        let message = error.message.trimmingCharacters(in: .whitespacesAndNewlines)
        return message.isEmpty || message.localizedCaseInsensitiveContains("already answered")
    }

    let transcript: TranscriptModel
    let requestId: String
    private let ownsTranscript: Bool
    private let lock: AppLock
    private(set) var sending = false
    private(set) var outcome: Outcome?

    nonisolated let id: String

    /// `transcript` is opened and closed with the sheet unless `shared`.
    init(transcript: TranscriptModel, requestId: String, lock: AppLock, shared: Bool = false) {
        self.transcript = transcript
        self.requestId = requestId
        self.lock = lock
        ownsTranscript = !shared
        id = "\(transcript.sessionId)/\(requestId)"
    }

    var host: HostModel { transcript.host }
    var card: RemoteItem? { transcript.items.last { $0.cardRequestId == requestId } }
    /// Where the card is in the transcript.
    var cardIx: UInt32? { transcript.rows.last { $0.item.cardRequestId == requestId }?.ix }
    var isPending: Bool { card?.cardDecision == .pending }
    var canAnswer: Bool {
        host.canWrite && isPending && !sending && !transcript.answering.contains(requestId)
    }
    /// The card was found answered, or never found once the whole
    /// transcript was searched.
    var isGone: Bool { transcript.loaded && !searching && card?.cardDecision != .pending }
    /// Still paging back for a card older than the loaded page.
    private(set) var searching = false

    /// How far back to look for the card, in pages.
    static let maxPages = 40

    func load() async {
        searching = true
        defer { searching = false }
        if ownsTranscript {
            await transcript.open()
        }
        // A card waiting while the agent's subagents keep writing can be
        // older than the latest page.
        var pages = 0
        while card == nil, transcript.hasEarlier, pages < Self.maxPages {
            let first = transcript.firstIx
            await transcript.loadEarlier()
            pages += 1
            if transcript.firstIx == first {
                break
            }
        }
    }

    func close() async {
        if ownsTranscript {
            await transcript.close()
        }
    }

    /// Sends `answer` once: taps while Face ID is up or the reply is on its
    /// way, from this sheet or the transcript's buttons, are ignored.
    func respond(_ answer: Answer) async {
        guard canAnswer else { return }
        sending = true
        transcript.answering.insert(requestId)
        defer { sending = false }
        guard await lock.authorize("Answer on \(host.name)") else {
            transcript.answering.remove(requestId)
            return
        }
        do {
            _ = try await host.request(
                .cardRespond(sessionId: transcript.sessionId, requestId: requestId, answer: answer))
            // Stays in `answering` until the transcript shows the decision.
            outcome = .answered
        } catch HostConnectionError.rpc(let error) where error.code == .conflict {
            // Answered elsewhere: stays locked until the transcript shows
            // the decision. Any other refusal can be tried again.
            if !Self.alreadyAnswered(error) {
                transcript.answering.remove(requestId)
            }
            outcome = .failed(Self.conflict(error, host: host.name))
        } catch {
            transcript.answering.remove(requestId)
            outcome = .failed(TranscriptModel.message(error, host: host.name))
        }
    }
}
