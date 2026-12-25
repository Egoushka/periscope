import CryptoKit
import Foundation

/// This Mac's signing key (docs/specs/2026-12-24-device-key.md): made in the Secure Enclave, where the private half
/// cannot be read out, or in the keychain on a Mac without one. The library only ever asks it to sign.
final class MacKey: DeviceKey, @unchecked Sendable {
    /// What the keychain keeps. For an enclave key it is a handle only this Mac's enclave can use.
    struct Stored: Codable, Equatable {
        var enclave: Bool
        var key: Data
    }

    private enum Held {
        case enclave(SecureEnclave.P256.Signing.PrivateKey)
        case software(P256.Signing.PrivateKey)
    }

    private let held: Held

    private init(_ held: Held) { self.held = held }

    static func make() throws -> MacKey {
        SecureEnclave.isAvailable
            ? MacKey(.enclave(try SecureEnclave.P256.Signing.PrivateKey()))
            : MacKey(.software(P256.Signing.PrivateKey()))
    }

    convenience init(_ stored: Stored) throws {
        self.init(
            stored.enclave
                ? .enclave(try SecureEnclave.P256.Signing.PrivateKey(dataRepresentation: stored.key))
                : .software(try P256.Signing.PrivateKey(rawRepresentation: stored.key)))
    }

    var stored: Stored {
        switch held {
        case .enclave(let k): Stored(enclave: true, key: k.dataRepresentation)
        case .software(let k): Stored(enclave: false, key: k.rawRepresentation)
        }
    }

    func publicKey() -> Data {
        switch held {
        case .enclave(let k): k.publicKey.x963Representation
        case .software(let k): k.publicKey.x963Representation
        }
    }

    func sign(message: Data) -> Data? {
        switch held {
        case .enclave(let k): try? k.signature(for: message).derRepresentation
        case .software(let k): try? k.signature(for: message).derRepresentation
        }
    }
}
