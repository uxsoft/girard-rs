import Foundation

/// Where a tapped piece of Markdown leads.
enum MarkdownTarget: Hashable, Sendable {
    /// Safari, or Mail.
    case web(URL)
    case file(FileRef)
    /// A page of a server on the computer.
    case server(port: UInt16, path: String)

    /// Where `inline` leads. In a document, links are meant from its
    /// `folder`; a chat has none. Other kinds of address, which could start
    /// something in another app, lead nowhere.
    init?(_ inline: MarkdownInline, folder: String? = nil) {
        guard let link = inline.link else {
            guard inline.code, let ref = FileRef.parse(inline.text) else { return nil }
            self = .file(ref)
            return
        }
        if let url = URL(string: link), let scheme = url.scheme?.lowercased(), url.host != nil || scheme == "mailto" {
            switch scheme {
            case "http", "https":
                if let (port, path) = Self.server(url) {
                    self = .server(port: port, path: path)
                } else {
                    self = .web(url)
                }
                return
            case "mailto":
                self = .web(url)
                return
            case "file": break
            default: return nil
            }
        }
        guard let ref = FileRef.parse(link: link) else { return nil }
        if let folder, !link.hasPrefix("file:") {
            guard let resolved = ref.resolved(in: folder) else { return nil }
            self = .file(resolved)
        } else {
            self = .file(ref)
        }
    }

    /// The port and the rest of an address on the computer itself.
    static func server(_ url: URL) -> (UInt16, String)? {
        guard url.scheme?.lowercased() == "http", let host = url.host?.lowercased(),
            ["localhost", "127.0.0.1", "0.0.0.0", "::1", "[::1]"].contains(host),
            let port = UInt16(exactly: url.port ?? 80), port > 0
        else { return nil }
        let parts = URLComponents(url: url, resolvingAgainstBaseURL: false)
        var path = parts?.percentEncodedPath ?? ""
        if let query = parts?.percentEncodedQuery { path += "?\(query)" }
        if let fragment = parts?.percentEncodedFragment { path += "#\(fragment)" }
        return (port, path)
    }

    // MARK: In text

    /// Text only holds addresses, so files and servers get one the app reads back.
    private static let scheme = "girard-open"

    var url: URL {
        var parts = URLComponents()
        parts.scheme = Self.scheme
        switch self {
        case .web(let url): return url
        case .file(let ref):
            parts.host = "file"
            parts.queryItems = [
                URLQueryItem(name: "path", value: ref.path), URLQueryItem(name: "line", value: ref.line.map(String.init)),
            ]
        case .server(let port, let path):
            parts.host = "server"
            parts.queryItems = [
                URLQueryItem(name: "path", value: path), URLQueryItem(name: "port", value: String(port)),
            ]
        }
        return parts.url!
    }

    init(url: URL) {
        self = .web(url)
        guard url.scheme == Self.scheme, let parts = URLComponents(url: url, resolvingAgainstBaseURL: false) else { return }
        let value = { (name: String) in parts.queryItems?.first { $0.name == name }?.value }
        guard let path = value("path") else { return }
        if parts.host == "file" {
            self = .file(FileRef(path: path, line: value("line").flatMap { Int($0) }))
        } else if let port = value("port").flatMap({ UInt16($0) }) {
            self = .server(port: port, path: path)
        }
    }
}
