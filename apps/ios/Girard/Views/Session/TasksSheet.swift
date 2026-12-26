import GirardKit
import SwiftUI

/// The ring beside ⋯ in a session's title bar: "3/7".
struct TasksButton: View {
    let progress: TaskProgress
    let open: () -> Void

    var body: some View {
        Button(action: open) {
            HStack(spacing: 6) {
                ProgressRing(progress: progress, size: 18)
                Text("\(progress.done)/\(progress.total)")
                    .font(.subheadline.weight(.semibold).monospacedDigit())
                    .foregroundStyle(Theme.foreground)
                    .fixedSize()
            }
            .padding(.horizontal, 10)
            .frame(height: 34)
            .background(Theme.secondary, in: Capsule())
            .frame(minHeight: 44)
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .accessibilityElement(children: .ignore)
        .accessibilityLabel("Tasks: \(progress.label)")
        .accessibilityHint("Shows the task list")
        .accessibilityAddTraits(.isButton)
    }
}

/// The agent's task list, with how long it has been at it.
struct TasksSheet: View {
    @State private var model: TasksModel

    init(model: TasksModel) {
        _model = State(initialValue: model)
    }

    var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 18) {
                HStack(spacing: 14) {
                    ProgressRing(progress: progress, size: 44)
                    VStack(alignment: .leading, spacing: 1) {
                        Text(progress.label)
                            .font(.title3.weight(.semibold))
                            .foregroundStyle(Theme.foreground)
                            .accessibilityAddTraits(.isHeader)
                        status
                    }
                }
                if let tasks = model.tasks {
                    VStack(alignment: .leading, spacing: 0) {
                        ForEach(Array(tasks.enumerated()), id: \.offset) { _, task in
                            TaskRow(task: task, working: model.isWorking)
                        }
                    }
                } else if let failure = model.failure {
                    Label(failure, systemImage: "exclamationmark.triangle")
                        .font(.footnote)
                        .foregroundStyle(Theme.danger)
                } else {
                    ProgressView().frame(maxWidth: .infinity)
                }
            }
            .frame(maxWidth: .infinity, alignment: .leading)
            .padding(.horizontal, 20)
            .padding(.top, 26)
            .padding(.bottom, 20)
        }
        // The counts change with the list.
        .task(id: model.summary?.tasks) { await model.load() }
        .presentationDetents([.medium, .large])
        .presentationDragIndicator(.visible)
        .presentationBackground(Theme.surface)
        .privacyCovered()
    }

    private var progress: TaskProgress {
        if let progress = model.summary?.tasks { return progress }
        let tasks = model.tasks ?? []
        return TaskProgress(done: UInt32(tasks.filter { $0.status == .completed }.count), total: UInt32(tasks.count))
    }

    @ViewBuilder private var status: some View {
        if model.isWorking, let since = model.host.workingSince[model.sessionId] {
            TimelineView(.periodic(from: .now, by: 1)) { context in
                Text("Working for \(Format.elapsed(context.date.timeIntervalSince(since)))")
                    .font(.footnote.monospacedDigit())
                    .foregroundStyle(Theme.muted)
            }
        } else if let session = model.summary {
            Text(StatusMark.Kind(session).label)
                .font(.footnote)
                .foregroundStyle(Theme.muted)
        }
    }
}

private struct TaskRow: View {
    let task: AgentTask
    let working: Bool

    var body: some View {
        HStack(alignment: .firstTextBaseline, spacing: 12) {
            mark
                .frame(width: 20, height: 20)
                .alignmentGuide(.firstTextBaseline) { $0[VerticalAlignment.center] + 5 }
            Text(task.text)
                .font(current ? .subheadline.weight(.semibold) : .subheadline)
                .foregroundStyle(current ? Theme.foreground : Theme.muted)
        }
        .padding(.vertical, 10)
        .accessibilityElement(children: .ignore)
        .accessibilityLabel("\(task.text), \(state)")
    }

    private var current: Bool { task.status == .inProgress }

    private var state: String {
        switch task.status {
        case .completed: "done"
        case .inProgress: "in progress"
        case .pending, .unknown: "to do"
        }
    }

    @ViewBuilder private var mark: some View {
        switch task.status {
        case .completed:
            Image(systemName: "checkmark")
                .font(.system(size: 10, weight: .bold))
                .foregroundStyle(Theme.success)
                .frame(width: 20, height: 20)
                .background(Theme.diffAdded, in: Circle())
        case .inProgress where working:
            Spinner(size: 18)
        case .inProgress:
            Circle().strokeBorder(Theme.accent, lineWidth: 2).frame(width: 18, height: 18)
        case .pending, .unknown:
            Circle().strokeBorder(Theme.faint, lineWidth: 1).frame(width: 18, height: 18)
        }
    }
}
