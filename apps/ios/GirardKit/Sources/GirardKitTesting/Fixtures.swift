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
    /// What changed in each session's checkout, by session id. Sessions
    /// missing here changed nothing.
    public var changes: [String: Changes]
    /// The lines behind ``changes`` and behind the edits in ``transcripts``,
    /// by session id.
    public var diffs: [String: [FileDiff]]
    /// Each session's task list, by session id.
    public var tasks: [String: [AgentTask]]
    /// Each project's autopilot, by project id; projects missing here are
    /// on Manual.
    public var boards: [String: Board]
    /// Session id to its files, by their path.
    public var files: [String: [String: Data]] = [:]
    /// Session id to how some of those changed.
    public var fileStatuses: [String: [String: ChangedFile.Status]] = [:]
    public var servers: [String: [LocalServer]] = [:]
    /// What `ticket.options` answers for every project.
    public var ticketOptions: TicketOptions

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

    /// The lines a diff shows before "Show more" here; the desktop shows more.
    public static let shownLines = 14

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
                attention: .permission, tasks: TaskProgress(done: 2, total: 5, step: "Running the auth tests")),
            SessionSummary(
                id: Self.searchSession, projectId: "p-girard", title: "Search across sessions", kind: .ticket,
                status: .needsInput, harness: "claude", ticketId: "t-search", updatedAt: ms(21), attention: .plan),
            SessionSummary(
                id: Self.exportSession, projectId: "p-girard", title: "Export a transcript as Markdown",
                kind: .ticket, status: .working, harness: "codex", ticketId: "t-export", updatedAt: ms(4),
                tasks: TaskProgress(done: 3, total: 7, step: "Writing the Markdown exporter")),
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
                issue: 12, canMoveTo: [.todo, .planning], agent: "Frontend"),
            TicketSummary(
                id: Self.commentsTicket, projectId: "p-girard", title: "Comment on diff lines", stage: .todo,
                sessionId: Self.commentsSession, flagged: false, issue: 64, canMoveTo: [.backlog, .planning],
                agent: "Opus 5.5"),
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
                .tool(.init(id: "t2", name: "Edit", summary: "src/auth/callback.rs +6 −2", files: ["src/auth/callback.rs"])),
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
        changes = [
            Self.loginSession: Changes(target: "master", files: Self.loginDiffs.map(\.file))
        ]
        diffs = [Self.loginSession: Self.loginDiffs]
        tasks = [
            Self.loginSession: [
                AgentTask(text: "Reproduce the redirect", active: "Reproducing the redirect", status: .completed),
                AgentTask(text: "Keep next across the refresh", active: "Keeping next across the refresh", status: .completed),
                AgentTask(text: "Run the auth tests", active: "Running the auth tests", status: .inProgress),
                AgentTask(text: "Cover SSO in the tests", active: "Covering SSO in the tests", status: .pending),
                AgentTask(text: "Update the changelog", active: "Updating the changelog", status: .pending),
            ],
            Self.exportSession: [
                AgentTask(text: "Read how transcripts are saved", active: "Reading how transcripts are saved", status: .completed),
                AgentTask(text: "Pick the file’s name", active: "Picking the file’s name", status: .completed),
                AgentTask(text: "Add the menu item", active: "Adding the menu item", status: .completed),
                AgentTask(text: "Write the Markdown exporter", active: "Writing the Markdown exporter", status: .inProgress),
                AgentTask(text: "Export tool output in code blocks", active: "Exporting tool output", status: .pending),
                AgentTask(text: "Test long transcripts", active: "Testing long transcripts", status: .pending),
                AgentTask(text: "Describe it in the user guide", active: "Describing it in the user guide", status: .pending),
            ],
        ]
        boards = [
            "p-girard": Board(
                autopilot: true,
                current: AutopilotTicket(
                    ticketId: Self.loginTicket, title: "Fix the login redirect", step: .implement, waiting: true,
                    reached: [StepReached(step: .plan, at: ms(26)), StepReached(step: .implement, at: ms(12))]),
                queue: [Self.commentsTicket])
        ]
        ticketOptions = TicketOptions(
            agents: [
                AgentOption(id: "frontend", name: "Frontend", harness: "claude-code", model: "Sonnet 5.5"),
                AgentOption(id: "reviewer", name: "Reviewer", harness: "codex", model: "GPT-6"),
                AgentOption(id: "docs", name: "Docs writer", harness: "claude-code", model: "Haiku 5.5"),
            ],
            harnesses: [
                HarnessOption(
                    id: "claude-code", name: "Claude Code", models: options.models,
                    modes: [
                        ModeOption(id: "auto", label: "Auto", description: "Asks only about what looks risky"),
                        ModeOption(id: "acceptEdits", label: "Accept edits", description: "Edits files without asking"),
                        ModeOption(id: "bypassPermissions", label: "Bypass"),
                    ]),
                HarnessOption(
                    id: "codex", name: "Codex",
                    models: [ModelOption(provider: "openai", providerName: "OpenAI", id: "gpt-6", name: "GPT-6")],
                    modes: [
                        ModeOption(id: "auto", label: "Auto"), ModeOption(id: "full-access", label: "Full access"),
                    ]),
            ], setup: TicketSetup(agent: "frontend", harness: "claude-code", mode: "auto"))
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

    /// The same, with the login session asking to edit two files instead of
    /// running a command.
    public static func editing(now: Date = Date()) -> Fixtures {
        var fixtures = Fixtures(now: now)
        let files = ["src/auth/callback.rs", "src/auth/session.rs"]
        fixtures.transcripts[loginSession]?.removeLast()
        fixtures.transcripts[loginSession]?.append(
            .permission(
                .init(
                    requestId: permissionRequest, toolName: "Edit", summary: files.joined(separator: ", "),
                    input: .object(["file_path": .string(files[0])]), canAlways: true, files: files,
                    decision: .pending)))
        fixtures.attention[0].text = "Edit · \(files[0])"
        return fixtures
    }

    /// The same, with the export session done: a reply with every kind of
    /// Markdown, and the documents it wrote.
    public static func documented(now: Date = Date()) -> Fixtures {
        var fixtures = Fixtures(now: now)
        fixtures.transcripts[exportSession] = [
            .user(.init(text: "Which formats can we export to?")),
            .assistant(text: exportReply),
            .tool(.init(id: "f1", name: "Read", summary: "docs/export.md", output: "# Exporting", file: "docs/export.md")),
        ]
        if let ix = fixtures.sessions.firstIndex(where: { $0.id == exportSession }) {
            fixtures.sessions[ix].status = .idle
            fixtures.sessions[ix].tasks = nil
        }
        let texts = [
            "Cargo.toml": "[workspace]\nmembers = [\"crates/*\"]\n", "README.md": "# Girard\n",
            "crates/girard/src/export.rs": exportCode, "docs/export.md": exportGuide, "docs/remote-control.md": "# Remote\n",
            "reports/benchmark.html": exportReport, "reports/style.css": exportStyle, "scripts/build.sh": "cargo build\n",
        ]
        fixtures.files[exportSession] = texts.mapValues { Data($0.utf8) }
        fixtures.fileStatuses[exportSession] = [
            "README.md": .modified, "docs/export.md": .added, "docs/remote-control.md": .modified,
            "crates/girard/src/export.rs": .added, "reports/benchmark.html": .added, "reports/style.css": .added,
        ]
        fixtures.servers[exportSession] = [LocalServer(port: 5173, process: "node")]
        return fixtures
    }

    /// The folder's own files and folders, folders first; nil when it has none.
    func entries(_ sessionId: String, in folder: String) -> [FileEntry]? {
        let prefix = folder.isEmpty ? "" : folder + "/"
        let paths = (files[sessionId] ?? [:]).keys.filter { $0.hasPrefix(prefix) }.sorted()
        guard !paths.isEmpty || folder.isEmpty else { return nil }
        var folders: [FileEntry] = []
        for path in paths {
            let parts = path.dropFirst(prefix.count).split(separator: "/")
            guard parts.count > 1 else { continue }
            let name = String(parts[0])
            if folders.last?.name != name {
                folders.append(FileEntry(name: name, path: prefix + name, dir: true))
            }
            if fileStatuses[sessionId]?[path] != nil {
                folders[folders.count - 1].changed += 1
            }
        }
        return folders
            + paths.filter { !$0.dropFirst(prefix.count).contains("/") }.map { entry(sessionId, $0) }
    }

    func entry(_ sessionId: String, _ path: String) -> FileEntry {
        FileEntry(
            name: path.split(separator: "/").last.map(String.init) ?? path, path: path,
            status: fileStatuses[sessionId]?[path])
    }

    static func mime(_ path: String) -> String {
        switch path.split(separator: ".").last {
        case "md": "text/markdown"
        case "html": "text/html"
        case "css": "text/css"
        case "png": "image/png"
        default: "text/plain"
        }
    }

    static let exportCode = """
        pub fn export(t: &Transcript) -> String {
            let mut out = String::new();
            for item in t.items() {
                write_item(&mut out, item);
            }
            out
        }

        """

    static let exportReply = """
        ## Export formats

        The export now writes **every message** and
        leaves out hidden tool output. The rules are in `docs/export.md`.

        - [x] Write the exporter
          - [x] Keep tool output short
        - [ ] Add a Share button

        | Format | Size | Opens in | Keeps pictures | Tables |
        |---|---:|---|---|---|
        | **Markdown** | 48 KB | Any editor | As links | Yes |
        | **HTML** | 212 KB | Browser | Inside the file | Yes |
        | **Plain text** | 39 KB | Any editor | No | No |

        ```rust
        \(exportCode.dropLast())
        ```

        Try it at http://localhost:5173, or see [the report](reports/benchmark.html).
        """

    static let exportGuide = """
        # Exporting a transcript

        Girard writes a session as one Markdown file, ready to attach to a ticket.

        ## What is left out

        - Thinking, unless you ask for it
        - Tool output past `40` lines

        | Format | Size | Opens in |
        |---|---:|---|
        | **Markdown** | 48 KB | Any editor |
        | **HTML** | 212 KB | Browser |
        | **Plain text** | 39 KB | Any editor |

        ## From the command line

        ```sh
        girard export --format md
        ```

        The file is saved beside the project unless you choose another folder. See
        [the report](../reports/benchmark.html).
        """

    static let exportStyle = """
        body { margin: 0; padding: 26px 20px; background: #101a28; color: #dde6f2; font: 15px/1.5 -apple-system; }
        h1 { margin: 6px 0 20px; font-size: 28px; line-height: 1.15; color: #fff; }
        div { display: flex; align-items: center; gap: 10px; height: 30px; }
        span { width: 84px; }
        i { height: 14px; border-radius: 3px; background: #7db3ff; }
        """

    static let exportReport = """
        <!doctype html>
        <meta charset="utf-8">
        <meta name="viewport" content="width=device-width">
        <link rel="stylesheet" href="style.css">
        <small>Run on 412 transcripts</small>
        <h1>Export benchmark</h1>
        <div><span>Markdown</span><i style="width: 62px"></i>48 ms</div>
        <div><span>HTML</span><i style="width: 170px"></i>131 ms</div>
        <div><span>Plain text</span><i style="width: 40px"></i>31 ms</div>
        <p>HTML is slowest because it highlights code. All three finish before the share sheet opens.</p>
        """

    /// The login session's branch: a long edit, a short one, a new file, a
    /// renamed one and a picture.
    static let loginDiffs: [FileDiff] = [
        FileDiff(
            file: ChangedFile(path: "src/auth/callback.rs", status: .modified, added: 6, removed: 2),
            hunks: [
                DiffHunk(
                    header: "@@ -38,9 +38,12 @@ async fn callback",
                    lines: [
                        DiffLine(.context, old: 38, new: 38, "    let session = store.refresh(&cookie).await?;"),
                        DiffLine(.removed, old: 39, "    let next = query.next.unwrap_or_default();"),
                        DiffLine(.added, new: 39, "    // The refresh starts a new session: take `next` from the old one."),
                        DiffLine(.added, new: 40, "    let next = query"),
                        DiffLine(.added, new: 41, "        .next"),
                        DiffLine(.added, new: 42, "        .or_else(|| cookie.next());"),
                        DiffLine(.context, old: 40, new: 43, ""),
                        DiffLine(.context, old: 41, new: 44, "    if !session.is_valid() {"),
                        DiffLine(.context, old: 42, new: 45, "        return Ok(Redirect::to(\"/login\"));"),
                        DiffLine(.context, old: 43, new: 46, "    }"),
                    ]),
                DiffHunk(
                    header: "@@ -61,4 +64,5 @@ async fn callback",
                    lines: [
                        DiffLine(.context, old: 61, new: 64, "    audit.signed_in(&session);"),
                        DiffLine(.removed, old: 62, "    Ok(Redirect::to(&next))"),
                        DiffLine(.added, new: 65, "    let next = next.unwrap_or_else(|| \"/\".into());"),
                        DiffLine(.added, new: 66, "    Ok(Redirect::to(&next))"),
                        DiffLine(.context, old: 63, new: 67, "}"),
                    ]),
            ]),
        FileDiff(
            file: ChangedFile(path: "src/auth/session.rs", status: .modified, added: 3, removed: 0),
            hunks: [
                DiffHunk(
                    header: "@@ -12,3 +12,6 @@ impl Cookie",
                    lines: [
                        DiffLine(.context, old: 12, new: 12, "impl Cookie {"),
                        DiffLine(.added, new: 13, "    pub fn next(&self) -> Option<String> {"),
                        DiffLine(.added, new: 14, "        self.fields.get(\"next\").cloned()"),
                        DiffLine(.added, new: 15, "    }"),
                        DiffLine(.context, old: 13, new: 16, "    pub fn id(&self) -> &str {"),
                        DiffLine(.context, old: 14, new: 17, "        &self.id"),
                    ])
            ]),
        FileDiff(
            file: ChangedFile(path: "tests/sso.rs", status: .added, added: 2, removed: 0),
            hunks: [
                DiffHunk(
                    header: "@@ -0,0 +1,2 @@",
                    lines: [
                        DiffLine(.added, new: 1, "#[test]"),
                        DiffLine(.added, new: 2, "fn sso_returns_to_the_page() {}"),
                    ])
            ]),
        FileDiff(
            file: ChangedFile(
                path: "docs/sign-in.png", status: .modified, added: 0, removed: 0, binary: true),
            hunks: [], note: "Binary file"),
    ]

    /// `diff` with only its first `limit` lines, as the desktop cuts it.
    static func cut(_ diff: FileDiff, to limit: Int) -> FileDiff {
        var out = diff
        var left = limit
        out.hunks = diff.hunks.compactMap { hunk in
            guard left > 0 else { return nil }
            let lines = Array(hunk.lines.prefix(left))
            left -= lines.count
            return DiffHunk(header: hunk.header, lines: lines)
        }
        let all = diff.hunks.reduce(0) { $0 + $1.lines.count }
        out.hidden = UInt32(all - min(all, limit))
        return out
    }

    /// The name on the card of a ticket with `setup`.
    public func agent(_ setup: TicketSetup) -> String? {
        if let id = setup.agent {
            return ticketOptions.agents.first { $0.id == id }?.name
        }
        return ticketOptions.harnesses.first { $0.id == setup.harness }?.models.first { $0.ref == setup.model }?.name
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
