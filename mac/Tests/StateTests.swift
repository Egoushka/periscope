import AppKit
import XCTest

@testable import Periscope

final class KeychainTests: XCTestCase {
    private let keychain = Keychain(service: "Periscope unit test \(UUID().uuidString)")

    override func tearDownWithError() throws { try keychain.forget() }

    func testKeepsOneSignInAndForgetsIt() throws {
        XCTAssertNil(try keychain.load())
        try keychain.save(SignIn(address: "https://one.example", token: "first"))
        try keychain.save(SignIn(address: "https://two.example", token: "second"))
        XCTAssertEqual(try keychain.load(), SignIn(address: "https://two.example", token: "second"))
        try keychain.forget()
        XCTAssertNil(try keychain.load())
    }
}

final class LocalControlTests: XCTestCase {
    func testListensOnASocketOnlyThisUserCanOpen() async throws {
        let dir = "/tmp/periscope-unit-\(ProcessInfo.processInfo.processIdentifier)"
        defer { try? FileManager.default.removeItem(atPath: dir) }
        let control = try await LocalControl.start(dir: dir)
        let of = { try FileManager.default.attributesOfItem(atPath: $0) }
        XCTAssertEqual(try of(dir)[.posixPermissions] as? Int, 0o700)
        let socket = try of(control.socketPath())
        XCTAssertEqual(socket[.posixPermissions] as? Int, 0o600)
        XCTAssertEqual(socket[.type] as? FileAttributeType, .typeSocket)
        await control.stop()
        XCTAssertFalse(FileManager.default.fileExists(atPath: control.socketPath()))
    }
}

@MainActor
final class LookTests: XCTestCase {
    private func tab(_ state: Drive, yours: Bool = false) -> HubSession {
        HubSession(id: "1", purpose: "p", state: state, yours: yours, host: "a.example", path: "/", hasPicture: true, reason: nil)
    }

    func testTealOnlyWhenThePersonDrives() {
        XCTAssertEqual(TabLook(tab(.needsYou, yours: true)).line, "You have control")
        XCTAssertEqual(TabLook(tab(.agent)).ring, Palette.agent8)
        XCTAssertEqual(TabLook(tab(.needsYou)).ring, Palette.ask9)
    }

    func testColoursMatchTheDesign() throws {
        // The agent's violet, measured on the approved dark shot.
        let c = Palette.srgb((0.60, 0.15, 295, 1))
        let got = [c.redComponent, c.greenComponent, c.blueComponent].map { Double($0 * 255) }
        for (a, b) in zip(got, [136.0, 106, 207]) { XCTAssertEqual(a, b, accuracy: 1) }
        for name in ["server", "bot", "hand", "undo-2", "cloud-off", "key-round", "panel-left"] {
            XCTAssertNotNil(NSImage(named: name), name)
        }
    }

    func testAnUnsafeAddressIsRefusedInWords() async {
        let store = Store(keychain: Keychain(service: "Periscope unit test none"))
        await store.signIn(address: "http://hub.example.net", token: "t")
        XCTAssertEqual(store.phase, .signedOut)
        XCTAssertEqual(store.problem?.contains("https"), true)
    }
}
