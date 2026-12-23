import Foundation
import GirardKit
#if canImport(GirardKitTesting)
    import GirardKitTesting
#endif
import Testing

@testable import Girard

@MainActor @Suite(.timeLimit(.minutes(1))) struct CardTests {
    func model(
        requestId: String, session: String, lockOn: Bool = false, answer: Bool = true, fixtures: Fixtures = Fixtures()
    ) async throws -> (CardModel, FakeHostConnection, FakeAuthenticator) {
        let authenticator = FakeAuthenticator(answer: answer)
        let connections = FakeConnections { [fixtures] in .serving(fixtures, host: $0) }
        let app = AppModel(
            deps: try testDeps(connections: connections, authenticator: authenticator), defaults: testDefaults())
        app.settings.requireFaceID = lockOn
        await app.hub.setActive(true)
        let host = try #require(app.hub.hosts.first)
        await eventually { host.loaded }
        app.openCard(host: host, sessionId: session, requestId: requestId)
        let card = try #require(app.card)
        await card.load()
        return (card, try #require(connections.latest(host.id)), authenticator)
    }

    @Test func answersAPermission() async throws {
        let (card, fake, authenticator) = try await model(
            requestId: Fixtures.permissionRequest, session: Fixtures.loginSession)
        #expect(card.isPending && card.canAnswer)
        guard case .permission(let permission) = card.card else {
            Issue.record("expected a permission card")
            return
        }
        #expect(permission.canAlways)
        await card.respond(.permission(choice: .deny, message: "Use the staging DB"))
        #expect(card.outcome == .answered)
        #expect(
            await fake.calls.last
                == .cardRespond(
                    sessionId: Fixtures.loginSession, requestId: Fixtures.permissionRequest,
                    answer: .permission(choice: .deny, message: "Use the staging DB")))
        #expect(authenticator.asks == 0)
    }

    @Test func anAnswerFromTheDesktopFirstIsAConflict() async throws {
        var fixtures = Fixtures()
        // The card is still pending here, but the desktop already answered it.
        fixtures.transcripts[Fixtures.loginSession]?.append(
            .permission(
                .init(
                    requestId: Fixtures.answeredRequest, toolName: "Bash", summary: "ls", input: .null,
                    decision: .pending)))
        let (card, _, _) = try await model(
            requestId: Fixtures.answeredRequest, session: Fixtures.loginSession, fixtures: fixtures)
        await card.respond(.permission(choice: .allow, message: nil))
        #expect(card.outcome == .failed("Already answered on Jan’s workstation."))
        // It stays locked until the transcript shows the desktop's decision.
        #expect(!card.canAnswer)
    }

    @Test func aRefusalSaysWhy() {
        let host = "Jan’s workstation"
        #expect(
            CardModel.conflict(RPCError(code: .conflict, message: "The card was already answered."), host: host)
                == "Already answered on Jan’s workstation.")
        #expect(CardModel.conflict(RPCError(code: .conflict, message: ""), host: host) == "Already answered on Jan’s workstation.")
        #expect(
            CardModel.conflict(
                RPCError(code: .conflict, message: "Finish planning and answer every question before approving."),
                host: host) == "Finish planning and answer every question before approving.")
    }

    @Test func faceIDGuardsAnswersWhenOn() async throws {
        let (card, fake, authenticator) = try await model(
            requestId: Fixtures.planRequest, session: Fixtures.searchSession, lockOn: true, answer: false)
        let before = await fake.calls.count
        await card.respond(.plan(approve: true, mode: "acceptEdits", feedback: nil))
        #expect(authenticator.asks == 1)
        #expect(card.outcome == nil)
        #expect(await fake.calls.count == before)

        authenticator.set(true)
        await card.respond(.plan(approve: true, mode: "acceptEdits", feedback: nil))
        #expect(card.outcome == .answered)
        #expect(
            await fake.calls.last
                == .cardRespond(
                    sessionId: Fixtures.searchSession, requestId: Fixtures.planRequest,
                    answer: .plan(approve: true, mode: "acceptEdits", feedback: nil)))
    }

    @Test func aSecondTapSendsNothing() async throws {
        let (card, fake, _) = try await model(
            requestId: Fixtures.permissionRequest, session: Fixtures.loginSession, lockOn: true)
        // The transcript's own buttons make their own models.
        let inline = CardModel(
            transcript: card.transcript, requestId: Fixtures.permissionRequest,
            lock: AppLock(settings: SettingsStore(defaults: testDefaults()), authenticator: FakeAuthenticator()),
            shared: true)
        async let first: Void = card.respond(.permission(choice: .allow, message: nil))
        async let second: Void = card.respond(.permission(choice: .deny, message: nil))
        async let third: Void = inline.respond(.permission(choice: .deny, message: nil))
        _ = await (first, second, third)
        let responses = await fake.calls.filter {
            if case .cardRespond = $0 { return true }
            return false
        }
        // Whichever tap got there first is the only answer sent.
        #expect(responses.count == 1)
        let outcomes: [CardModel.Outcome?] = [card.outcome, inline.outcome]
        let answered = outcomes.filter { $0 == .answered }.count
        #expect(answered == 1)
        // The other tap sent nothing, so it never heard a conflict.
        let failed = outcomes.filter { $0 != nil && $0 != .answered }.count
        #expect(failed == 0)
        #expect(!card.canAnswer && !inline.canAnswer)
    }

    @Test func aCardOlderThanTheLatestPageIsFound() async throws {
        var fixtures = Fixtures()
        var items = fixtures.transcripts[Fixtures.loginSession] ?? []
        items += (0..<130).map { .assistant(text: "subagent \($0)") }
        fixtures.transcripts[Fixtures.loginSession] = items
        let (card, _, _) = try await model(
            requestId: Fixtures.permissionRequest, session: Fixtures.loginSession, fixtures: fixtures)
        #expect(card.isPending && !card.isGone)
        #expect(card.canAnswer)
    }

    @Test func anAnsweredCardIsGone() async throws {
        var fixtures = Fixtures()
        fixtures.transcripts[Fixtures.loginSession] = [.user(.init(text: "Hi"))]
        let (card, _, _) = try await model(
            requestId: Fixtures.permissionRequest, session: Fixtures.loginSession, fixtures: fixtures)
        #expect(card.isGone)
        #expect(!card.canAnswer)
    }

    @Test func questionDrafts() {
        let questions = [
            Question(
                question: "Image?", options: [QuestionOption(label: "a"), QuestionOption(label: "b")]),
            Question(
                question: "Jobs?", multiSelect: true,
                options: [QuestionOption(label: "check"), QuestionOption(label: "release"), QuestionOption(label: "nightly")]
            ),
        ]
        var draft = QuestionDraft(questions: questions)
        #expect(!draft.isAnswered(0))
        draft.pick("a", question: 0, multiSelect: false)
        draft.pick("b", question: 0, multiSelect: false)
        draft.pick("nightly", question: 1, multiSelect: true)
        draft.pick("check", question: 1, multiSelect: true)
        draft.pick("release", question: 1, multiSelect: true)
        draft.pick("release", question: 1, multiSelect: true)
        #expect(draft.answers(for: questions) == ["b", "check, nightly"])
        // Own words replace a single choice and join a multiple one.
        draft.other = ["Something else", "weekly"]
        #expect(draft.answers(for: questions) == ["Something else", "check, nightly, weekly"])
        #expect(draft.isAnswered(0) && draft.isAnswered(1))
        // A bare return isn't an answer.
        var blank = QuestionDraft(questions: questions)
        blank.other[0] = "\n "
        #expect(!blank.isAnswered(0))
    }

    @Test func sendsACodeReviewAsLeft() async throws {
        let (card, fake, _) = try await model(requestId: Fixtures.reviewRequest, session: Fixtures.windowsSession)
        guard case .review(let review) = card.card else {
            Issue.record("expected a review card")
            return
        }
        #expect(card.isPending && card.canAnswer)
        var draft = ReviewDraft(findings: review.findings)
        #expect(draft.checkedCount == 2)
        draft.toggle(1)
        draft.setText("Sign after stamping the version.", of: 0)
        let added = draft.add()
        draft.setText("  Add a CI job for Windows.  ", of: added)
        await card.respond(.review(findings: draft.findings, send: true))
        #expect(card.outcome == .answered)
        #expect(
            await fake.calls.last
                == .cardRespond(
                    sessionId: Fixtures.windowsSession, requestId: Fixtures.reviewRequest,
                    answer: .review(
                        findings: [
                            ReviewFinding(checked: true, text: "Sign after stamping the version.", severity: "high"),
                            ReviewFinding(
                                checked: false, text: "`build.ps1` ignores a failed `cargo build`.", severity: "medium"),
                            ReviewFinding(checked: false, text: "Rename `bundle_win` to `bundle_windows`.", severity: "low"),
                            ReviewFinding(checked: true, text: "Add a CI job for Windows."),
                        ], send: true)))
    }

    @Test func reviewDrafts() {
        var draft = ReviewDraft(findings: [ReviewFinding(checked: true, text: "A")])
        let blank = draft.add()
        // An empty finding is neither counted nor sent.
        #expect(draft.checkedCount == 1)
        #expect(draft.findings == [ReviewFinding(checked: true, text: "A")])
        // Only the phone's own findings come off.
        draft.remove(0)
        draft.remove(blank)
        #expect(draft.rows.map(\.id) == [0])
        #expect(AttentionItem.answersWithSheet(.review))
    }
}
