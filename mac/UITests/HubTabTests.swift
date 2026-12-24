import XCTest

/// Drives the real app against the fake hub (`cargo run -p periscope-mac --example fake_hub -- 18999 19000`): a real hub's
/// routes, sign-in and hand-off rules with a drawn page. What reached the page is read back from the hub, not from the app.
final class HubTabTests: XCTestCase {
    private let hub = "http://localhost:18999"
    private let token = "fake-owner-token"
    private let app = XCUIApplication()
    private let id = UUID().uuidString.prefix(8)

    private struct Seen: Decodable {
        var typed: String
        var keys: [String]
        var clicks: [[Double]]
        var scrolled: Double
        var saved: Bool
    }

    override func setUpWithError() throws {
        continueAfterFailure = false
        app.launchEnvironment = [
            "PERISCOPE_KEYCHAIN_SERVICE": "Periscope UI test \(id)",
            "PERISCOPE_CONTROL_DIR": "/tmp/periscope-ui-\(id)",
        ]
        try ask("up", "POST")
    }

    override func tearDown() {
        app.activate()
        app.menuBars.menuBarItems["Periscope"].click()
        let out = app.menuItems["Sign Out of the Hub"]
        if out.exists, out.isEnabled { out.click() }
        app.terminate()
    }

    @discardableResult
    private func ask(_ path: String, _ method: String = "GET") throws -> Data {
        var r = URLRequest(url: URL(string: "http://localhost:19000/\(path)")!)
        r.httpMethod = method
        var out = Result<Data, any Error>.failure(URLError(.timedOut))
        let done = expectation(description: path)
        URLSession.shared.dataTask(with: r) { data, _, error in
            out = data.map { .success($0) } ?? .failure(error ?? URLError(.unknown))
            done.fulfill()
        }.resume()
        wait(for: [done], timeout: 10)
        return try out.get()
    }

    private func eventually(_ what: String, _ test: (Seen) -> Bool) throws {
        var last = Data()
        for _ in 0..<50 {
            last = try ask("seen")
            if test(try JSONDecoder().decode(Seen.self, from: last)) { return }
            Thread.sleep(forTimeInterval: 0.2)
        }
        XCTFail("\(what): the hub saw \(String(decoding: last, as: UTF8.self))")
    }

    private func shot(_ name: String) {
        let a = XCTAttachment(screenshot: app.windows.firstMatch.screenshot())
        a.name = name
        a.lifetime = .keepAlways
        add(a)
    }

    private func text(_ id: String) -> XCUIElement { app.staticTexts[id].firstMatch }

    private func wait(_ e: XCUIElement, says value: String, _ time: TimeInterval = 15) {
        let p = NSPredicate(format: "value CONTAINS %@ OR label CONTAINS %@", value, value)
        let x = XCTNSPredicateExpectation(predicate: p, object: e)
        XCTAssertEqual(XCTWaiter.wait(for: [x], timeout: time), .completed, "\(e) never said \(value): \(app.debugDescription)")
    }

    /// A point of the page, in the page's own pixels (1280 wide, drawn against the top).
    private func page(_ x: Double, _ y: Double) -> XCUICoordinate {
        let live = app.descendants(matching: .any)["live-page"].firstMatch
        XCTAssertTrue(live.waitForExistence(timeout: 15))
        let f = live.frame
        let scale = min(f.width / 1280, f.height / 800, 1)
        let left = (f.width - 1280 * scale) / 2
        return live.coordinate(withNormalizedOffset: .zero).withOffset(CGVector(dx: left + x * scale, dy: y * scale))
    }

    func testSignInWatchTakeOverTypeAndHandBack() throws {
        app.launch()
        let address = app.textFields["hub-address"]
        XCTAssertTrue(address.waitForExistence(timeout: 20))
        shot("1-first-run")

        // A wrong token is refused in words, and nothing is kept.
        address.click()
        address.typeText(hub)
        let secret = app.secureTextFields["hub-token"]
        secret.click()
        secret.typeText("wrong-token")
        app.buttons["connect"].click()
        wait(text("sign-in-problem"), says: "does not accept")
        shot("2-refused")

        secret.click()
        secret.typeKey("a", modifierFlags: .command)
        secret.typeText(token)
        app.buttons["connect"].click()

        wait(text("bar-title"), says: "An agent is driving")
        wait(text("link-quality"), says: "Smooth")
        wait(text("address-host"), says: "kavarnia.example")
        wait(text("address-path"), says: "/checkout")
        XCTAssertFalse(app.debugDescription.contains("s3cret-cart"), "a query is not shown")
        XCTAssertFalse(app.debugDescription.contains(token), "the token is not shown")
        shot("3-agent-drives")

        // The page takes nothing from the person until they take over.
        let before = try JSONDecoder().decode(Seen.self, from: ask("seen"))
        page(100, 296).click()
        Thread.sleep(forTimeInterval: 1)
        XCTAssertEqual(try JSONDecoder().decode(Seen.self, from: ask("seen")).clicks.count, before.clicks.count)

        app.buttons["take-over"].click()
        wait(text("bar-title"), says: "You have control")
        page(100, 296).click()
        try eventually("click in the field") { $0.clicks.last.map { abs($0[0] - 100) < 4 && abs($0[1] - 296) < 4 } ?? false }
        app.typeText("Lviv 12")
        try eventually("typed text") { $0.typed == "Lviv 12" }
        app.typeKey(.delete, modifierFlags: [])
        app.typeKey("a", modifierFlags: .command)
        try eventually("Backspace, then Select All") { $0.typed == "Lviv 1" && $0.keys.suffix(2) == ["Backspace", "Control+a"] }
        page(640, 600).scroll(byDeltaX: 0, deltaY: -30)
        try eventually("scroll down") { $0.scrolled > 0 }
        page(148, 456).click()
        try eventually("button press") { $0.saved }
        Thread.sleep(forTimeInterval: 1)
        shot("4-you-have-control")

        app.buttons["hand-back"].click()
        wait(text("bar-title"), says: "An agent is driving")

        app.staticTexts.matching(identifier: "tab-title").element(boundBy: 1).click()
        wait(text("bar-title"), says: "The agent needs you")
        wait(text("bar-detail"), says: "Type the code from the text message")
        shot("5-needs-you")

        // The box goes away and comes back on its own.
        try ask("down", "POST")
        wait(text("notice-title"), says: "can't be reached", 30)
        shot("6-offline")
        try ask("up", "POST")
        wait(text("bar-title"), says: "The agent needs you", 30)

        // Signed in again from the keychain, with no typing.
        app.terminate()
        app.launch()
        wait(text("bar-title"), says: "An agent is driving", 30)
        XCTAssertFalse(address.exists)
    }

    /// Runs last: it leaves the hub's first tab as it found it, but the page has more text.
    func testTheNextTabGetsNoKeysAndHandBackSendsNone() throws {
        func seen() throws -> Seen { try JSONDecoder().decode(Seen.self, from: ask("seen")) }
        app.launch()
        let address = app.textFields["hub-address"]
        XCTAssertTrue(address.waitForExistence(timeout: 20))
        address.click()
        address.typeText(hub)
        app.secureTextFields["hub-token"].click()
        app.secureTextFields["hub-token"].typeText(token)
        app.buttons["connect"].click()
        wait(text("bar-title"), says: "An agent is driving")
        app.buttons["take-over"].click()
        wait(text("bar-title"), says: "You have control")

        // A second tab, on a long host without https, taken over too.
        try ask("open", "POST")
        let titles = app.staticTexts.matching(identifier: "tab-title")
        XCTAssertTrue(titles.element(boundBy: 3).waitForExistence(timeout: 15))
        titles.element(boundBy: 3).click()
        wait(text("address-scheme"), says: "http://")
        wait(text("address-host"), says: "tram-cards.example")
        wait(text("bar-title"), says: "An agent is driving")
        app.buttons["take-over"].click()
        wait(text("bar-title"), says: "You have control")
        XCTAssertFalse(app.debugDescription.contains("s3cret-cart"), "a query is not shown")
        shot("a-long-host")

        // The page goes elsewhere, with no new picture.
        try ask("go", "POST")
        wait(text("address-host"), says: "library.example", 2)
        XCTAssertFalse(text("address-scheme").exists)

        // It closes under the person's hands; the first tab is theirs too, and must not get the rest of the word.
        let before = try seen()
        try ask("close", "POST")
        wait(text("address-host"), says: "kavarnia.example")
        wait(text("bar-detail"), says: "Click the page")
        shot("b-next-tab-waits")
        for k in ["l", "e", "a", "k"] { app.typeKey(k, modifierFlags: []) }
        app.typeKey(.return, modifierFlags: [])
        Thread.sleep(forTimeInterval: 1)
        XCTAssertEqual(try seen().keys, before.keys)
        XCTAssertEqual(try seen().typed, before.typed)

        // The first click chooses the page and is not sent; from then on it is as before.
        page(100, 296).click()
        wait(text("bar-detail"), says: "The agent waits")
        XCTAssertEqual(try seen().clicks.count, before.clicks.count)
        page(100, 296).click()
        try eventually("click in the field") { $0.clicks.count == before.clicks.count + 1 }
        app.typeText("ok")
        try eventually("typed text") { $0.typed == before.typed + "ok" }

        app.typeKey(.return, modifierFlags: [.command, .shift])
        wait(text("bar-title"), says: "An agent is driving")
        shot("c-handed-back")
        XCTAssertEqual(try seen().keys, before.keys, "Hand Back sent a key to the page")
    }

    func testDark() throws {
        app.launchEnvironment["PERISCOPE_APPEARANCE"] = "dark"
        app.launch()
        let address = app.textFields["hub-address"]
        XCTAssertTrue(address.waitForExistence(timeout: 20))
        shot("7-first-run-dark")
        address.click()
        address.typeText(hub)
        app.secureTextFields["hub-token"].click()
        app.secureTextFields["hub-token"].typeText(token)
        app.buttons["connect"].click()
        wait(text("bar-title"), says: "An agent is driving")
        wait(text("link-quality"), says: "Smooth")
        shot("8-agent-drives-dark")
        try ask("down", "POST")
        wait(text("notice-title"), says: "can't be reached", 30)
        shot("9-offline-dark")
    }
}
