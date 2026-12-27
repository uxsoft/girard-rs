import Foundation

// A session's files and local servers. Since 1.8.

/// A file or folder of a session's checkout.
public struct FileEntry: Codable, Sendable, Equatable {
    public var name: String
    /// Relative to the checkout.
    public var path: String
    public var dir: Bool
    /// How the file changed on its branch, or since the last commit.
    public var status: ChangedFile.Status?
    /// How many changed files a folder holds.
    public var changed: UInt32

    public init(name: String, path: String, dir: Bool = false, status: ChangedFile.Status? = nil, changed: UInt32 = 0) {
        self.name = name
        self.path = path
        self.dir = dir
        self.status = status
        self.changed = changed
    }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        name = try c.decode(String.self, forKey: .name)
        path = try c.decode(String.self, forKey: .path)
        dir = try c.decode(Bool.self, forKey: .dir, default: false)
        status = try c.decodeIfPresent(ChangedFile.Status.self, forKey: .status)
        changed = try c.decode(UInt32.self, forKey: .changed, default: 0)
    }
}

/// A program listening on a port of the computer.
public struct LocalServer: Codable, Sendable, Equatable {
    public var port: UInt16
    /// The program's name.
    public var process: String

    public init(port: UInt16, process: String) {
        self.port = port
        self.process = process
    }
}

/// Limits of a tunnel to a local server.
public enum TunnelLimits {
    /// Most bytes in one `tunnel.write`.
    public static let chunk = 32 * 1024
}
