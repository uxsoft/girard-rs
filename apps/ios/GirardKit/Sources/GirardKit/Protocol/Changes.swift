import Foundation

// What changed in a session's checkout, and the agent's task list. Since 1.7.

/// How far an agent is through its task list.
public struct TaskProgress: Codable, Sendable, Equatable {
    public var done: UInt32
    public var total: UInt32
    /// The task it is on.
    public var step: String?

    public init(done: UInt32, total: UInt32, step: String? = nil) {
        self.done = done
        self.total = total
        self.step = step
    }
}

/// One item of an agent's task list.
public struct AgentTask: Codable, Sendable, Equatable {
    public enum Status: String, Codable, Sendable, Equatable {
        case pending
        case inProgress = "in_progress"
        case completed, unknown

        public init(from decoder: Decoder) throws {
            self = Self(rawValue: try decoder.singleValueContainer().decode(String.self)) ?? .unknown
        }
    }

    public var text: String
    /// Its label while in progress, such as "Running the tests".
    public var active: String
    public var status: Status

    public init(text: String, active: String, status: Status) {
        self.text = text
        self.active = active
        self.status = status
    }
}

/// The files changed in a session's checkout.
public struct Changes: Codable, Sendable, Equatable {
    /// The branch a ticket's changes are compared with; without it they are
    /// the uncommitted ones.
    public var target: String?
    public var files: [ChangedFile]

    public init(target: String? = nil, files: [ChangedFile]) {
        self.target = target
        self.files = files
    }
}

public struct ChangedFile: Codable, Sendable, Equatable {
    public enum Status: String, Codable, Sendable, Equatable {
        case added, modified, deleted, renamed, unknown

        public init(from decoder: Decoder) throws {
            self = Self(rawValue: try decoder.singleValueContainer().decode(String.self)) ?? .unknown
        }
    }

    /// Relative to the checkout.
    public var path: String
    /// Its path before a rename.
    public var oldPath: String?
    public var status: Status
    public var added: UInt32
    public var removed: UInt32
    public var binary: Bool

    public init(
        path: String, oldPath: String? = nil, status: Status, added: UInt32 = 0, removed: UInt32 = 0,
        binary: Bool = false
    ) {
        self.path = path
        self.oldPath = oldPath
        self.status = status
        self.added = added
        self.removed = removed
        self.binary = binary
    }

    enum CodingKeys: String, CodingKey {
        case path
        case oldPath = "old_path"
        case status, added, removed, binary
    }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        path = try c.decode(String.self, forKey: .path)
        oldPath = try c.decodeIfPresent(String.self, forKey: .oldPath)
        status = try c.decode(Status.self, forKey: .status)
        added = try c.decode(UInt32.self, forKey: .added)
        removed = try c.decode(UInt32.self, forKey: .removed)
        binary = try c.decode(Bool.self, forKey: .binary, default: false)
    }
}

/// The lines changed in a file.
public struct FileDiff: Codable, Sendable, Equatable {
    public var file: ChangedFile
    public var hunks: [DiffHunk]
    /// Lines left out of `hunks`.
    public var hidden: UInt32
    /// Why there are no lines, such as a file too large to read.
    public var note: String?

    public init(file: ChangedFile, hunks: [DiffHunk], hidden: UInt32 = 0, note: String? = nil) {
        self.file = file
        self.hunks = hunks
        self.hidden = hidden
        self.note = note
    }

    enum CodingKeys: String, CodingKey {
        case file, hunks, hidden, note
    }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        file = try c.decode(ChangedFile.self, forKey: .file)
        hunks = try c.decode([DiffHunk].self, forKey: .hunks)
        hidden = try c.decode(UInt32.self, forKey: .hidden, default: 0)
        note = try c.decodeIfPresent(String.self, forKey: .note)
    }
}

public struct DiffHunk: Codable, Sendable, Equatable {
    /// `@@ -1,2 +1,3 @@ fn main()`; empty when the place isn't known.
    public var header: String
    public var lines: [DiffLine]

    public init(header: String, lines: [DiffLine]) {
        self.header = header
        self.lines = lines
    }
}

public struct DiffLine: Codable, Sendable, Equatable {
    public enum Kind: String, Codable, Sendable, Equatable {
        case context, added, removed
        /// A remark about the lines, such as a missing newline at the end.
        case note
        case unknown

        public init(from decoder: Decoder) throws {
            self = Self(rawValue: try decoder.singleValueContainer().decode(String.self)) ?? .unknown
        }
    }

    public var kind: Kind
    /// Its number before the change.
    public var old: UInt32?
    /// Its number after it.
    public var new: UInt32?
    public var text: String

    public init(_ kind: Kind, old: UInt32? = nil, new: UInt32? = nil, _ text: String) {
        self.kind = kind
        self.old = old
        self.new = new
        self.text = text
    }
}
