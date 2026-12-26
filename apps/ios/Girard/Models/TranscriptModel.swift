import Foundation
import GirardKit
import Observation

/// One row of a transcript: an item and its index.
struct TranscriptRow: Identifiable, Equatable, Sendable {
    let ix: UInt32
    let item: RemoteItem
    var id: UInt32 { ix }
}

/// A session's transcript, kept live: the latest page on open, earlier
/// pages as the user scrolls up, upserts as they stream. Also the composer.
@MainActor @Observable final class TranscriptModel {
    static let pageSize: UInt32 = 50

    let host: HostModel
    let sessionId: String
    /// The loaded window: `items[i]` is item `firstIx + i`.
    private(set) var firstIx: UInt32 = 0
    private(set) var items: [RemoteItem] = []
    private(set) var total: UInt32 = 0
    private(set) var loaded = false
    private(set) var loadingEarlier = false
    private(set) var error: String?
    /// Cards with an answer on its way, and answered ones the transcript
    /// hasn't caught up with; no second answer goes out for them.
    var answering: Set<String> = []
    var draft = ""
    /// Pictures going with the next message.
    var photos: [PickedPhoto] = []
    private(set) var sending = false
    private(set) var sendError: String?

    private var observer: UUID?
    /// The connection the subscription was made on.
    private var subscribedGeneration: Int?
    private var isOpen = false

    init(host: HostModel, sessionId: String) {
        self.host = host
        self.sessionId = sessionId
    }

    var summary: SessionSummary? { host.sessions[sessionId] }
    var rows: [TranscriptRow] {
        items.enumerated().map { TranscriptRow(ix: firstIx + UInt32($0.offset), item: $0.element) }
    }
    var hasEarlier: Bool { firstIx > 0 }
    var canWrite: Bool { host.canWrite }
    var isWorking: Bool { summary?.status == .working }
    var isWaiting: Bool { summary?.status == .needsInput }
    var workingSince: Date? { host.workingSince[sessionId] }
    var canSend: Bool {
        canWrite && !sending && (!draft.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty || !photos.isEmpty)
    }
    var canAddPhoto: Bool { canWrite && photos.count < PhotoPrep.maxImages }

    // MARK: Subscription

    func open() async {
        guard !isOpen else { return }
        isOpen = true
        observer = host.observe { [weak self] signal in self?.handle(signal) }
        await subscribeLatest()
    }

    func close() async {
        guard isOpen else { return }
        isOpen = false
        if let observer {
            host.removeObserver(observer)
        }
        observer = nil
        if subscribedGeneration == host.generation {
            await host.unsubscribe(sessionId: sessionId)
        }
        subscribedGeneration = nil
    }

    /// Subscribes from the latest page, merging it into what's loaded.
    private func subscribeLatest() async {
        guard host.status.isConnected else { return }
        let generation = host.generation
        do {
            let snapshot = try await host.subscribe(sessionId: sessionId, fromIx: nil, limit: Self.pageSize)
            guard isOpen else { return }
            subscribedGeneration = generation
            if loaded {
                merge(snapshot)
            } else {
                replace(with: snapshot)
            }
            loaded = true
            error = nil
        } catch HostConnectionError.rpc(let rpc) where rpc.code == .notFound {
            error = "This session is gone."
        } catch {
            if !loaded {
                self.error = "Couldn't load the transcript."
            }
        }
    }

    /// Loads the page before the first loaded item.
    func loadEarlier() async {
        guard loaded, hasEarlier, !loadingEarlier else { return }
        loadingEarlier = true
        defer { loadingEarlier = false }
        let first = firstIx
        let from = first > Self.pageSize ? first - Self.pageSize : 0
        do {
            let snapshot = try await host.subscribe(sessionId: sessionId, fromIx: from, limit: first - from)
            guard firstIx == first else { return }
            prepend(snapshot)
        } catch {}
    }

    private func handle(_ signal: HostSignal) {
        switch signal {
        case .event(.items(let sessionId, let upserts, let total)) where sessionId == self.sessionId:
            apply(upserts: upserts, total: total)
        case .state(.resubscribed(let snapshot)) where snapshot.session.id == sessionId:
            merge(snapshot)
        case .state(.connected):
            // A new connection has no subscriptions; the same one renews
            // them itself.
            if isOpen, subscribedGeneration != host.generation {
                Task { await subscribeLatest() }
            }
        default:
            break
        }
    }

    func replace(with snapshot: Snapshot) {
        firstIx = snapshot.firstIx
        items = snapshot.items
        total = snapshot.total
    }

    /// Takes a later page: overlapping or adjoining items are upserted; a
    /// page that leaves a gap replaces the window.
    func merge(_ snapshot: Snapshot) {
        let end = firstIx + UInt32(items.count)
        guard snapshot.firstIx <= end, !items.isEmpty else {
            replace(with: snapshot)
            return
        }
        apply(
            upserts: snapshot.items.enumerated().map { ItemUpsert(ix: snapshot.firstIx + UInt32($0.offset), item: $0.element) },
            total: snapshot.total)
    }

    /// Takes an earlier page that ends where the window starts.
    func prepend(_ snapshot: Snapshot) {
        let pageEnd = snapshot.firstIx + UInt32(snapshot.items.count)
        guard pageEnd >= firstIx, snapshot.firstIx < firstIx else { return }
        let fresh = snapshot.items.prefix(Int(firstIx - snapshot.firstIx))
        items.insert(contentsOf: fresh, at: 0)
        firstIx = snapshot.firstIx
        total = max(total, snapshot.total)
    }

    /// Applies streamed upserts; items from `total` on are dropped.
    func apply(upserts: [ItemUpsert], total newTotal: UInt32?) {
        for upsert in upserts.sorted(by: { $0.ix < $1.ix }) {
            let end = firstIx + UInt32(items.count)
            if items.isEmpty && upsert.ix >= firstIx {
                firstIx = upsert.ix
                items = [upsert.item]
            } else if upsert.ix < firstIx {
                continue
            } else if upsert.ix < end {
                items[Int(upsert.ix - firstIx)] = upsert.item
            } else if upsert.ix == end {
                items.append(upsert.item)
            } else {
                // Missed items: start over from the latest page.
                Task { await subscribeLatest() }
                return
            }
        }
        if let newTotal {
            if newTotal < firstIx + UInt32(items.count) {
                let keep = Int(newTotal) - Int(firstIx)
                items = keep > 0 ? Array(items.prefix(keep)) : []
                if items.isEmpty {
                    firstIx = min(firstIx, newTotal)
                }
            }
            total = newTotal
        } else {
            total = max(total, firstIx + UInt32(items.count))
        }
    }

    // MARK: Composer

    func send() async {
        let text = draft.trimmingCharacters(in: .whitespacesAndNewlines)
        let sent = photos
        guard canSend else { return }
        sending = true
        sendError = nil
        defer { sending = false }
        do {
            _ = try await host.request(.sessionSend(sessionId: sessionId, text: text, images: sent.map(\.upload)))
            if draft.trimmingCharacters(in: .whitespacesAndNewlines) == text {
                draft = ""
            }
            let ids = Set(sent.map(\.id))
            photos.removeAll { ids.contains($0.id) }
        } catch {
            sendError = Self.message(error, host: host.name)
        }
    }

    func stop() async {
        guard canWrite else { return }
        do {
            _ = try await host.request(.sessionStop(sessionId: sessionId))
        } catch {
            sendError = Self.message(error, host: host.name)
        }
    }

    // MARK: Row buttons

    /// Rows with a button's call on its way.
    private(set) var pressing: Set<UInt32> = []

    /// Presses a row's button. Says why it didn't go through, if it didn't.
    func press(_ action: ItemAction, row ix: UInt32) async -> String? {
        guard canWrite, !pressing.contains(ix) else { return nil }
        pressing.insert(ix)
        defer { pressing.remove(ix) }
        do {
            _ = try await host.request(.itemAct(sessionId: sessionId, ix: ix, action: action.id))
            return nil
        } catch {
            return Self.message(error, host: host.name)
        }
    }

    static func message(_ error: any Error, host: String) -> String {
        switch error {
        case HostConnectionError.rpc(let rpc) where rpc.code == .forbidden:
            "This iPhone can only watch \(host)."
        case HostConnectionError.rpc(let rpc):
            rpc.message
        case HostConnectionError.disconnected, HostConnectionError.closed:
            "Not connected to \(host)."
        case HostConnectionError.timeout:
            "\(host) didn't answer."
        case HostConnectionError.unsupported:
            "\(host) runs an older Girard. Update it to do this from the phone."
        default:
            "Something went wrong."
        }
    }
}
