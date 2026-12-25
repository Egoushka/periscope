import Foundation

extension HubError {
    /// The library's own sentence. It never holds a sign-in or a full address.
    var words: String {
        switch self {
        case .BadAddress(let m), .NotEncrypted(let m), .Refused(let m), .Removed(let m), .NotDevice(let m), .KeyUnusable(let m),
            .Busy(let m), .NoPairing(let m), .OtherAddress(let m), .NotAHub(let m), .Unreachable(let m), .Gone(let m), .Failed(let m):
            m
        }
    }

    /// What was tried, without the sentence a title has already said.
    var tried: String {
        if case .Unreachable = self { words.replacingOccurrences(of: "The hub can't be reached.", with: "") } else { "" }
    }

    /// The hub no longer takes this Mac's key, or what answers is not a device sign-in: nothing of the hub is shown.
    var endsSignIn: Bool {
        switch self {
        case .Refused, .Removed, .KeyUnusable, .NotDevice: true
        default: false
        }
    }

    /// May pass by itself, so a waiting pairing keeps asking.
    var passes: Bool {
        switch self {
        case .Unreachable, .Busy: true
        default: false
        }
    }
}

extension LocalError {
    var words: String {
        switch self {
        case .AlreadyRunning(let m), .NotPrivate(let m), .PathTooLong(let m), .Io(let m), .Refused(let m): m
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
