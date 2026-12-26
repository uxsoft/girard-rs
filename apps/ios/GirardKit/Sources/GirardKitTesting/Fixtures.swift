import Foundation
import GirardKit

/// The sample computer, projects, sessions, cards and transcripts the
/// design canvas shows, for previews, screenshots, tests and the
/// loopback host.
public struct Fixtures: Sendable {
    public var projects: [ProjectSummary]
    public var sessions: [SessionSummary]
    public var attention: [Attention]
    /// The boards, in board order.
    public var tickets: [TicketSummary]
    /// Each session's transcript, by session id.
    public var transcripts: [String: [RemoteItem]]
    /// What each ticket asks for, by ticket id; tickets missing here say
    /// ``defaultDescription``.
    public var descriptions: [String: String]
    /// What `session.options` answers for every session.
    public var options: SessionOptions
    /// What `project.options` answers.
    public var projectOptions: ProjectOptions
    /// What `github.repos` finds, for every account.
    public var repos: [RepoSummary]

    public static let permissionRequest = "perm-1"
    public static let questionRequest = "question-1"
    public static let planRequest = "plan-1"
    /// The form in the nightly audit's chat.
    public static let formRequest = "form-1"
    /// The cards in the Orchestrator's chat.
    public static let computerRequest = "computer-1"
    public static let mcpRequest = "mcp-1"
    public static let secretsRequest = "mcp-2"
    /// A card that the desktop already answered: answering it is a conflict.
    public static let answeredRequest = "perm-answered"

    public static let loginSession = "s-login"
    public static let runnersSession = "s-runners"
    public static let searchSession = "s-search"
    public static let exportSession = "s-export"
    public static let auditSession = "s-audit"
    public static let windowsSession = "s-windows"
    public static let orchestratorSession = "s-orchestrator"
    public static let commentsSession = "s-comments"

    public static let loginTicket = "t-login"
    public static let commentsTicket = "t-comments"
    /// A ticket whose moves the desktop refuses.
    public static let blockedTicket = "t-attempts"
    public static let blockedMessage = "The ticket can't move to Code review yet"
    /// The review checklist in the Windows ticket's chat.
    public static let reviewRequest = "review:1"
    public static let defaultDescription = "Do what the title says."

    /// Everything as of `now`.
    public init(now: Date = Date()) {
        let ms = { (minutesAgo: Double) in Int64((now.timeIntervalSince1970 - minutesAgo * 60) * 1000) }
        projects = [
            ProjectSummary(
                id: "p-girard", name: "girard", folder: "girard", orchestratorSessionId: Self.orchestratorSession),
            ProjectSummary(id: "p-infra", name: "infra", folder: "infra"),
        ]
        sessions = [
            SessionSummary(
                id: Self.loginSession, projectId: "p-girard", title: "Fix the login redirect", kind: .ticket,
                status: .needsInput, harness: "claude", model: "opus", ticketId: "t-login", updatedAt: ms(2),
                attention: .permission),
            SessionSummary(
                id: Self.searchSession, projectId: "p-girard", title: "Search across sessions", kind: .ticket,
                status: .needsInput, harness: "claude", ticketId: "t-search", updatedAt: ms(21), attention: .plan),
            SessionSummary(
                id: Self.exportSession, projectId: "p-girard", title: "Export a transcript as Markdown",
                kind: .ticket, status: .working, harness: "codex", ticketId: "t-export", updatedAt: ms(4)),
            SessionSummary(
                id: Self.windowsSession, projectId: "p-girard", title: "Windows build and release", kind: .ticket,
                status: .error, harness: "claude", ticketId: "t-windows", updatedAt: ms(60)),
            SessionSummary(
                id: Self.orchestratorSession, projectId: "p-girard", title: "Orchestrator", kind: .chat,
                status: .idle, harness: "claude", updatedAt: ms(180)),
            SessionSummary(
                id: Self.commentsSession, projectId: "p-girard", title: "Comment on diff lines", kind: .ticket,
                status: .idle, harness: "claude", ticketId: "t-comments", updatedAt: ms(60 * 26)),
            SessionSummary(
                id: Self.runnersSession, projectId: "p-infra", title: "Move CI to self-hosted runners",
                kind: .ticket, status: .needsInput, harness: "claude", ticketId: "t-runners", updatedAt: ms(9),
                attention: .question),
            SessionSummary(
                id: Self.auditSession, projectId: nil, title: "Nightly dependency audit", kind: .automation,
                status: .working, harness: "claude", updatedAt: ms(1)),
        ]
        attention = [
            Attention(
                sessionId: Self.loginSession, projectId: "p-girard", kind: .permission,
                requestId: Self.permissionRequest, title: "Fix the login redirect",
                text: "Bash · cargo nextest run -p auth", since: ms(2)),
            Attention(
                sessionId: Self.runnersSession, projectId: "p-infra", kind: .question,
                requestId: Self.questionRequest, title: "Move CI to self-hosted runners",
                text: "Which runner image should the jobs use?", since: ms(9)),
            Attention(
                sessionId: Self.searchSession, projectId: "p-girard", kind: .plan, requestId: Self.planRequest,
                title: "Search across sessions", text: "Index transcripts with SQLite FTS5 · 6 steps", since: ms(21)),
        ]
        tickets = [
            TicketSummary(
                id: "t-themes", projectId: "p-girard", title: "Custom colour themes", stage: .backlog, flagged: false,
                issue: 12, canMoveTo: [.todo, .planning]),
            TicketSummary(
                id: Self.commentsTicket, projectId: "p-girard", title: "Comment on diff lines", stage: .todo,
                sessionId: Self.commentsSession, flagged: false, issue: 64, canMoveTo: [.backlog, .planning]),
            TicketSummary(
                id: "t-search", projectId: "p-girard", title: "Search across sessions", stage: .planning,
                sessionId: Self.searchSession, flagged: true, issue: 88, canMoveTo: [.inProgress]),
            TicketSummary(
                id: Self.loginTicket, projectId: "p-girard", title: "Fix the login redirect", stage: .inProgress,
                sessionId: Self.loginSession, branch: "girard/fix-login-redirect", flagged: true, issue: 271,
                canMoveTo: [.codeReview, .merge]),
            TicketSummary(
                id: "t-export", projectId: "p-girard", title: "Export a transcript as Markdown",
                stage: .inProgress, sessionId: Self.exportSession, branch: "girard/export-markdown", flagged: false,
                issue: 30, canMoveTo: [.codeReview, .merge]),
            TicketSummary(
                id: Self.blockedTicket, projectId: "p-girard", title: "Several attempts per ticket", stage: .inProgress,
                flagged: false, issue: 20, canMoveTo: [.codeReview, .merge]),
            TicketSummary(
                id: "t-windows", projectId: "p-girard", title: "Windows build and release", stage: .codeReview,
                sessionId: Self.windowsSession, branch: "girard/windows-release", flagged: false, issue: 118,
                pullRequest: 301, error: "The review couldn't start: the harness exited.", canMoveTo: [.merge]),
            TicketSummary(
                id: "t-throughput", projectId: "p-girard", title: "Token throughput metrics", stage: .done,
                flagged: false, issue: 240, pullRequest: 297, canMoveTo: []),
            TicketSummary(
                id: "t-runners", projectId: "p-infra", title: "Move CI to self-hosted runners", stage: .inProgress,
                sessionId: Self.runnersSession, flagged: true, canMoveTo: [.codeReview, .merge]),
        ]
        transcripts = [
            Self.loginSession: [
                .user(.init(text: "Users bounce back to /login after signing in with SSO. Find out why and fix it.")),
                .assistant(
                    text:
                        "The callback drops the `next` parameter when the session cookie is refreshed. I’ll fix it and run the auth tests."
                ),
                .tool(.init(id: "t1", name: "Grep", summary: "next= in src/auth", output: "src/auth/callback.rs:42")),
                .tool(.init(id: "t2", name: "Edit", summary: "src/auth/callback.rs +6 −2")),
                .permission(
                    .init(
                        requestId: Self.permissionRequest, toolName: "Bash", summary: "cargo nextest run -p auth",
                        input: .object([
                            "command": .string("cargo nextest run -p auth --no-fail-fast"),
                            "cwd": .string("~/.girard/worktrees/…/fix-login-redirect"),
                        ]), canAlways: true, decision: .pending)),
            ],
            Self.runnersSession: [
                .user(.init(text: "Move the CI jobs to our self-hosted runners.")),
                .assistant(text: "Before I change the workflows I need two decisions."),
                .question(
                    .init(
                        requestId: Self.questionRequest,
                        questions: [
                            Question(
                                question: "Which runner image should the CI jobs use?", header: "Runners",
                                options: [
                                    QuestionOption(
                                        label: "ubuntu-24.04 (Recommended)", description: "Matches the release builds"),
                                    QuestionOption(
                                        label: "Custom image with CEF",
                                        description: "Faster browser tests, one more image to keep up"),
                                    QuestionOption(
                                        label: "Keep GitHub-hosted",
                                        description: "No change; slower and billed per minute"),
                                ]),
                            Question(
                                question: "Which jobs should move?", header: "Jobs", multiSelect: true,
                                options: [
                                    QuestionOption(label: "check", description: "Lints and tests"),
                                    QuestionOption(label: "release", description: "Signed builds"),
                                    QuestionOption(label: "nightly", description: "Dependency audit"),
                                ]),
                        ], decision: .pending)),
            ],
            Self.searchSession: [
                .user(.init(text: "Plan a global search over saved transcripts.")),
                .plan(
                    .init(
                        requestId: Self.planRequest,
                        plan: """
                            # Search across sessions

                            Index every saved transcript in SQLite FTS5 and search it from a new global search panel.

                            ## Steps

                            1. Add `search_index.rs` with an FTS5 table per data folder.
                            2. Index transcripts when they’re saved, in the background writer.
                            3. Backfill existing sessions on first launch.
                            4. Results panel: snippet, project, date; opens the session at the match.
                            5. Filters for project and date range.
                            6. Tests for indexing, ranking and the backfill.
                            """, decision: .pending)),
            ],
            Self.windowsSession: [
                .user(.init(text: "Build and sign the Windows release.")),
                .review(
                    .init(
                        requestId: Self.reviewRequest, reviewer: "Claude Code",
                        findings: [
                            ReviewFinding(
                                checked: true, text: "The installer is signed before the version is stamped.",
                                severity: "high"),
                            ReviewFinding(
                                checked: true, text: "`build.ps1` ignores a failed `cargo build`.", severity: "medium"),
                            ReviewFinding(checked: false, text: "Rename `bundle_win` to `bundle_windows`.", severity: "low"),
                        ], decision: .pending)),
            ],
            Self.exportSession: [
                .user(.init(text: "Add Export as Markdown to the session menu.")),
                .assistant(text: "Looking at how transcripts are saved."),
                .tool(.init(id: "t3", name: "Read", summary: "crates/girard/src/store.rs", running: true)),
            ],
        ]
        transcripts[Self.auditSession] = [
            .user(.init(text: "Audit the dependencies and file what you find.")),
            .elicitation(
                .init(
                    requestId: Self.formRequest, server: "Linear", message: "Where should the findings go?",
                    schema: Self.formSchema, propertyOrder: ["title", "project", "labels", "estimate", "notify"],
                    title: "New issue", decision: .pending)),
        ]
        transcripts[Self.orchestratorSession] = [
            .user(.init(text: "Check the release notes in the browser, and connect our issue tracker.")),
            .computerAccess(
                .init(
                    requestId: Self.computerRequest,
                    apps: [
                        AccessApp(name: "Firefox"), AccessApp(name: "Konsole", warning: "Can run any command"),
                    ], reason: "Compare the release notes with the page.", wholeDesktop: true, decision: .pending)),
            .mcpRequest(
                .init(
                    requestId: Self.mcpRequest, action: .create, serverId: "linear", name: "Linear",
                    transport: "stdio", target: "npx -y @linear/mcp-server --workspace girard",
                    secrets: ["LINEAR_API_KEY"], reason: "To read and file issues.", decision: .pending)),
            .mcpRequest(
                .init(
                    requestId: Self.secretsRequest, action: .secrets, serverId: "linear", name: "Linear",
                    transport: "stdio", target: "npx -y @linear/mcp-server --workspace girard",
                    secrets: ["LINEAR_API_KEY"],
                    desktopOnly: "Secrets are entered on the computer, so they never leave it.", decision: .pending)),
        ]
        transcripts[Self.commentsSession] = [
            .user(.init(text: "Let me comment on single lines of a diff.")),
            .notice(
                level: .error, text: "The worktree’s setup failed: `pnpm install` exited with 1.",
                actions: [
                    ItemAction(id: "setup-retry", label: "Retry setup"),
                    ItemAction(id: "setup-continue", label: "Continue anyway"),
                ]),
        ]
        descriptions = [
            "t-themes": "Let users pick a colour theme in Settings › Appearance, with light and dark variants.",
            Self.commentsTicket: "Comment on single lines of a diff, and send the comments to the agent.",
        ]
        options = SessionOptions(
            models: [
                ModelOption(provider: "anthropic", providerName: "Anthropic", id: "opus", name: "Opus 5.5"),
                ModelOption(provider: "anthropic", providerName: "Anthropic", id: "sonnet", name: "Sonnet 5.5"),
            ],
            model: ModelRef(provider: "anthropic", id: "opus"),
            modes: [
                ModeOption(id: "plan", label: "Plan"),
                ModeOption(id: "acceptEdits", label: "Accept edits", description: "Edits files without asking"),
                ModeOption(id: "bypassPermissions", label: "Bypass"),
            ], mode: "acceptEdits",
            approveModes: [
                ModeOption(id: "bypassPermissions", label: "Bypass"),
                ModeOption(id: "auto", label: "Auto", description: "Asks only about what looks risky"),
                ModeOption(id: "acceptEdits", label: "Accept edits", description: "Edits files without asking"),
            ], approveMode: "acceptEdits")
        projectOptions = ProjectOptions(
            folder: "Repos", accounts: ["octocat"],
            owners: [RepoOwner(id: "octocat", label: "octocat"), RepoOwner(id: "octocat/acme", label: "acme")],
            owner: "octocat", github: true, private: true)
        repos = [
            RepoSummary(
                name: "acme/website", description: "The marketing site", private: false, pushedAt: ms(60 * 3)),
            RepoSummary(name: "octocat/dotfiles", private: true, pushedAt: ms(60 * 24 * 4)),
            RepoSummary(name: "acme/billing", description: "Invoices and payments", private: true, pushedAt: ms(60 * 24 * 12)),
        ]
    }

    /// A form with a field of each kind.
    public static let formSchema = JSONValue.object([
        "type": .string("object"),
        "required": .array([.string("title"), .string("project")]),
        "properties": .object([
            "title": .object([
                "type": .string("string"), "title": .string("Title"), "default": .string("Dependency audit"),
            ]),
            "project": .object([
                "type": .string("string"), "title": .string("Project"),
                "enum": .array([.string("core"), .string("ios")]),
                "enumNames": .array([.string("Core"), .string("iPhone app")]),
            ]),
            "labels": .object([
                "type": .string("array"), "title": .string("Labels"),
                "items": .object([
                    "anyOf": .array([
                        .object(["const": .string("security"), "title": .string("Security")]),
                        .object(["const": .string("chore"), "title": .string("Chore")]),
                    ])
                ]),
            ]),
            "estimate": .object([
                "type": .string("integer"), "title": .string("Estimate"), "description": .string("In points"),
            ]),
            "notify": .object([
                "type": .string("boolean"), "title": .string("Notify the team"), "default": .bool(true),
            ]),
        ]),
    ])

    /// What ticket `id` asks for.
    public func description(_ id: String) -> String {
        descriptions[id] ?? Self.defaultDescription
    }

    /// The session's summary.
    public func session(_ id: String) -> SessionSummary? {
        sessions.first { $0.id == id }
    }
}

extension PairedHost {
    /// A paired host with made-up keys, for tests and previews.
    public static func fixture(
        name: String = "Jan’s workstation", id: String = "hostfixture0000000000000000", role: Role = .full,
        pairedAt: Date = Date(timeIntervalSince1970: 1_796_000_000)
    ) -> PairedHost {
        PairedHost(
            relay: "wss://relay.example", hostId: HostId(id), hostNoise: Data(repeating: 1, count: 32),
            hostRelay: Data(repeating: 2, count: 32), deviceId: DeviceId("devicefixture0000000000000"), role: role,
            name: name, pairedAt: pairedAt)
    }
}
