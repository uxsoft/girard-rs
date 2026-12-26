import GirardKit
import SwiftUI

/// The sheet for one card: loads it, picks its form, and closes once answered.
struct CardSheet: View {
    let model: CardModel
    @Environment(\.dismiss) private var dismiss

    var body: some View {
        Group {
            switch model.card {
            case .permission(let card) where model.isPending && model.host.hasWork && !card.files.isEmpty:
                EditPermissionSheet(model: model, card: card)
                    .presentationDetents([.large])
            case .permission(let card) where model.isPending:
                PermissionSheet(model: model, card: card)
                    .presentationDetents([.fraction(0.72), .large])
            case .question(let card) where model.isPending:
                QuestionSheet(model: model, card: card)
                    .presentationDetents([.large])
            case .plan(let card) where model.isPending:
                PlanSheet(model: model, card: card)
            case .review(let card) where model.isPending:
                ReviewSheet(model: model, card: card)
                    .presentationDetents([.large])
            case .elicitation(let card) where model.isPending:
                ElicitationSheet(model: model, card: card)
                    .presentationDetents(card.url == nil ? [.large] : [.medium, .large])
            case .computerAccess(let card) where model.isPending:
                ComputerAccessSheet(model: model, card: card)
                    .presentationDetents([.fraction(0.72), .large])
            case .mcpRequest(let card) where model.isPending:
                McpRequestSheet(model: model, card: card)
                    .presentationDetents([.fraction(0.72), .large])
            default:
                if model.isGone {
                    GoneCard(host: model.host.name)
                        .presentationDetents([.medium])
                } else {
                    ProgressView()
                        .frame(maxWidth: .infinity, maxHeight: .infinity)
                        .presentationDetents([.medium])
                }
            }
        }
        .presentationDragIndicator(.visible)
        .presentationBackground(Theme.surface)
        .task { await model.load() }
        .onDisappear {
            let model = model
            Task { await model.close() }
        }
        .onChange(of: model.outcome) { _, outcome in
            if outcome == .answered {
                dismiss()
            }
        }
    }
}

/// The card was answered elsewhere before the phone got to it.
struct GoneCard: View {
    let host: String
    @Environment(\.dismiss) private var dismiss

    var body: some View {
        VStack(spacing: 14) {
            Image(systemName: "checkmark.circle")
                .font(.system(size: 40))
                .foregroundStyle(Theme.success)
                .accessibilityHidden(true)
            Text("Already answered")
                .font(.title3.weight(.semibold))
            Text("This card was answered on \(host), or the agent moved on.")
                .font(.subheadline)
                .foregroundStyle(Theme.muted)
                .multilineTextAlignment(.center)
            Button("Close") { dismiss() }
                .buttonStyle(SecondaryButtonStyle())
        }
        .padding(24)
    }
}

/// The sheet's header: icon tile, title and where it comes from.
struct CardHeader: View {
    let icon: String
    let title: String
    let subtitle: String

    var body: some View {
        HStack(spacing: 12) {
            IconTile(systemName: icon)
            VStack(alignment: .leading, spacing: 1) {
                Text(title)
                    .font(.title3.weight(.semibold))
                    .foregroundStyle(Theme.foreground)
                    .accessibilityAddTraits(.isHeader)
                Text(subtitle)
                    .font(.footnote)
                    .foregroundStyle(Theme.muted)
            }
            Spacer(minLength: 0)
        }
    }
}

/// Where a card comes from: "Fix the login redirect · girard".
@MainActor func cardSubtitle(_ model: CardModel) -> String {
    let session = model.transcript.summary
    var parts = [session?.title ?? "Session"]
    if let project = model.host.project(session?.projectId) {
        parts.append(project.name)
    }
    return parts.joined(separator: " · ")
}

/// A failure line in a sheet.
struct CardFailure: View {
    let model: CardModel

    var body: some View {
        if case .failed(let message) = model.outcome {
            Label(message, systemImage: "exclamationmark.triangle")
                .font(.footnote)
                .foregroundStyle(Theme.danger)
                .frame(maxWidth: .infinity, alignment: .leading)
        } else if !model.host.canWrite {
            ViewOnlyNote(host: model.host.name)
        }
    }
}

struct FieldLabel: View {
    let text: String

    var body: some View {
        Text(text).font(.footnote).foregroundStyle(Theme.muted)
    }
}

/// A text field in the sheets' style.
struct SheetTextField: View {
    let placeholder: String
    @Binding var text: String

    var body: some View {
        TextField(placeholder, text: $text, axis: .vertical)
            .font(.body)
            .lineLimit(1...4)
            .padding(.horizontal, 12)
            .padding(.vertical, 11)
            .frame(minHeight: 44)
            .overlay(RoundedRectangle(cornerRadius: 10).strokeBorder(Theme.border))
    }
}
