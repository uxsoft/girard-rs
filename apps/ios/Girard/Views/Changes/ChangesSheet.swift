import GirardKit
import SwiftUI

/// "6 files changed +310 −26", over the composer; opens the changes.
struct ChangesStrip: View {
    let changes: ChangesModel
    let open: () -> Void

    var body: some View {
        if !changes.files.isEmpty {
            Button(action: open) {
                HStack(spacing: 10) {
                    Image(systemName: "doc")
                        .font(.subheadline)
                        .foregroundStyle(Theme.muted)
                    Text(ChangesText.title(changes.files.count))
                        .font(.subheadline.weight(.semibold))
                        .foregroundStyle(Theme.foreground)
                        .lineLimit(1)
                    Spacer(minLength: 4)
                    LineCountsView(counts: changes.counts)
                    Image(systemName: "chevron.up")
                        .font(.caption.weight(.semibold))
                        .foregroundStyle(Theme.muted)
                }
                .padding(.horizontal, 16)
                .frame(minHeight: 46)
                .background(Theme.card, in: RoundedRectangle(cornerRadius: 14))
                .overlay(RoundedRectangle(cornerRadius: 14).strokeBorder(Theme.border))
                .contentShape(RoundedRectangle(cornerRadius: 14))
            }
            .buttonStyle(.plain)
            .padding(.horizontal, 12)
            .padding(.bottom, 8)
            .accessibilityElement(children: .ignore)
            .accessibilityLabel("\(ChangesText.title(changes.files.count)), \(changes.counts.spoken)")
            .accessibilityHint("Shows the changes")
            .accessibilityAddTraits(.isButton)
        }
    }
}

/// What changed in a session, or in one edit, over its chat: a chip per
/// file and the lines of the shown one.
struct ChangesSheet: View {
    @State private var model: DiffModel
    @Environment(\.dismiss) private var dismiss

    init(model: DiffModel) {
        _model = State(initialValue: model)
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            HStack(alignment: .center, spacing: 10) {
                VStack(alignment: .leading, spacing: 1) {
                    Text(ChangesText.title(model.paths.count))
                        .font(.title3.weight(.semibold))
                        .foregroundStyle(Theme.foreground)
                        .accessibilityAddTraits(.isHeader)
                    if let scope = model.scope {
                        Text(scope).font(.footnote).foregroundStyle(Theme.muted).lineLimit(1)
                    }
                }
                Spacer(minLength: 0)
                if !model.files.isEmpty {
                    LineCountsView(counts: model.counts)
                }
                Button {
                    dismiss()
                } label: {
                    Image(systemName: "xmark")
                        .font(.footnote.weight(.bold))
                        .foregroundStyle(Theme.muted)
                        .frame(width: 30, height: 30)
                        .background(Theme.secondary, in: Circle())
                        .frame(width: 44, height: 44)
                }
                .buttonStyle(.plain)
                .accessibilityLabel("Close")
            }
            .padding(.leading, 16)
            .padding(.trailing, 8)
            .padding(.top, 20)
            DiffFileChips(model: model)
                .padding(.vertical, 6)
            Divider().overlay(Theme.border)
            if model.paths.isEmpty {
                ContentUnavailableView("Nothing changed", systemImage: "doc")
            } else {
                ScrollView {
                    DiffPane(model: model).padding(.bottom, 24)
                }
                // Each file starts at its top.
                .id(model.selected)
            }
        }
        .frame(maxHeight: .infinity, alignment: .top)
        .task { await model.load() }
        .onChange(of: model.revision) {
            Task { await model.refresh() }
        }
        .presentationDetents([.fraction(0.9)])
        .presentationDragIndicator(.visible)
        .presentationBackground(Theme.surface)
        .privacyCovered()
    }
}
