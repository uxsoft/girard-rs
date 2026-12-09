import SwiftUI

/// Renders Markdown blocks; inline emphasis, code and links go through
/// `AttributedString(markdown:)`.
struct MarkdownView: View {
    let blocks: [MarkdownBlock]

    init(_ source: String) {
        blocks = Markdown.blocks(source)
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 10) {
            ForEach(Array(blocks.enumerated()), id: \.offset) { _, block in
                view(for: block)
            }
        }
        .frame(maxWidth: .infinity, alignment: .leading)
    }

    @ViewBuilder
    private func view(for block: MarkdownBlock) -> some View {
        switch block {
        case .heading(let level, let text):
            Text(Self.inline(text))
                .font(level == 1 ? .title3.weight(.bold) : .callout.weight(.bold))
                .foregroundStyle(Theme.heading)
                .accessibilityAddTraits(.isHeader)
                .padding(.top, 2)
        case .paragraph(let text):
            Text(Self.inline(text))
                .font(.subheadline)
                .foregroundStyle(Theme.foreground)
                .lineSpacing(3)
        case .list(let start, let items):
            VStack(alignment: .leading, spacing: 6) {
                ForEach(Array(items.enumerated()), id: \.offset) { index, item in
                    HStack(alignment: .firstTextBaseline, spacing: 8) {
                        Text(start.map { "\($0 + index)." } ?? "•")
                            .font(.subheadline.monospacedDigit())
                            .foregroundStyle(Theme.muted)
                        Text(Self.inline(item))
                            .font(.subheadline)
                            .foregroundStyle(Theme.foreground)
                            .lineSpacing(3)
                    }
                }
            }
        case .code(_, let text):
            ScrollView(.horizontal, showsIndicators: false) {
                Text(text)
                    .font(.monoBody)
                    .foregroundStyle(Theme.foreground)
                    .padding(10)
            }
            .background(Theme.code, in: RoundedRectangle(cornerRadius: 8))
        case .quote(let text):
            HStack(spacing: 10) {
                Rectangle().fill(Theme.border).frame(width: 3)
                Text(Self.inline(text))
                    .font(.subheadline)
                    .foregroundStyle(Theme.muted)
            }
            .fixedSize(horizontal: false, vertical: true)
        case .rule:
            Divider().overlay(Theme.border)
        }
    }

    /// Inline Markdown, with code spans on the code background.
    static func inline(_ text: String) -> AttributedString {
        var string =
            (try? AttributedString(
                markdown: text, options: .init(interpretedSyntax: .inlineOnlyPreservingWhitespace)))
            ?? AttributedString(text)
        for run in string.runs where run.inlinePresentationIntent?.contains(.code) == true {
            string[run.range].swiftUI.font = .system(.footnote, design: .monospaced)
            string[run.range].swiftUI.backgroundColor = Theme.code
        }
        return string
    }
}
