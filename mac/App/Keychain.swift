import Foundation
import Security

struct SignIn: Equatable {
    var address: String
    var token: String
}

/// The hub sign-in as one keychain item: the address is its account, the token its secret. Nothing goes to defaults.
struct Keychain {
    struct Failure: Error, Equatable { let status: OSStatus }

    var service = Settings.keychainService

    private var item: [CFString: Any] { [kSecClass: kSecClassGenericPassword, kSecAttrService: service] }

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
            let data = found[kSecValueData] as? Data, let token = String(data: data, encoding: .utf8)
        else { return nil }
        return SignIn(address: address, token: token)
    }

    /// One hub at a time: a new sign-in replaces the old one.
    func save(_ s: SignIn) throws {
        try forget()
        var new = item
        new[kSecAttrAccount] = s.address
        new[kSecAttrLabel] = "Periscope hub sign-in"
        new[kSecValueData] = Data(s.token.utf8)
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
