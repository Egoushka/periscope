import AppKit

/// Where the app keeps things. A debug build can be pointed elsewhere, so a test never touches a real sign-in.
enum Settings {
    private static func override(_ name: String) -> String? {
        #if DEBUG
            ProcessInfo.processInfo.environment[name]
        #else
            nil
        #endif
    }

    static var keychainService: String { override("PERISCOPE_KEYCHAIN_SERVICE") ?? "Periscope hub" }

    static var controlDirectory: String {
        override("PERISCOPE_CONTROL_DIR")
            ?? URL.applicationSupportDirectory.appending(path: "Periscope/control", directoryHint: .isDirectory).path(percentEncoded: false)
    }

    /// Nil follows the Mac.
    static var appearance: NSAppearance? { override("PERISCOPE_APPEARANCE") == "dark" ? NSAppearance(named: .darkAqua) : nil }

    static var isUnitTest: Bool { override("XCTestConfigurationFilePath") != nil }
}
