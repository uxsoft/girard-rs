import Foundation
import GirardKit
import Observation

/// The app's tabs.
enum AppTab: Hashable, Sendable {
    case needsYou, projects, boards, settings
}

/// The root of the app: the computers, the lock, settings and pairing.
@MainActor @Observable final class AppModel {
    let deps: Dependencies
    let hub: HostHub
    let settings: SettingsStore
    let lock: AppLock
    var tab: AppTab = .needsYou
    /// Pairing in progress, shown full screen or as a sheet.
    private(set) var pairing: PairingModel?
    /// The card sheet on screen.
    var card: CardModel?
    /// Why an answer from a transcript's buttons didn't go through.
    var cardError: String?

    init(deps: Dependencies, defaults: UserDefaults) {
        self.deps = deps
        hub = HostHub(deps: deps)
        settings = SettingsStore(defaults: defaults)
        lock = AppLock(settings: settings, authenticator: deps.authenticator)
    }

    /// No computer yet: the app is the pairing screen.
    var needsPairing: Bool { hub.hosts.isEmpty }

    /// Follows the scene: connected in the foreground, disconnected (and
    /// locked, when the lock is on) in the background.
    func setForeground(_ foreground: Bool) async {
        if foreground {
            await hub.setActive(true)
        } else {
            lock.didEnterBackground()
            await hub.setActive(false)
        }
    }

    // MARK: Pairing

    func startPairing(link: String? = nil) {
        let model = PairingModel(
            deps: deps, keys: hub.keys, deviceName: deps.defaultDeviceName
        ) { [weak self] result, sentName, rename in
            try self?.paired(result, sentName: sentName, rename: rename)
        }
        pairing = model
        if let link {
            model.submit(link)
        }
    }

    func endPairing() {
        pairing?.cancel()
        pairing = nil
    }

    /// Saves a paired computer. The name it knows this phone by changes in
    /// settings only once a rename there has gone through.
    private func paired(_ result: PairingResult, sentName: String, rename: String?) throws {
        let host = try hub.add(result)
        let id = result.host.hostId
        settings.setDeviceName(sentName, on: id)
        if let rename {
            host.renameWhenConnected(rename) { [weak self] name in
                self?.settings.setDeviceName(name, on: id)
            }
        }
    }

    /// Opens a `girard-pair:` link from the camera app or another app.
    func open(_ url: URL) {
        guard url.scheme == PairingOffer.scheme else { return }
        if let pairing, pairing.isWorking {
            return
        }
        startPairing(link: url.absoluteString)
    }

    /// Renames this phone on `host`.
    func rename(on host: HostModel, to name: String) async throws {
        let name = name.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !name.isEmpty else {
            throw HostConnectionError.rpc(RPCError(code: .invalid, message: "Enter a name."))
        }
        try await host.rename(device: name)
        settings.setDeviceName(name, on: host.id)
    }

    // MARK: Cards

    /// Opens the sheet for a card waiting on `host`.
    func openCard(host: HostModel, sessionId: String, requestId: String, transcript: TranscriptModel? = nil) {
        card = CardModel(
            transcript: transcript ?? TranscriptModel(host: host, sessionId: sessionId), requestId: requestId,
            lock: lock, shared: transcript != nil)
    }
}
