import Foundation

/// How much of a table or code block a chat shows before "Open".
enum MarkdownLayout {
    static let wholeRows = 5
    static let cutRows = 4
    static let wholeLines = 4
    static let cutLines = 3
    /// The narrowest a column gets when its text is longer.
    static let narrowColumn: CGFloat = 104

    /// The widths of the columns that fit in `available`, from the first,
    /// filling it; at least one. `natural` is each column on one line.
    static func columns(_ natural: [CGFloat], available: CGFloat) -> [CGFloat] {
        guard !natural.isEmpty else { return [] }
        let narrow = natural.map { min($0, narrowColumn) }
        var shown = 0
        var used: CGFloat = 0
        while shown < narrow.count, shown == 0 || used + narrow[shown] <= available {
            used += narrow[shown]
            shown += 1
        }
        var spare = max(0, available - used)
        let wanted = zip(natural, narrow).prefix(shown).map { $0 - $1 }
        let sum = wanted.reduce(0, +)
        let given = min(spare, sum)
        spare -= given
        return (0..<shown).map { ix in
            narrow[ix] + (sum > 0 ? given * wanted[ix] / sum : 0) + spare / CGFloat(shown)
        }
    }

    static func lines(_ code: String) -> [Substring] {
        code.split(separator: "\n", omittingEmptySubsequences: false)
    }

    /// "Rust · 7 lines".
    static func codeTitle(language: String?, lines: Int) -> String {
        "\(languageName(language)) · \(lines) \(lines == 1 ? "line" : "lines")"
    }

    static func tableTitle(columns: Int, rows: Int, cutColumns: Bool) -> String {
        cutColumns
            ? "Table · \(columns) \(columns == 1 ? "column" : "columns")" : "Table · \(rows) \(rows == 1 ? "row" : "rows")"
    }

    static func languageName(_ language: String?) -> String {
        guard let language, !language.isEmpty else { return "Code" }
        let names = [
            "js": "JavaScript", "javascript": "JavaScript", "ts": "TypeScript", "typescript": "TypeScript", "jsx": "JSX",
            "tsx": "TSX", "py": "Python", "rs": "Rust", "sh": "Shell", "bash": "Shell", "zsh": "Shell", "shell": "Shell",
            "fish": "Shell", "console": "Shell", "json": "JSON", "yaml": "YAML", "yml": "YAML", "toml": "TOML", "html": "HTML",
            "css": "CSS", "scss": "SCSS", "sql": "SQL", "xml": "XML", "md": "Markdown", "markdown": "Markdown", "cpp": "C++",
            "cs": "C#", "csharp": "C#", "objc": "Objective-C", "kt": "Kotlin", "rb": "Ruby", "php": "PHP", "text": "Text",
            "txt": "Text", "plaintext": "Text", "diff": "Diff", "graphql": "GraphQL", "mermaid": "Mermaid",
        ]
        return names[language.lowercased()] ?? language.prefix(1).uppercased() + language.dropFirst()
    }
}
