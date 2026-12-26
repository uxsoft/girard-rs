import GirardKit
import SwiftUI

/// What an MCP server asks for: a form to fill in, or a page to open.
struct ElicitationSheet: View {
    let model: CardModel
    let card: RemoteItem.Elicitation
    @State private var draft: ElicitationDraft
    /// What's missing or invalid, once Send was tapped.
    @State private var problem: String?
    @State private var opened = false
    @Environment(\.openURL) private var openURL

    init(model: CardModel, card: RemoteItem.Elicitation) {
        self.model = model
        self.card = card
        _draft = State(initialValue: ElicitationDraft(card))
    }

    var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 16) {
                CardHeader(
                    icon: "doc.text", title: card.title ?? "\(card.server) asks for details",
                    subtitle: "\(card.server) · \(cardSubtitle(model))")
                Text(card.message)
                    .font(.body)
                    .foregroundStyle(Theme.foreground)
                if let url = card.url {
                    page(url)
                } else {
                    ForEach(Array(draft.fields.enumerated()), id: \.element.id) { index, field in
                        FormFieldView(field: field, entry: draft.entries[index]) { entry in
                            draft.set(entry, field: index)
                            problem = nil
                        } pick: { option in
                            draft.pick(option, field: index)
                            problem = nil
                        }
                    }
                }
                if let problem {
                    Label(problem, systemImage: "exclamationmark.triangle")
                        .font(.footnote)
                        .foregroundStyle(Theme.danger)
                }
                CardFailure(model: model)
                if model.host.canWrite {
                    buttons
                }
            }
            .padding(.horizontal, 20)
            .padding(.top, 24)
            .padding(.bottom, 20)
        }
        .scrollDismissesKeyboard(.interactively)
    }

    /// The whole address, so it's clear where it leads.
    @ViewBuilder private func page(_ url: String) -> some View {
        VStack(alignment: .leading, spacing: 6) {
            FieldLabel(text: "Page")
            CodeBlock(text: url)
            if card.page == nil {
                Text("This isn’t a web address, so it isn’t opened here.")
                    .font(.footnote)
                    .foregroundStyle(Theme.warning)
            }
        }
    }

    private var buttons: some View {
        VStack(spacing: 8) {
            if card.url != nil {
                if let page = card.page {
                    // Once opened, saying it's done is the next step.
                    if opened {
                        Button("Done") { send(.accept) }.buttonStyle(PrimaryButtonStyle())
                        Button("Open the page again") { openURL(page) }.buttonStyle(SecondaryButtonStyle())
                    } else {
                        Button("Open the page") {
                            openURL(page)
                            opened = true
                        }
                        .buttonStyle(PrimaryButtonStyle())
                        Button("Already done") { send(.accept) }.buttonStyle(SecondaryButtonStyle())
                    }
                }
            } else {
                Button("Send") { submit() }.buttonStyle(PrimaryButtonStyle())
            }
            Button("Decline") { send(.decline) }.buttonStyle(DestructiveTextButtonStyle())
        }
        .disabled(!model.canAnswer)
        .padding(.top, 4)
    }

    private func submit() {
        do {
            send(.accept, content: try draft.content())
        } catch {
            problem = (error as? FormError)?.message ?? "The form isn’t complete."
        }
    }

    private func send(_ action: ElicitationAction, content: JSONValue? = nil) {
        Task { await model.respond(.elicitation(action: action, content: content)) }
    }
}

/// One field of the form, with its label and help.
struct FormFieldView: View {
    let field: FormField
    let entry: FormEntry
    let set: (FormEntry) -> Void
    let pick: (Int) -> Void

    var body: some View {
        VStack(alignment: .leading, spacing: 6) {
            if case .bool = field.kind {
                Toggle(isOn: Binding(get: { entry == .bool(true) }, set: { set(.bool($0)) })) { heading }
                    .tint(Theme.accent)
                    .frame(minHeight: 44)
            } else {
                heading
                control
            }
        }
    }

    private var heading: some View {
        VStack(alignment: .leading, spacing: 2) {
            HStack(spacing: 4) {
                Text(field.label).font(.subheadline.weight(.semibold)).foregroundStyle(Theme.foreground)
                if field.required {
                    Text("*").font(.subheadline).foregroundStyle(Theme.danger).accessibilityLabel("required")
                }
            }
            if let help = field.help {
                Text(help).font(.footnote).foregroundStyle(Theme.muted)
            }
        }
        .accessibilityElement(children: .combine)
    }

    @ViewBuilder private var control: some View {
        switch field.kind {
        case .text:
            SheetTextField(placeholder: placeholder, text: text)
                .accessibilityLabel(field.label)
        case .number(let integer):
            SheetTextField(placeholder: placeholder, text: text)
                // The number pads have no minus.
                .keyboardType(.numbersAndPunctuation)
                .autocorrectionDisabled()
                .accessibilityLabel(field.label)
                .accessibilityHint(integer ? "A whole number" : "A number")
        case .choice(let options):
            choices(options, multi: false)
        case .multi(let options):
            choices(options, multi: true)
        case .bool:
            EmptyView()
        }
    }

    private func choices(_ options: [FormChoice], multi: Bool) -> some View {
        VStack(spacing: 8) {
            ForEach(Array(options.enumerated()), id: \.offset) { index, option in
                OptionRow(
                    option: QuestionOption(label: option.label, description: ""), multiSelect: multi,
                    selected: isPicked(index), compact: true
                ) { pick(index) }
            }
        }
    }

    private func isPicked(_ index: Int) -> Bool {
        switch entry {
        case .choice(let picked): picked == index
        case .multi(let picked): picked.contains(index)
        case .text, .bool: false
        }
    }

    private var placeholder: String { field.required ? "Required" : "Optional" }

    private var text: Binding<String> {
        Binding(
            get: {
                if case .text(let text) = entry { return text }
                return ""
            },
            set: { set(.text($0)) })
    }
}

/// Exact text, such as a command or an address, in full.
struct CodeBlock: View {
    let text: String

    var body: some View {
        Text(text)
            .font(.monoBody)
            .foregroundStyle(Theme.foreground)
            .lineSpacing(3)
            .textSelection(.enabled)
            .padding(.horizontal, 12)
            .padding(.vertical, 10)
            .frame(maxWidth: .infinity, alignment: .leading)
            .background(Theme.code, in: RoundedRectangle(cornerRadius: 10))
    }
}
