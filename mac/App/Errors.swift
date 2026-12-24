import Foundation

extension HubError {
    /// The library's own sentence. It never holds the token or a full address.
    var words: String {
        switch self {
        case .BadAddress(let m), .NotEncrypted(let m), .BadToken(let m), .Refused(let m), .AgentToken(let m), .NotAHub(let m),
            .Unreachable(let m), .Gone(let m), .Failed(let m):
            m
        }
    }

    /// The hub no longer takes this token, so the person signs in again.
    var endsSignIn: Bool {
        switch self {
        case .Refused, .AgentToken, .BadToken: true
        default: false
        }
    }
}

extension LocalError {
    var words: String {
        switch self {
        case .AlreadyRunning(let m), .NotPrivate(let m), .PathTooLong(let m), .Io(let m): m
        }
    }
}

extension Store {
    static func words(_ error: any Error) -> String {
        switch error {
        case let e as HubError: e.words
        case let e as Keychain.Failure: "The keychain said no (\(e.status)). Unlock it and try again."
        case let e as LocalError: e.words
        default: "Something went wrong."
        }
    }

    static func endsSignIn(_ error: any Error) -> Bool { (error as? HubError)?.endsSignIn ?? false }
}
