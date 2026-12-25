import AppKit
import Carbon.HIToolbox
import ImageIO
import UniformTypeIdentifiers
import XCTest

@testable import Periscope

func session(_ id: String = "1", _ state: Drive = .agent, yours: Bool = false, _ address: Address = Address(scheme: "", sub: "", site: "a.example", path: "/")) -> HubSession {
    HubSession(id: id, purpose: "p", state: state, yours: yours, address: address, hasPicture: true, reason: nil)
}

/// Keeps what would have gone to the hub.
private final class Sent: LiveTabProtocol, @unchecked Sendable {
    var keys: [String] = []
    var texts: [String] = []
    var pointers: [LiveInput] = []
    var isEmpty: Bool { keys.isEmpty && texts.isEmpty && pointers.isEmpty }

    func close() {}
    func key(name: String) -> Bool { keys.append(name); return true }
    func text(text: String) -> Bool { texts.append(text); return true }
    func pointer(input: LiveInput) -> Bool { pointers.append(input); return true }
}

/// What a page on the hub gets, asked at the last step before the link.
@MainActor
final class PageInputTests: XCTestCase {
    private let sent = Sent()
    private var view: HubTabView!
    private var window: NSWindow!
    private var link: (any LiveObserver)!

    override func setUp() async throws {
        view = HubTabView(tab: session()) { self.link = $0; return self.sent }
        window = NSWindow(contentRect: NSRect(x: 0, y: 0, width: 640, height: 400), styleMask: .titled, backing: .buffered, defer: false)
        window.isReleasedWhenClosed = false
        window.contentView = view
        link.frame(jpeg: jpeg(width: 640, height: 400))
        await settle()
        XCTAssertTrue(view.status.hasPicture)
        view.driving = true
        XCTAssertTrue(window.firstResponder === view)
    }

    private func settle() async { try? await Task.sleep(for: .milliseconds(80)) }

    private func key(_ code: UInt16, _ letter: String, _ flags: NSEvent.ModifierFlags = [], up: Bool = false, again: Bool = false) -> NSEvent {
        NSEvent.keyEvent(
            with: up ? .keyUp : .keyDown, location: .zero, modifierFlags: flags, timestamp: 0, windowNumber: window.windowNumber, context: nil,
            characters: letter, charactersIgnoringModifiers: letter, isARepeat: again, keyCode: code)!
    }

    private func mouse(_ type: NSEvent.EventType) -> NSEvent {
        NSEvent.mouseEvent(
            with: type, location: NSPoint(x: 100, y: 100), modifierFlags: [], timestamp: 0, windowNumber: window.windowNumber, context: nil,
            eventNumber: 0, clickCount: 1, pressure: 1)!
    }

    /// The table is the app's own menu bar, so a shortcut that is added later is tested too. The Edit menu is not in it: those
    /// five keys mean the page's text while the page has the keyboard.
    func testNoShortcutOfTheMenuBarReachesThePage() throws {
        let codes: [String: Int] = [
            "h": kVK_ANSI_H, "q": kVK_ANSI_Q, "s": kVK_ANSI_S, "t": kVK_ANSI_T, "\r": kVK_Return, "]": kVK_ANSI_RightBracket,
            "[": kVK_ANSI_LeftBracket, "m": kVK_ANSI_M, "w": kVK_ANSI_W, "1": kVK_ANSI_1, "2": kVK_ANSI_2, "3": kVK_ANSI_3,
            "4": kVK_ANSI_4, "5": kVK_ANSI_5, "6": kVK_ANSI_6, "7": kVK_ANSI_7, "8": kVK_ANSI_8, "9": kVK_ANSI_9,
        ]
        let shifted = ["t": "T", "]": "}", "[": "{"]
        var tested: [String] = []
        for menu in Main.delegate.menu().items.compactMap(\.submenu) {
            // The system adds window items of its own on the Globe key; the menu bar takes those before any view.
            let items = menu.items.filter { !$0.keyEquivalent.isEmpty && $0.keyEquivalentModifierMask.contains(.command) }
            if menu.title == "Edit" {
                XCTAssertEqual(items.map(\.keyEquivalent), ["z", "x", "c", "v", "a"])
                continue
            }
            for item in items {
                let k = item.keyEquivalent
                let flags = item.keyEquivalentModifierMask
                let code = UInt16(try XCTUnwrap(codes[k], "\(item.title) has a key this test does not know: \(k)"))
                let event = key(code, flags.contains(.shift) ? shifted[k] ?? k : k, flags)
                XCTAssertFalse(view.performKeyEquivalent(with: event), "\(item.title): the menu gets it")
                view.keyDown(with: event)
                XCTAssertTrue(sent.isEmpty, "\(item.title) sent \(sent.keys) \(sent.texts)")
                tested.append(item.title)
            }
        }
        XCTAssertTrue(Set(["Hand Back", "Take Over", "Next Tab", "Previous Tab", "Tab 9", "Close", "Quit Periscope"]).isSubset(of: tested), "\(tested)")
    }

    func testTheMacsOwnShortcutsStayOnTheMac() {
        for flags: NSEvent.ModifierFlags in [[.command, .control], [.command, .option]] {
            XCTAssertFalse(view.performKeyEquivalent(with: key(UInt16(kVK_ANSI_F), "f", flags)))
        }
        XCTAssertTrue(sent.isEmpty)
        XCTAssertTrue(view.performKeyEquivalent(with: key(UInt16(kVK_ANSI_F), "f", .command)))
        XCTAssertEqual(sent.keys, ["Control+f"])
    }

    func testAKeyHeldFromBeforeDoesNotGoOn() {
        let back = UInt16(kVK_Delete)
        view.keyDown(with: key(back, "\u{7f}"))
        view.keyDown(with: key(back, "\u{7f}", again: true))
        XCTAssertEqual(sent.keys, ["Backspace", "Backspace"])
        view.driving = false
        view.keyDown(with: key(back, "\u{7f}", again: true))
        view.driving = true
        view.keyDown(with: key(back, "\u{7f}", again: true))
        XCTAssertEqual(sent.keys.count, 2, "the key went down before the page had the input")
        view.keyDown(with: key(back, "\u{7f}"))
        XCTAssertEqual(sent.keys.count, 3)
    }

    func testAMouseButtonHeldFromBeforeDoesNotGoOn() async {
        view.driving = false
        var asked = 0
        view.clickedIn = { [weak view = self.view] in
            asked += 1
            view?.driving = true
        }
        view.mouseDown(with: mouse(.leftMouseDown))
        XCTAssertEqual(asked, 1)
        view.mouseDragged(with: mouse(.leftMouseDragged))
        view.mouseUp(with: mouse(.leftMouseUp))
        await settle()
        XCTAssertTrue(sent.isEmpty, "the click that chose the page is not a click in it: \(sent.pointers)")
        view.mouseDown(with: mouse(.leftMouseDown))
        view.mouseUp(with: mouse(.leftMouseUp))
        XCTAssertEqual(sent.pointers.count, 2)
    }

    func testWhatWaitsIsDroppedWithTheControl() async {
        view.mouseMoved(with: mouse(.mouseMoved))
        view.setMarkedText("´", selectedRange: NSRange(), replacementRange: NSRange())
        view.driving = false
        view.insertText("é", replacementRange: NSRange())
        await settle()
        XCTAssertTrue(sent.isEmpty, "\(sent.texts) \(sent.pointers)")
        XCTAssertFalse(view.hasMarkedText())
    }

    func testOtherProgramsDoNotReadTheKeys() {
        let typing = SecureTyping()
        typing.on = true
        XCTAssertTrue(IsSecureEventInputEnabled())
        typing.on = false
        XCTAssertFalse(IsSecureEventInputEnabled())
    }
}

/// Which page the person's input goes to.
@MainActor
final class AttendedTabTests: XCTestCase {
    private let store = Store(keychain: Keychain(service: "Periscope unit test none"))

    func testAClosedTabDoesNotHandItsInputToTheNext() {
        store.take([session("a", .you, yours: true), session("b", .you, yours: true)])
        XCTAssertFalse(store.takesInput, "nothing was clicked yet")
        store.select("b")
        store.attend()
        XCTAssertTrue(store.takesInput)
        store.take([session("a", .you, yours: true)])
        XCTAssertEqual(store.selected, "a")
        XCTAssertFalse(store.takesInput)
        store.attend()
        XCTAssertTrue(store.takesInput)
    }

    func testAnotherTabWaitsForAClick() {
        store.take([session("a", .you, yours: true), session("b", .you, yours: true)])
        store.attend()
        store.step(1)
        XCTAssertFalse(store.takesInput)
        store.step(1)
        XCTAssertFalse(store.takesInput, "coming back is a change too")
    }

    func testLostControlDoesNotComeBackByItself() {
        store.take([session("a", .you, yours: true)])
        store.attend()
        store.take([session("a", .agent)])
        store.attend()
        store.take([session("a", .you, yours: true)])
        XCTAssertFalse(store.takesInput, "it was taken over on another screen")
    }

    func testTheLinkKnowsTheAddressBeforeTheList() {
        let old = session("a")
        let new = Address(scheme: "http://", sub: "", site: "b.example", path: "/pay")
        store.take([old])
        store.hear(new, from: "a")
        XCTAssertEqual(store.tab?.address, new)
        store.take([old])
        XCTAssertEqual(store.tab?.address, new, "a list that was asked for before the move")
        store.hear(Address(scheme: "", sub: "", site: "", path: ""), from: "a")
        XCTAssertEqual(store.tab?.host, "", "nobody knows where the page is")
        store.hear(nil, from: "a")
        store.take([old])
        XCTAssertEqual(store.tab?.host, "a.example", "without the link the list is all there is")
        store.hear(new, from: "gone")
        XCTAssertEqual(store.tab?.host, "a.example")
    }
}

@MainActor
final class AddressTests: XCTestCase {
    func testOnlyTheFrontIsCut() {
        let a = Address(scheme: "", sub: "accounts.bank.example.login.", site: "evil.example", path: "")
        let fit = { (n: Int) in HostFit.text(a) { $0.count <= n } }
        XCTAssertEqual(fit(80), "accounts.bank.example.login.evil.example")
        XCTAssertEqual(fit(20), "….login.evil.example")
        for n in 13...39 {
            let t = fit(n) ?? ""
            XCTAssertTrue(t.hasPrefix("…") && t.hasSuffix("evil.example") && t.count <= n, "\(n): \(t)")
        }
        XCTAssertNil(fit(12), "never a part of the domain")
        XCTAssertNil(HostFit.text(Address(scheme: "", sub: "", site: "evil-bank.example", path: "")) { $0.count <= 12 })
    }

    /// Drawn in the real sidebar: the domain is in the text and the text is not cut again by its field or the pill.
    func testTheSidebarShowsTheDomainOfAnyHost() throws {
        let store = Store(keychain: Keychain(service: "Periscope unit test none"))
        let bar = Sidebar(store: store)
        bar.frame = NSRect(x: 0, y: 0, width: 280, height: 900)
        let front = "accounts.bank.example.sign-in.members."
        for (scheme, sub, site) in [
            ("", "", "a.example"), ("", front, "evil.example"), ("http://", front, "evil.example:8080"),
            ("http://", front, "a-much-longer-name-than-most.example"),
            ("", front, String(repeating: "long-", count: 11) + "name.example"),
        ] {
            store.take([session("1", .agent, Address(scheme: scheme, sub: sub, site: site, path: "/login"))])
            bar.update()
            bar.layoutSubtreeIfNeeded()
            let host = try XCTUnwrap(field("address-host", in: bar))
            XCTAssertTrue(host.stringValue.hasSuffix(site), host.stringValue)
            XCTAssertEqual(host.stringValue.hasPrefix("…"), !sub.isEmpty)
            let need = host.intrinsicContentSize
            XCTAssertGreaterThanOrEqual(host.frame.width, need.width.rounded(.down), host.stringValue)
            XCTAssertGreaterThanOrEqual(host.frame.height, need.height.rounded(.down), host.stringValue)
            let pill = try XCTUnwrap(host.superview?.superview)
            XCTAssertTrue(pill.bounds.contains(host.convert(host.bounds, to: pill)), "\(host.stringValue) leaves the pill")
            XCTAssertEqual(host.toolTip, scheme + sub + site)
            let mark = try XCTUnwrap(field("address-scheme", in: bar))
            XCTAssertEqual(mark.stringValue, scheme)
            XCTAssertEqual(mark.isHidden, scheme.isEmpty)
        }
    }

    private func field(_ id: String, in view: NSView) -> NSTextField? {
        if view.accessibilityIdentifier() == id { return view as? NSTextField }
        for v in view.subviews { if let f = field(id, in: v) { return f } }
        return nil
    }
}

private func jpeg(width: Int, height: Int, as type: UTType = .jpeg) -> Data {
    let c = CGContext(
        data: nil, width: width, height: height, bitsPerComponent: 8, bytesPerRow: 0, space: CGColorSpaceCreateDeviceRGB(),
        bitmapInfo: CGImageAlphaInfo.noneSkipLast.rawValue)!
    let out = NSMutableData()
    let to = CGImageDestinationCreateWithData(out, type.identifier as CFString, 1, nil)!
    CGImageDestinationAddImage(to, c.makeImage()!, nil)
    CGImageDestinationFinalize(to)
    return out as Data
}

final class PictureTests: XCTestCase {
    /// The same file with another size in its frame header, as a hostile hub would write it.
    private func claiming(_ width: Int, _ height: Int) throws -> Data {
        var d = jpeg(width: 64, height: 64)
        let at = try XCTUnwrap([0xC0, 0xC2].compactMap { d.range(of: Data([0xFF, UInt8($0), 0x00, 0x11, 0x08])) }.first).upperBound
        d.replaceSubrange(at..<at + 4, with: [UInt8(height >> 8), UInt8(height & 255), UInt8(width >> 8), UInt8(width & 255)])
        return d
    }

    func testAScreenIsDecodedAndNothingLarger() throws {
        let image = try XCTUnwrap(Picture.decode(jpeg(width: 1280, height: 800)))
        XCTAssertEqual([image.width, image.height], [1280, 800])
        XCTAssertNotNil(Picture.decode(try claiming(4000, 3000)), "a size that is allowed, in the same broken file")
        XCTAssertNil(Picture.decode(try claiming(8000, 8000)), "too many pixels")
        XCTAssertNil(Picture.decode(try claiming(20000, 100)), "too wide")
    }

    func testOnlyAJPEG() {
        XCTAssertNil(Picture.decode(jpeg(width: 64, height: 64, as: .png)))
        XCTAssertNil(Picture.decode(jpeg(width: 64, height: 64, as: .tiff)))
        XCTAssertNil(Picture.decode(Data()))
    }
}

@MainActor
final class LatencyTests: XCTestCase {
    func testTheWordsSayWhatWasMeasured() {
        var s = TabStatus(link: .live, roundTrip: 12, inputToFrame: 48, framesPerSecond: 9)
        XCTAssertEqual(
            DriveBar.measured(s),
            "The link takes 12 ms there and back. The next picture came 48 ms after your last click or key. Pictures in the last second: 9.")
        s.inputToFrame = nil
        XCTAssertEqual(DriveBar.measured(s), "The link takes 12 ms there and back. Pictures in the last second: 9.")
        s.link = .lost
        XCTAssertNil(DriveBar.measured(s), "an old number")
    }
}

@MainActor
final class SidebarClickTests: XCTestCase {
    /// The hub's list comes in every few seconds, so also between the press and the release of a click.
    func testAClickSurvivesARefreshWhileTheButtonIsDown() throws {
        let store = Store(keychain: Keychain(service: "Periscope unit test none"))
        store.take([session("a"), session("b")])
        let bar = Sidebar(store: store)
        let window = NSWindow(contentRect: NSRect(x: 0, y: 0, width: 280, height: 600), styleMask: .titled, backing: .buffered, defer: false)
        window.isReleasedWhenClosed = false
        window.contentView = bar
        NSApp.activate(ignoringOtherApps: true)
        window.makeKeyAndOrderFront(nil)
        defer { window.close() }
        bar.update()
        bar.layoutSubtreeIfNeeded()
        func find(_ view: NSView) -> NSTableView? { view as? NSTableView ?? view.subviews.lazy.compactMap(find).first }
        let table = try XCTUnwrap(find(bar))
        XCTAssertEqual(table.selectedRow, 0)
        /// Events go through the app, as real ones do. A press may or may not hold the call until the release.
        func pump(_ seconds: TimeInterval) {
            let end = Date(timeIntervalSinceNow: seconds)
            while let event = NSApp.nextEvent(matching: .any, until: end, inMode: .default, dequeue: true) { NSApp.sendEvent(event) }
        }
        pump(0.3)

        let row = table.rect(ofRow: 1)
        let at = table.convert(NSPoint(x: row.midX, y: row.midY), to: nil)
        func mouse(_ type: NSEvent.EventType) -> NSEvent {
            NSEvent.mouseEvent(
                with: type, location: at, modifierFlags: [], timestamp: ProcessInfo.processInfo.systemUptime, windowNumber: window.windowNumber,
                context: nil, eventNumber: 0, clickCount: 1, pressure: type == .leftMouseUp ? 0 : 1)!
        }
        var pressed = -1
        let release = Timer(timeInterval: 0.3, repeats: false) { _ in
            MainActor.assumeIsolated {
                pressed = table.selectedRow
                bar.update()
                NSApp.postEvent(mouse(.leftMouseUp), atStart: false)
            }
        }
        RunLoop.main.add(release, forMode: .common)
        NSApp.postEvent(mouse(.leftMouseDown), atStart: false)
        pump(1)
        print("at \(at), under it \(String(describing: bar.hitTest(at))), key \(window.isKeyWindow), row while pressed \(pressed)")
        XCTAssertEqual(pressed, 1, "the press had marked the row when the list came in")
        XCTAssertEqual(store.selected, "b")
        XCTAssertEqual(table.selectedRow, 1)
    }
}
