import GirardKit
import SwiftUI

/// "Edit 2 files?": the lines an edit would change, with the answers
/// pinned under them.
struct EditPermissionSheet: View {
    let model: CardModel
    let card: RemoteItem.Permission
    @State private var diff: DiffModel?
    @State private var note = ""

    var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 0) {
                CardHeader(icon: "pencil", title: PermissionText.title(card), subtitle: cardSubtitle(model))
                    .padding(.horizontal, 16)
                    .padding(.top, 24)
                    .padding(.bottom, 10)
                if let diff, diff.diff != nil || diff.failure == nil {
                    if card.files.count > 1 {
                        DiffFileChips(model: diff).padding(.bottom, 8)
                    }
                    Divider().overlay(Theme.border)
                    DiffPane(model: diff)
                } else if diff != nil {
                    // Without its lines, the edit is asked for by its paths.
                    paths
                }
                VStack(alignment: .leading, spacing: 14) {
                    if let reason = card.reason {
                        VStack(alignment: .leading, spacing: 6) {
                            FieldLabel(text: "Why")
                            Text(reason).font(.subheadline).foregroundStyle(Theme.foreground)
                        }
                    }
                    if model.host.canWrite {
                        VStack(alignment: .leading, spacing: 6) {
                            FieldLabel(text: "Note for the agent (sent if you deny)")
                            SheetTextField(placeholder: "Optional", text: $note)
                        }
                    }
                }
                .padding(16)
            }
        }
        .safeAreaInset(edge: .bottom, spacing: 0) { answers }
        .task(id: model.cardIx) {
            guard let ix = model.cardIx else { return }
            let diff = DiffModel(host: model.host, sessionId: model.transcript.sessionId, ix: ix, paths: card.files)
            self.diff = diff
            await diff.load()
        }
    }

    private var paths: some View {
        VStack(alignment: .leading, spacing: 6) {
            FieldLabel(text: card.files.count == 1 ? "File" : "Files")
            Text(card.files.joined(separator: "\n"))
                .font(.monoBody)
                .foregroundStyle(Theme.foreground)
                .lineSpacing(3)
                .textSelection(.enabled)
                .padding(.horizontal, 12)
                .padding(.vertical, 10)
                .frame(maxWidth: .infinity, alignment: .leading)
                .background(Theme.code, in: RoundedRectangle(cornerRadius: 10))
            if let failure = diff?.failure {
                Text("The changes can’t be shown here. \(failure)").font(.footnote).foregroundStyle(Theme.muted)
            }
        }
        .padding(.horizontal, 16)
    }

    private var answers: some View {
        VStack(spacing: 4) {
            CardFailure(model: model)
            HStack(spacing: 8) {
                if card.canAlways {
                    Button("Always allow \(card.toolName)") { respond(.allowAlways) }
                        .buttonStyle(SecondaryButtonStyle())
                        .accessibilityHint("Allows this kind of request from now on without asking")
                }
                Button("Allow") { respond(.allow) }
                    .buttonStyle(PrimaryButtonStyle())
            }
            Button("Deny") { respond(.deny) }
                .buttonStyle(DestructiveTextButtonStyle())
        }
        .disabled(!model.canAnswer)
        .padding(.horizontal, 16)
        .padding(.top, 10)
        .background(Theme.surface)
        .overlay(alignment: .top) { Divider().overlay(Theme.border) }
    }

    private func respond(_ choice: PermissionChoice) {
        let message = note.trimmingCharacters(in: .whitespacesAndNewlines)
        Task {
            await model.respond(
                .permission(choice: choice, message: choice == .deny && !message.isEmpty ? message : nil))
        }
    }
}
