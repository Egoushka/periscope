import AppKit

/// What a key press on the Mac means for a page on the hub.
enum KeyAction: Equatable {
    /// A key or chord by the hub's name for it.
    case key(String)
    /// The Mac's input method turns it into text, so dead keys and any layout work.
    case compose
    case paste
    /// The hub has one clipboard for everybody and drops these, so the app says so.
    case noCopy
    /// The app's own shortcut.
    case app
}

enum Keys {
    private static let named: [UInt16: String] = [
        36: "Enter", 76: "Enter", 48: "Tab", 53: "Escape", 51: "Backspace", 117: "Delete",
        123: "ArrowLeft", 124: "ArrowRight", 125: "ArrowDown", 126: "ArrowUp",
        115: "Home", 119: "End", 116: "PageUp", 121: "PageDown",
    ]
    private static let pageShortcuts: Set<String> = ["a", "b", "i", "u", "k", "z", "y", "f"]

    /// `letter` is the key without modifiers, lower case.
    static func action(code: UInt16, letter: String, flags: NSEvent.ModifierFlags) -> KeyAction {
        let shift = flags.contains(.shift) ? "Shift+" : ""
        if flags.contains(.command) {
            // Command with Control or Option is the Mac's own, such as Enter Full Screen.
            if flags.contains(.control) || flags.contains(.option) { return .app }
            switch code {
            case 123: return .key(shift + "Home")
            case 124: return .key(shift + "End")
            case 126: return .key("Control+" + shift + "Home")
            case 125: return .key("Control+" + shift + "End")
            // With Shift it is Hand Back.
            case 36: return shift.isEmpty ? .key("Control+Enter") : .app
            default: break
            }
            switch letter {
            case "v": return .paste
            case "c", "x": return .noCopy
            default: return pageShortcuts.contains(letter) ? .key("Control+" + shift + letter) : .app
            }
        }
        if let name = named[code] {
            // Word steps are Option on a Mac and Control on the hub.
            let word = flags.contains(.option) || flags.contains(.control) ? "Control+" : ""
            return .key(word + shift + name)
        }
        if flags.contains(.control), !letter.isEmpty {
            return ["c", "x", "v"].contains(letter) ? .noCopy : .key("Control+" + shift + letter)
        }
        return .compose
    }
}

/// Where a frame sits in the view, and which of its pixels a point of the view is.
struct FrameMap: Equatable {
    var frame: CGSize
    var view: CGSize

    /// Whole frame, against the top, never larger than its own pixels.
    var rect: CGRect {
        guard frame.width > 0, frame.height > 0, view.width > 0, view.height > 0 else { return .zero }
        let scale = min(view.width / frame.width, view.height / frame.height, 1)
        let size = CGSize(width: frame.width * scale, height: frame.height * scale)
        return CGRect(x: (view.width - size.width) / 2, y: 0, width: size.width, height: size.height)
    }

    /// `point` has its origin at the top left. Nil beside the frame unless `clamp`, for a drag that leaves it.
    func pixel(_ point: CGPoint, clamp: Bool = false) -> CGPoint? {
        let r = rect
        guard r.width > 0 else { return nil }
        let scale = frame.width / r.width
        let p = CGPoint(x: (point.x - r.minX) * scale, y: (point.y - r.minY) * scale)
        let inside = p.x >= 0 && p.y >= 0 && p.x < frame.width && p.y < frame.height
        guard inside || clamp else { return nil }
        return CGPoint(x: min(max(p.x, 0), frame.width - 1), y: min(max(p.y, 0), frame.height - 1))
    }
}
