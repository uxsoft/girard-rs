import GirardKit
import SwiftUI

/// An agent asking to see and control apps on the computer: which, why,
/// and what allowing it gives.
struct ComputerAccessSheet: View {
    let model: CardModel
    let card: RemoteItem.ComputerAccess

    var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 14) {
                CardHeader(icon: "cursorarrow.rays", title: RequestText.title(card), subtitle: cardSubtitle(model))
                VStack(alignment: .leading, spacing: 6) {
                    FieldLabel(text: "Apps on \(model.host.name)")
                    ForEach(Array(card.apps.enumerated()), id: \.offset) { _, app in
                        VStack(alignment: .leading, spacing: 2) {
                            Text(app.name).font(.body.weight(.semibold)).foregroundStyle(Theme.foreground)
                            if let warning = app.warning {
                                Label(warning, systemImage: "exclamationmark.triangle")
                                    .font(.footnote)
                                    .foregroundStyle(Theme.warning)
                            }
                        }
                        .accessibilityElement(children: .combine)
                    }
                    if !card.kept.isEmpty {
                        Text("Keeps access to \(card.kept.joined(separator: ", ")).")
                            .font(.footnote)
                            .foregroundStyle(Theme.muted)
                    }
                }
                VStack(alignment: .leading, spacing: 6) {
                    FieldLabel(text: "Why")
                    Text(card.reason).font(.subheadline).foregroundStyle(Theme.foreground)
                }
                if card.wholeDesktop {
                    Banner(
                        systemName: "exclamationmark.triangle",
                        text:
                            "\(model.host.name) can’t limit the agent to these apps: allowing gives it the whole screen, mouse and keyboard.",
                        tint: Theme.warning)
                }
                Text("Until the turn ends, the agent stops, or 5 idle minutes. Stop the agent from here at any time.")
                    .font(.footnote)
                    .foregroundStyle(Theme.muted)
                CardFailure(model: model)
                AllowDeny(model: model, allow: "Allow for this task")
            }
            .padding(.horizontal, 20)
            .padding(.top, 24)
            .padding(.bottom, 20)
        }
    }
}

/// An agent's change to the computer's MCP servers, with the exact command
/// or address.
struct McpRequestSheet: View {
    let model: CardModel
    let card: RemoteItem.McpRequest

    var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 14) {
                CardHeader(icon: "puzzlepiece.extension", title: RequestText.title(card), subtitle: cardSubtitle(model))
                if !card.serverId.isEmpty {
                    Text("For every Girard session on \(model.host.name) · id \(card.serverId)")
                        .font(.footnote)
                        .foregroundStyle(Theme.muted)
                }
                if !card.target.isEmpty && (card.changes.isEmpty || card.action != .update) {
                    VStack(alignment: .leading, spacing: 6) {
                        FieldLabel(text: targetLabel)
                        CodeBlock(text: card.target)
                    }
                }
                ForEach(Array(card.changes.enumerated()), id: \.offset) { _, change in
                    VStack(alignment: .leading, spacing: 6) {
                        FieldLabel(text: change.field)
                        CodeBlock(text: "\(Self.dash(change.before))\n→ \(Self.dash(change.after))")
                    }
                }
                if card.action == .delete {
                    note("Its stored secret values are deleted from the keychain too.")
                }
                if !card.secrets.isEmpty && card.action != .secrets {
                    note("Needs \(card.secrets.joined(separator: ", ")), entered on the computer.")
                }
                if card.oauth && card.action != .signIn {
                    note("Signs in with OAuth in the computer’s browser.")
                }
                if let reason = card.reason {
                    VStack(alignment: .leading, spacing: 6) {
                        FieldLabel(text: "Why")
                        Text(reason).font(.subheadline).foregroundStyle(Theme.foreground)
                    }
                }
                if let why = card.desktopOnly {
                    Banner(systemName: "desktopcomputer", text: why)
                }
                CardFailure(model: model)
                AllowDeny(
                    model: model, allow: card.desktopOnly == nil ? "Allow" : nil,
                    deny: [.secrets, .signIn].contains(card.action) ? "Dismiss" : "Deny")
            }
            .padding(.horizontal, 20)
            .padding(.top, 24)
            .padding(.bottom, 20)
        }
    }

    /// Other requests, such as sending a Microsoft 365 mail, come with what
    /// they would do.
    private var targetLabel: String {
        switch card.transport {
        case "stdio": "Command it runs on \(model.host.name)"
        case "http": "URL"
        default: "Details"
        }
    }

    private func note(_ text: String) -> some View {
        Text(text).font(.subheadline).foregroundStyle(Theme.foreground)
    }

    private static func dash(_ text: String) -> String {
        text.isEmpty ? "—" : text
    }
}

/// The two answers; no Allow when only the computer can.
struct AllowDeny: View {
    let model: CardModel
    let allow: String?
    var deny = "Deny"

    var body: some View {
        if model.host.canWrite {
            VStack(spacing: 8) {
                if let allow {
                    Button(allow) { respond(.allow) }.buttonStyle(PrimaryButtonStyle())
                }
                Button(deny) { respond(.deny) }.buttonStyle(DestructiveTextButtonStyle())
            }
            .disabled(!model.canAnswer)
            .padding(.top, 4)
        }
    }

    private func respond(_ choice: PermissionChoice) {
        Task { await model.respond(.permission(choice: choice, message: nil)) }
    }
}

enum RequestText {
    static func title(_ card: RemoteItem.ComputerAccess) -> String {
        let names = card.apps.map(\.name).joined(separator: ", ")
        return card.kept.isEmpty ? "Use your computer: \(names)?" : "Also use \(names)?"
    }

    static func title(_ card: RemoteItem.McpRequest) -> String {
        switch card.action {
        case .create: "Add MCP server \(card.name)?"
        case .update: "Change MCP server \(card.name)?"
        case .delete: "Remove MCP server \(card.name)?"
        case .secrets: "Enter secrets for \(card.name)"
        case .signIn: "Sign in to \(card.name)?"
        case .unknown: card.name
        }
    }

    static func decided(_ card: RemoteItem.McpRequest) -> String {
        switch (card.action, card.decision) {
        case (.secrets, .allowed), (.secrets, .allowedAlways): "Saved"
        case (.signIn, .allowed), (.signIn, .allowedAlways): "Signed in on the computer"
        case (.secrets, .denied), (.signIn, .denied): "Dismissed"
        default: InlineCard.label(card.decision)
        }
    }
}
