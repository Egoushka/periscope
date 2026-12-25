import Foundation
import Security

/// A paired hub: where it is, what it calls this Mac, and the key that proves it.
struct SignIn: Equatable {
    var address: String
    var device: String
    var key: MacKey.Stored
}

/// The pairing as one keychain item: the address is its account, the device and its key the secret. Nothing goes to
/// defaults, and no token is kept.
struct Keychain {
    struct Failure: Error, Equatable { let status: OSStatus }

    private struct Secret: Codable {
        var device: String
        var key: MacKey.Stored
    }

    var service = Settings.keychainService

    private var item: [CFString: Any] { [kSecClass: kSecClassGenericPassword, kSecAttrService: service] }

    /// Nil when this Mac is not paired. An item that is not a pairing is the owner token an earlier build kept: it is
    /// deleted unread.
    func load() throws -> SignIn? {
        var query = item
        query[kSecReturnAttributes] = true
        query[kSecReturnData] = true
        query[kSecMatchLimit] = kSecMatchLimitOne
        var out: CFTypeRef?
        let status = SecItemCopyMatching(query as CFDictionary, &out)
        if status == errSecItemNotFound { return nil }
        guard status == errSecSuccess else { throw Failure(status: status) }
        guard let found = out as? [CFString: Any], let address = found[kSecAttrAccount] as? String,
            let data = found[kSecValueData] as? Data, let secret = try? JSONDecoder().decode(Secret.self, from: data)
        else {
            try forget()
            return nil
        }
        return SignIn(address: address, device: secret.device, key: secret.key)
    }

    /// One hub at a time: a new pairing replaces the old one.
    func save(_ s: SignIn) throws {
        let secret = try JSONEncoder().encode(Secret(device: s.device, key: s.key))
        try forget()
        var new = item
        new[kSecAttrAccount] = s.address
        new[kSecAttrLabel] = "Periscope hub pairing"
        new[kSecValueData] = secret
        let status = SecItemAdd(new as CFDictionary, nil)
        guard status == errSecSuccess else { throw Failure(status: status) }
    }

    func forget() throws {
        var query = item
        // The file-based keychain deletes one match at a time without this.
        query[kSecMatchLimit] = kSecMatchLimitAll
        let status = SecItemDelete(query as CFDictionary)
        guard status == errSecSuccess || status == errSecItemNotFound else { throw Failure(status: status) }
    }
}
