import GirardKit
import SwiftUI

/// The sidebar's status mark: a spinner while working, a ring while it
/// needs you, a dot when idle or failed. Never color alone: each has a label.
struct StatusMark: View {
    enum Kind {
        case needsYou, working, idle, error

        init(_ session: SessionSummary) {
            switch SessionGroup.of(session) {
            case .needsYou: self = .needsYou
            case .working: self = .working
            case .idle: self = session.status == .error ? .error : .idle
            }
        }

        var label: String {
            switch self {
            case .needsYou: "Needs you"
            case .working: "Working"
            case .idle: "Idle"
            case .error: "Failed"
            }
        }
    }

    let kind: Kind
    @ScaledMetric(relativeTo: .body) private var box: CGFloat = 16

    var body: some View {
        Group {
            switch kind {
            case .needsYou:
                Circle().strokeBorder(Theme.accent, lineWidth: 2).frame(width: box * 0.6, height: box * 0.6)
            case .working:
                Spinner(size: box * 0.9)
            case .idle:
                Circle().fill(Theme.faint).frame(width: box * 0.45, height: box * 0.45)
            case .error:
                Circle().fill(Theme.danger).frame(width: box * 0.5, height: box * 0.5)
            }
        }
        .frame(width: box, height: box)
        .accessibilityElement()
        .accessibilityLabel(kind.label)
    }
}

/// An orange arc that turns; still when Reduce Motion is on.
struct Spinner: View {
    var size: CGFloat = 14
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    @State private var turning = false

    var body: some View {
        Circle()
            .trim(from: 0, to: 0.75)
            .stroke(Theme.accent, style: StrokeStyle(lineWidth: 2, lineCap: .round))
            .frame(width: size - 2, height: size - 2)
            .rotationEffect(.degrees(turning ? 360 : 0))
            .frame(width: size, height: size)
            .onAppear {
                guard !reduceMotion else { return }
                withAnimation(.linear(duration: 0.9).repeatForever(autoreverses: false)) {
                    turning = true
                }
            }
            .accessibilityHidden(true)
    }
}

/// How much of a task list is done, as an arc.
struct ProgressRing: View {
    let progress: TaskProgress
    var size: CGFloat = 18

    var body: some View {
        let width = max(2.5, size * 0.13)
        ZStack {
            Circle().stroke(Theme.switchOff, lineWidth: width)
            Circle()
                .trim(from: 0, to: progress.fraction)
                .stroke(Theme.accent, style: StrokeStyle(lineWidth: width, lineCap: .round))
                .rotationEffect(.degrees(-90))
        }
        .padding(width / 2)
        .frame(width: size, height: size)
        .animation(.easeOut(duration: 0.3), value: progress.fraction)
        .accessibilityElement()
        .accessibilityLabel(progress.label)
    }
}

/// A small tinted label: "Permission", "Plan ready".
struct KindBadge: View {
    let text: String

    var body: some View {
        Text(text)
            .font(.caption.weight(.semibold))
            .foregroundStyle(Theme.accentText)
            .padding(.horizontal, 8)
            .padding(.vertical, 3)
            .background(Theme.accentSoft, in: RoundedRectangle(cornerRadius: 6))
    }
}

/// The icon tile at the head of a card.
struct IconTile: View {
    let systemName: String
    var size: CGFloat = 36

    var body: some View {
        Image(systemName: systemName)
            .font(.system(size: size * 0.45, weight: .semibold))
            .foregroundStyle(Theme.accentText)
            .frame(width: size, height: size)
            .background(Theme.accentSoft, in: RoundedRectangle(cornerRadius: size * 0.28))
            .accessibilityHidden(true)
    }
}

/// Uppercase small heading above a group.
struct SectionHeader: View {
    let title: String
    var color: Color = Theme.muted

    var body: some View {
        Text(title)
            .font(.footnote.weight(.semibold))
            .textCase(.uppercase)
            .kerning(0.5)
            .foregroundStyle(color)
            .padding(.horizontal, 4)
            .accessibilityAddTraits(.isHeader)
    }
}

extension View {
    /// A card on a grouped background, ringed in orange while it waits.
    func cardSurface(waiting: Bool = false, radius: CGFloat = 14) -> some View {
        background(Theme.card, in: RoundedRectangle(cornerRadius: radius))
            .overlay {
                RoundedRectangle(cornerRadius: radius)
                    .strokeBorder(waiting ? Theme.ring : .clear, lineWidth: 1)
            }
    }
}

/// The main action: tinted orange, never solid with white text.
struct PrimaryButtonStyle: ButtonStyle {
    @Environment(\.isEnabled) private var isEnabled

    func makeBody(configuration: Configuration) -> some View {
        configuration.label
            .font(.headline)
            .foregroundStyle(Theme.onPrimary)
            .frame(maxWidth: .infinity, minHeight: 50)
            .background(configuration.isPressed ? Theme.primaryPressed : Theme.primary, in: RoundedRectangle(cornerRadius: 12))
            .opacity(isEnabled ? 1 : 0.5)
    }
}

struct SecondaryButtonStyle: ButtonStyle {
    @Environment(\.isEnabled) private var isEnabled

    func makeBody(configuration: Configuration) -> some View {
        configuration.label
            .font(.body)
            .foregroundStyle(Theme.foreground)
            .frame(maxWidth: .infinity, minHeight: 50)
            .background(Theme.secondary.opacity(configuration.isPressed ? 0.7 : 1), in: RoundedRectangle(cornerRadius: 12))
            .opacity(isEnabled ? 1 : 0.5)
    }
}

struct DestructiveTextButtonStyle: ButtonStyle {
    func makeBody(configuration: Configuration) -> some View {
        configuration.label
            .font(.body)
            .foregroundStyle(Theme.danger)
            .frame(maxWidth: .infinity, minHeight: 50)
            .contentShape(Rectangle())
            .opacity(configuration.isPressed ? 0.6 : 1)
    }
}

/// "Jan’s workstation · connected", with a dot.
struct HostStatusLine: View {
    let name: String
    let status: HostStatus

    var body: some View {
        HStack(spacing: 8) {
            Circle().fill(color).frame(width: 8, height: 8)
            Text("\(name) · \(status.label)")
                .font(.footnote)
                .foregroundStyle(Theme.muted)
                .lineLimit(1)
        }
        .accessibilityElement(children: .combine)
    }

    private var color: Color {
        switch status {
        case .connected: Theme.success
        case .offline: Theme.danger
        default: Theme.faint
        }
    }
}

/// A one-line note across the top: offline, view-only.
struct Banner: View {
    let systemName: String
    let text: String
    var tint: Color = Theme.muted

    var body: some View {
        HStack(alignment: .firstTextBaseline, spacing: 8) {
            Image(systemName: systemName).foregroundStyle(tint).accessibilityHidden(true)
            Text(text).font(.footnote).foregroundStyle(Theme.foreground)
            Spacer(minLength: 0)
        }
        .padding(.horizontal, 14)
        .padding(.vertical, 10)
        .cardSurface(radius: 12)
        .accessibilityElement(children: .combine)
    }
}

extension AttentionKind {
    var systemImage: String {
        switch self {
        case .permission: "terminal"
        case .question: "questionmark.bubble"
        case .plan: "list.bullet.clipboard"
        case .elicitation: "doc.text"
        case .mcpRequest: "puzzlepiece.extension"
        case .computerAccess: "cursorarrow.rays"
        case .review: "eye"
        case .error: "exclamationmark.triangle"
        case .finished: "checkmark.circle"
        case .unknown: "circle"
        }
    }
}
