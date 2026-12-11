import Foundation

/// A block of Markdown. Inline syntax (emphasis, code, links) stays in the
/// text; the view renders it with `AttributedString(markdown:)`.
enum MarkdownBlock: Equatable, Sendable {
    case heading(level: Int, text: String)
    case paragraph(String)
    /// `start` is the first number of an ordered list, `nil` for bullets.
    case list(start: Int?, items: [String])
    case code(language: String?, text: String)
    case quote(String)
    case rule
}

/// The few block rules an agent's replies and plans use: headings,
/// paragraphs, lists, fenced code, block quotes and rules.
enum Markdown {
    static func blocks(_ source: String) -> [MarkdownBlock] {
        var blocks: [MarkdownBlock] = []
        var paragraph: [String] = []
        var quote: [String] = []
        var list: (start: Int?, items: [String])?
        var fence: (marker: String, language: String?, lines: [String])?

        func flushParagraph() {
            if !paragraph.isEmpty {
                blocks.append(.paragraph(paragraph.joined(separator: "\n")))
                paragraph = []
            }
        }
        func flushQuote() {
            if !quote.isEmpty {
                blocks.append(.quote(quote.joined(separator: "\n")))
                quote = []
            }
        }
        func flushList() {
            if let current = list {
                blocks.append(.list(start: current.start, items: current.items))
                list = nil
            }
        }
        func flushAll() {
            flushParagraph()
            flushQuote()
            flushList()
        }

        for rawLine in source.replacingOccurrences(of: "\r\n", with: "\n").split(
            separator: "\n", omittingEmptySubsequences: false)
        {
            let line = String(rawLine)
            let trimmed = line.trimmingCharacters(in: .whitespaces)

            if var open = fence {
                if trimmed.hasPrefix(open.marker) && trimmed.allSatisfy({ String($0) == String(open.marker.first!) }) {
                    blocks.append(.code(language: open.language, text: open.lines.joined(separator: "\n")))
                    fence = nil
                } else {
                    open.lines.append(line)
                    fence = open
                }
                continue
            }
            if trimmed.hasPrefix("```") || trimmed.hasPrefix("~~~") {
                flushAll()
                let marker = String(trimmed.prefix(while: { $0 == trimmed.first }))
                let language = trimmed.dropFirst(marker.count).trimmingCharacters(in: .whitespaces)
                fence = (marker, language.isEmpty ? nil : language, [])
                continue
            }
            if trimmed.isEmpty {
                flushAll()
                continue
            }
            if let heading = Self.heading(trimmed) {
                flushAll()
                blocks.append(heading)
                continue
            }
            if Self.isRule(trimmed) {
                flushAll()
                blocks.append(.rule)
                continue
            }
            if trimmed.hasPrefix(">") {
                flushParagraph()
                flushList()
                quote.append(String(trimmed.dropFirst()).trimmingCharacters(in: .whitespaces))
                continue
            }
            if let (start, item) = Self.listItem(trimmed) {
                flushParagraph()
                flushQuote()
                if let current = list, (current.start == nil) == (start == nil) {
                    list?.items.append(item)
                } else {
                    flushList()
                    list = (start, [item])
                }
                continue
            }
            // A line indented under a list item continues it.
            if var current = list, line.hasPrefix("  ") || line.hasPrefix("\t") {
                current.items[current.items.count - 1] += " " + trimmed
                list = current
                continue
            }
            flushQuote()
            flushList()
            paragraph.append(trimmed)
        }
        if let open = fence {
            blocks.append(.code(language: open.language, text: open.lines.joined(separator: "\n")))
        }
        flushAll()
        return blocks
    }

    private static func heading(_ line: String) -> MarkdownBlock? {
        let hashes = line.prefix(while: { $0 == "#" }).count
        guard (1...6).contains(hashes) else { return nil }
        let rest = line.dropFirst(hashes)
        guard rest.isEmpty || rest.first == " " else { return nil }
        var text = rest.trimmingCharacters(in: .whitespaces)
        while text.hasSuffix("#") {
            text = String(text.dropLast()).trimmingCharacters(in: .whitespaces)
        }
        return .heading(level: hashes, text: text)
    }

    private static func isRule(_ line: String) -> Bool {
        let compact = line.replacingOccurrences(of: " ", with: "")
        guard compact.count >= 3, let first = compact.first, "-*_".contains(first) else { return false }
        return compact.allSatisfy { $0 == first }
    }

    /// A list item's number (`nil` for a bullet) and text.
    private static func listItem(_ line: String) -> (Int?, String)? {
        for bullet in ["- ", "* ", "+ "] where line.hasPrefix(bullet) {
            return (nil, String(line.dropFirst(2)).trimmingCharacters(in: .whitespaces))
        }
        let digits = line.prefix(while: \.isNumber)
        guard !digits.isEmpty, digits.count <= 9, let number = Int(digits) else { return nil }
        let rest = line.dropFirst(digits.count)
        guard rest.hasPrefix(". ") || rest.hasPrefix(") ") else { return nil }
        return (number, String(rest.dropFirst(2)).trimmingCharacters(in: .whitespaces))
    }
}
