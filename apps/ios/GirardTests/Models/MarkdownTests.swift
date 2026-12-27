import Foundation
import Testing

@testable import Girard

@MainActor @Suite struct MarkdownTests {
    func text(_ string: String) -> [MarkdownInline] { [MarkdownInline(text: string)] }
    func item(_ string: String, done: Bool? = nil) -> MarkdownListItem {
        MarkdownListItem(done: done, blocks: [.paragraph(text(string))])
    }

    @Test func blocks() {
        let source = """
            # Search across sessions #

            Index every **saved** transcript
            in SQLite FTS5.

            1. Add `search_index.rs`.
            2. Index transcripts
               when they’re saved.

            - a bullet

            > quoted
            > twice
            >
            > - inside

            ```rust
            fn main() {}

            ```
            ---
            """
        #expect(
            MarkdownParser.blocks(source) == [
                .heading(level: 1, text: text("Search across sessions")),
                // Lines wrapped in the source flow together.
                .paragraph([
                    MarkdownInline(text: "Index every "), MarkdownInline(text: "saved", bold: true),
                    MarkdownInline(text: " transcript in SQLite FTS5."),
                ]),
                .list(
                    start: 1,
                    items: [
                        MarkdownListItem(blocks: [
                            .paragraph([
                                MarkdownInline(text: "Add "), MarkdownInline(text: "search_index.rs", code: true),
                                MarkdownInline(text: "."),
                            ])
                        ]), item("Index transcripts when they’re saved."),
                    ]),
                .list(start: nil, items: [item("a bullet")]),
                .quote([.paragraph(text("quoted twice")), .list(start: nil, items: [item("inside")])]),
                .code(language: "rust", text: "fn main() {}\n"),
                .rule,
            ])
        #expect(MarkdownParser.blocks("#hashtag") == [.paragraph(text("#hashtag"))])
        #expect(MarkdownParser.blocks("") == [])
        // Straight quotes and dashes stay: they may be a command.
        #expect(MarkdownParser.blocks("run \"a\" --all") == [.paragraph(text("run \"a\" --all"))])
    }

    @Test func nestedAndTaskLists() {
        let source = """
            - [x] Write the exporter
              - [ ] Keep output short

              ```sh
              make
              ```
            3) third
            """
        #expect(
            MarkdownParser.blocks(source) == [
                .list(
                    start: nil,
                    items: [
                        MarkdownListItem(
                            done: true,
                            blocks: [
                                .paragraph(text("Write the exporter")),
                                .list(start: nil, items: [item("Keep output short", done: false)]),
                                .code(language: "sh", text: "make"),
                            ])
                    ]),
                .list(start: 3, items: [item("third")]),
            ])
    }

    @Test func tables() throws {
        let source = """
            | Format | Size | Note |
            |---|--:|:-:|
            | **HTML** | 212 KB | a \\| b |
            | Text |
            """
        guard case .table(let table)? = MarkdownParser.blocks(source).first else {
            Issue.record("expected a table")
            return
        }
        #expect(table.alignments == [.leading, .trailing, .center])
        #expect(table.header == [text("Format"), text("Size"), text("Note")])
        #expect(table.rows[0] == [[MarkdownInline(text: "HTML", bold: true)], text("212 KB"), text("a | b")])
        #expect(table.rows[1] == [text("Text"), [], []])
        #expect(
            table.source == """
                | Format | Size | Note |
                | --- | ---: | :---: |
                | HTML | 212 KB | a \\| b |
                | Text |  |  |
                """)
        // While it streams in, the header alone is still text.
        #expect(MarkdownParser.blocks("| Format | Size |") == [.paragraph(text("| Format | Size |"))])
    }

    @Test func unfinishedReplies() {
        #expect(MarkdownParser.blocks("```\nunclosed") == [.code(language: nil, text: "unclosed")])
        #expect(MarkdownParser.blocks("a **bold") == [.paragraph(text("a **bold"))])
    }

    @Test func inlineStyles() {
        #expect(
            MarkdownParser.blocks("~~old~~ *new*  \nline <kbd>K</kbd><br>end") == [
                .paragraph([
                    MarkdownInline(text: "old", strikethrough: true), MarkdownInline(text: " "),
                    MarkdownInline(text: "new", italic: true), MarkdownInline(text: "\nline <kbd>K</kbd>\nend"),
                ])
            ])
        #expect(
            MarkdownParser.blocks("Before ![A chart](a.png) after") == [
                .paragraph(text("Before")), .image(source: "a.png", alt: "A chart"), .paragraph(text("after")),
            ])
        #expect(MarkdownParser.blocks("<!-- hidden -->\n\nshown") == [.paragraph(text("shown"))])
    }

    @Test func bareAddressesAreLinks() {
        func links(_ source: String) -> [String?] {
            guard case .paragraph(let runs)? = MarkdownParser.blocks(source).first else { return [] }
            return runs.filter { $0.link != nil }.map(\.link)
        }
        #expect(links("At http://localhost:5173, or https://a.b/c_(d).") == ["http://localhost:5173", "https://a.b/c_(d)"])
        #expect(links("(see https://a.b/c)") == ["https://a.b/c"])
        #expect(links("[one](https://a.b) `https://c.d`") == ["https://a.b"])
        #expect(links("no http:// here") == [])
    }

    @Test func deepNestingEnds() {
        let blocks = MarkdownParser.blocks(String(repeating: "> ", count: 60) + "deep")
        var depth = 0
        var next = blocks.first
        while case .quote(let inner)? = next {
            depth += 1
            next = inner.first
        }
        #expect(depth == 12)
    }

    @Test func keepsWhatWasParsedLately() {
        let cache = MarkdownCache(limit: 3)
        for ix in 0..<10 {
            #expect(cache.blocks("\(ix)") == [.paragraph(text("\(ix)"))])
        }
        #expect(cache.count == 3)
        #expect(cache.blocks("9") == [.paragraph(text("9"))] && cache.count == 3)
    }

    // MARK: Links

    /// The desktop's cases, from `file_ref.rs`.
    @Test func inlineCodeThatNamesFiles() {
        for (text, path, line) in [
            ("session/events.rs:683", "session/events.rs", 683), ("composer.rs", "composer.rs", nil),
            ("src/a.rs:12:5", "src/a.rs", 12), ("src/a.rs:12-20", "src/a.rs", 12), ("src/a.rs#L7-L9", "src/a.rs", 7),
            ("./a/b.tsx", "./a/b.tsx", nil), ("/tmp/out.log", "/tmp/out.log", nil),
            ("app/[slug]/page.tsx", "app/[slug]/page.tsx", nil), (".gitignore", ".gitignore", nil),
            ("docker/Dockerfile", "docker/Dockerfile", nil), ("C:\\code\\a.rs:3", "C:\\code\\a.rs", 3),
            ("@scope/pkg/index.js", "@scope/pkg/index.js", nil),
        ] as [(String, String, Int?)] {
            #expect(FileRef.parse(text) == FileRef(path: path, line: line), "\(text)")
        }
        for text in [
            "cargo test", "self.queue()", "items[0].x", "v1.2.3", "0.5", "https://example.com/a.js", "--config=a.toml",
            "-a.rs", "src/session", "*.rs", "main", "...", "12:30", "",
        ] {
            #expect(FileRef.parse(text) == nil, "\(text)")
        }
        #expect(FileRef(path: "a/b.rs").name == "b.rs" && FileRef.folder("a/b.rs") == "a" && FileRef.folder("b.rs") == "")
    }

    @Test func linksToFiles() {
        #expect(FileRef.parse(link: "src/a.rs#L12") == FileRef(path: "src/a.rs", line: 12))
        #expect(FileRef.parse(link: "a.rs:12") == FileRef(path: "a.rs", line: 12))
        #expect(FileRef.parse(link: "file:///tmp/my%20chart.txt:4") == FileRef(path: "/tmp/my chart.txt", line: 4))
        #expect(FileRef.parse(link: "docs/LICENSE") == FileRef(path: "docs/LICENSE"))
        for link in ["https://example.com/a.rs", "mailto:me@example.com", "#usage", "docs/", "tel:123", "javascript:a.b"] {
            #expect(FileRef.parse(link: link) == nil, "\(link)")
        }
    }

    func target(_ link: String, folder: String? = nil) -> MarkdownTarget? {
        MarkdownTarget(MarkdownInline(text: "x", link: link), folder: folder)
    }

    @Test func whereLinksLead() throws {
        #expect(target("https://a.b/c") == .web(try #require(URL(string: "https://a.b/c"))))
        #expect(target("http://localhost:5173/app?x=1#y") == .server(port: 5173, path: "/app?x=1#y"))
        #expect(target("http://127.0.0.1:8080") == .server(port: 8080, path: ""))
        #expect(target("http://localhost.evil.com:5173") == .web(try #require(URL(string: "http://localhost.evil.com:5173"))))
        #expect(target("docs/a.md") == .file(FileRef(path: "docs/a.md")))
        // Addresses that start something in another app do nothing.
        for link in ["shortcuts://run", "tel:123", "girard-open://file?path=a", "javascript:alert(1)", "#part"] {
            #expect(target(link) == nil, "\(link)")
        }
        // A document's links start at its folder; its `/` is the checkout.
        #expect(target("../reports/./b.html", folder: "docs") == .file(FileRef(path: "reports/b.html")))
        #expect(target("/README.md", folder: "docs") == .file(FileRef(path: "README.md")))
        #expect(target("../../secret", folder: "docs") == nil)
        #expect(MarkdownTarget(MarkdownInline(text: "a.rs:3", code: true)) == .file(FileRef(path: "a.rs", line: 3)))
        #expect(MarkdownTarget(MarkdownInline(text: "a.rs")) == nil)
    }

    @Test func targetsSurviveText() throws {
        for target: MarkdownTarget in [
            .web(try #require(URL(string: "https://a.b/c?d=e"))), .file(FileRef(path: "a b/ü&c+d.rs", line: 7)),
            .file(FileRef(path: "a.rs")), .server(port: 5173, path: "/x?y=1&z=2#w"),
        ] {
            #expect(MarkdownTarget(url: target.url) == target)
        }
    }

    // MARK: Layout

    @Test func columnsThatFit() {
        // Short columns share what is left over.
        #expect(MarkdownLayout.columns([50, 50], available: 200) == [100, 100])
        // Long text wraps before a column is cut.
        #expect(MarkdownLayout.columns([60, 500], available: 300) == [60, 240])
        // Three of these four fit.
        let cut = MarkdownLayout.columns([104, 104, 104, 104], available: 358)
        #expect(cut.count == 3 && abs(cut.reduce(0, +) - 358) < 0.01)
        #expect(MarkdownLayout.columns([400], available: 50) == [104])
        #expect(MarkdownLayout.columns([], available: 50) == [])
    }

    @Test func titles() {
        #expect(MarkdownLayout.codeTitle(language: "rust", lines: 7) == "Rust · 7 lines")
        #expect(MarkdownLayout.codeTitle(language: nil, lines: 1) == "Code · 1 line")
        #expect(MarkdownLayout.tableTitle(columns: 4, rows: 3, cutColumns: true) == "Table · 4 columns")
        #expect(MarkdownLayout.tableTitle(columns: 2, rows: 9, cutColumns: false) == "Table · 9 rows")
        #expect(MarkdownLayout.languageName("tsx") == "TSX")
    }
}
