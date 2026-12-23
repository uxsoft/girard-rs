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
    let push: PushRegistration
    var tab: AppTab = .needsYou
    /// The Needs you tab's stack, so a notification can open a session there.
    var needsYouPath: [SessionRef] = []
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
        push = PushRegistration(settings: settings, hub: hub, platform: deps.push, defaults: defaults)
    }

    /// No computer yet: the app is the pairing screen.
    var needsPairing: Bool { hub.hosts.isEmpty }

    /// Follows the scene: connected in the foreground, disconnected (and
    /// locked, when the lock is on and it was away long enough) in the
    /// background.
    func setForeground(_ foreground: Bool) async {
        if foreground {
            lock.willEnterForeground()
            await push.refreshAuthorization()
            await hub.setActive(true)
        } else {
            lock.didEnterBackground()
            await hub.setActive(false)
        }
    }

    /// Turns the Face ID lock on or off, and with it whether a permission
    /// is answered from its notification without opening Girard.
    func setLockEnabled(_ on: Bool) async {
        await lock.setEnabled(on)
        await deps.push.setCategories(lockOn: lock.isEnabled)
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

    // MARK: Notifications

    /// A tap on a notification: the session in Needs you, with its card's
    /// sheet over it when the phone answers that kind with one. While
    /// locked both wait under the lock.
    func openPush(_ route: PushRoute) {
        guard let host = showSession(route) else { return }
        if let requestId = route.requestId, AttentionItem.answersWithSheet(route.kind) {
            openCard(host: host, sessionId: route.sessionId, requestId: requestId)
        }
    }

    /// Shows a notification's session in Needs you, with nothing over it.
    private func showSession(_ route: PushRoute) -> HostModel? {
        guard let host = hub.host(route.hostId) else { return nil }
        tab = .needsYou
        needsYouPath = [route.ref]
        card = nil
        return host
    }

    /// A notification's action or tap. The action's identifier says how it
    /// was registered: Allow and Deny that opened Girard ask for Face ID
    /// here; ones that didn't answer in the background, unless the lock was
    /// turned on since, which needs Girard opened. Says why an answer
    /// didn't go through, if it didn't.
    func act(on route: PushRoute, action: String) async -> String? {
        guard let action = NotificationCategory.choice(action), route.requestId != nil else {
            openPush(route)
            return nil
        }
        if action.inApp {
            await answerFromPush(route, choice: action.choice)
            return nil
        }
        if lock.isEnabled {
            return "Face ID is on for Girard: open it to answer."
        }
        return await respondFromNotification(route, choice: action.choice)
    }

    /// How long an answer from a notification waits for its computer.
    static let answerTimeout: Duration = .seconds(15)

    /// Allow or Deny on a notification while the lock is on: Girard opened
    /// for it, shows the session, and answers once the owner is checked.
    func answerFromPush(_ route: PushRoute, choice: PermissionChoice) async {
        guard let requestId = route.requestId, let host = showSession(route) else { return }
        if lock.isLocked {
            // Unlocking is the owner check; don't ask twice. The lock screen
            // may have started asking already: this waits for that.
            await lock.unlock()
            guard !lock.isLocked else { return }
        } else {
            guard await lock.authorize("Answer on \(host.name)") else { return }
        }
        // Girard may only now be connecting.
        guard await host.connected(within: Self.answerTimeout) else {
            cardError = "\(host.name) can’t be reached, so the answer wasn’t sent."
            return
        }
        do {
            _ = try await host.request(
                .cardRespond(sessionId: route.sessionId, requestId: requestId, answer: .permission(choice: choice, message: nil)))
        } catch {
            cardError = Self.answerError(error, host: host.name)
        }
    }

    /// Allow or Deny on a notification while the lock is off, run in the
    /// background: through the open connection if there is one, else a
    /// short one of its own. Says why it didn't go through, if it didn't.
    func respondFromNotification(_ route: PushRoute, choice: PermissionChoice) async -> String? {
        guard let requestId = route.requestId, let keys = hub.keys,
            let paired = try? deps.keychain.host(route.hostId)
        else { return "This iPhone is no longer paired with that computer." }
        let call = Call.cardRespond(
            sessionId: route.sessionId, requestId: requestId, answer: .permission(choice: choice, message: nil))
        do {
            if let host = hub.host(route.hostId), host.status.isConnected {
                _ = try await host.request(call)
            } else {
                let connection = deps.makeConnection(paired, keys, deps.client)
                do {
                    try await connection.start()
                    _ = try await connection.request(call)
                    await connection.close()
                } catch {
                    await connection.close()
                    throw error
                }
            }
            return nil
        } catch {
            return Self.answerError(error, host: paired.name)
        }
    }

    static func answerError(_ error: any Error, host: String) -> String {
        if case HostConnectionError.rpc(let rpc) = error, rpc.code == .conflict {
            return CardModel.conflict(rpc, host: host)
        }
        return TranscriptModel.message(error, host: host)
    }
}
