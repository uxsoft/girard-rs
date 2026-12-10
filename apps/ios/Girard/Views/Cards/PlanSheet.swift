import GirardKit
import SwiftUI

/// The plan in full, then Approve (in a chosen mode) or Keep planning.
struct PlanSheet: View {
    let model: CardModel
    let card: RemoteItem.Plan
    @State private var mode: PlanMode = .acceptEdits
    @State private var askingFeedback = false
    @State private var feedback = ""
    @Environment(\.dismiss) private var dismiss

    var body: some View {
        NavigationStack {
            ScrollView {
                MarkdownView(card.plan)
                    .padding(.horizontal, 20)
                    .padding(.vertical, 18)
            }
            .background(Theme.surface)
            .safeAreaInset(edge: .bottom, spacing: 0) {
                footer
            }
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) {
                    Button("Close") { dismiss() }
                }
                ToolbarItem(placement: .principal) {
                    VStack(spacing: 0) {
                        Text("Plan").font(.callout.weight(.semibold))
                        Text(model.transcript.summary?.title ?? "")
                            .font(.caption)
                            .foregroundStyle(Theme.muted)
                            .lineLimit(1)
                    }
                    .accessibilityElement(children: .combine)
                }
            }
            .alert("Keep planning", isPresented: $askingFeedback) {
                TextField("What should change?", text: $feedback)
                Button("Send") {
                    let text = feedback.trimmingCharacters(in: .whitespacesAndNewlines)
                    Task { await model.respond(.plan(approve: false, mode: nil, feedback: text.isEmpty ? nil : text)) }
                }
                Button("Cancel", role: .cancel) {}
            } message: {
                Text("Tell the agent what to change; it keeps planning.")
            }
        }
    }

    private var footer: some View {
        VStack(spacing: 10) {
            CardFailure(model: model)
            if model.host.canWrite {
                Picker("Continue in", selection: $mode) {
                    ForEach(PlanMode.allCases) { mode in
                        Text(mode.label).tag(mode)
                    }
                }
                .pickerStyle(.segmented)
                HStack(spacing: 8) {
                    Button("Keep planning") { askingFeedback = true }
                        .buttonStyle(SecondaryButtonStyle())
                    Button("Approve") {
                        Task { await model.respond(.plan(approve: true, mode: mode.rawValue, feedback: nil)) }
                    }
                    .buttonStyle(PrimaryButtonStyle())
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
}
