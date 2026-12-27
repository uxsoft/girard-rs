import GirardKit
import SwiftUI

/// Words for Autopilot's steps.
enum AutopilotText {
    /// The step while it runs: "Implementing".
    static func doing(_ step: AutopilotStep) -> String {
        switch step {
        case .plan: "Planning"
        case .implement: "Implementing"
        case .review: "Reviewing"
        case .fix: "Fixing findings"
        case .merge: "Merging"
        case .unknown: "Working"
        }
    }

    static func done(_ step: AutopilotStep) -> String {
        switch step {
        case .plan: "Plan approved"
        case .implement: "Implemented"
        case .review: "Reviewed"
        case .fix: "Findings fixed"
        case .merge: "Merged"
        case .unknown: "Done"
        }
    }

    static func ahead(_ step: AutopilotStep) -> String {
        switch step {
        case .plan: "Plan"
        case .implement: "Implement"
        case .review: "Code review"
        case .fix: "Fix findings"
        case .merge: "Merge"
        case .unknown: "Next step"
        }
    }

    /// The pill's words.
    static func pill(_ board: Board) -> String {
        guard board.autopilot else { return "Manual" }
        return board.current.map { doing($0.step) } ?? "Autopilot"
    }
}

/// One of the ticket's steps as the sheet lists it.
struct AutopilotStepRow: Identifiable, Equatable {
    enum State: Equatable { case done, current, ahead }

    let step: AutopilotStep
    let state: State
    /// When a done step ended, or the current one began.
    let at: Date?

    var id: AutopilotStep { step }

    static func rows(_ ticket: AutopilotTicket) -> [AutopilotStepRow] {
        let all = AutopilotStep.all
        guard let current = all.firstIndex(of: ticket.step) else { return [] }
        return all.enumerated().map { index, step in
            let state: State = index < current ? .done : index == current ? .current : .ahead
            let at: Int64? =
                switch state {
                case .done:
                    // It ended when a later one began.
                    ticket.reached.first { reached in (all.firstIndex(of: reached.step) ?? -1) > index }?.at
                case .current: ticket.reached.last { $0.step == step }?.at
                case .ahead: nil
                }
            return AutopilotStepRow(step: step, state: state, at: at.map { Date(unixMs: $0) })
        }
    }
}

/// "Manual", or the step Autopilot is on, by the project's name.
struct AutopilotPill: View {
    let board: Board
    let open: () -> Void

    var body: some View {
        let waiting = board.current?.waiting == true
        Button(action: open) {
            HStack(spacing: 7) {
                if board.autopilot, board.current != nil {
                    if waiting {
                        Circle().strokeBorder(Theme.accent, lineWidth: 2).frame(width: 10, height: 10)
                    } else {
                        Spinner(size: 13)
                    }
                }
                Text(AutopilotText.pill(board))
                    .font(.subheadline.weight(.semibold))
                    .foregroundStyle(board.autopilot ? Theme.accentText : Theme.foreground)
                    .lineLimit(1)
            }
            .padding(.horizontal, 12)
            .frame(height: 34)
            .background(board.autopilot ? Theme.accentSoft : Theme.secondary, in: Capsule())
            .overlay { Capsule().strokeBorder(waiting ? Theme.ring : .clear, lineWidth: 1) }
            .frame(minHeight: 44)
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .fixedSize()
        .accessibilityElement(children: .ignore)
        .accessibilityLabel(label)
        .accessibilityHint("Shows what Autopilot does")
        .accessibilityAddTraits(.isButton)
    }

    private var label: String {
        guard board.autopilot else { return "Autopilot is off" }
        guard let current = board.current else { return "Autopilot is on" }
        let what = "Autopilot: \(AutopilotText.doing(current.step)), \(current.title)"
        return current.waiting ? what + ", needs you" : what
    }
}

/// The Manual | Autopilot switch, the ticket's steps and what comes next.
struct AutopilotSheet: View {
    let model: BoardModel
    /// Opens a ticket's session, or its details.
    let open: (TicketSummary) -> Void
    @State private var failure: String?

    var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 16) {
                HStack(spacing: 12) {
                    Text("Autopilot")
                        .font(.title2.weight(.bold))
                        .foregroundStyle(Theme.foreground)
                        .accessibilityAddTraits(.isHeader)
                    Spacer(minLength: 0)
                    if model.host.canWrite {
                        Picker("Autopilot", selection: on) {
                            Text("Manual").tag(false)
                            Text("Autopilot").tag(true)
                        }
                        .pickerStyle(.segmented)
                        .frame(maxWidth: 200)
                        .disabled(model.switching || !model.host.status.isConnected)
                    } else {
                        Text(board.autopilot ? "On" : "Off").font(.subheadline).foregroundStyle(Theme.muted)
                    }
                }
                if let failure {
                    Label(failure, systemImage: "exclamationmark.triangle")
                        .font(.footnote)
                        .foregroundStyle(Theme.danger)
                }
                if let paused = board.paused, !board.autopilot {
                    Banner(systemName: "pause.circle", text: "Autopilot paused: \(paused)", tint: Theme.warning)
                        .overlay(RoundedRectangle(cornerRadius: 12).strokeBorder(Theme.border))
                }
                if let current = board.current {
                    steps(current)
                } else {
                    Text(idle).font(.subheadline).foregroundStyle(Theme.muted)
                }
                if !model.queue.isEmpty {
                    next
                }
            }
            .frame(maxWidth: .infinity, alignment: .leading)
            .padding(.horizontal, 16)
            .padding(.top, 26)
            .padding(.bottom, 20)
        }
        .presentationDetents([.fraction(0.82), .large])
        .presentationDragIndicator(.visible)
        .presentationBackground(Theme.surface)
        .privacyCovered()
    }

    private var board: Board { model.autopilot ?? Board() }

    private var on: Binding<Bool> {
        Binding(
            get: { board.autopilot },
            set: { on in
                failure = nil
                Task { failure = await model.setAutopilot(on) }
            })
    }

    private var idle: String {
        if !board.autopilot {
            return "Autopilot takes the ticket at the top of To Do through planning, implementation, review and merge, then starts the next."
        }
        return model.queue.isEmpty ? "Nothing to do. Add a ticket to To Do to start it." : "Starting the next ticket."
    }

    private func steps(_ current: AutopilotTicket) -> some View {
        Button {
            if let ticket = model.tickets.first(where: { $0.id == current.ticketId }) {
                open(ticket)
            }
        } label: {
            VStack(alignment: .leading, spacing: 0) {
                HStack(spacing: 8) {
                    Text(current.title)
                        .font(.callout.weight(.semibold))
                        .foregroundStyle(Theme.foreground)
                        .multilineTextAlignment(.leading)
                    Spacer(minLength: 0)
                    if current.waiting {
                        KindBadge(text: "Needs you")
                    }
                    Image(systemName: "chevron.right")
                        .font(.caption.weight(.semibold))
                        .foregroundStyle(Theme.faint)
                        .accessibilityHidden(true)
                }
                .padding(.bottom, 6)
                TimelineView(.periodic(from: .now, by: 30)) { context in
                    VStack(alignment: .leading, spacing: 0) {
                        ForEach(AutopilotStepRow.rows(current)) { row in
                            StepLine(row: row, waiting: current.waiting, now: context.date)
                        }
                    }
                }
            }
            .padding(14)
            .overlay(RoundedRectangle(cornerRadius: 14).strokeBorder(current.waiting ? Theme.ring : Theme.border))
            .contentShape(RoundedRectangle(cornerRadius: 14))
        }
        .buttonStyle(.plain)
        .accessibilityElement(children: .combine)
        .accessibilityHint("Opens the ticket")
        .accessibilityAddTraits(.isButton)
    }

    private var next: some View {
        VStack(alignment: .leading, spacing: 0) {
            Text(board.autopilot ? "Next" : "In To Do")
                .font(.footnote.weight(.semibold))
                .foregroundStyle(Theme.muted)
                .accessibilityAddTraits(.isHeader)
            ForEach(model.queue, id: \.id) { ticket in
                Button {
                    open(ticket)
                } label: {
                    Text(ticket.title)
                        .font(.subheadline)
                        .foregroundStyle(Theme.foreground)
                        .multilineTextAlignment(.leading)
                        .frame(maxWidth: .infinity, minHeight: 44, alignment: .leading)
                        .contentShape(Rectangle())
                }
                .buttonStyle(.plain)
            }
        }
    }
}

private struct StepLine: View {
    let row: AutopilotStepRow
    let waiting: Bool
    let now: Date

    var body: some View {
        HStack(spacing: 12) {
            mark.frame(width: 22, height: 22).accessibilityHidden(true)
            Text(name)
                .font(row.state == .current ? .subheadline.weight(.semibold) : .subheadline)
                .foregroundStyle(row.state == .ahead ? Theme.muted : Theme.foreground)
            Spacer(minLength: 0)
            if let time {
                Text(time).font(.footnote).foregroundStyle(Theme.muted)
            }
        }
        .frame(minHeight: 40)
    }

    private var name: String {
        switch row.state {
        case .done: AutopilotText.done(row.step)
        case .current: AutopilotText.doing(row.step)
        case .ahead: AutopilotText.ahead(row.step)
        }
    }

    private var time: String? {
        guard let at = row.at else { return nil }
        if row.state == .done { return Format.time(at) }
        let minutes = max(0, Int(now.timeIntervalSince(at) / 60))
        return minutes < 1 ? "just started" : minutes < 60 ? "\(minutes) min" : "\(minutes / 60) h \(minutes % 60) min"
    }

    @ViewBuilder private var mark: some View {
        switch row.state {
        case .done:
            Image(systemName: "checkmark")
                .font(.system(size: 11, weight: .bold))
                .foregroundStyle(Theme.onAccent)
                .frame(width: 22, height: 22)
                .background(Theme.accent, in: Circle())
        case .current where waiting:
            Circle().strokeBorder(Theme.accent, lineWidth: 2).frame(width: 18, height: 18)
        case .current:
            Spinner(size: 19)
        case .ahead:
            Circle().strokeBorder(Theme.faint, lineWidth: 1).frame(width: 20, height: 20)
        }
    }
}
