import AppKit
import Carbon.HIToolbox
import ImageIO
import UniformTypeIdentifiers

/// A tab that runs on the hub: its pictures come in, the person's mouse, keys and scrolling go out.
final class HubTabView: NSView, TabContent {
    var driving = false {
        didSet {
            guard driving != oldValue else { return }
            discardComposed()
            // What began while this page had the input ends with it.
            pendingMove = nil
            pendingScroll = nil
            pressed = false
            keysDown = []
            window?.invalidateCursorRects(for: self)
            if driving { window?.makeFirstResponder(self) }
            guardKeys()
        }
    }
    var clickedIn: () -> Void = {}
    var moved: (Address?) -> Void = { _ in }
    private(set) var status = TabStatus() { didSet { if status != oldValue { statusChanged() } } }
    var statusChanged: () -> Void = {}

    private let picture = CALayer()
    private var frameSize = CGSize.zero
    private var live: (any LiveTabProtocol)?
    private let mail = Mailbox()

    // Moves and scrolling are joined up to one event per frame time; everything else goes at once and in order.
    private var pendingMove: CGPoint?
    private var pendingScroll: (at: CGPoint, by: CGVector)?
    private var flushing = false

    /// The button and the keys that went down while this page had the input. A release, a drag or a repeat of any other
    /// press belongs to another page.
    private var pressed = false
    private var keysDown: Set<UInt16> = []
    private var focused = false
    private let secure = SecureTyping()

    private var composed = ""
    private var lastPoint = CGPoint(x: 24, y: 24)
    private let composing = label("", Size.body, .medium, Palette.youOn)
    private let bubble = Box(fill: Palette.you9, radius: 6)
    private var noteTimer: Task<Void, Never>?

    init(tab: HubSession, open: (any LiveObserver) -> any LiveTabProtocol) {
        super.init(frame: .zero)
        wantsLayer = true
        layer?.masksToBounds = true
        layer?.cornerRadius = 8
        picture.contentsGravity = .resize
        picture.minificationFilter = .trilinear
        layer?.addSublayer(picture)
        bubble.fill(with: composing, 4)
        bubble.translatesAutoresizingMaskIntoConstraints = true
        bubble.isHidden = true
        addSubview(bubble)
        setAccessibilityElement(true)
        setAccessibilityRole(.group)
        setAccessibilityIdentifier("live-page")
        setAccessibilityLabel("Live page: \(tab.purpose)")
        mail.view = self
        live = open(mail)
    }

    @available(*, unavailable) required init?(coder: NSCoder) { fatalError() }

    func close() {
        driving = false
        mail.close()
        live?.close()
        live = nil
        noteTimer?.cancel()
    }

    // MARK: Pictures

    override var isFlipped: Bool { true }
    override var isOpaque: Bool { false }
    override var mouseDownCanMoveWindow: Bool { false }
    private var map: FrameMap { FrameMap(frame: frameSize, view: bounds.size) }

    override func layout() {
        super.layout()
        place()
    }

    private func place() {
        CATransaction.begin()
        CATransaction.setDisableActions(true)
        picture.frame = map.rect
        CATransaction.commit()
    }

    fileprivate func show(_ image: CGImage) {
        frameSize = CGSize(width: image.width, height: image.height)
        place()
        CATransaction.begin()
        CATransaction.setDisableActions(true)
        picture.contents = image
        CATransaction.commit()
        status.hasPicture = true
    }

    fileprivate func link(_ now: Link) {
        status.link = now
        picture.opacity = now == .live ? 1 : 0.4
        if now != .live {
            discardComposed()
            moved(nil)
        }
    }

    fileprivate func health(_ h: Health) {
        status.roundTrip = h.roundTripMs
        status.inputToFrame = h.inputToFrameMs
        status.framesPerSecond = h.framesPerSecond
    }

    fileprivate func note(_ text: String) {
        status.note = text
        noteTimer?.cancel()
        noteTimer = Task { [weak self] in
            try? await Task.sleep(for: .seconds(4))
            if !Task.isCancelled { self?.status.note = nil }
        }
    }

    // MARK: Mouse

    override var acceptsFirstResponder: Bool { true }
    override func acceptsFirstMouse(for event: NSEvent?) -> Bool { false }
    override func isAccessibilityFocused() -> Bool { window?.firstResponder === self }
    override func resetCursorRects() { addCursorRect(bounds, cursor: driving ? .arrow : .operationNotAllowed) }

    override func updateTrackingAreas() {
        super.updateTrackingAreas()
        trackingAreas.forEach(removeTrackingArea)
        addTrackingArea(NSTrackingArea(rect: .zero, options: [.mouseMoved, .activeInKeyWindow, .inVisibleRect], owner: self))
    }

    private func pixel(_ event: NSEvent, clamp: Bool = false) -> CGPoint? {
        map.pixel(convert(event.locationInWindow, from: nil), clamp: clamp)
    }

    override func mouseDown(with event: NSEvent) {
        window?.makeFirstResponder(self)
        // The click that chooses the page is not a click on something in it.
        guard driving else { return clickedIn() }
        guard let p = pixel(event) else { return }
        pressed = true
        lastPoint = convert(event.locationInWindow, from: nil)
        discardComposed()
        send(.down(x: p.x, y: p.y))
    }

    override func mouseUp(with event: NSEvent) {
        guard driving, pressed, let p = pixel(event, clamp: true) else { return }
        pressed = false
        send(.up(x: p.x, y: p.y))
    }

    override func mouseMoved(with event: NSEvent) { move(pixel(event)) }
    override func mouseDragged(with event: NSEvent) { if pressed { move(pixel(event, clamp: true)) } }

    private func move(_ p: CGPoint?) {
        guard driving, let p else { return }
        pendingMove = p
        flushSoon()
    }

    override func scrollWheel(with event: NSEvent) {
        guard driving, let p = pixel(event) else { return }
        // A mouse wheel reports lines, a trackpad points.
        let unit: CGFloat = event.hasPreciseScrollingDeltas ? 1 : 40
        var by = pendingScroll?.by ?? .zero
        by.dx -= event.scrollingDeltaX * unit
        by.dy -= event.scrollingDeltaY * unit
        pendingScroll = (p, by)
        flushSoon()
    }

    private func flushSoon() {
        guard !flushing else { return }
        flushing = true
        DispatchQueue.main.asyncAfter(deadline: .now() + .milliseconds(16)) { [weak self] in
            MainActor.assumeIsolated {
                self?.flushing = false
                self?.flush()
            }
        }
    }

    private func flush() {
        if let p = pendingMove { _ = live?.pointer(input: .move(x: p.x, y: p.y)) }
        if let s = pendingScroll, s.by != .zero {
            _ = live?.pointer(input: .scroll(x: s.at.x, y: s.at.y, dx: s.by.dx, dy: s.by.dy))
        }
        pendingMove = nil
        pendingScroll = nil
    }

    private func send(_ input: LiveInput) {
        flush()
        if live?.pointer(input: input) != true { missed() }
    }

    private func missed() { note("Not sent: the link is down.") }

    // MARK: Keys

    private func action(_ event: NSEvent) -> KeyAction {
        Keys.action(
            code: event.keyCode, letter: Self.latin(event), flags: event.modifierFlags.intersection(.deviceIndependentFlagsMask))
    }

    /// Shortcuts stay on their Latin letters with a Ukrainian layout on, as elsewhere on the Mac.
    private static func latin(_ event: NSEvent) -> String {
        let plain = event.charactersIgnoringModifiers?.lowercased() ?? ""
        if plain.allSatisfy(\.isASCII) { return plain }
        return event.characters(byApplyingModifiers: .command)?.lowercased() ?? plain
    }

    /// False for the repeats of a key that went down in front of another page.
    private func began(_ event: NSEvent) -> Bool {
        if !event.isARepeat { keysDown.insert(event.keyCode) }
        return keysDown.contains(event.keyCode)
    }

    override func keyUp(with event: NSEvent) { keysDown.remove(event.keyCode) }

    override func performKeyEquivalent(with event: NSEvent) -> Bool {
        guard driving, event.type == .keyDown, window?.firstResponder === self, event.modifierFlags.contains(.command)
        else { return super.performKeyEquivalent(with: event) }
        return began(event) ? run(action(event), event) : true
    }

    override func keyDown(with event: NSEvent) {
        guard driving else { return super.keyDown(with: event) }
        guard began(event) else { return }
        // An open composition owns every key, Return and Escape too.
        if hasMarkedText() { return interpretKeyEvents([event]) }
        if !run(action(event), event) { super.keyDown(with: event) }
    }

    private func run(_ action: KeyAction, _ event: NSEvent) -> Bool {
        switch action {
        case .app: return false
        case .compose: interpretKeyEvents([event])
        case .noCopy: note("Copying from a hub tab does not work yet.")
        case .paste: type(NSPasteboard.general.string(forType: .string) ?? "")
        case .key(let name):
            flush()
            if live?.key(name: name) != true { missed() }
        }
        return true
    }

    private func type(_ text: String) {
        guard driving, !text.isEmpty else { return }
        flush()
        if live?.text(text: text) != true { missed() }
    }

    // MARK: Secure typing

    override func accessibilityPerformPress() -> Bool {
        clickedIn()
        return true
    }

    override func becomeFirstResponder() -> Bool {
        focused = true
        guardKeys()
        return true
    }

    override func resignFirstResponder() -> Bool {
        focused = false
        guardKeys()
        return true
    }

    override func viewDidMoveToWindow() {
        super.viewDidMoveToWindow()
        let center = NotificationCenter.default
        for name in [NSWindow.didBecomeKeyNotification, NSWindow.didResignKeyNotification] {
            center.removeObserver(self, name: name, object: nil)
            if let window { center.addObserver(self, selector: #selector(guardKeys), name: name, object: window) }
        }
        guardKeys()
    }

    @objc private func guardKeys() { secure.on = driving && focused && window?.isKeyWindow == true }

    private func discardComposed() {
        guard hasMarkedText() else { return }
        inputContext?.discardMarkedText()
        unmarkText()
    }
}

/// Text input as text: the Mac's input method composes here and the page gets the result.
extension HubTabView: @preconcurrency NSTextInputClient {
    func insertText(_ string: Any, replacementRange: NSRange) {
        unmarkText()
        type((string as? NSAttributedString)?.string ?? string as? String ?? "")
    }

    /// Named keys were sent already; what is left here has no meaning for the page.
    override func doCommand(by selector: Selector) {}

    func setMarkedText(_ string: Any, selectedRange: NSRange, replacementRange: NSRange) {
        composed = (string as? NSAttributedString)?.string ?? string as? String ?? ""
        composing.stringValue = composed
        bubble.isHidden = composed.isEmpty
        let size = bubble.fittingSize
        bubble.frame = CGRect(
            x: min(lastPoint.x, max(0, bounds.width - size.width)), y: min(lastPoint.y + 16, max(0, bounds.height - size.height)),
            width: size.width, height: size.height)
    }

    func unmarkText() {
        composed = ""
        bubble.isHidden = true
    }

    func hasMarkedText() -> Bool { !composed.isEmpty }
    func markedRange() -> NSRange { composed.isEmpty ? NSRange(location: NSNotFound, length: 0) : NSRange(location: 0, length: composed.utf16.count) }
    func selectedRange() -> NSRange { NSRange(location: composed.utf16.count, length: 0) }
    func attributedSubstring(forProposedRange range: NSRange, actualRange: NSRangePointer?) -> NSAttributedString? { nil }
    func validAttributesForMarkedText() -> [NSAttributedString.Key] { [] }
    func characterIndex(for point: NSPoint) -> Int { NSNotFound }

    func firstRect(forCharacterRange range: NSRange, actualRange: NSRangePointer?) -> NSRect {
        let r = convert(CGRect(origin: lastPoint, size: CGSize(width: 1, height: 20)), to: nil)
        return window?.convertToScreen(r) ?? .zero
    }
}

/// A page may ask for a password, so other programs can't read the keys while they go to one.
@MainActor
final class SecureTyping {
    var on = false {
        didSet {
            guard on != oldValue else { return }
            _ = on ? EnableSecureEventInput() : DisableSecureEventInput()
        }
    }
}

/// A frame from the hub: a JPEG of a screen's size, and nothing else the system could open.
enum Picture {
    private static let sideMax = 8192
    private static let pixelsMax = 40_000_000

    static func decode(_ data: Data) -> CGImage? {
        guard data.starts(with: [0xFF, 0xD8, 0xFF]),
            let source = CGImageSourceCreateWithData(data as CFData, nil),
            CGImageSourceGetType(source) as String? == UTType.jpeg.identifier,
            let about = CGImageSourceCopyPropertiesAtIndex(source, 0, nil) as? [CFString: Any],
            let width = about[kCGImagePropertyPixelWidth] as? Int, let height = about[kCGImagePropertyPixelHeight] as? Int,
            (1...sideMax).contains(width), (1...sideMax).contains(height), width * height <= pixelsMax
        else { return nil }
        return CGImageSourceCreateImageAtIndex(source, 0, [kCGImageSourceShouldCacheImmediately: true] as CFDictionary)
    }
}

/// Carries events from the link's threads to the view. Only the newest picture waits, so a slow Mac skips frames.
private final class Mailbox: LiveObserver, @unchecked Sendable {
    @MainActor weak var view: HubTabView?
    private let lock = NSLock()
    private var newest: CGImage?
    private var closed = false

    func close() {
        lock.withLock {
            closed = true
            newest = nil
        }
    }

    func frame(jpeg: Data) {
        guard let image = Picture.decode(jpeg) else { return }
        let alone = lock.withLock {
            let alone = newest == nil && !closed
            if !closed { newest = image }
            return alone
        }
        guard alone else { return }
        post { view in
            let image = self.lock.withLock {
                defer { self.newest = nil }
                return self.newest
            }
            if let image { view.show(image) }
        }
    }

    func link(link: Link) { post { $0.link(link) } }
    func health(health: Health) { post { $0.health(health) } }
    func moved(address: Address) { post { $0.moved(address) } }
    func refused(reason: String) { post { $0.note(reason) } }
    /// The hub's list says who drives and why; a change there is asked for at once.
    func drive(state: Drive) { post { _ in NotificationCenter.default.post(name: .tabDriveChanged, object: nil) } }

    private func post(_ body: @escaping @MainActor (HubTabView) -> Void) {
        DispatchQueue.main.async {
            MainActor.assumeIsolated {
                if let view = self.view { body(view) }
            }
        }
    }
}

extension Notification.Name {
    static let tabDriveChanged = Notification.Name("tabDriveChanged")
}
