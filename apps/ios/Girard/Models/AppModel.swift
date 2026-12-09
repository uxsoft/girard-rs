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
        ) { [weak self] result, name, rename in
            self?.paired(result, name: name, rename: rename)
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

    private func paired(_ result: PairingResult, name: String, rename: String?) {
        do {
            let host = try hub.add(result)
            settings.setDeviceName(name, on: result.host.hostId)
            if let rename {
                host.renameWhenConnected(rename)
            }
        } catch {
            pairing?.cancel()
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
        guard !name.isEmpty else { return }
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
