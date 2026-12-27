import Foundation
import GirardKit
import Observation

/// What a ticket's card says about its session.
enum TicketBadge: Equatable, Sendable {
    case needsYou, working, error

    var label: String {
        switch self {
        case .needsYou: "Needs you"
        case .working: "Working"
        case .error: "Error"
        }
    }
}

/// A column a ticket may move to, as its move sheet offers it.
struct MoveOption: Equatable, Identifiable, Sendable {
    var stage: Stage
    var label: String
    /// Skips code review: shown in red and confirmed first.
    var destructive: Bool

    var id: Stage { stage }
}

/// One project's Kanban board on one computer: read with `tickets.list`
/// and kept current from `ticket_changed`.
@MainActor @Observable final class BoardModel {
    let host: HostModel
    let projectId: String
    /// In board order: column by column, then as the desktop orders them.
    private(set) var tickets: [TicketSummary] = []
    private(set) var loaded = false
    private(set) var loadError: String?
    /// The column shown.
    var selected: Stage = .inProgress
    /// Tickets with a move on its way.
    private(set) var moving: Set<String> = []

    /// What Autopilot does here; nil until read, and from a computer too
    /// old to say.
    private(set) var autopilot: Board?
    /// The switch is on its way.
    private(set) var switching = false
    private var autopilotVersion = 0

    /// The desktop's columns, in order.
    static let stages: [Stage] = [.backlog, .todo, .planning, .inProgress, .codeReview, .merge, .done]

    private var observer: UUID?
    private var pendingRefresh: Task<Void, Never>?
    /// Bumped by every read and every change, so a read that a later one
    /// or a change overtook is dropped.
    private var version = 0

    init(host: HostModel, projectId: String) {
        self.host = host
        self.projectId = projectId
    }

    func open() async {
        if observer == nil {
            observer = host.observe { [weak self] in self?.handle($0) }
        }
        await refresh()
    }

    func close() {
        if let observer {
            host.removeObserver(observer)
        }
        observer = nil
        pendingRefresh?.cancel()
        pendingRefresh = nil
        // Reads still on their way land nowhere.
        version += 1
    }

    /// Reads the board again.
    func refresh() async {
        version += 1
        let read = version
        do {
            let reply = try await host.request(.ticketsList(projectId: projectId, stages: nil))
            guard read == version, case .tickets(let list) = reply else { return }
            tickets = list.filter { $0.stage != .unknown }
            if !loaded {
                selected = Self.opening(tickets)
            }
            loaded = true
            loadError = nil
            await refreshAutopilot()
        } catch {
            guard read == version else { return }
            loadError = TranscriptModel.message(error, host: host.name)
        }
    }

    /// In Progress, unless only another column has a ticket that needs you.
    static func opening(_ tickets: [TicketSummary]) -> Stage {
        let waiting = tickets.filter(\.flagged).map(\.stage)
        return waiting.contains(.inProgress) ? .inProgress : waiting.first ?? .inProgress
    }

    private func handle(_ signal: HostSignal) {
        switch signal {
        case .event(.ticketChanged(let ticket)) where ticket.projectId == projectId:
            upsert(ticket)
            // The event's `can_move_to` may lag: read it fresh shortly.
            scheduleRefresh()
        case .event(.boardChanged(let projectId, let board)) where projectId == self.projectId:
            autopilotVersion += 1
            autopilot = board
        case .state(.connected):
            scheduleRefresh(after: .zero)
        default:
            break
        }
    }

    private func upsert(_ ticket: TicketSummary) {
        // A read sent before this change would undo it.
        version += 1
        if let index = tickets.firstIndex(where: { $0.id == ticket.id }) {
            if ticket.stage == .unknown {
                tickets.remove(at: index)
            } else if tickets[index].stage == ticket.stage {
                tickets[index] = ticket
            } else {
                // Last in its new column, as a desktop drop without a slot.
                tickets.remove(at: index)
                tickets.append(ticket)
            }
        } else if ticket.stage != .unknown {
            tickets.append(ticket)
        }
    }

    private func scheduleRefresh(after delay: Duration = .milliseconds(300)) {
        pendingRefresh?.cancel()
        pendingRefresh = Task { [weak self] in
            try? await Task.sleep(for: delay)
            guard !Task.isCancelled else { return }
            await self?.refresh()
        }
    }

    // MARK: Autopilot

    private func refreshAutopilot() async {
        guard host.hasWork else { return }
        autopilotVersion += 1
        let read = autopilotVersion
        if case .board(let board)? = try? await host.request(.boardGet(projectId: projectId)), read == autopilotVersion {
            autopilot = board
        }
    }

    /// Switches between Manual and Autopilot; returns why it didn't, for
    /// the user.
    func setAutopilot(_ on: Bool) async -> String? {
        guard !switching else { return nil }
        switching = true
        defer { switching = false }
        do {
            if case .board(let board) = try await host.request(.boardSetAutopilot(projectId: projectId, on: on)) {
                autopilotVersion += 1
                autopilot = board
            }
            return nil
        } catch {
            return TranscriptModel.message(error, host: host.name)
        }
    }

    /// The tickets Autopilot starts next, in order.
    var queue: [TicketSummary] {
        (autopilot?.queue ?? []).compactMap { id in tickets.first { $0.id == id } }
    }

    /// "Next in queue", "2nd in queue" while Autopilot is on.
    func queueLabel(for ticket: TicketSummary) -> String? {
        guard let autopilot, autopilot.autopilot, let index = autopilot.queue.firstIndex(of: ticket.id) else {
            return nil
        }
        return index == 0 ? "Next in queue" : "\(Format.ordinal(index + 1)) in queue"
    }

    /// What becomes of a ticket added to `stage`.
    func addingNote(_ stage: Stage) -> String {
        guard stage == .todo else { return "It waits in Backlog until you move it." }
        guard let autopilot else { return "In To Do it starts as soon as there's room." }
        guard autopilot.autopilot else { return "It waits in To Do until you start it." }
        let ahead = autopilot.queue.count + (autopilot.current == nil ? 0 : 1)
        switch ahead {
        case 0: return "Autopilot starts it next."
        case 1: return "It joins the queue. Autopilot starts it after 1 other."
        default: return "It joins the queue. Autopilot starts it after \(ahead) others."
        }
    }

    // MARK: Reading

    func tickets(in stage: Stage) -> [TicketSummary] {
        tickets.filter { $0.stage == stage }
    }

    func count(in stage: Stage) -> Int {
        tickets.reduce(0) { $0 + ($1.stage == stage ? 1 : 0) }
    }

    /// The ticket's session, by its id or the session's ticket id.
    func session(for ticket: TicketSummary) -> SessionSummary? {
        if let id = ticket.sessionId, let session = host.sessions[id] {
            return session
        }
        return host.sessions.values.first { $0.ticketId == ticket.id }
    }

    func badge(for ticket: TicketSummary) -> TicketBadge? {
        let session = session(for: ticket)
        if ticket.flagged { return .needsYou }
        if session?.status == .working { return .working }
        if ticket.error != nil || session?.status == .error { return .error }
        return nil
    }

    // MARK: Moving

    /// Exactly the columns the computer accepts, none on a device that
    /// can only watch.
    func moves(for ticket: TicketSummary) -> [MoveOption] {
        guard host.canWrite, let from = Self.stages.firstIndex(of: ticket.stage) else { return [] }
        let review = Self.stages.firstIndex(of: .codeReview)!
        let targets = Self.stages.filter { ticket.canMoveTo.contains($0) }
        let forward = targets.filter { Self.stages.firstIndex(of: $0)! > from }
        let back = targets.filter { Self.stages.firstIndex(of: $0)! < from }
        return forward.map { stage in
            let skipsReview = from < review && Self.stages.firstIndex(of: stage)! > review
            return MoveOption(
                stage: stage, label: skipsReview ? "\(Self.label(stage)) (skip review)" : Self.label(stage),
                destructive: skipsReview)
        } + back.map { MoveOption(stage: $0, label: "Back to \(Self.label($0))", destructive: false) }
    }

    /// Moves the ticket; returns why it didn't, for the user.
    func move(_ ticket: TicketSummary, to stage: Stage) async -> String? {
        moving.insert(ticket.id)
        defer { moving.remove(ticket.id) }
        do {
            _ = try await host.request(.ticketMove(ticketId: ticket.id, stage: stage))
            await refresh()
            return nil
        } catch HostConnectionError.rpc(let error) where error.code == .conflict {
            return error.message
        } catch {
            return TranscriptModel.message(error, host: host.name)
        }
    }

    /// The column's name, as the desktop shows it.
    static func label(_ stage: Stage) -> String {
        switch stage {
        case .backlog: "Backlog"
        case .todo: "To Do"
        case .planning: "Planning"
        case .inProgress: "In Progress"
        case .codeReview: "Code Review"
        case .merge: "Merging"
        case .done: "Done"
        case .unknown: "Other"
        }
    }
}
