import Foundation
import GirardKit
import Observation

/// Why pairing stopped.
enum PairingFailure: Equatable, Sendable {
    case invalidLink
    case insecureRelay
    case expired
    case declined
    case unreachable
    case wrongHost
    case closed
    /// Paired, but this phone couldn't keep the computer in its keychain.
    case notSaved

    var title: String {
        switch self {
        case .invalidLink: "That isn’t a pairing code"
        case .insecureRelay: "This relay isn’t secure"
        case .expired: "The code has expired"
        case .declined: "The computer declined"
        case .unreachable: "Can’t reach the relay"
        case .wrongHost: "This code belongs to another pairing"
        case .closed: "The computer stopped pairing"
        case .notSaved: "This iPhone couldn’t save the computer"
        }
    }

    var message: String {
        switch self {
        case .invalidLink:
            "Scan the QR code in Girard’s Settings › Remote access, or paste the link shown under it."
        case .insecureRelay:
            "Pairing codes must use a wss:// relay, so nobody on the way can see who pairs with whom."
        case .expired:
            "Codes last five minutes. Show a new one on your computer and scan it again."
        case .declined:
            "Someone at the computer said no. Ask them to allow this iPhone, then scan a new code."
        case .unreachable:
            "Check this iPhone’s connection and that the computer is awake with Girard open."
        case .wrongHost:
            "The computer didn’t recognise this code. It may have shown a new one; scan the latest."
        case .closed:
            "The computer closed the pairing before answering. Try again from the start."
        case .notSaved:
            "The keychain refused it. Unlock this iPhone and pair again; remove the old entry on the computer first."
        }
    }

    /// Reads a parse or pairing error; `sawCode` tells a lapsed approval
    /// from a computer that never answered.
    static func from(_ error: any Error, sawCode: Bool) -> PairingFailure {
        switch error {
        case ProtocolError.expired:
            return .expired
        case ProtocolError.malformed("relay"):
            return .insecureRelay
        case ProtocolError.malformed:
            return .invalidLink
        case HostConnectionError.rejected:
            return .declined
        case HostConnectionError.timeout:
            return sawCode ? .expired : .unreachable
        case HostConnectionError.disconnected:
            // A wrong secret makes the host drop the handshake.
            return sawCode ? .closed : .wrongHost
        case HostConnectionError.unexpected, ProtocolError.decrypt, ProtocolError.noise:
            return .wrongHost
        case HostConnectionError.incompatible:
            return .closed
        default:
            // Relay refusals, URL errors, timeouts dialling.
            return .unreachable
        }
    }
}

/// Pairing with a computer: from a scanned or pasted link to the six
/// digits, while the desktop's user approves, to the saved host.
@MainActor @Observable final class PairingModel {
    enum Step: Equatable {
        case scanning
        case connecting
        case confirm(code: String)
        case paired(hostName: String)
        case failed(PairingFailure)
    }

    private(set) var step: Step = .scanning
    /// This phone's name on the computer. Editable until paired; a change
    /// after `pair` was sent is applied with `device.rename`.
    var deviceName: String
    private let deps: Dependencies
    private let keys: DeviceKeys?
    /// Keeps the new computer: `sentName` is what it knows this phone by,
    /// `rename` a newer name to give it once connected. Throws when it
    /// can't be saved.
    private let onPaired: @MainActor (PairingResult, _ sentName: String, _ rename: String?) throws -> Void
    private var task: Task<Void, Never>?
    private var sentName = ""
    /// Bumped by every attempt, so a cancelled one can't report.
    private var attempt = 0

    init(
        deps: Dependencies, keys: DeviceKeys?, deviceName: String,
        onPaired: @escaping @MainActor (PairingResult, String, String?) throws -> Void
    ) {
        self.deps = deps
        self.keys = keys
        self.deviceName = deviceName
        self.onPaired = onPaired
    }

    var isWorking: Bool {
        switch step {
        case .connecting, .confirm: true
        default: false
        }
    }

    /// Starts pairing with a scanned or pasted link.
    func submit(_ link: String) {
        guard !isWorking, let keys else { return }
        let link = link.trimmingCharacters(in: .whitespacesAndNewlines)
        let offer: PairingOffer
        do {
            offer = try PairingOffer.parse(link, now: Int64(deps.now().timeIntervalSince1970))
        } catch {
            step = .failed(PairingFailure.from(error, sawCode: false))
            return
        }
        let name = deviceName.trimmingCharacters(in: .whitespacesAndNewlines)
        sentName = name.isEmpty ? deps.defaultDeviceName : name
        step = .connecting
        attempt += 1
        let attempt = attempt
        let deps = deps
        let client = deps.client
        let sentName = sentName
        task = Task {
            do {
                let result = try await deps.pair(offer, keys, sentName, client) { code in
                    await self.show(code: code, attempt: attempt)
                }
                finish(result, attempt: attempt)
            } catch {
                fail(error, attempt: attempt)
            }
        }
    }

    private func show(code: String, attempt: Int) {
        guard isWorking, attempt == self.attempt else { return }
        step = .confirm(code: code)
    }

    private func finish(_ result: PairingResult, attempt: Int) {
        guard isWorking, attempt == self.attempt else { return }
        let name = deviceName.trimmingCharacters(in: .whitespacesAndNewlines)
        let rename = !name.isEmpty && name != sentName ? name : nil
        do {
            try onPaired(result, sentName, rename)
            step = .paired(hostName: result.host.name)
        } catch {
            step = .failed(.notSaved)
        }
    }

    private func fail(_ error: any Error, attempt: Int) {
        guard isWorking, attempt == self.attempt else { return }
        var sawCode = false
        if case .confirm = step {
            sawCode = true
        }
        step = .failed(PairingFailure.from(error, sawCode: sawCode))
    }

    func cancel() {
        attempt += 1
        task?.cancel()
        task = nil
        step = .scanning
    }

    /// Shows `step` as it is, for previews and screenshots.
    func show(_ step: Step) {
        attempt += 1
        self.step = step
    }

    /// Back to scanning after a failure.
    func retry() {
        cancel()
    }
}
