import GirardKit
import SwiftUI

/// One transcript item: messages as prose, tools as compact rows, cards inline.
struct TranscriptRowView: View {
    let row: TranscriptRow
    let transcript: TranscriptModel
    /// Shows the lines the edit at an index changed in these files.
    var showEdit: (UInt32, [String]) -> Void = { _, _ in }

    var body: some View {
        switch row.item {
        case .user(let user):
            UserBubble(user: user)
        case .assistant(let text):
            MarkdownView(text, style: .chat)
        case .thinking(let text):
            ThinkingRow(text: text)
        case .tool(let tool):
            ToolRow(tool: tool, showEdit: edited(tool.files))
        case .permission, .question, .plan, .elicitation, .computerAccess, .mcpRequest:
            InlineCard(item: row.item, transcript: transcript, showEdit: edited(editedFiles))
        case .review(let review):
            ReviewInlineCard(review: review, transcript: transcript)
        case .result(let result):
            ResultRow(result: result)
        case .notice(let level, let text, let actions):
            NoticeRow(ix: row.ix, level: level, text: text, actions: actions, transcript: transcript)
        case .other(let label):
            Text(label).font(.footnote).foregroundStyle(Theme.muted)
        case .unknown:
            EmptyView()
        }
    }

    private var editedFiles: [String] {
        if case .permission(let card) = row.item { return card.files }
        return []
    }

    /// Opens this row's lines; nil when it isn't an edit.
    private func edited(_ files: [String]) -> (() -> Void)? {
        guard !files.isEmpty, transcript.host.hasWork else { return nil }
        return { showEdit(row.ix, files) }
    }
}

struct UserBubble: View {
    let user: RemoteItem.User

    var body: some View {
        VStack(alignment: .trailing, spacing: 3) {
            if let sender = user.sender {
                Text(sender).font(.caption).foregroundStyle(Theme.muted)
            }
            Text(user.text)
                .font(.subheadline)
                .foregroundStyle(Theme.foreground)
                .lineSpacing(3)
                .padding(.horizontal, 13)
                .padding(.vertical, 9)
                .background(Theme.bubble, in: RoundedRectangle(cornerRadius: 16))
            if user.images > 0 {
                Label(user.images == 1 ? "1 image" : "\(user.images) images", systemImage: "photo")
                    .font(.caption)
                    .foregroundStyle(Theme.muted)
            }
        }
        .frame(maxWidth: .infinity, alignment: .trailing)
        .padding(.leading, 48)
        .accessibilityElement(children: .combine)
        .accessibilityLabel("\(user.sender ?? "You"): \(user.text)")
    }
}

/// A notice, with the buttons that act on it, such as Retry on a failed
/// setup.
struct NoticeRow: View {
    let ix: UInt32
    let level: NoticeLevel
    let text: String
    let actions: [ItemAction]
    let transcript: TranscriptModel
    /// The button waiting for a second tap.
    @State private var confirming: ItemAction?
    @State private var failure: String?

    var body: some View {
        VStack(alignment: .leading, spacing: 8) {
            Label(
                text,
                systemImage: level == .error
                    ? "exclamationmark.octagon" : level == .warning ? "exclamationmark.triangle" : "info.circle"
            )
            .font(.footnote)
            .foregroundStyle(level == .error ? Theme.danger : level == .warning ? Theme.warning : Theme.muted)
            if !actions.isEmpty && transcript.canWrite {
                HStack(spacing: 8) {
                    ForEach(actions) { action in
                        Button(action.label) {
                            if action.destructive {
                                confirming = action
                            } else {
                                press(action)
                            }
                        }
                        .buttonStyle(CompactButtonStyle(kind: action.id == actions.first?.id ? .primary : .secondary))
                    }
                }
                .disabled(transcript.pressing.contains(ix))
            }
            if let failure {
                Text(failure).font(.footnote).foregroundStyle(Theme.danger)
            }
        }
        .confirmationDialog(
            confirming.map { "\($0.label)?" } ?? "",
            isPresented: Binding(get: { confirming != nil }, set: { if !$0 { confirming = nil } }),
            titleVisibility: .visible, presenting: confirming
        ) { action in
            Button(action.label, role: .destructive) { press(action) }
            Button("Cancel", role: .cancel) {}
        } message: { _ in
            Text("This can’t be undone.")
        }
        .onChange(of: actions) { failure = nil }
    }

    private func press(_ action: ItemAction) {
        failure = nil
        Task { failure = await transcript.press(action, row: ix) }
    }
}

struct ThinkingRow: View {
    let text: String
    @State private var open = false

    var body: some View {
        DisclosureGroup(isExpanded: $open) {
            Text(text)
                .font(.footnote)
                .foregroundStyle(Theme.muted)
                .frame(maxWidth: .infinity, alignment: .leading)
        } label: {
            Text("Thinking").font(.footnote).foregroundStyle(Theme.muted)
        }
        .tint(Theme.muted)
    }
}

/// A tool call in one line; tap to see its output, an edit's lines, or the
/// file it read.
struct ToolRow: View {
    let tool: RemoteItem.Tool
    var showEdit: (() -> Void)?
    @State private var open = false
    @Environment(\.markdownLinks) private var links

    var body: some View {
        VStack(alignment: .leading, spacing: 6) {
            Button {
                if let show {
                    show()
                } else if tool.output != nil {
                    open.toggle()
                }
            } label: {
                HStack(spacing: 8) {
                    icon.frame(width: 14)
                    Text(tool.name)
                        .font(.footnote.weight(.semibold))
                        .foregroundStyle(Theme.foreground)
                    Text(tool.summary)
                        .font(.monoSmall)
                        .foregroundStyle(Theme.muted)
                        .lineLimit(1)
                        .truncationMode(.middle)
                    Spacer(minLength: 0)
                    if show != nil {
                        Image(systemName: "chevron.right")
                            .font(.caption2.weight(.semibold))
                            .foregroundStyle(Theme.faint)
                            .accessibilityHidden(true)
                    }
                }
                .frame(minHeight: 32)
                .contentShape(Rectangle())
            }
            .buttonStyle(.plain)
            .accessibilityLabel("\(tool.name), \(tool.summary), \(status)")
            .accessibilityHint(hint)
            .contextMenu {
                if show != nil, tool.output != nil {
                    Button(open ? "Hide output" : "Show output", systemImage: "text.alignleft") { open.toggle() }
                }
            }
            if open, let output = tool.output {
                ScrollView(.horizontal, showsIndicators: false) {
                    Text(output + (tool.truncated ? "\n…" : ""))
                        .font(.monoSmall)
                        .foregroundStyle(tool.isError ? Theme.danger : Theme.foreground)
                        .padding(10)
                }
                .frame(maxHeight: 220)
                .background(Theme.code, in: RoundedRectangle(cornerRadius: 8))
            }
        }
    }

    /// What a tap shows instead of the output, unless the tool failed.
    private var show: (() -> Void)? {
        if tool.isError { return nil }
        if let showEdit { return showEdit }
        guard links.opensFiles, let file = tool.file else { return nil }
        return { links.open(.file(FileRef(path: file))) }
    }

    private var hint: String {
        if show != nil { return showEdit != nil ? "Shows the changes" : "Shows the file" }
        return tool.output == nil ? "" : open ? "Hides the output" : "Shows the output"
    }

    private var status: String {
        tool.running ? "running" : tool.isError ? "failed" : "done"
    }

    @ViewBuilder private var icon: some View {
        if tool.running {
            Spinner(size: 12)
        } else if tool.isError {
            Image(systemName: "xmark").font(.caption.weight(.bold)).foregroundStyle(Theme.danger)
        } else {
            Image(systemName: "checkmark").font(.caption.weight(.bold)).foregroundStyle(Theme.success)
        }
    }
}

struct ResultRow: View {
    let result: RemoteItem.Result

    var body: some View {
        HStack(spacing: 6) {
            Image(systemName: result.isError ? "exclamationmark.triangle" : "flag.checkered")
                .accessibilityHidden(true)
            Text(text)
        }
        .font(.footnote)
        .foregroundStyle(result.isError ? Theme.danger : Theme.muted)
        .frame(maxWidth: .infinity, alignment: .leading)
        .accessibilityElement(children: .combine)
    }

    private var text: String {
        var parts = [result.isError ? (result.text ?? "The turn failed") : "Turn finished"]
        if let ms = result.durationMs {
            parts.append(Duration.milliseconds(ms).formatted(.units(allowed: [.hours, .minutes, .seconds], width: .narrow)))
        }
        if let cost = result.costUsd {
            parts.append(cost.formatted(.currency(code: "USD")))
        }
        return parts.joined(separator: " · ")
    }
}

/// A card in the transcript: what it asks and, while pending, how to answer.
struct InlineCard: View {
    let item: RemoteItem
    let transcript: TranscriptModel
    /// Shows the lines an edit changes.
    var showEdit: (() -> Void)?
    @Environment(AppModel.self) private var app

    var body: some View {
        VStack(alignment: .leading, spacing: 10) {
            HStack(spacing: 10) {
                IconTile(systemName: icon, size: 26)
                Text(title).font(.callout.weight(.semibold)).foregroundStyle(Theme.foreground)
                Spacer(minLength: 0)
            }
            detail
            if pending {
                actions
            } else if let decided {
                Text(decided).font(.footnote).foregroundStyle(Theme.muted)
            }
        }
        .padding(12)
        .cardSurface(waiting: pending)
        .overlay {
            if !pending {
                RoundedRectangle(cornerRadius: 14).strokeBorder(Theme.border)
            }
        }
        .accessibilityElement(children: .contain)
        .accessibilityLabel(title)
    }

    private var pending: Bool { item.cardDecision == .pending }

    private var icon: String {
        switch item {
        case .permission(let card): card.files.isEmpty ? "terminal" : "pencil"
        case .question: "questionmark.bubble"
        case .plan: "list.bullet.clipboard"
        case .computerAccess: "cursorarrow.rays"
        case .mcpRequest: "puzzlepiece.extension"
        default: "doc.text"
        }
    }

    private var title: String {
        switch item {
        case .permission(let card): PermissionText.title(card)
        case .question(let card): card.questions.count == 1 ? "A question" : "\(card.questions.count) questions"
        case .plan: "Plan ready"
        case .elicitation(let card): card.title ?? "\(card.server) asks for details"
        case .computerAccess(let card): RequestText.title(card)
        case .mcpRequest(let card): RequestText.title(card)
        default: ""
        }
    }

    @ViewBuilder private var detail: some View {
        switch item {
        case .permission(let card) where showEdit != nil:
            Button {
                if pending {
                    open(card.requestId)
                } else {
                    showEdit?()
                }
            } label: {
                HStack(spacing: 8) {
                    Text(card.files.joined(separator: "\n"))
                        .font(.monoBody)
                        .foregroundStyle(Theme.foreground)
                        .multilineTextAlignment(.leading)
                    Spacer(minLength: 0)
                    Image(systemName: "chevron.right")
                        .font(.caption.weight(.semibold))
                        .foregroundStyle(Theme.muted)
                        .accessibilityHidden(true)
                }
                .padding(.horizontal, 10)
                .padding(.vertical, 8)
                .frame(minHeight: 44)
                .background(Theme.code, in: RoundedRectangle(cornerRadius: 8))
                .contentShape(Rectangle())
            }
            .buttonStyle(.plain)
            .accessibilityHint("Shows the changes")
        case .permission(let card):
            Text(card.summary)
                .font(.monoBody)
                .foregroundStyle(Theme.foreground)
                .padding(.horizontal, 10)
                .padding(.vertical, 8)
                .frame(maxWidth: .infinity, alignment: .leading)
                .background(Theme.code, in: RoundedRectangle(cornerRadius: 8))
        case .question(let card):
            Text(card.questions.first?.question ?? "").font(.subheadline).foregroundStyle(Theme.foreground)
        case .plan(let card):
            Text(PlanText.headline(card.plan)).font(.subheadline).foregroundStyle(Theme.foreground)
        case .elicitation(let card):
            Text(card.message).font(.subheadline).foregroundStyle(Theme.foreground)
        case .computerAccess(let card):
            Text(card.reason).font(.subheadline).foregroundStyle(Theme.foreground)
        case .mcpRequest(let card):
            if !card.target.isEmpty {
                Text(card.target)
                    .font(.monoBody)
                    .foregroundStyle(Theme.foreground)
                    .lineLimit(3)
                    .padding(.horizontal, 10)
                    .padding(.vertical, 8)
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .background(Theme.code, in: RoundedRectangle(cornerRadius: 8))
            }
        default:
            EmptyView()
        }
    }

    @ViewBuilder private var actions: some View {
        switch item {
        case .permission(let card):
            if transcript.canWrite {
                HStack(spacing: 8) {
                    Button("Allow") { answer(card.requestId, .permission(choice: .allow, message: nil)) }
                        .buttonStyle(CompactButtonStyle(kind: .primary))
                    if card.canAlways {
                        Button("Always") { answer(card.requestId, .permission(choice: .allowAlways, message: nil)) }
                            .buttonStyle(CompactButtonStyle(kind: .secondary))
                    }
                    Button("Deny") { open(card.requestId) }
                        .buttonStyle(CompactButtonStyle(kind: .plain))
                        .accessibilityHint("Opens the card, to add a note for the agent")
                }
                .disabled(transcript.answering.contains(card.requestId))
            } else {
                ViewOnlyNote(host: transcript.host.name)
            }
        case .question(let card):
            Button("Answer") { open(card.requestId) }.buttonStyle(CompactButtonStyle(kind: .primary))
        case .plan(let card):
            Button("Review the plan") { open(card.requestId) }.buttonStyle(CompactButtonStyle(kind: .primary))
        case .elicitation(let card):
            Button(card.url == nil ? "Fill in" : "See the request") { open(card.requestId) }
                .buttonStyle(CompactButtonStyle(kind: .primary))
        case .computerAccess(let card):
            // Allowing takes the whole card: what it gives is in the sheet.
            Button("See the request") { open(card.requestId) }.buttonStyle(CompactButtonStyle(kind: .primary))
        case .mcpRequest(let card):
            Button("See the request") { open(card.requestId) }.buttonStyle(CompactButtonStyle(kind: .primary))
        default:
            Text("Answer this on the computer.").font(.footnote).foregroundStyle(Theme.muted)
        }
    }

    private var decided: String? {
        switch item {
        case .permission(let card): Self.label(card.decision)
        case .question(let card):
            card.answers.isEmpty ? Self.label(card.decision) : "Answered: \(card.answers.joined(separator: "; "))"
        case .plan(let card): card.decision == .allowed ? "Approved" : card.decision == .denied ? "Kept planning" : Self.label(card.decision)
        case .elicitation(let card):
            card.decision == .allowed ? "Sent" : card.decision == .denied ? "Declined" : Self.label(card.decision)
        case .computerAccess(let card): Self.label(card.decision)
        case .mcpRequest(let card): RequestText.decided(card)
        default: nil
        }
    }

    nonisolated static func label(_ decision: Decision) -> String {
        switch decision {
        case .allowed: "Allowed"
        case .allowedAlways: "Always allowed"
        case .denied: "Denied"
        case .cancelled: "Cancelled"
        case .pending, .unknown: "Answered"
        }
    }

    private func open(_ requestId: String) {
        app.openCard(host: transcript.host, sessionId: transcript.sessionId, requestId: requestId, transcript: transcript)
    }

    private func answer(_ requestId: String, _ answer: Answer) {
        let card = CardModel(transcript: transcript, requestId: requestId, lock: app.lock, shared: true)
        Task {
            await card.respond(answer)
            if case .failed(let message) = card.outcome {
                app.cardError = message
            }
        }
    }
}

/// A code review in the transcript: how many findings, and while it
/// waits, the button to the checklist.
struct ReviewInlineCard: View {
    let review: RemoteItem.Review
    let transcript: TranscriptModel
    @Environment(AppModel.self) private var app

    var body: some View {
        VStack(alignment: .leading, spacing: 10) {
            HStack(spacing: 10) {
                IconTile(systemName: "eye", size: 26)
                VStack(alignment: .leading, spacing: 1) {
                    Text(ReviewText.title(review)).font(.callout.weight(.semibold)).foregroundStyle(Theme.foreground)
                    Text(ReviewText.subtitle(review)).font(.footnote).foregroundStyle(Theme.muted)
                }
                Spacer(minLength: 0)
            }
            if let first = review.findings.first {
                Text(first.text)
                    .font(.subheadline)
                    .foregroundStyle(Theme.foreground)
                    .lineLimit(2)
            }
            if pending {
                Button(transcript.canWrite ? "Review findings" : "See findings") {
                    app.openCard(
                        host: transcript.host, sessionId: transcript.sessionId, requestId: review.requestId,
                        transcript: transcript)
                }
                .buttonStyle(CompactButtonStyle(kind: .primary))
                .disabled(transcript.answering.contains(review.requestId))
            } else {
                Text(ReviewText.decided(review)).font(.footnote).foregroundStyle(Theme.muted)
            }
        }
        .padding(12)
        .cardSurface(waiting: pending)
        .overlay {
            if !pending {
                RoundedRectangle(cornerRadius: 14).strokeBorder(Theme.border)
            }
        }
        .accessibilityElement(children: .contain)
        .accessibilityLabel(ReviewText.title(review))
    }

    private var pending: Bool { review.decision == .pending }
}

enum ReviewText {
    static func title(_ review: RemoteItem.Review) -> String {
        let count = review.findings.count
        return count == 1 ? "Code review: 1 finding" : "Code review: \(count) findings"
    }

    static func subtitle(_ review: RemoteItem.Review) -> String {
        let checked = review.findings.filter(\.checked).count
        return "From \(review.reviewer) · \(checked) checked"
    }

    static func decided(_ review: RemoteItem.Review) -> String {
        switch review.decision {
        case .allowed, .allowedAlways: "Sent to the agent"
        case .denied, .cancelled: "Dismissed"
        case .pending, .unknown: "Answered"
        }
    }
}

/// The transcript card's buttons: 44 pt tall, in a row.
struct CompactButtonStyle: ButtonStyle {
    enum Kind { case primary, secondary, plain }
    let kind: Kind

    func makeBody(configuration: Configuration) -> some View {
        configuration.label
            .font(kind == .primary ? .subheadline.weight(.semibold) : .subheadline)
            .foregroundStyle(kind == .primary ? Theme.onPrimary : Theme.foreground)
            .frame(maxWidth: .infinity, minHeight: 44)
            .background(background, in: RoundedRectangle(cornerRadius: 10))
            .opacity(configuration.isPressed ? 0.7 : 1)
    }

    private var background: Color {
        switch kind {
        case .primary: Theme.primary
        case .secondary: Theme.secondary
        case .plain: .clear
        }
    }
}

struct ViewOnlyNote: View {
    let host: String

    var body: some View {
        Label("This iPhone can only watch \(host). Answer on the computer.", systemImage: "eye")
            .font(.footnote)
            .foregroundStyle(Theme.muted)
    }
}

enum PermissionText {
    /// "Edit 2 files?" for an edit that says which.
    static func title(_ card: RemoteItem.Permission) -> String {
        switch card.files.count {
        case 0: title(card.toolName)
        case 1: "Edit a file?"
        default: "Edit \(card.files.count) files?"
        }
    }

    static func title(_ tool: String) -> String {
        switch tool {
        case "Bash": "Run a command?"
        case "Edit", "MultiEdit", "Write", "NotebookEdit": "Edit a file?"
        case "WebFetch": "Open a web page?"
        default: "Use \(tool)?"
        }
    }

    static func field(_ tool: String) -> String {
        switch tool {
        case "Bash": "Command"
        case "Edit", "MultiEdit", "Write", "NotebookEdit": "File"
        case "WebFetch": "Page"
        default: "Details"
        }
    }
}

enum PlanText {
    /// The plan's first heading or line.
    static func headline(_ plan: String) -> String {
        for block in MarkdownParser.blocks(plan) {
            switch block {
            case .heading(_, let text), .paragraph(let text): return text.plain
            default: continue
            }
        }
        return "A plan"
    }

    /// The mode Approve starts on: Auto when it's offered, else the
    /// computer's own choice, else its first.
    static func startingMode(_ options: SessionOptions) -> String? {
        let offered = options.approveModes.map(\.id)
        if offered.contains("auto") {
            return "auto"
        }
        return options.approveMode.flatMap { offered.contains($0) ? $0 : nil } ?? offered.first
    }
}
