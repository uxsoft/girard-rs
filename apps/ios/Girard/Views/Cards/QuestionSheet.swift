import GirardKit
import SwiftUI

/// One question at a time: options (one, or several), or the user's own words.
struct QuestionSheet: View {
    let model: CardModel
    let card: RemoteItem.QuestionCard
    @State private var draft: QuestionDraft
    @State private var index = 0

    init(model: CardModel, card: RemoteItem.QuestionCard) {
        self.model = model
        self.card = card
        _draft = State(initialValue: QuestionDraft(questions: card.questions))
    }

    var body: some View {
        let question = card.questions[index]
        ScrollView {
            VStack(alignment: .leading, spacing: 14) {
                HStack(spacing: 8) {
                    if !question.header.isEmpty {
                        KindBadge(text: question.header)
                    }
                    Text("Question \(index + 1) of \(card.questions.count)")
                        .font(.footnote)
                        .foregroundStyle(Theme.muted)
                    Spacer(minLength: 0)
                    Text(model.host.project(model.transcript.summary?.projectId)?.name ?? model.host.name)
                        .font(.footnote)
                        .foregroundStyle(Theme.muted)
                }
                Text(question.question)
                    .font(.title3.weight(.semibold))
                    .foregroundStyle(Theme.foreground)
                    .accessibilityAddTraits(.isHeader)
                if question.multiSelect {
                    Text("Choose any that apply").font(.footnote).foregroundStyle(Theme.muted)
                }
                VStack(spacing: 8) {
                    ForEach(question.options, id: \.label) { option in
                        OptionRow(
                            option: option, multiSelect: question.multiSelect,
                            selected: draft.selected[index].contains(option.label)
                        ) {
                            draft.pick(option.label, question: index, multiSelect: question.multiSelect)
                        }
                    }
                }
                VStack(alignment: .leading, spacing: 6) {
                    FieldLabel(text: "Or answer in your own words")
                    SheetTextField(placeholder: "Other…", text: otherBinding(question))
                }
                CardFailure(model: model)
                Button(isLast ? "Send answer" : "Next question") {
                    if isLast {
                        Task { await model.respond(.questions(answers: draft.answers(for: card.questions))) }
                    } else {
                        index += 1
                    }
                }
                .buttonStyle(PrimaryButtonStyle())
                .disabled(!draft.isAnswered(index) || !model.canAnswer)
                if index > 0 {
                    Button("Back") { index -= 1 }
                        .buttonStyle(SecondaryButtonStyle())
                }
            }
            .padding(.horizontal, 20)
            .padding(.top, 24)
            .padding(.bottom, 20)
        }
    }

    private var isLast: Bool { index == card.questions.count - 1 }

    private func otherBinding(_ question: Question) -> Binding<String> {
        Binding(
            get: { draft.other[index] },
            set: { text in
                draft.other[index] = text
                // Own words replace a single choice.
                if !question.multiSelect && !text.isEmpty {
                    draft.selected[index] = []
                }
            })
    }
}

/// A radio or checkbox option, with its description.
struct OptionRow: View {
    let option: QuestionOption
    let multiSelect: Bool
    let selected: Bool
    /// One line, for a form's plain values.
    var compact = false
    let pick: () -> Void

    var body: some View {
        Button(action: pick) {
            HStack(spacing: 12) {
                mark
                VStack(alignment: .leading, spacing: 2) {
                    Text(option.label)
                        .font(.body.weight(.semibold))
                        .foregroundStyle(Theme.foreground)
                    if !option.description.isEmpty {
                        Text(option.description)
                            .font(.footnote)
                            .foregroundStyle(Theme.muted)
                    }
                }
                .multilineTextAlignment(.leading)
                Spacer(minLength: 0)
            }
            .padding(.horizontal, 14)
            .padding(.vertical, 10)
            .frame(minHeight: compact ? 44 : 60)
            .background(selected ? Theme.accentSoft : Theme.card, in: RoundedRectangle(cornerRadius: 12))
            .overlay {
                RoundedRectangle(cornerRadius: 12)
                    .strokeBorder(selected ? Theme.accent : Theme.border, lineWidth: selected ? 2 : 1)
            }
            .contentShape(RoundedRectangle(cornerRadius: 12))
        }
        .buttonStyle(.plain)
        .accessibilityElement(children: .combine)
        .accessibilityAddTraits(selected ? [.isButton, .isSelected] : .isButton)
        .accessibilityValue(multiSelect ? (selected ? "checked" : "unchecked") : "")
    }

    @ViewBuilder private var mark: some View {
        if multiSelect {
            RoundedRectangle(cornerRadius: 5)
                .strokeBorder(selected ? Theme.accent : Theme.faint, lineWidth: 2)
                .background(selected ? Theme.accent : .clear, in: RoundedRectangle(cornerRadius: 5))
                .overlay {
                    if selected {
                        Image(systemName: "checkmark").font(.caption.weight(.bold)).foregroundStyle(Theme.onAccent)
                    }
                }
                .frame(width: 20, height: 20)
                .accessibilityHidden(true)
        } else {
            Circle()
                .strokeBorder(selected ? Theme.accent : Theme.faint, lineWidth: selected ? 6 : 2)
                .frame(width: 20, height: 20)
                .accessibilityHidden(true)
        }
    }
}
