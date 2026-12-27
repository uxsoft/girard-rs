import Foundation
import GirardKit
import Observation

/// A screen of the Files sheet.
enum FilesRoute: Hashable, Sendable {
    /// `""` is the checkout.
    case folder(String)
    /// The folder a file is in, as far as the file has been found.
    case around(FileRef)
    case file(FileRef)
    case server(port: UInt16, path: String)
}

/// A file as the computer sent it.
struct RemoteFile: Equatable, Sendable {
    /// Its whole path in the checkout, whatever part of it was asked for.
    var path: String
    var mime: String
    var data: Data

    var name: String { FileRef.name(path) }
}

/// A session's folder, read a folder at a time, and the servers it runs.
@MainActor @Observable final class FilesModel {
    struct Listing: Equatable {
        var entries: [FileEntry] = []
        /// Whether there are more than the computer lists.
        var more = false
    }

    let host: HostModel
    let sessionId: String
    private(set) var folders: [String: Listing] = [:]
    /// Why a folder can't be shown.
    private(set) var failures: [String: String] = [:]
    private(set) var servers: [LocalServer] = []
    var query = ""
    /// What the last search found; nil while there is none.
    private(set) var found: Listing?
    private(set) var searchFailure: String?
    /// Where files asked for by a part of their path turned out to be.
    private(set) var places: [String: String] = [:]

    init(host: HostModel, sessionId: String) {
        self.host = host
        self.sessionId = sessionId
    }

    /// The name of the session's folder.
    var root: String {
        host.project(host.sessions[sessionId]?.projectId)?.name ?? "Session folder"
    }

    var trimmedQuery: String { query.trimmingCharacters(in: .whitespacesAndNewlines) }

    /// The folder `ref` is in, once it was read, or as it was written.
    func folder(of ref: FileRef) -> String {
        FileRef.folder(places[ref.path] ?? (ref.path.hasPrefix("/") ? "" : ref.path))
    }

    func load(_ folder: String) async {
        do {
            let reply = try await host.request(.filesList(sessionId: sessionId, path: folder))
            guard case .files(let entries, let more) = reply else { return }
            folders[folder] = Listing(entries: entries, more: more)
            failures[folder] = nil
        } catch is CancellationError {
        } catch HostConnectionError.rpc(let error) {
            // Gone since it was listed.
            folders[folder] = nil
            failures[folder] = error.message
        } catch {
            failures[folder] = TranscriptModel.message(error, host: host.name)
        }
    }

    func loadServers() async {
        guard host.hasServers else { return }
        if case .servers(let servers)? = try? await host.request(.serversList(sessionId: sessionId)) {
            self.servers = servers
        }
    }

    /// Searches for ``query`` after `pause`, so typing on cancels it.
    func search(after pause: Duration = .milliseconds(200)) async {
        let query = trimmedQuery
        guard !query.isEmpty else {
            found = nil
            searchFailure = nil
            return
        }
        do {
            try await Task.sleep(for: pause)
            let reply = try await host.request(.filesFind(sessionId: sessionId, query: query))
            guard !Task.isCancelled, case .files(let entries, let more) = reply else { return }
            found = Listing(entries: entries, more: more)
            searchFailure = nil
        } catch is CancellationError {
        } catch {
            guard !Task.isCancelled else { return }
            searchFailure = TranscriptModel.message(error, host: host.name)
        }
    }

    /// Reads a file; `exact` takes the path as it is, without looking for
    /// one that ends in it.
    func read(_ path: String, exact: Bool = false) async throws -> RemoteFile {
        let reply = try await host.request(.fileRead(sessionId: sessionId, path: path, exact: exact))
        guard case .file(let name, let mime, let data) = reply else {
            throw HostConnectionError.unexpected("expected a file")
        }
        if !exact {
            places[path] = name
        }
        return RemoteFile(path: name, mime: mime, data: data)
    }
}

/// Words and symbols for files.
enum FilesText {
    /// "New" or "Changed"; nil for a file that is neither.
    static func badge(_ entry: FileEntry) -> String? {
        switch entry.status {
        case .added: "New"
        case .modified, .renamed: "Changed"
        default: nil
        }
    }

    static func changed(_ count: UInt32) -> String? {
        count == 0 ? nil : "\(count) changed"
    }

    static func symbol(_ entry: FileEntry) -> String {
        if entry.dir { return "folder" }
        switch FileRef.name(entry.path).split(separator: ".").last?.lowercased() {
        case "png", "jpg", "jpeg", "gif", "webp", "heic", "svg", "ico": return "photo"
        case "html", "htm": return "globe"
        default: return "doc"
        }
    }

    /// A port someone typed: `5173`, `:5173` or `localhost:5173/app`.
    static func port(_ text: String) -> (port: UInt16, path: String)? {
        var text = text.trimmingCharacters(in: .whitespacesAndNewlines)
        if text.hasPrefix(":") { text.removeFirst() }
        if let port = UInt16(text), port > 0 { return (port, "") }
        let url = URL(string: text.contains("://") ? text : "http://\(text)")
        return url.flatMap(MarkdownTarget.server).map { (port: $0.0, path: $0.1) }
    }
}

/// One file, as it is shown. Read again when the agent changed something.
@MainActor @Observable final class PreviewModel {
    enum Content: Equatable, Sendable {
        case markdown([MarkdownBlock])
        /// HTML, SVG and PDF: WebKit asks for it by itself.
        case web
        case image(Data)
        case text([String])
        case other
    }

    let files: FilesModel
    let ref: FileRef
    private(set) var file: RemoteFile?
    private(set) var content: Content?
    private(set) var failure: String?
    /// Bumped when what is shown changed.
    private(set) var version = 0
    /// A copy to hand to other apps, while the preview is open.
    private(set) var shared: SharedCopy?

    init(files: FilesModel, ref: FileRef) {
        self.files = files
        self.ref = ref
    }

    var name: String { file?.name ?? ref.name }
    var folder: String {
        let folder = files.folder(of: ref)
        return folder.isEmpty ? files.root : folder
    }

    func load() async {
        do {
            let file = try await files.read(ref.path)
            failure = nil
            // A page may load other files, which can be what changed.
            guard file != self.file || content == .web else { return }
            let content = await Task.detached { Self.content(of: file) }.value
            guard !Task.isCancelled else { return }
            if file != self.file {
                shared = try? SharedCopy(file)
            }
            self.file = file
            self.content = content
            version += 1
        } catch is CancellationError {
        } catch HostConnectionError.rpc(let error) {
            file = nil
            content = nil
            shared = nil
            failure = error.message
        } catch {
            // What was read stays while the computer is away.
            failure = TranscriptModel.message(error, host: files.host.name)
        }
    }

    /// Longer Markdown shows as text, so laying it out doesn't stall.
    private nonisolated static let maxMarkdown = 1024 * 1024

    nonisolated static func content(of file: RemoteFile) -> Content {
        switch file.mime {
        case "text/html", "application/xhtml+xml", "image/svg+xml", "application/pdf":
            return .web
        case let mime where mime.hasPrefix("image/"):
            return .image(file.data)
        default: break
        }
        guard !file.data.prefix(8000).contains(0), let text = String(data: file.data, encoding: .utf8) else {
            return .other
        }
        if file.mime == "text/markdown", file.data.count <= maxMarkdown {
            return .markdown(MarkdownParser.blocks(text))
        }
        var lines = text.split(omittingEmptySubsequences: false, whereSeparator: \.isNewline).map(String.init)
        if lines.count > 1, lines.last?.isEmpty == true {
            lines.removeLast()
        }
        return .text(lines)
    }
}

/// A file's copy in a folder of its own, deleted with this object.
final class SharedCopy: Sendable {
    let url: URL
    private let folder: URL

    init(_ file: RemoteFile) throws {
        folder = FileManager.default.temporaryDirectory.appendingPathComponent(
            "share-\(UUID().uuidString)", isDirectory: true)
        url = folder.appendingPathComponent(file.name)
        try FileManager.default.createDirectory(at: folder, withIntermediateDirectories: true)
        #if os(iOS)
            try file.data.write(to: url, options: .completeFileProtection)
        #else
            try file.data.write(to: url)
        #endif
    }

    deinit {
        try? FileManager.default.removeItem(at: folder)
    }
}

/// The addresses a page in the session's folder has, `girard-file://session/`
/// followed by its path.
enum PageAddress {
    static let scheme = "girard-file"
    private static let host = "session"

    static func url(_ path: String) -> URL {
        var parts = URLComponents()
        parts.scheme = scheme
        parts.host = host
        parts.path = "/" + path
        return parts.url!
    }

    /// The file `url` names, nil for another kind of address.
    static func path(_ url: URL) -> String? {
        guard url.scheme == scheme, url.host == host else { return nil }
        let path = url.path.drop { $0 == "/" }
        return path.isEmpty ? nil : String(path)
    }

    /// A page may use the web's scripts, styles and pictures, as reports do,
    /// but its scripts can't send what they read elsewhere.
    static let policy = "connect-src 'self' \(scheme): data: blob:; form-action 'none'"

    static func headers(for file: RemoteFile) -> [String: String] {
        let text = file.mime.hasPrefix("text/") || file.mime.contains("json") || file.mime.contains("javascript")
        return [
            "Content-Type": text ? "\(file.mime); charset=utf-8" : file.mime, "Content-Length": String(file.data.count),
            "Cache-Control": "no-store", "Content-Security-Policy": policy,
        ]
    }
}
