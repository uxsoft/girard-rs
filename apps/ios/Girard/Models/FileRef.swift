import Foundation

/// A file as someone wrote it: a whole path, or the end of one. The same
/// rules as the desktop's `file_ref.rs`.
struct FileRef: Hashable, Sendable {
    var path: String
    /// The line named after it, from 1.
    var line: Int?

    /// Its own name.
    var name: String { Self.name(path) }

    /// The file inline code names, such as `session/events.rs:683`. It only
    /// has to look like one: whether it's there is found out when it's opened.
    static func parse(_ text: String) -> FileRef? {
        let ref = splitLine(text)
        return looksLikeFile(ref.path) ? ref : nil
    }

    /// The file a link leads to; its name may hold anything.
    static func parse(link: String) -> FileRef? {
        var path = link
        if link.hasPrefix("file://") {
            path = String(link.dropFirst("file://".count))
        } else if link.hasPrefix("#") || link.contains(/^[A-Za-z][A-Za-z0-9+.\-]+:/) {
            // A scheme has two letters or more; one is a Windows drive. A
            // file with a line, `a.rs:12`, isn't a scheme either.
            guard !link.hasPrefix("#"), !link.contains("://"), parse(link)?.line != nil else { return nil }
        }
        let ref = splitLine(path.removingPercentEncoding ?? path)
        return ["", ".", ".."].contains(ref.name) ? nil : ref
    }

    /// This path as a document in `folder` means it, without `.` and `..`;
    /// nil when it leads out of the checkout. A leading `/` is the checkout.
    func resolved(in folder: String) -> FileRef? {
        var parts = path.hasPrefix("/") ? [] : folder.split(separator: "/")
        for part in path.split(separator: "/") {
            switch part {
            case ".": continue
            case "..":
                guard !parts.isEmpty else { return nil }
                parts.removeLast()
            default: parts.append(part)
            }
        }
        return parts.isEmpty ? nil : FileRef(path: parts.joined(separator: "/"), line: line)
    }

    /// The last part of `path`.
    static func name(_ path: String) -> String {
        path.split(omittingEmptySubsequences: false) { $0 == "/" || $0 == "\\" }.last.map(String.init) ?? path
    }

    /// The folder `path` is in, `""` for the checkout itself.
    static func folder(_ path: String) -> String {
        path.lastIndex(of: "/").map { String(path[..<$0]) } ?? ""
    }

    /// Takes the line off the end of `text`: `:12`, `:12:5`, `:12-20`,
    /// `#L12` or `#L12-L20`.
    private static func splitLine(_ text: String) -> FileRef {
        if let match = text.wholeMatch(of: /(.+)#L(\d+)([-C].*)?/), let line = number(match.2) {
            return FileRef(path: String(match.1), line: line)
        }
        var path = text[...]
        var line: Int?
        for _ in 0..<2 {
            guard let match = path.wholeMatch(of: /(.+):(\d+)(-(\d+))?/), let first = number(match.2),
                match.4.map({ number($0) != nil }) ?? true
            else { break }
            path = match.1
            line = first
        }
        return FileRef(path: String(path), line: line)
    }

    private static func number(_ text: Substring) -> Int? {
        UInt32(text).flatMap { $0 > 0 ? Int($0) : nil }
    }

    /// Files without an extension that are named in prose.
    private static let bareNames: Set<String> = [
        "Dockerfile", "Containerfile", "Makefile", "Justfile", "Gemfile", "Rakefile", "Procfile", "LICENSE",
    ]

    private static func looksLikeFile(_ path: String) -> Bool {
        let nested = path.contains("/") || path.contains("\\")
        if path.utf8.count > 400 || path.hasPrefix("-") || path.contains("://")
            || path.contains(where: { $0.isWhitespace || "<>|\"'*?{}$=;,&`!".contains($0) })
            // Calls and indexing; but routes are named `app/[slug]/page.tsx`.
            || (!nested && path.contains(where: { "()[]".contains($0) }))
        {
            return false
        }
        let name = Self.name(path)
        guard let dot = name.lastIndex(of: ".") else { return bareNames.contains(name) }
        let ending = name[name.index(after: dot)...]
        return (1...12).contains(ending.utf8.count)
            && ending.allSatisfy { $0.isASCII && ($0.isLetter || $0.isNumber || $0 == "_" || $0 == "-") }
            && ending.contains { $0.isASCII && $0.isLetter }
    }
}
