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
    }

    init(defaults: UserDefaults) {
        self.defaults = defaults
        requireFaceID = defaults.bool(forKey: Keys.faceID)
        notifyNeedsMe = defaults.object(forKey: Keys.needsMe) as? Bool ?? true
        notifyFinished = defaults.bool(forKey: Keys.finished)
        boardProject = defaults.string(forKey: Keys.boardProject)
        deviceNames = defaults.dictionary(forKey: Keys.deviceNames) as? [String: String] ?? [:]
    }
}
