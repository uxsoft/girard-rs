import GirardKit
import SwiftUI

/// A code review's findings as a checklist: check or uncheck, reword, add
/// your own, then send the checked ones to the agent or dismiss them.
struct ReviewSheet: View {
    let model: CardModel
    let card: RemoteItem.Review
    @State private var draft: ReviewDraft
    @State private var confirmingDismiss = false
    @FocusState private var focused: Int?
    @Environment(\.dismiss) private var dismiss

    init(model: CardModel, card: RemoteItem.Review) {
        self.model = model
        self.card = card
        _draft = State(initialValue: ReviewDraft(findings: card.findings))
    }

    private var editable: Bool { model.host.canWrite }

    var body: some View {
        NavigationStack {
            ScrollView {
                VStack(alignment: .leading, spacing: 8) {
                    Text("Checked findings go to the agent to fix. Tap one to reword it.")
                        .font(.footnote)
                        .foregroundStyle(Theme.muted)
                        .padding(.bottom, 4)
                    ForEach(draft.rows) { row in
                        FindingRow(
                            row: row, editable: editable, focused: $focused,
                            toggle: { draft.toggle(row.id) },
                            text: Binding(get: { row.finding.text }, set: { draft.setText($0, of: row.id) }),
                            remove: row.added ? { draft.remove(row.id) } : nil)
                    }
                    if editable {
                        Button {
                            focused = draft.add()
                        } label: {
                            Label("Add finding", systemImage: "plus")
                                .font(.subheadline.weight(.semibold))
                                .frame(maxWidth: .infinity, minHeight: 44)
                                .overlay(
                                    RoundedRectangle(cornerRadius: 12)
                                        .strokeBorder(Theme.border, style: StrokeStyle(lineWidth: 1, dash: [4])))
                        }
                        .buttonStyle(.plain)
                        .foregroundStyle(Theme.foreground)
                    }
                }
                .padding(.horizontal, 16)
                .padding(.vertical, 14)
            }
            .scrollDismissesKeyboard(.interactively)
            .background(Theme.surface)
            .safeAreaInset(edge: .bottom, spacing: 0) { footer }
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) {
                    Button("Close") { dismiss() }
                }
                ToolbarItem(placement: .principal) {
                    VStack(spacing: 0) {
                        Text("Code review").font(.callout.weight(.semibold))
                        Text("\(card.reviewer) · \(model.transcript.summary?.title ?? "")")
                            .font(.caption)
                            .foregroundStyle(Theme.muted)
                            .lineLimit(1)
                    }
                    .accessibilityElement(children: .combine)
                }
            }
            .onChange(of: card.findings) { old, new in
                // Edited on the computer meanwhile: follow it, unless edited here too.
                if draft == ReviewDraft(findings: old) {
                    draft = ReviewDraft(findings: new)
                }
            }
            .confirmationDialog(
                "Dismiss this review?", isPresented: $confirmingDismiss, titleVisibility: .visible
            ) {
                Button("Dismiss review", role: .destructive) {
                    Task { await model.respond(.review(findings: draft.findings, send: false)) }
                }
            } message: {
                Text("The agent won't be asked to fix anything.")
            }
        }
    }

    private var footer: some View {
        VStack(spacing: 10) {
            CardFailure(model: model)
            if editable {
                HStack(spacing: 8) {
                    Button("Dismiss") { confirmingDismiss = true }
                        .buttonStyle(SecondaryButtonStyle())
                    Button(sendLabel) {
                        Task { await model.respond(.review(findings: draft.findings, send: true)) }
                    }
                    .buttonStyle(PrimaryButtonStyle())
                    .disabled(draft.checkedCount == 0)
                }
                .disabled(!model.canAnswer)
            }
        }
        .padding(.horizontal, 16)
        .padding(.top, 12)
        .padding(.bottom, 8)
        .background(Theme.surface)
        .overlay(alignment: .top) { Divider().overlay(Theme.border) }
    }

    private var sendLabel: String {
        let count = draft.checkedCount
        return count == 1 ? "Send 1 to agent" : "Send \(count) to agent"
    }
}

/// One finding: its check, severity and words.
private struct FindingRow: View {
    let row: ReviewDraft.Row
    let editable: Bool
    var focused: FocusState<Int?>.Binding
    let toggle: () -> Void
    @Binding var text: String
    let remove: (() -> Void)?

    var body: some View {
        HStack(alignment: .top, spacing: 10) {
            Button(action: toggle) {
                Image(systemName: row.finding.checked ? "checkmark.square.fill" : "square")
                    .font(.system(size: 22))
                    .foregroundStyle(row.finding.checked ? Theme.accent : Theme.muted)
                    .frame(width: 44, height: 44)
                    .contentShape(Rectangle())
            }
            .buttonStyle(.plain)
            .disabled(!editable)
            .accessibilityLabel(row.finding.checked ? "Checked" : "Not checked")
            .accessibilityHint("Whether the agent is asked to fix it")
            .padding(.leading, -8)
            VStack(alignment: .leading, spacing: 6) {
                if let severity = row.finding.severity {
                    SeverityBadge(severity: severity)
                }
                if editable {
                    TextField("What should change?", text: $text, axis: .vertical)
                        .font(.subheadline)
                        .foregroundStyle(row.finding.checked ? Theme.foreground : Theme.muted)
                        .focused(focused, equals: row.id)
                } else {
                    Text(row.finding.text)
                        .font(.subheadline)
                        .foregroundStyle(row.finding.checked ? Theme.foreground : Theme.muted)
                }
            }
            .padding(.top, 11)
            Spacer(minLength: 0)
            if let remove {
                Button(action: remove) {
                    Image(systemName: "xmark")
                        .font(.footnote.weight(.semibold))
                        .foregroundStyle(Theme.muted)
                        .frame(width: 44, height: 44)
                        .contentShape(Rectangle())
                }
                .buttonStyle(.plain)
                .accessibilityLabel("Remove finding")
            }
        }
        .padding(.horizontal, 12)
        .padding(.bottom, 8)
        .cardSurface(radius: 12)
    }
}

struct SeverityBadge: View {
    let severity: String

    var body: some View {
        Text(severity.capitalized)
            .font(.caption2.weight(.semibold))
            .foregroundStyle(tint)
            .padding(.horizontal, 7)
            .padding(.vertical, 2)
            .background(tint.opacity(0.14), in: Capsule())
            .accessibilityLabel("\(severity) severity")
    }

    private var tint: Color {
        switch severity.lowercased() {
        case "high", "critical": Theme.danger
        case "medium": Theme.warning
        default: Theme.muted
        }
    }
}
