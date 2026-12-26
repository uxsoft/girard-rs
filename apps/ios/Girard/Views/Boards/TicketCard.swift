import GirardKit
import SwiftUI

/// One ticket on the board: what its session is doing, its title, who
/// works on it, its branch and pull request, and what went wrong.
struct TicketCard: View {
    let ticket: TicketSummary
    let badge: TicketBadge?
    let session: SessionSummary?
    let canMove: Bool
    let isMoving: Bool
    /// Its place in Autopilot's queue: "Next in queue".
    var queue: String?
    /// Opens the ticket's session; nil without one.
    let open: (() -> Void)?
    let move: () -> Void

    var body: some View {
        VStack(alignment: .leading, spacing: 8) {
            HStack(spacing: 8) {
                if let badge {
                    TicketBadgeView(badge: badge)
                }
                if let queue {
                    Text(queue)
                        .font(.caption.weight(.medium))
                        .foregroundStyle(Theme.muted)
                }
                Spacer(minLength: 4)
                if let issue = ticket.issue {
                    Text("#\(issue)")
                        .font(.caption)
                        .foregroundStyle(Theme.muted)
                        .accessibilityLabel("Issue \(issue)")
                }
                if isMoving {
                    ProgressView().frame(width: 32, height: 32)
                } else if canMove {
                    Button(action: move) {
                        Image(systemName: "ellipsis")
                            .font(.system(size: 16, weight: .semibold))
                            .foregroundStyle(Theme.muted)
                            .frame(width: 32, height: 32)
                            .contentShape(Rectangle())
                    }
                    .buttonStyle(.plain)
                    .accessibilityLabel("Move ticket")
                }
            }
            .frame(minHeight: 32)
            Text(ticket.title)
                .font(.body.weight(.semibold))
                .foregroundStyle(Theme.foreground)
                .multilineTextAlignment(.leading)
            if let tasks = session?.tasks, session?.status == .working {
                HStack(spacing: 8) {
                    ProgressRing(progress: tasks, size: 16)
                    if let step = tasks.step {
                        Text(step)
                            .font(.footnote.weight(.medium))
                            .foregroundStyle(Theme.foreground)
                            .lineLimit(1)
                    }
                }
            }
            if ticket.stage == .backlog || ticket.stage == .todo, let agent = ticket.agent {
                Label(agent, systemImage: "bolt")
                    .font(.footnote)
                    .foregroundStyle(Theme.muted)
                    .lineLimit(1)
                    .accessibilityLabel("\(agent) works on it")
            } else if let session {
                // Only the age moves with the clock.
                TimelineView(.periodic(from: .now, by: 60)) { context in
                    Text(Self.meta(session, now: context.date))
                        .font(.footnote)
                        .foregroundStyle(Theme.muted)
                        .lineLimit(1)
                }
            }
            if ticket.branch != nil || ticket.pullRequest != nil {
                HStack(spacing: 8) {
                    if let branch = ticket.branch {
                        Label(branch, systemImage: "arrow.triangle.branch")
                            .font(.monoSmall)
                            .lineLimit(1)
                            .truncationMode(.middle)
                    }
                    if let pr = ticket.pullRequest {
                        Text("PR #\(pr)").font(.caption.weight(.medium))
                            .accessibilityLabel("Pull request \(pr)")
                    }
                }
                .foregroundStyle(Theme.muted)
            }
            if let error = ticket.error {
                Label(error, systemImage: "exclamationmark.triangle.fill")
                    .font(.footnote)
                    .foregroundStyle(Theme.danger)
            }
        }
        .padding(.horizontal, 14)
        .padding(.vertical, 12)
        .frame(maxWidth: .infinity, alignment: .leading)
        .cardSurface(waiting: ticket.flagged)
        .contentShape(RoundedRectangle(cornerRadius: 14))
        .onTapGesture { open?() }
        .accessibilityElement(children: .combine)
        .accessibilityActions {
            if canMove && !isMoving {
                Button("Move ticket", action: move)
            }
        }
        .modifier(OpensSession(open: open, hint: session == nil ? "Opens the ticket" : "Opens the session"))
    }

    /// "Claude Code · Opus · 14m".
    static func meta(_ session: SessionSummary, now: Date) -> String {
        var parts = [Format.harness(session.harness)]
        if let model = session.model, !model.isEmpty {
            parts.append(model.capitalized)
        }
        parts.append(Format.age(sinceMs: session.updatedAt, now: now))
        return parts.joined(separator: " · ")
    }
}

/// Makes opening the session, or the ticket, the card's VoiceOver activation.
private struct OpensSession: ViewModifier {
    let open: (() -> Void)?
    let hint: String

    func body(content: Content) -> some View {
        if let open {
            content
                .accessibilityAddTraits(.isButton)
                .accessibilityHint(hint)
                .accessibilityAction(.default, open)
        } else {
            content
        }
    }
}

/// "Needs you" in orange, "Working" in blue, "Error" in red.
struct TicketBadgeView: View {
    let badge: TicketBadge

    var body: some View {
        Text(badge.label)
            .font(.caption.weight(.semibold))
            .foregroundStyle(foreground)
            .padding(.horizontal, 8)
            .frame(height: 22)
            .background(background, in: RoundedRectangle(cornerRadius: 6))
    }

    private var foreground: Color {
        switch badge {
        case .needsYou: Theme.accentText
        case .working: Theme.progressText
        case .error: Theme.danger
        }
    }

    private var background: Color {
        switch badge {
        case .needsYou: Theme.accentSoft
        case .working: Theme.progressSoft
        case .error: Theme.danger.opacity(0.12)
        }
    }
}
