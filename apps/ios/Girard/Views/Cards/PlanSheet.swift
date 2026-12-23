import GirardKit
import SwiftUI

/// The plan in full, then Approve (in a chosen mode) or Keep planning.
struct PlanSheet: View {
    let model: CardModel
    let card: RemoteItem.Plan
    /// The modes the host lets the plan continue in, most autonomous first;
    /// `nil` until they load. Empty from a host too old to say. Approve
    /// doesn't wait for them: without a mode the host picks its default.
    @State private var modes: [ModeOption]?
    @State private var mode: String?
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
            .task { await loadModes() }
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

    @ViewBuilder private func modePicker(_ modes: [ModeOption]) -> some View {
        let picker = Picker("Continue in", selection: $mode) {
            ForEach(modes, id: \.id) { mode in
                Text(mode.label).tag(Optional(mode.id))
            }
        }
        if modes.count <= 3 {
            picker.pickerStyle(.segmented)
        } else {
            HStack {
                Text("Continue in").font(.subheadline).foregroundStyle(Theme.muted)
                Spacer()
                picker.pickerStyle(.menu)
            }
        }
    }

    /// Asks the host which modes the plan can continue in. Without them,
    /// Approve sends no mode and the host picks its most autonomous.
    private func loadModes() async {
        let options: SessionOptions?
        do {
            if case .sessionOptions(let loaded) = try await model.host.request(
                .sessionOptions(sessionId: model.transcript.sessionId))
            {
                options = loaded
            } else {
                options = nil
            }
        } catch {
            options = nil
        }
        let offered = options?.approveModes ?? []
        modes = offered
        mode = options?.approveMode.flatMap { id in offered.contains { $0.id == id } ? id : nil }
            ?? offered.first?.id
    }

    private var footer: some View {
        VStack(spacing: 10) {
            CardFailure(model: model)
            if model.host.canWrite {
                if let modes, modes.count > 1 {
                    modePicker(modes)
                }
                HStack(spacing: 8) {
                    Button("Keep planning") { askingFeedback = true }
                        .buttonStyle(SecondaryButtonStyle())
                    Button("Approve") {
                        Task { await model.respond(.plan(approve: true, mode: mode, feedback: nil)) }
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
