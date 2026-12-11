import Foundation
import GirardKit
import Observation

/// This device's choices, kept in the app group's defaults so the
/// Notification Service Extension can read them.
@MainActor @Observable final class SettingsStore {
    private let defaults: UserDefaults

    var requireFaceID: Bool {
        didSet { defaults.set(requireFaceID, forKey: Keys.faceID) }
    }
    var notifyNeedsMe: Bool {
        didSet { defaults.set(notifyNeedsMe, forKey: Keys.needsMe) }
    }
    var notifyFinished: Bool {
        didSet { defaults.set(notifyFinished, forKey: Keys.finished) }
    }
    /// How long Girard may stay in the background before the lock asks again.
    var lockAfter: LockAfter {
        didSet { defaults.set(lockAfter.rawValue, forKey: Keys.lockAfter) }
    }

    /// The board last shown, as "<host id>/<project id>".
    var boardProject: String? {
        didSet { defaults.set(boardProject, forKey: Keys.boardProject) }
    }

    /// What this phone is called on each computer, by host id.
    private(set) var deviceNames: [String: String] {
        didSet { defaults.set(deviceNames, forKey: Keys.deviceNames) }
    }

    func deviceName(on host: HostId) -> String? {
        deviceNames[host.rawValue]
    }

    func setDeviceName(_ name: String?, on host: HostId) {
        deviceNames[host.rawValue] = name
    }

    enum Keys {
        static let deviceNames = "deviceNames"
        static let boardProject = "boardProject"
        static let faceID = "requireFaceID"
        static let needsMe = "notifyNeedsMe"
        static let finished = "notifyFinished"
        static let lockAfter = "lockAfter"
    }

    init(defaults: UserDefaults) {
        self.defaults = defaults
        requireFaceID = defaults.bool(forKey: Keys.faceID)
        // Off until turned on: turning it on is what asks iOS for permission.
        notifyNeedsMe = defaults.bool(forKey: Keys.needsMe)
        notifyFinished = defaults.bool(forKey: Keys.finished)
        if let stored = (defaults.object(forKey: Keys.lockAfter) as? Int).flatMap(LockAfter.init) {
            lockAfter = stored
        } else if defaults.bool(forKey: Keys.faceID) {
            // The lock was on before it had a delay: it locked on leaving,
            // and keeps doing so until changed.
            lockAfter = .immediately
            defaults.set(LockAfter.immediately.rawValue, forKey: Keys.lockAfter)
        } else {
            lockAfter = .fiveMinutes
        }
        boardProject = defaults.string(forKey: Keys.boardProject)
        deviceNames = defaults.dictionary(forKey: Keys.deviceNames) as? [String: String] ?? [:]
    }
}

/// How long the app may be away before it locks again, in seconds.
enum LockAfter: Int, CaseIterable, Identifiable, Sendable {
    case immediately = 0
    case oneMinute = 60
    case fiveMinutes = 300
    case fifteenMinutes = 900

    var id: Int { rawValue }
    var interval: TimeInterval { TimeInterval(rawValue) }

    var label: String {
        switch self {
        case .immediately: "Immediately"
        case .oneMinute: "After 1 minute"
        case .fiveMinutes: "After 5 minutes"
        case .fifteenMinutes: "After 15 minutes"
        }
    }
}
