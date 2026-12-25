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

    /// What the hub's page calls this Mac.
    static var deviceName: String { Host.current().localizedName ?? "Mac" }

    /// Opens the hub's page in the person's browser. A test keeps it shut.
    static func open(_ page: URL) {
        if override("PERISCOPE_NO_BROWSER") == nil { NSWorkspace.shared.open(page) }
    }

    static var controlDirectory: String {
        override("PERISCOPE_CONTROL_DIR")
            ?? URL.applicationSupportDirectory.appending(path: "Periscope/control", directoryHint: .isDirectory).path(percentEncoded: false)
    }

    /// A debug build pointed at another folder keeps nothing of what its own tabs load.
    static var keepsWebData: Bool { override("PERISCOPE_CONTROL_DIR") == nil }

    /// Nil follows the Mac.
    static var appearance: NSAppearance? { override("PERISCOPE_APPEARANCE") == "dark" ? NSAppearance(named: .darkAqua) : nil }

    static var isUnitTest: Bool { override("XCTestConfigurationFilePath") != nil }
}
