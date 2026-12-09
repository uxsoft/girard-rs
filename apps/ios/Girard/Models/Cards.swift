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
        !selected[index].isEmpty || !other[index].trimmingCharacters(in: .whitespaces).isEmpty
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

/// The permission mode a plan continues in, as the desktop names them.
enum PlanMode: String, CaseIterable, Identifiable, Sendable {
    case acceptEdits
    case askEachTime = "default"

    var id: String { rawValue }
    var label: String {
        switch self {
        case .acceptEdits: "Accept edits"
        case .askEachTime: "Ask each time"
        }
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
    var isPending: Bool { card?.cardDecision == .pending }
    var canAnswer: Bool { host.canWrite && isPending && !sending }
    /// The card was found answered, or never found once loaded.
    var isGone: Bool { transcript.loaded && !isPending }

    func load() async {
        if ownsTranscript {
            await transcript.open()
        }
    }

    func close() async {
        if ownsTranscript {
            await transcript.close()
        }
    }

    func respond(_ answer: Answer) async {
        guard canAnswer else { return }
        guard await lock.authorize("Answer on \(host.name)") else { return }
        sending = true
        defer { sending = false }
        do {
            _ = try await host.request(
                .cardRespond(sessionId: transcript.sessionId, requestId: requestId, answer: answer))
            outcome = .answered
        } catch HostConnectionError.rpc(let error) where error.code == .conflict {
            outcome = .failed("Already answered on \(host.name).")
        } catch {
            outcome = .failed(TranscriptModel.message(error, host: host.name))
        }
    }
}
