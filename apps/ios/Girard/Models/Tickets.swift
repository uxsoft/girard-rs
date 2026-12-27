import Foundation
import GirardKit
import Observation

/// A picture picked on the phone, downsized and ready to send.
struct PickedPhoto: Identifiable, Equatable, Sendable {
    let id = UUID()
    let upload: ImageUpload
}

/// A new ticket, or the changes to one, as the sheet fills it in.
struct TicketDraft: Equatable, Sendable {
    var title = ""
    var description = ""
    /// Backlog or To Do; only a new ticket picks it.
    var stage: Stage = .backlog
    var photos: [PickedPhoto] = []
    /// An existing ticket's attachments the user took off.
    var removed: Set<String> = []
    /// Who works on it, when it isn't who the computer would pick.
    var setup: TicketSetup?

    /// The columns a phone adds tickets to.
    static let stages: [Stage] = [.backlog, .todo]

    var trimmedTitle: String { title.trimmingCharacters(in: .whitespacesAndNewlines) }
    var trimmedDescription: String { description.trimmingCharacters(in: .whitespacesAndNewlines) }
    var isValid: Bool { !trimmedTitle.isEmpty && trimmedTitle.count <= 500 }
    /// Most attachments the computer keeps on a ticket.
    static let maxAttachments = 20

    /// How many more pictures fit, with `kept` attachments staying on the
    /// ticket: as many as one call and the ticket itself carry.
    func room(kept: Int) -> Int {
        max(0, min(PhotoPrep.maxImages, Self.maxAttachments - kept) - photos.count)
    }

    /// A new ticket's draft, in the shown column if a phone adds there.
    init(column: Stage? = nil) {
        if let column, Self.stages.contains(column) {
            stage = column
        }
    }

    /// The draft for editing `detail`.
    init(editing detail: TicketDetail) {
        title = detail.ticket.title
        description = detail.description
        stage = detail.ticket.stage
    }
}

/// What came of adding a ticket.
enum CreateOutcome: Equatable {
    /// Added, with why it stayed in Backlog if it did.
    case created(TicketSummary, notice: String?)
    case failed(String)
}

extension BoardModel {
    /// Adds a ticket to this board.
    func create(_ draft: TicketDraft) async -> CreateOutcome {
        guard host.canWrite else { return .failed("This iPhone can only watch \(host.name).") }
        let description = draft.trimmedDescription
        do {
            let reply = try await host.request(
                .ticketCreate(
                    projectId: projectId, title: draft.trimmedTitle,
                    description: description.isEmpty ? nil : description, stage: draft.stage,
                    images: draft.photos.map(\.upload), setup: draft.setup))
            await refresh()
            guard case .ticket(let ticket, let notice) = reply else { return .failed("Something went wrong.") }
            selected = ticket.stage
            return .created(ticket, notice: notice)
        } catch {
            return .failed(TranscriptModel.message(error, host: host.name))
        }
    }
}

/// One ticket's details, read with `ticket.get`: description, pictures,
/// edit and delete.
@MainActor @Observable final class TicketDetailModel {
    let host: HostModel
    let ticketId: String
    private(set) var detail: TicketDetail?
    private(set) var loadError: String?
    /// Pictures fetched so far, by attachment name.
    private(set) var pictures: [String: Data] = [:]
    private var fetching: Set<String> = []
    private(set) var busy = false
    /// The ticket is gone, deleted from here or elsewhere.
    private(set) var deleted = false
    private var observer: UUID?

    init(host: HostModel, ticketId: String) {
        self.host = host
        self.ticketId = ticketId
    }

    var ticket: TicketSummary? { detail?.ticket }
    var canEdit: Bool { host.canWrite && detail?.editable == true && !busy }
    var canDelete: Bool { host.canWrite && detail != nil && detail?.deleteBlock == nil && !busy }

    func open() async {
        if observer == nil {
            observer = host.observe { [weak self] signal in
                guard let self else { return }
                switch signal {
                case .event(.ticketChanged(let ticket)) where ticket.id == self.ticketId:
                    Task { await self.load() }
                case .state(.connected):
                    Task { await self.load() }
                default:
                    break
                }
            }
        }
        await load()
    }

    func close() {
        if let observer {
            host.removeObserver(observer)
        }
        observer = nil
    }

    func load() async {
        do {
            if case .ticketDetail(let detail) = try await host.request(.ticketGet(ticketId: ticketId)) {
                self.detail = detail
                loadError = nil
                // Drop pictures no longer attached.
                let names = Set(detail.attachments.map(\.name))
                pictures = pictures.filter { names.contains($0.key) }
            }
        } catch HostConnectionError.rpc(let error) where error.code == .notFound {
            deleted = true
        } catch {
            loadError = TranscriptModel.message(error, host: host.name)
        }
    }

    /// Fetches an attached picture once.
    func picture(_ name: String) async {
        guard pictures[name] == nil, !fetching.contains(name) else { return }
        fetching.insert(name)
        defer { fetching.remove(name) }
        if case .file(_, _, let data)? = try? await host.request(.ticketAttachment(ticketId: ticketId, name: name)) {
            pictures[name] = data
        }
    }

    /// Saves the draft's changes; returns why it didn't, for the user.
    func save(_ draft: TicketDraft) async -> String? {
        guard let detail else { return nil }
        let title = draft.trimmedTitle
        let description = draft.trimmedDescription
        busy = true
        defer { busy = false }
        do {
            _ = try await host.request(
                .ticketEdit(
                    ticketId: ticketId, title: title == detail.ticket.title ? nil : title,
                    description: description == detail.description ? nil : description,
                    addImages: draft.photos.map(\.upload), remove: draft.removed.sorted(), setup: draft.setup))
            await load()
            return nil
        } catch {
            return TranscriptModel.message(error, host: host.name)
        }
    }

    /// Deletes the ticket; returns why it didn't, for the user.
    func delete() async -> String? {
        busy = true
        defer { busy = false }
        do {
            _ = try await host.request(.ticketDelete(ticketId: ticketId))
            deleted = true
            return nil
        } catch {
            await load()
            return TranscriptModel.message(error, host: host.name)
        }
    }
}

/// A session's model and mode, as its ⋯ menu offers them.
@MainActor @Observable final class SessionControls {
    let host: HostModel
    let sessionId: String
    private(set) var options: SessionOptions?
    private(set) var error: String?
    private(set) var busy = false

    init(host: HostModel, sessionId: String) {
        self.host = host
        self.sessionId = sessionId
    }

    var canChange: Bool { host.canWrite && options != nil && !busy }
    /// The models by provider, in the computer's order.
    var providers: [(name: String, models: [ModelOption])] {
        var out: [(name: String, models: [ModelOption])] = []
        for model in options?.models ?? [] {
            if let ix = out.firstIndex(where: { $0.name == model.providerName }) {
                out[ix].models.append(model)
            } else {
                out.append((model.providerName, [model]))
            }
        }
        return out
    }

    func load() async {
        do {
            if case .sessionOptions(let options) = try await host.request(.sessionOptions(sessionId: sessionId)) {
                self.options = options
                error = nil
            }
        } catch HostConnectionError.unsupported {
            options = nil
        } catch {
            self.error = TranscriptModel.message(error, host: host.name)
        }
    }

    func choose(model: ModelRef) async {
        await configure(.sessionConfigure(sessionId: sessionId, model: model, mode: nil))
    }

    func choose(mode: String) async {
        await configure(.sessionConfigure(sessionId: sessionId, model: nil, mode: mode))
    }

    private func configure(_ call: Call) async {
        guard canChange else { return }
        busy = true
        defer { busy = false }
        do {
            _ = try await host.request(call)
            error = nil
        } catch {
            self.error = TranscriptModel.message(error, host: host.name)
        }
        await load()
    }
}
