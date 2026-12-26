import Foundation

// Creating and cloning projects. All since 1.6.

/// The answer to `project.options`.
public struct ProjectOptions: Codable, Sendable, Equatable {
    /// The name of the folder new projects go to, never its path.
    public var folder: String
    /// Accounts to clone as.
    public var accounts: [String]
    /// Who a new repository can belong to: the accounts and their
    /// organizations.
    public var owners: [RepoOwner]
    /// The ``RepoOwner/id`` last created under.
    public var owner: String?
    /// Whether the last project got a GitHub repository.
    public var github: Bool
    /// Whether the last repository was private.
    public var `private`: Bool
    /// Why there are no accounts.
    public var notice: String?
    /// Projects being created, and those that ended lately.
    public var jobs: [ProjectJob]

    public init(
        folder: String, accounts: [String] = [], owners: [RepoOwner] = [], owner: String? = nil, github: Bool,
        private: Bool, notice: String? = nil, jobs: [ProjectJob] = []
    ) {
        self.folder = folder
        self.accounts = accounts
        self.owners = owners
        self.owner = owner
        self.github = github
        self.private = `private`
        self.notice = notice
        self.jobs = jobs
    }

    enum CodingKeys: String, CodingKey {
        case folder, accounts, owners, owner, github, `private`, notice, jobs
    }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        folder = try c.decode(String.self, forKey: .folder)
        accounts = try c.decode([String].self, forKey: .accounts)
        owners = try c.decode([RepoOwner].self, forKey: .owners)
        owner = try c.decodeIfPresent(String.self, forKey: .owner)
        github = try c.decode(Bool.self, forKey: .github)
        `private` = try c.decode(Bool.self, forKey: .private)
        notice = try c.decodeIfPresent(String.self, forKey: .notice)
        jobs = try c.decode([ProjectJob].self, forKey: .jobs, default: [])
    }

    public func encode(to encoder: Encoder) throws {
        var c = encoder.container(keyedBy: CodingKeys.self)
        try c.encode(folder, forKey: .folder)
        try c.encode(accounts, forKey: .accounts)
        try c.encode(owners, forKey: .owners)
        try c.encodeIfPresent(owner, forKey: .owner)
        try c.encode(github, forKey: .github)
        try c.encode(`private`, forKey: .private)
        try c.encodeIfPresent(notice, forKey: .notice)
        if !jobs.isEmpty { try c.encode(jobs, forKey: .jobs) }
    }
}

public struct RepoOwner: Codable, Sendable, Equatable, Hashable, Identifiable {
    public var id: String
    public var label: String

    public init(id: String, label: String) {
        self.id = id
        self.label = label
    }
}

/// The GitHub repository a new project gets.
public struct NewRepo: Codable, Sendable, Equatable {
    /// A ``RepoOwner/id``.
    public var owner: String
    public var `private`: Bool

    public init(owner: String, private: Bool) {
        self.owner = owner
        self.private = `private`
    }
}

public struct RepoSummary: Codable, Sendable, Equatable, Hashable, Identifiable {
    /// `owner/name`.
    public var name: String
    public var description: String?
    public var `private`: Bool
    /// Unix milliseconds.
    public var pushedAt: Int64?

    public var id: String { name }

    public init(name: String, description: String? = nil, private: Bool, pushedAt: Int64? = nil) {
        self.name = name
        self.description = description
        self.private = `private`
        self.pushedAt = pushedAt
    }

    enum CodingKeys: String, CodingKey {
        case name, description, `private`
        case pushedAt = "pushed_at"
    }
}

/// A project being created or cloned.
public struct ProjectJob: Codable, Sendable, Equatable, Identifiable {
    public var id: String
    /// The project's name.
    public var name: String
    public var state: JobState

    public init(id: String, name: String, state: JobState) {
        self.id = id
        self.name = name
        self.state = state
    }
}

public enum JobState: Codable, Sendable, Equatable {
    /// `step` is what it is doing, such as git's last progress line.
    case running(step: String)
    case failed(message: String)
    /// `warning` is what went wrong once the project was there.
    case done(projectId: String, warning: String?)
    case unknown

    enum CodingKeys: String, CodingKey {
        case step, message
        case projectId = "project_id"
        case warning
    }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        switch try decoder.tag("state") {
        case "running": self = .running(step: try c.decode(String.self, forKey: .step))
        case "failed": self = .failed(message: try c.decode(String.self, forKey: .message))
        case "done":
            self = .done(
                projectId: try c.decode(String.self, forKey: .projectId),
                warning: try c.decodeIfPresent(String.self, forKey: .warning))
        default: self = .unknown
        }
    }

    public func encode(to encoder: Encoder) throws {
        var c = encoder.container(keyedBy: CodingKeys.self)
        let state: String
        switch self {
        case .running(let step):
            state = "running"
            try c.encode(step, forKey: .step)
        case .failed(let message):
            state = "failed"
            try c.encode(message, forKey: .message)
        case .done(let projectId, let warning):
            state = "done"
            try c.encode(projectId, forKey: .projectId)
            try c.encodeIfPresent(warning, forKey: .warning)
        case .unknown:
            state = "unknown"
        }
        try encoder.encodeTag("state", state)
    }
}
