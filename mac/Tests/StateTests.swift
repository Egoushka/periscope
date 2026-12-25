import AppKit
import CryptoKit
import Security
import XCTest

@testable import Periscope

final class KeychainTests: XCTestCase {
    private let keychain = Keychain(service: "Periscope unit test \(UUID().uuidString)")

    override func tearDownWithError() throws { try keychain.forget() }

    func testKeepsOnePairingAndForgetsIt() throws {
        XCTAssertNil(try keychain.load())
        let first = SignIn(address: "https://one.example", device: "d1", key: try MacKey.make().stored)
        let second = SignIn(address: "https://two.example", device: "d2", key: try MacKey.make().stored)
        try keychain.save(first)
        try keychain.save(second)
        XCTAssertEqual(try keychain.load(), second)
        try keychain.forget()
        XCTAssertNil(try keychain.load())
    }

    func testAnOwnerTokenAnEarlierBuildKeptIsDeleted() throws {
        let old: [CFString: Any] = [
            kSecClass: kSecClassGenericPassword, kSecAttrService: keychain.service,
            kSecAttrAccount: "https://one.example", kSecValueData: Data("an-owner-token".utf8),
        ]
        XCTAssertEqual(SecItemAdd(old as CFDictionary, nil), errSecSuccess)
        XCTAssertNil(try keychain.load())
        let left: [CFString: Any] = [kSecClass: kSecClassGenericPassword, kSecAttrService: keychain.service]
        XCTAssertEqual(SecItemCopyMatching(left as CFDictionary, nil), errSecItemNotFound)
    }
}

final class KeyTests: XCTestCase {
    func testAReloadedKeySignsWhatItsPublicKeyVerifies() throws {
        // Which kind of key this run exercised.
        print("SecureEnclave.isAvailable: \(SecureEnclave.isAvailable)")
        let key = try MacKey.make()
        XCTAssertEqual(key.stored.enclave, SecureEnclave.isAvailable)
        XCTAssertEqual(key.publicKey().count, 65)
        let again = try MacKey(key.stored)
        XCTAssertEqual(again.publicKey(), key.publicKey())
        let message = Data("periscope".utf8)
        let signature = try P256.Signing.ECDSASignature(derRepresentation: try XCTUnwrap(again.sign(message: message)))
        let publicKey = try P256.Signing.PublicKey(x963Representation: key.publicKey())
        XCTAssertTrue(publicKey.isValidSignature(signature, for: message))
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
    private func tab(_ state: Drive, yours: Bool = false) -> HubSession { session("1", state, yours: yours) }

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
        let store = Store(keychain: Keychain(service: "Periscope unit test none"), open: { _ in XCTFail("a page was opened") })
        await store.pair(address: "http://hub.example.net").value
        XCTAssertEqual(store.phase, .signedOut)
        XCTAssertEqual(store.problem?.contains("https"), true)
    }
}
