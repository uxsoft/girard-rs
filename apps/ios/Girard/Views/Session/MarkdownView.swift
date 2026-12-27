import SwiftUI
import UIKit

/// What a piece of Markdown can open, set by the screen around it. Without
/// it, file names and the computer's own servers are plain text.
struct MarkdownLinks: Sendable {
    /// The folder of the document, for its relative links; a chat has none.
    var folder: String?
    var opensFiles = false
    var opensServers = false
    /// Opens a file or a server.
    var open: @MainActor (MarkdownTarget) -> Void = { _ in }
    /// Reads a picture in the session's folder.
    var read: (@MainActor (FileRef) async -> Data?)?

    func target(_ inline: MarkdownInline) -> MarkdownTarget? {
        switch MarkdownTarget(inline, folder: folder) {
        case .file(let ref) where opensFiles: .file(ref)
        case .server(let port, let path) where opensServers: .server(port: port, path: path)
        case .web(let url): .web(url)
        default: nil
        }
    }
}

extension EnvironmentValues {
    @Entry var markdownLinks = MarkdownLinks()
}

/// Renders Markdown: a chat cuts long tables and code short, with Open for
/// the rest; a document shows everything.
struct MarkdownView: View {
    enum Style { case chat, document }

    let blocks: [MarkdownBlock]
    let style: Style
    @Environment(\.markdownLinks) private var links

    init(_ source: String, style: Style = .document) {
        self.init(blocks: MarkdownCache.shared.blocks(source), style: style)
    }

    init(blocks: [MarkdownBlock], style: Style = .document) {
        self.blocks = blocks
        self.style = style
    }

    var body: some View {
        MarkdownBlocksView(blocks: blocks, style: style)
            .textSelection(.enabled)
            .tint(Theme.link)
            .environment(
                \.openURL,
                OpenURLAction { url in
                    if case .web = MarkdownTarget(url: url) { return .systemAction }
                    links.open(MarkdownTarget(url: url))
                    return .handled
                })
    }
}

private struct MarkdownBlocksView: View {
    let blocks: [MarkdownBlock]
    let style: MarkdownView.Style
    /// Quotes are quieter than the text around them.
    var color = Theme.foreground
    var spacing: CGFloat = 10

    var body: some View {
        VStack(alignment: .leading, spacing: spacing) {
            ForEach(Array(blocks.enumerated()), id: \.offset) { _, block in
                view(for: block)
            }
        }
        .frame(maxWidth: .infinity, alignment: .leading)
    }

    // Nested blocks come back here, so their type has to be erased.
    private func view(for block: MarkdownBlock) -> AnyView {
        switch block {
        case .heading(let level, let text):
            AnyView(
                InlineText(text, font: Self.heading(level, style: style), color: color)
                    .accessibilityAddTraits(.isHeader)
                    .padding(.top, 2))
        case .paragraph(let text):
            AnyView(InlineText(text, font: .body, color: color).lineSpacing(3))
        case .list(let start, let items):
            AnyView(list(start: start, items: items))
        case .code(let language, let text):
            AnyView(MarkdownCodeView(language: language, text: text, style: style))
        case .quote(let blocks):
            AnyView(
                MarkdownBlocksView(blocks: blocks, style: style, color: Theme.muted, spacing: 8)
                    .padding(.leading, 13)
                    .overlay(alignment: .leading) { Rectangle().fill(Theme.border).frame(width: 3) })
        case .table(let table):
            AnyView(MarkdownTableView(table: table, style: style))
        case .image(let source, let alt):
            AnyView(MarkdownImageView(source: source, alt: alt))
        case .rule:
            AnyView(Divider().overlay(Theme.border))
        }
    }

    private func list(start: Int?, items: [MarkdownListItem]) -> some View {
        VStack(alignment: .leading, spacing: 6) {
            ForEach(Array(items.enumerated()), id: \.offset) { index, item in
                HStack(alignment: .firstTextBaseline, spacing: 8) {
                    if let done = item.done {
                        Image(systemName: done ? "checkmark.square.fill" : "square")
                            .font(.subheadline)
                            .foregroundStyle(done ? Theme.foreground : Theme.muted)
                            .accessibilityLabel(done ? "Done" : "To do")
                    } else {
                        Text(start.map { "\($0 + index)." } ?? "•")
                            .font(.subheadline.monospacedDigit())
                            .foregroundStyle(Theme.muted)
                    }
                    MarkdownBlocksView(blocks: item.blocks, style: style, color: color, spacing: 6)
                }
            }
        }
    }

    private static func heading(_ level: Int, style: MarkdownView.Style) -> InlineFont {
        switch (level, style) {
        case (1, .document): InlineFont(style: .title2, weight: .bold)
        case (1, .chat), (2, .document): InlineFont(style: .title3, weight: .bold)
        case (2, .chat), (3, .document): InlineFont(style: .headline, weight: .bold)
        default: InlineFont(style: .subheadline, weight: .bold)
        }
    }
}

/// The font a run of text is set in, for its code to match.
struct InlineFont {
    static let body = InlineFont(style: .subheadline)
    static let cell = InlineFont(style: .footnote)

    var style: Font.TextStyle
    var weight: Font.Weight = .regular

    var font: Font { .system(style).weight(weight) }
    var code: Font { .system(style == .subheadline ? .footnote : style, design: .monospaced).weight(weight) }
}

/// Text with emphasis, code and links.
struct InlineText: View {
    let inlines: [MarkdownInline]
    let font: InlineFont
    let color: Color
    @Environment(\.markdownLinks) private var links

    init(_ inlines: [MarkdownInline], font: InlineFont = .body, color: Color = Theme.foreground) {
        self.inlines = inlines
        self.font = font
        self.color = color
    }

    var body: some View {
        let text = Text(attributed).font(font.font).foregroundStyle(color)
        if shortened.isEmpty {
            text
        } else {
            // Only the file's name shows; its whole path is a rotor away.
            text.accessibilityCustomContent("Path", shortened.joined(separator: ", "))
        }
    }

    /// The paths of files shown by their name alone.
    private var shortened: [String] {
        inlines.compactMap { inline in
            guard inline.code, inline.link == nil, case .file(let ref)? = links.target(inline), ref.path != ref.name
            else { return nil }
            return ref.path
        }
    }

    private var attributed: AttributedString {
        var all = AttributedString()
        for inline in inlines {
            let target = links.target(inline)
            var text = inline.text
            if inline.code, inline.link == nil, case .file(let ref)? = target {
                text = ref.name + (ref.line.map { ":\($0)" } ?? "")
            }
            var run = AttributedString(text)
            var intent: InlinePresentationIntent = []
            if inline.bold { intent.insert(.stronglyEmphasized) }
            if inline.italic { intent.insert(.emphasized) }
            if inline.strikethrough { intent.insert(.strikethrough) }
            if !intent.isEmpty { run.inlinePresentationIntent = intent }
            if inline.code {
                run.swiftUI.font = target == nil ? font.code : font.code.weight(.semibold)
                if target == nil { run.swiftUI.backgroundColor = Theme.code }
            }
            if let target {
                run.link = target.url
                run.swiftUI.foregroundColor = Theme.link
            }
            all += run
        }
        return all
    }
}

/// Code on its own background; long code in a chat is cut to its first lines.
struct MarkdownCodeView: View {
    let language: String?
    let text: String
    let style: MarkdownView.Style
    @State private var reading = false

    var body: some View {
        let lines = MarkdownLayout.lines(text)
        let cut = style == .chat && lines.count > MarkdownLayout.wholeLines
        VStack(spacing: 0) {
            ScrollView(.horizontal, showsIndicators: false) {
                Text(cut ? lines.prefix(MarkdownLayout.cutLines).joined(separator: "\n") : text)
                    .font(.monoBody)
                    .foregroundStyle(Theme.foreground)
                    .fixedSize()
                    .padding(.horizontal, 12)
                    .padding(.vertical, 10)
            }
            .frame(maxWidth: .infinity, alignment: .leading)
            .background(Theme.code)
            if cut {
                Divider().overlay(Theme.border)
                OpenFooter(title: MarkdownLayout.codeTitle(language: language, lines: lines.count)) { reading = true }
            }
        }
        .clipShape(RoundedRectangle(cornerRadius: 10))
        .overlay {
            if cut { RoundedRectangle(cornerRadius: 10).strokeBorder(Theme.border) }
        }
        .fullScreenCover(isPresented: $reading) {
            MarkdownReader(title: MarkdownLayout.languageName(language), copied: text) { _ in
                Text(text)
                    .font(.monoBody)
                    .foregroundStyle(Theme.foreground)
                    .fixedSize()
                    .padding(16)
            }
        }
    }
}

/// "Rust · 7 lines", and Open, under something that was cut short.
private struct OpenFooter: View {
    let title: String
    let open: () -> Void

    var body: some View {
        Button(action: open) {
            HStack(spacing: 8) {
                Text(title).font(.footnote).foregroundStyle(Theme.muted)
                Spacer(minLength: 0)
                Text("Open").font(.footnote.weight(.semibold)).foregroundStyle(Theme.foreground)
                Image(systemName: "arrow.up.left.and.arrow.down.right")
                    .font(.caption.weight(.semibold))
                    .foregroundStyle(Theme.foreground)
                    .accessibilityHidden(true)
            }
            .padding(.horizontal, 12)
            .frame(minHeight: 44)
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .accessibilityHint("Shows all of it")
    }
}

/// A table. A chat cuts long and wide ones to the rows and columns that
/// fit; a document scrolls wide ones sideways.
struct MarkdownTableView: View {
    let table: MarkdownTable
    let style: MarkdownView.Style
    @State private var available = UIScreen.main.bounds.width - 32
    @State private var reading = false
    // The widths are measured in the current text size.
    @Environment(\.dynamicTypeSize) private var typeSize

    var body: some View {
        let natural = TableRows.widths(table)
        VStack(spacing: 0) {
            switch style {
            case .chat: cut(natural)
            case .document: whole(natural)
            }
        }
        .clipShape(RoundedRectangle(cornerRadius: 10))
        .overlay { RoundedRectangle(cornerRadius: 10).strokeBorder(Theme.border) }
        .onGeometryChange(for: CGFloat.self) { $0.size.width } action: { available = $0 }
        .fullScreenCover(isPresented: $reading) {
            MarkdownReader(title: "Table", copied: table.source) { width in
                let widths = natural.map { min($0, 320) }
                TableRows(table: table, widths: MarkdownTableView.filled(widths, to: width))
            }
        }
    }

    @ViewBuilder private func cut(_ natural: [CGFloat]) -> some View {
        let widths = MarkdownLayout.columns(natural, available: available)
        let cutColumns = widths.count < natural.count
        let cut = cutColumns || table.rows.count > MarkdownLayout.wholeRows
        TableRows(table: table, widths: widths, rows: cut ? MarkdownLayout.cutRows : nil, lineLimit: cut ? 3 : nil)
        if cut {
            Divider().overlay(Theme.border)
            OpenFooter(
                title: MarkdownLayout.tableTitle(
                    columns: natural.count, rows: table.rows.count, cutColumns: cutColumns)
            ) { reading = true }
        }
    }

    @ViewBuilder private func whole(_ natural: [CGFloat]) -> some View {
        let fitted = MarkdownLayout.columns(natural, available: available)
        if fitted.count == natural.count {
            TableRows(table: table, widths: fitted)
        } else {
            ScrollView(.horizontal) {
                TableRows(table: table, widths: natural.map { min($0, 260) })
            }
        }
    }

    /// `widths`, with what is left of `available` in the last column.
    private static func filled(_ widths: [CGFloat], to available: CGFloat) -> [CGFloat] {
        guard let last = widths.last else { return widths }
        return widths.dropLast() + [max(last, last + available - widths.reduce(0, +))]
    }
}

/// A table's header and rows, in columns of the given widths; columns
/// without one are left out.
private struct TableRows: View {
    let table: MarkdownTable
    let widths: [CGFloat]
    var rows: Int?
    var lineLimit: Int?

    private static let padding: CGFloat = 10

    var body: some View {
        VStack(spacing: 0) {
            row(table.header, header: true).background(Theme.code)
            ForEach(Array(table.rows.prefix(rows ?? table.rows.count).enumerated()), id: \.offset) { _, cells in
                Divider().overlay(Theme.border)
                row(cells, header: false)
            }
        }
        .frame(width: widths.reduce(0, +))
        .fixedSize(horizontal: false, vertical: true)
    }

    private func row(_ cells: [[MarkdownInline]], header: Bool) -> some View {
        HStack(alignment: .top, spacing: 0) {
            ForEach(Array(zip(cells, widths).enumerated()), id: \.offset) { ix, cell in
                let alignment = table.alignments[ix]
                InlineText(cell.0, font: InlineFont(style: .footnote, weight: header ? .semibold : .regular))
                    .lineLimit(lineLimit)
                    .multilineTextAlignment(
                        alignment == .center ? .center : alignment == .trailing ? .trailing : .leading)
                    .frame(
                        width: max(0, cell.1 - 2 * Self.padding),
                        alignment: alignment == .center ? .center : alignment == .trailing ? .trailing : .leading)
                    .padding(Self.padding)
            }
        }
        .accessibilityElement(children: .combine)
        .accessibilityAddTraits(header ? .isHeader : [])
    }

    /// How wide each column is with every cell on one line.
    static func widths(_ table: MarkdownTable) -> [CGFloat] {
        let size = UIFont.preferredFont(forTextStyle: .footnote).pointSize
        let bold = UIFont.systemFont(ofSize: size, weight: .semibold)
        let mono = UIFont.monospacedSystemFont(ofSize: size, weight: .regular)
        func width(_ cell: [MarkdownInline]) -> CGFloat {
            let line = NSMutableAttributedString()
            for run in cell {
                line.append(NSAttributedString(string: run.text, attributes: [.font: run.code ? mono : bold]))
            }
            return line.size().width.rounded(.up)
        }
        // Rows further down rarely are the widest, and can wrap.
        let rows = [table.header] + table.rows.prefix(100)
        return table.header.indices.map { ix in
            (rows.map { width($0[ix]) }.max() ?? 0) + 2 * padding + 1
        }
    }
}

/// A table or code on the whole screen, scrolling both ways.
struct MarkdownReader<Content: View>: View {
    let title: String
    /// What Copy copies.
    let copied: String
    /// Built for a screen of this width.
    @ViewBuilder let content: (CGFloat) -> Content
    @State private var done = false
    @Environment(\.dismiss) private var dismiss

    var body: some View {
        NavigationStack {
            GeometryReader { screen in
                ScrollView([.horizontal, .vertical]) {
                    content(screen.size.width)
                        .textSelection(.enabled)
                        .frame(minWidth: screen.size.width, minHeight: screen.size.height, alignment: .topLeading)
                }
                .defaultScrollAnchor(.topLeading)
            }
            .background(Theme.surface)
            .navigationTitle(title)
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) {
                    Button("Close") { dismiss() }
                }
                ToolbarItem(placement: .primaryAction) {
                    Button(done ? "Copied" : "Copy") {
                        UIPasteboard.general.string = copied
                        done = true
                    }
                }
            }
        }
        .privacyCovered()
    }
}

/// A picture of the session's folder. One from the web is a link, so
/// reading a reply never contacts a server by itself.
struct MarkdownImageView: View {
    let source: String
    let alt: String
    @State private var image: UIImage?
    @State private var missing = false
    @Environment(\.markdownLinks) private var links

    var body: some View {
        if let image {
            Image(uiImage: image)
                .resizable()
                .scaledToFit()
                .frame(maxWidth: image.size.width, maxHeight: 420, alignment: .leading)
                .clipShape(RoundedRectangle(cornerRadius: 8))
                .accessibilityLabel(alt.isEmpty ? "Picture" : alt)
        } else {
            HStack(alignment: .firstTextBaseline, spacing: 6) {
                Image(systemName: "photo").font(.footnote).foregroundStyle(Theme.muted).accessibilityHidden(true)
                InlineText([MarkdownInline(text: name, link: source)])
            }
            .task(id: source) { await load() }
        }
    }

    private var name: String {
        if !alt.isEmpty { return alt }
        let name = FileRef.name(source)
        return name.isEmpty ? "Picture" : name
    }

    private func load() async {
        guard case .file(let ref)? = links.target(MarkdownInline(text: name, link: source)), let read = links.read,
            let data = await read(ref)
        else { return }
        // Large photos are scaled down to what a phone shows.
        image = await UIImage(data: data)?.byPreparingThumbnail(ofSize: Self.fitting(data))
    }

    private static func fitting(_ data: Data) -> CGSize {
        let size = UIImage(data: data)?.size ?? CGSize(width: 1, height: 1)
        let scale = min(1, 1600 / max(size.width, size.height, 1))
        return CGSize(width: size.width * scale, height: size.height * scale)
    }
}
