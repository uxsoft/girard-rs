import Foundation
import GirardKit

/// The sidebar's groups, in its order.
enum SessionGroup: String, CaseIterable, Identifiable, Sendable {
    case needsYou = "Needs you"
    case working = "Working"
    case idle = "Idle"

    var id: String { rawValue }

    static func of(_ session: SessionSummary) -> SessionGroup {
        if session.status == .needsInput || (session.attention.map { $0 != .finished } ?? false) {
            return .needsYou
        }
        return session.status == .working ? .working : .idle
    }

    /// One group's sessions.
    struct Section: Identifiable {
        let group: SessionGroup
        let sessions: [SessionSummary]
        var id: SessionGroup { group }
    }

    /// `sessions` grouped, newest first within each group; empty groups left out.
    static func group(_ sessions: [SessionSummary], matching query: String = "") -> [Section] {
        let query = query.trimmingCharacters(in: .whitespaces)
        let matching =
            query.isEmpty
            ? sessions
            : sessions.filter { session in
                [session.title, Format.kind(session.kind), Format.harness(session.harness)]
                    .contains { $0.localizedCaseInsensitiveContains(query) }
            }
        return allCases.compactMap { group in
            let members = matching.filter { of($0) == group }.sorted { $0.updatedAt > $1.updatedAt }
            return members.isEmpty ? nil : Section(group: group, sessions: members)
        }
    }

    /// The row's second line: "Ticket · Claude Code", or why it waits.
    static func meta(_ session: SessionSummary) -> String {
        var parts = [Format.kind(session.kind)]
        if let attention = session.attention, attention != .finished {
            parts.append(Format.attention(attention).lowercased())
        } else if session.status == .error {
            parts.append("failed")
        }
        parts.append(Format.harness(session.harness))
        return parts.joined(separator: " · ")
    }
}
