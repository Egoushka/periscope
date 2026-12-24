import AppKit
import XCTest

@testable import Periscope

final class KeysTests: XCTestCase {
    private func act(_ code: UInt16, _ letter: String = "", _ flags: NSEvent.ModifierFlags = []) -> KeyAction {
        Keys.action(code: code, letter: letter, flags: flags)
    }

    func testNamedKeysAndWordSteps() {
        XCTAssertEqual(act(36), .key("Enter"))
        XCTAssertEqual(act(48, "", .shift), .key("Shift+Tab"))
        XCTAssertEqual(act(123, "", .option), .key("Control+ArrowLeft"))
        XCTAssertEqual(act(124, "", [.command, .shift]), .key("Shift+End"))
    }

    func testLettersGoToTheInputMethod() {
        XCTAssertEqual(act(0, "a"), .compose)
        XCTAssertEqual(act(0, "a", .shift), .compose)
        XCTAssertEqual(act(14, "e", .option), .compose, "a dead key")
    }

    func testCommandBecomesControlAndTheAppKeepsItsOwn() {
        XCTAssertEqual(act(0, "a", .command), .key("Control+a"))
        XCTAssertEqual(act(6, "z", [.command, .shift]), .key("Control+Shift+z"))
        XCTAssertEqual(act(9, "v", .command), .paste)
        XCTAssertEqual(act(8, "c", .command), .noCopy)
        XCTAssertEqual(act(7, "x", .control), .noCopy)
        XCTAssertEqual(act(12, "q", .command), .app)
        XCTAssertEqual(act(13, "w", .command), .app)
        XCTAssertEqual(act(36, "\r", .command), .key("Control+Enter"))
        XCTAssertEqual(act(36, "\r", [.command, .shift]), .app, "Hand Back")
    }
}

final class FrameMapTests: XCTestCase {
    func testScalesDownAndMapsBack() {
        let m = FrameMap(frame: CGSize(width: 1280, height: 800), view: CGSize(width: 640, height: 600))
        XCTAssertEqual(m.rect, CGRect(x: 0, y: 0, width: 640, height: 400))
        XCTAssertEqual(m.pixel(CGPoint(x: 320, y: 200)), CGPoint(x: 640, y: 400))
        XCTAssertNil(m.pixel(CGPoint(x: 320, y: 500)))
        XCTAssertEqual(m.pixel(CGPoint(x: 320, y: 500), clamp: true), CGPoint(x: 640, y: 799))
    }

    func testIsNotEnlarged() {
        let m = FrameMap(frame: CGSize(width: 100, height: 100), view: CGSize(width: 300, height: 300))
        XCTAssertEqual(m.rect, CGRect(x: 100, y: 0, width: 100, height: 100))
        XCTAssertNil(m.pixel(CGPoint(x: 50, y: 50)))
        XCTAssertNil(FrameMap(frame: .zero, view: CGSize(width: 9, height: 9)).pixel(.zero))
    }
}
