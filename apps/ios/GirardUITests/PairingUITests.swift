import XCTest

/// Pairs the app with the in-memory desktop (`-girard-test-host`) and
/// answers a card, the way a person would.
@MainActor final class PairingUITests: XCTestCase {
    /// `LoopbackHost.uiTestLink`; GirardKit's tests check they match.
    static let link =
        "girard-pair:v1?relay=ws%3A%2F%2F127.0.0.1%3A9&host=vanlsyjmxkrvvhqd6hikhcf6de&hk=E75P6uryBMf9M1j8nAByGIHRdCeBKCJ-xnTzf3_pe20&hr=_RckOFqgx1tk-3jNYC-h2ZH96_drE8WO1wLqyDXp9hg&s=BQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQU&exp=4102444800"

    func launch(_ mode: String) -> XCUIApplication {
        continueAfterFailure = false
        let app = XCUIApplication()
        app.launchArguments = ["-girard-test-host", mode]
        app.launch()
        return app
    }

    /// Saves what the app shows to `SNAPSHOT_DIR`, to see where a run stopped.
    func capture(_ app: XCUIApplication, _ name: String) {
        let shot = app.screenshot()
        let attachment = XCTAttachment(screenshot: shot)
        attachment.name = name
        attachment.lifetime = .keepAlways
        add(attachment)
        if let dir = ProcessInfo.processInfo.environment["SNAPSHOT_DIR"] {
            try? FileManager.default.createDirectory(atPath: dir, withIntermediateDirectories: true)
            try? shot.pngRepresentation.write(to: URL(fileURLWithPath: dir).appendingPathComponent("ui-\(name).png"))
        }
    }

    /// Pastes the loopback desktop's pairing link.
    func paste(into app: XCUIApplication) {
        app.buttons["Paste a pairing link"].tap()
        let field = app.descendants(matching: .any)["pairing-link"]
        XCTAssertTrue(field.waitForExistence(timeout: 5))
        field.tap()
        field.typeText(Self.link)
        app.buttons["Pair"].tap()
    }

    func testPairsShowsTheCodeAndAnswersACard() {
        let app = launch("accept")
        paste(into: app)

        // The six digits while the desktop approves; the name stays editable.
        XCTAssertTrue(app.staticTexts["pairing-code"].waitForExistence(timeout: 10))
        capture(app, "1-code")
        XCTAssertTrue(app.staticTexts["Waiting for approval"].exists)
        // The test desktop approves twenty seconds after the code shows,
        // which a slow CI Mac needs to type a name.
        let name = app.textFields["device-name"]
        XCTAssertTrue(name.waitForExistence(timeout: 5))
        name.tap()
        name.typeText(" Pro")

        XCTAssertTrue(app.staticTexts["Paired with Jan’s workstation"].waitForExistence(timeout: 40))
        app.buttons["Done"].tap()

        // Needs you lists the desktop's cards; answer the permission.
        let card = app.buttons.matching(
            NSPredicate(format: "label BEGINSWITH 'Permission' AND label CONTAINS 'Fix the login redirect'")
        ).firstMatch
        XCTAssertTrue(card.waitForExistence(timeout: 10))
        capture(app, "2-needs-you")
        card.tap()
        let allow = app.buttons["Allow"].firstMatch
        XCTAssertTrue(allow.waitForExistence(timeout: 10))
        capture(app, "3-sheet")
        allow.tap()
        // The sheet closes and the card leaves Needs you.
        XCTAssertTrue(allow.waitForNonExistence(timeout: 10))
        capture(app, "4-answered")
        XCTAssertTrue(card.waitForNonExistence(timeout: 10))
        // The session goes on working.
        let working = app.buttons.matching(NSPredicate(format: "label BEGINSWITH 'Working: Fix the login redirect'"))
        XCTAssertTrue(working.firstMatch.waitForExistence(timeout: 10))
    }

    func testReadsAnEditAndAllowsIt() {
        let app = launch("edit")
        paste(into: app)
        XCTAssertTrue(app.staticTexts["Paired with Jan’s workstation"].waitForExistence(timeout: 40))
        app.buttons["Done"].tap()
        let card = app.buttons.matching(
            NSPredicate(format: "label BEGINSWITH 'Permission' AND label CONTAINS 'Fix the login redirect'")
        ).firstMatch
        XCTAssertTrue(card.waitForExistence(timeout: 10))
        card.tap()
        XCTAssertTrue(app.staticTexts["Edit 2 files?"].waitForExistence(timeout: 10))
        // The first file's lines, then the second's.
        let added = { (number: Int) in
            app.descendants(matching: .any).matching(NSPredicate(format: "label BEGINSWITH 'Added lines \(number) '"))
                .firstMatch
        }
        XCTAssertTrue(added(39).waitForExistence(timeout: 10))
        capture(app, "7-edit")
        app.buttons["src/auth/session.rs"].tap()
        XCTAssertTrue(added(13).waitForExistence(timeout: 10))
        let allow = app.buttons["Allow"].firstMatch
        allow.tap()
        XCTAssertTrue(allow.waitForNonExistence(timeout: 10))
        XCTAssertTrue(card.waitForNonExistence(timeout: 10))
    }

    func testCreatesAProject() {
        let app = launch("accept")
        paste(into: app)
        XCTAssertTrue(app.staticTexts["Paired with Jan’s workstation"].waitForExistence(timeout: 40))
        app.buttons["Done"].tap()
        app.tabBars.buttons["Projects"].tap()
        let add = app.buttons["New project"]
        XCTAssertTrue(add.waitForExistence(timeout: 10))
        add.tap()
        let name = app.textFields["project-name"]
        XCTAssertTrue(name.waitForExistence(timeout: 10))
        name.tap()
        name.typeText("notes")
        capture(app, "5-new-project")
        app.buttons["Create"].tap()
        // The project opens once the desktop has it.
        XCTAssertTrue(app.navigationBars["notes"].waitForExistence(timeout: 15))
        capture(app, "6-project")
    }

    func testADeclineSaysSo() {
        let app = launch("decline")
        paste(into: app)
        XCTAssertTrue(app.staticTexts["The computer declined"].waitForExistence(timeout: 10))
        capture(app, "declined")
        XCTAssertTrue(app.buttons["Scan again"].exists)
    }
}
