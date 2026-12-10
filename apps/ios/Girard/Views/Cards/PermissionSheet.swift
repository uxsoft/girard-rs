import GirardKit
import SwiftUI

/// "Run a command?": what the agent wants to do, Allow, Always allow, Deny.
struct PermissionSheet: View {
    let model: CardModel
    let card: RemoteItem.Permission
    @State private var note = ""

    var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 14) {
                CardHeader(icon: "terminal", title: PermissionText.title(card.toolName), subtitle: cardSubtitle(model))
                VStack(alignment: .leading, spacing: 6) {
                    FieldLabel(text: PermissionText.field(card.toolName))
                    Text(command)
                        .font(.monoBody)
                        .foregroundStyle(Theme.foreground)
                        .lineSpacing(3)
                        .textSelection(.enabled)
                        .padding(.horizontal, 12)
                        .padding(.vertical, 10)
                        .frame(maxWidth: .infinity, alignment: .leading)
                        .background(Theme.code, in: RoundedRectangle(cornerRadius: 10))
                }
                if let folder = string("cwd") {
                    VStack(alignment: .leading, spacing: 6) {
                        FieldLabel(text: "Working folder")
                        Text(folder).font(.monoBody).foregroundStyle(Theme.foreground)
                    }
                }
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
                CardFailure(model: model)
                VStack(spacing: 8) {
                    Button("Allow") { respond(.allow) }
                        .buttonStyle(PrimaryButtonStyle())
                    if card.canAlways {
                        Button("Always allow \(card.toolName)") { respond(.allowAlways) }
                            .buttonStyle(SecondaryButtonStyle())
                            .accessibilityHint("Allows this kind of request from now on without asking")
                    }
                    Button("Deny") { respond(.deny) }
                        .buttonStyle(DestructiveTextButtonStyle())
                }
                .disabled(!model.canAnswer)
                .padding(.top, 4)
            }
            .padding(.horizontal, 20)
            .padding(.top, 24)
            .padding(.bottom, 20)
        }
    }

    private var command: String {
        string("command") ?? string("file_path") ?? string("url") ?? card.summary
    }

    private func string(_ key: String) -> String? {
        if case .object(let fields) = card.input, case .string(let value)? = fields[key], !value.isEmpty {
            return value
        }
        return nil
    }

    private func respond(_ choice: PermissionChoice) {
        let message = note.trimmingCharacters(in: .whitespacesAndNewlines)
        Task {
            await model.respond(
                .permission(choice: choice, message: choice == .deny && !message.isEmpty ? message : nil))
        }
    }
}
