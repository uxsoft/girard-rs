import XCTest

/// Pairs the app with the in-memory desktop (`-girard-test-host`) and
/// answers a card, the way a person would.
final class PairingUITests: XCTestCase {
    /// `LoopbackHost.uiTestLink`; GirardKit's tests check they match.
    static let link =
        "girard-pair:v1?relay=ws%3A%2F%2F127.0.0.1%3A9&host=vanlsyjmxkrvvhqd6hikhcf6de&hk=E75P6uryBMf9M1j8nAByGIHRdCeBKCJ-xnTzf3_pe20&hr=_RckOFqgx1tk-3jNYC-h2ZH96_drE8WO1wLqyDXp9hg&s=BQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQU&exp=4102444800"

    override func setUp() {
        continueAfterFailure = false
    }

    func launch(_ mode: String) -> XCUIApplication {
        let app = XCUIApplication()
        app.launchArguments = ["-girard-test-host", mode]
        app.launch()
        return app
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
        XCTAssertTrue(app.staticTexts["Waiting for approval"].exists)
        let name = app.textFields["device-name"]
        name.tap()
        name.typeText(" Pro")

        XCTAssertTrue(app.staticTexts["Paired with Jan’s workstation"].waitForExistence(timeout: 15))
        app.buttons["Done"].tap()

        // Needs you lists the desktop's cards; answer the permission.
        let card = app.buttons.matching(NSPredicate(format: "label CONTAINS 'Fix the login redirect'")).firstMatch
        XCTAssertTrue(card.waitForExistence(timeout: 10))
        card.tap()
        let allow = app.buttons["Allow"].firstMatch
        XCTAssertTrue(allow.waitForExistence(timeout: 10))
        allow.tap()
        XCTAssertTrue(card.waitForNonExistence(timeout: 10))
    }

    func testADeclineSaysSo() {
        let app = launch("decline")
        paste(into: app)
        XCTAssertTrue(app.staticTexts["The computer declined"].waitForExistence(timeout: 10))
        XCTAssertTrue(app.buttons["Scan again"].exists)
    }
}
