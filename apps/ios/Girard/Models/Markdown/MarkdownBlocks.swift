import Foundation
import Markdown

/// A run of text that looks the same throughout.
struct MarkdownInline: Equatable, Sendable {
    var text: String
    var bold = false
    var italic = false
    var strikethrough = false
    var code = false
    /// Where it leads, as written.
    var link: String?

    fileprivate func styled(like other: MarkdownInline) -> Bool {
        var copy = other
        copy.text = text
        return self == copy
    }
}

extension [MarkdownInline] {
    var plain: String { map(\.text).joined() }
}

/// A block of Markdown, as nested as it was written.
indirect enum MarkdownBlock: Equatable, Sendable {
    case heading(level: Int, text: [MarkdownInline])
    case paragraph([MarkdownInline])
    /// `start` is the first number of an ordered list, `nil` for bullets.
    case list(start: Int?, items: [MarkdownListItem])
    case code(language: String?, text: String)
    case quote([MarkdownBlock])
    case table(MarkdownTable)
    case image(source: String, alt: String)
    case rule
}

struct MarkdownListItem: Equatable, Sendable {
    /// Whether a task is done; nil for an item that isn't one.
    var done: Bool?
    var blocks: [MarkdownBlock]
}

struct MarkdownTable: Equatable, Sendable {
    enum Alignment: Sendable { case leading, center, trailing }

    var alignments: [Alignment]
    var header: [[MarkdownInline]]
    var rows: [[[MarkdownInline]]]

    /// The table as Markdown again, to copy.
    var source: String {
        func line(_ cells: [String]) -> String { "| " + cells.joined(separator: " | ") + " |" }
        let texts = { (cells: [[MarkdownInline]]) in
            cells.map { $0.plain.replacingOccurrences(of: "|", with: "\\|").replacingOccurrences(of: "\n", with: "<br>") }
        }
        let rules = alignments.map { $0 == .center ? ":---:" : $0 == .trailing ? "---:" : "---" }
        return ([line(texts(header)), line(rules)] + rows.map { line(texts($0)) }).joined(separator: "\n")
    }
}

/// GitHub-flavoured Markdown as blocks, for agents' replies, plans, tickets
/// and documents. Raw HTML stays text.
enum MarkdownParser {
    /// How deep blocks nest before the rest is shown as plain text.
    private static let maxDepth = 12

    static func blocks(_ source: String) -> [MarkdownBlock] {
        blocks(in: Document(parsing: source, options: [.disableSmartOpts, .disableSourcePosOpts]), depth: 0)
    }

    private static func blocks(in parent: any Markup, depth: Int) -> [MarkdownBlock] {
        parent.children.flatMap { block($0, depth: depth) }
    }

    private static func block(_ markup: any Markup, depth: Int) -> [MarkdownBlock] {
        guard depth < maxDepth else {
            let text = markup.format().trimmingCharacters(in: .whitespacesAndNewlines)
            return text.isEmpty ? [] : [.paragraph([MarkdownInline(text: text)])]
        }
        switch markup {
        case let heading as Heading:
            return [.heading(level: heading.level, text: inlines(in: heading))]
        case let paragraph as Paragraph:
            return self.paragraph(paragraph)
        case let list as OrderedList:
            return [.list(start: Int(clamping: list.startIndex), items: items(of: list, depth: depth))]
        case let list as UnorderedList:
            return [.list(start: nil, items: items(of: list, depth: depth))]
        case let code as CodeBlock:
            let language = code.language?.split(whereSeparator: \.isWhitespace).first.map(String.init)
            return [.code(language: language, text: code.code.hasSuffix("\n") ? String(code.code.dropLast()) : code.code)]
        case let quote as BlockQuote:
            return [.quote(blocks(in: quote, depth: depth + 1))]
        case let table as Table:
            return [.table(self.table(table))]
        case is ThematicBreak:
            return [.rule]
        case let html as HTMLBlock:
            let text = html.rawHTML.trimmingCharacters(in: .whitespacesAndNewlines)
            // A comment is for whoever edits the source.
            let hidden = text.hasPrefix("<!--") && text.hasSuffix("-->")
            return text.isEmpty || hidden ? [] : [.paragraph([MarkdownInline(text: text)])]
        default:
            return blocks(in: markup, depth: depth + 1)
        }
    }

    private static func items(of list: any ListItemContainer, depth: Int) -> [MarkdownListItem] {
        list.listItems.map { item in
            MarkdownListItem(done: item.checkbox.map { $0 == .checked }, blocks: blocks(in: item, depth: depth + 1))
        }
    }

    private static func table(_ table: Table) -> MarkdownTable {
        let count = table.maxColumnCount
        func cells(_ cells: some Sequence<Table.Cell>) -> [[MarkdownInline]] {
            let cells = cells.map { inlines(in: $0) }
            return cells + Array(repeating: [], count: max(0, count - cells.count))
        }
        let alignments = (0..<count).map { ix -> MarkdownTable.Alignment in
            switch ix < table.columnAlignments.count ? table.columnAlignments[ix] : nil {
            case .center: .center
            case .right: .trailing
            default: .leading
            }
        }
        return MarkdownTable(
            alignments: alignments, header: cells(table.head.cells), rows: table.body.rows.map { cells($0.cells) })
    }

    // MARK: Inline

    /// A paragraph, with its pictures as blocks of their own.
    private static func paragraph(_ paragraph: Paragraph) -> [MarkdownBlock] {
        var blocks: [MarkdownBlock] = []
        var text: [MarkdownInline] = []
        func flush() {
            let trimmed = trim(text)
            if !trimmed.isEmpty {
                blocks.append(.paragraph(trimmed))
            }
            text = []
        }
        for child in paragraph.children {
            if let image = child as? Image, let source = image.source, !source.isEmpty {
                flush()
                blocks.append(.image(source: source, alt: image.plainText))
            } else {
                append(child, style: MarkdownInline(text: ""), to: &text)
            }
        }
        flush()
        return blocks
    }

    private static func inlines(in parent: any Markup) -> [MarkdownInline] {
        var runs: [MarkdownInline] = []
        for child in parent.children {
            append(child, style: MarkdownInline(text: ""), to: &runs)
        }
        return trim(runs)
    }

    private static func append(_ markup: any Markup, style: MarkdownInline, to runs: inout [MarkdownInline]) {
        var style = style
        switch markup {
        case let text as Text:
            for run in linked(text.string, style: style) {
                add(run, to: &runs)
            }
            return
        case let code as InlineCode:
            style.code = true
            style.text = code.code
            add(style, to: &runs)
            return
        case is SoftBreak:
            style.text = " "
            add(style, to: &runs)
            return
        case is LineBreak:
            style.text = "\n"
            add(style, to: &runs)
            return
        case let html as InlineHTML:
            let isBreak = html.rawHTML.wholeMatch(of: /<br\s*\/?>/.ignoresCase()) != nil
            style.text = isBreak ? "\n" : html.rawHTML.hasPrefix("<!--") ? "" : html.rawHTML
            add(style, to: &runs)
            return
        case let image as Image:
            // Inside other text there is only room for what it shows.
            style.text = image.plainText.isEmpty ? FileRef.name(image.source ?? "") : image.plainText
            style.link = style.link ?? image.source
            add(style, to: &runs)
            return
        case is Strong: style.bold = true
        case is Emphasis: style.italic = true
        case is Strikethrough: style.strikethrough = true
        case let link as Link: style.link = link.destination ?? style.link
        default: break
        }
        for child in markup.children {
            append(child, style: style, to: &runs)
        }
    }

    /// `text` with its bare web addresses linked, as GitHub does.
    private static func linked(_ text: String, style: MarkdownInline) -> [MarkdownInline] {
        var runs: [MarkdownInline] = []
        func add(_ text: Substring, link: String?) {
            var run = style
            run.text = String(text)
            run.link = link ?? style.link
            if !text.isEmpty { runs.append(run) }
        }
        var rest = text[...]
        while style.link == nil, let match = rest.firstMatch(of: /\bhttps?:\/\/[^\s<>"]+/) {
            var url = match.0
            while let last = url.last {
                if ".,:;!?'*_~".contains(last) || (last == ")" && url.filter { $0 == ")" }.count > url.filter { $0 == "(" }.count) {
                    url = url.dropLast()
                } else {
                    break
                }
            }
            add(rest[..<url.startIndex], link: nil)
            add(url, link: url.hasSuffix("//") ? nil : String(url))
            rest = rest[url.endIndex...]
        }
        add(rest, link: nil)
        return runs
    }

    private static func add(_ run: MarkdownInline, to runs: inout [MarkdownInline]) {
        guard !run.text.isEmpty else { return }
        // Two pieces of inline code stay apart: each may name a file.
        if let last = runs.last, !run.code, last.styled(like: run) {
            runs[runs.count - 1].text += run.text
        } else {
            runs.append(run)
        }
    }

    private static func trim(_ runs: [MarkdownInline]) -> [MarkdownInline] {
        var runs = runs
        while let first = runs.first, !first.code {
            let text = String(first.text.drop(while: \.isWhitespace))
            guard text.isEmpty else {
                runs[0].text = text
                break
            }
            runs.removeFirst()
        }
        while let last = runs.last, !last.code {
            var text = last.text
            while text.last?.isWhitespace == true { text.removeLast() }
            guard text.isEmpty else {
                runs[runs.count - 1].text = text
                break
            }
            runs.removeLast()
        }
        return runs
    }
}

/// The Markdown parsed lately: a chat draws its rows over and over while a
/// reply streams in.
@MainActor final class MarkdownCache {
    static let shared = MarkdownCache()

    private let limit: Int
    private var parsed: [String: [MarkdownBlock]] = [:]
    /// Oldest first.
    private var order: [String] = []

    init(limit: Int = 80) {
        self.limit = limit
    }

    var count: Int { parsed.count }

    func blocks(_ source: String) -> [MarkdownBlock] {
        if let blocks = parsed[source] { return blocks }
        let blocks = MarkdownParser.blocks(source)
        if order.count >= limit {
            parsed[order.removeFirst()] = nil
        }
        parsed[source] = blocks
        order.append(source)
        return blocks
    }
}
