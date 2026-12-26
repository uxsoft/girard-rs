import Foundation
import GirardKit

/// How the app words times, names and codes.
enum Format {
    /// A short age, as the design's rows show it: "now", "2m", "1h",
    /// "Yesterday", "3d", then a date.
    static func age(sinceMs: Int64, now: Date) -> String {
        let seconds = max(0, now.timeIntervalSince1970 - Double(sinceMs) / 1000)
        switch seconds {
        case ..<60: return "now"
        case ..<3600: return "\(Int(seconds / 60))m"
        case ..<86_400: return "\(Int(seconds / 3600))h"
        case ..<172_800: return "Yesterday"
        case ..<604_800: return "\(Int(seconds / 86_400))d"
        default:
            return Date(timeIntervalSince1970: Double(sinceMs) / 1000).formatted(.dateTime.day().month(.abbreviated))
        }
    }

    /// The same age spelled out for VoiceOver.
    static func spokenAge(sinceMs: Int64, now: Date) -> String {
        let date = Date(timeIntervalSince1970: Double(sinceMs) / 1000)
        if now.timeIntervalSince(date) < 60 {
            return "just now"
        }
        return date.formatted(.relative(presentation: .named, unitsStyle: .wide))
    }

    /// Elapsed time as `m:ss`, or `h:mm:ss` past an hour.
    static func elapsed(_ interval: TimeInterval) -> String {
        let total = max(0, Int(interval))
        let (hours, minutes, seconds) = (total / 3600, total / 60 % 60, total % 60)
        if hours > 0 {
            return String(format: "%d:%02d:%02d", hours, minutes, seconds)
        }
        return String(format: "%d:%02d", minutes, seconds)
    }

    /// A device id in groups of four, as Settings shows the key's fingerprint.
    static func fingerprint(_ id: String) -> String {
        var groups: [String] = []
        var rest = Substring(id)
        while !rest.isEmpty {
            groups.append(String(rest.prefix(4)))
            rest = rest.dropFirst(4)
        }
        return groups.joined(separator: " ")
    }

    /// The six digits in two groups of three: "482 913".
    static func code(_ code: String) -> String {
        guard code.count == 6 else { return code }
        return "\(code.prefix(3)) \(code.suffix(3))"
    }

    static func harness(_ harness: String) -> String {
        switch harness {
        case "claude", "claude-code": "Claude Code"
        case "codex": "Codex"
        case "copilot", "copilot-cli": "Copilot CLI"
        default: harness.capitalized
        }
    }

    /// "1st", "2nd", "3rd", "11th".
    static func ordinal(_ number: Int) -> String {
        let suffix =
            switch (number % 100, number % 10) {
            case (11...13, _): "th"
            case (_, 1): "st"
            case (_, 2): "nd"
            case (_, 3): "rd"
            default: "th"
            }
        return "\(number)\(suffix)"
    }

    static func kind(_ kind: SessionKind) -> String {
        switch kind {
        case .chat: "Chat"
        case .ticket: "Ticket"
        case .automation: "Automation"
        case .review: "Review"
        case .unknown: "Session"
        }
    }

    static func attention(_ kind: AttentionKind) -> String {
        switch kind {
        case .permission: "Permission"
        case .question: "Question"
        case .plan: "Plan ready"
        case .elicitation: "Form"
        case .mcpRequest: "MCP request"
        case .computerAccess: "Computer access"
        case .review: "Review"
        case .error: "Error"
        case .finished: "Finished"
        case .unknown: "Waiting"
        }
    }

    static func role(_ role: Role) -> String {
        role.effective == .full ? "Full control" : "Only watch"
    }

    static func platform(_ platform: String?) -> String {
        switch platform {
        case "macos": "macOS"
        case "linux": "Linux"
        case "windows": "Windows"
        case let other?: other
        case nil: "Computer"
        }
    }

    static func time(_ date: Date) -> String {
        date.formatted(date: .omitted, time: .shortened)
    }
}

extension Date {
    init(unixMs: Int64) {
        self.init(timeIntervalSince1970: Double(unixMs) / 1000)
    }
}
