import AppKit
import WebKit

/// The web views of this Mac's own tabs, and what the app's control plane may ask of them. What an agent may do is
/// decided there; this loads, runs the shared page scripts where the page cannot see them, and delivers native events.
@MainActor
final class WebViews: WebHost {
    /// Where a view waits while no tab shows it. It stays in the window, so a page an agent drives is laid out and drawn.
    let stage: NSView
    /// Where the tabs the person opens keep their sign-ins, and where the agents' tabs keep theirs. Neither is the
    /// other's, and nothing the hub or another program signed in to is in either.
    private let persons: WKWebsiteDataStore
    private let agentsOwn: WKWebsiteDataStore
    private var pages: [String: WebPage] = [:]

    init(stage: NSView, persons: WKWebsiteDataStore, agents: WKWebsiteDataStore) {
        self.stage = stage
        self.persons = persons
        agentsOwn = agents
    }

    /// Kept on disk under ids of this app's local tabs.
    static func savedForPerson() -> WKWebsiteDataStore {
        WKWebsiteDataStore(forIdentifier: UUID(uuidString: "6B1F3C9A-2D44-4E55-9A61-0C7B5E8D4F12")!)
    }

    static func savedForAgents() -> WKWebsiteDataStore {
        WKWebsiteDataStore(forIdentifier: UUID(uuidString: "D2A7C4E1-8B36-4F09-9C5A-1E4F7A2B6D83")!)
    }

    func page(_ view: String) -> WebPage? { pages[view] }

    private func found(_ view: String) throws -> WebPage {
        guard let page = pages[view] else { throw WebError.Failed(why: "the tab is closed") }
        return page
    }

    /// The page an agent's event is for; none while the person holds the tab.
    private func agents(_ view: String) throws -> WebPage {
        let page = try found(view)
        guard !page.gate.personDrives() else { throw WebError.PersonDrives }
        return page
    }

    /// Whether the point lies in such a frame, looking through open shadow roots and frames of the page's own origin.
    private static let blind = """
        let at = document.elementFromPoint(x, y);
        while (at) {
          const inner = at.shadowRoot && at.shadowRoot.elementFromPoint(x, y);
          if (inner && inner !== at) { at = inner; continue; }
          if (at.localName !== 'iframe' && at.localName !== 'frame') break;
          if (at.hasAttribute('sandbox') && !at.sandbox.contains('allow-scripts')) return true;
          if (!at.contentDocument) break;
          const box = at.getBoundingClientRect();
          x -= box.x + at.clientLeft;
          y -= box.y + at.clientTop;
          at = at.contentDocument.elementFromPoint(x, y);
        }
        return false;
        """

    func make(view: String, script: String, gate: Gate) async throws {
        let config = WKWebViewConfiguration()
        config.websiteDataStore = gate.personsOwn() ? persons : agentsOwn
        config.preferences.javaScriptCanOpenWindowsAutomatically = false
        let world = WKContentWorld.world(name: "periscope")
        config.userContentController.addUserScript(
            WKUserScript(source: script, injectionTime: .atDocumentStart, forMainFrameOnly: false, in: world))
        let frame = stage.bounds.isEmpty ? NSRect(x: 0, y: 0, width: 1024, height: 768) : stage.bounds
        let page = WebPage(config: config, world: world, gate: gate, frame: frame)
        pages[view] = page
        stage.addSubview(page.web)
    }

    func load(view: String, url: String, forAgent: Bool) async throws {
        let page = try forAgent ? agents(view) : found(view)
        guard let address = URL(string: url) else { throw WebError.Failed(why: "that is not an address") }
        try await page.navigate(forAgent: forAgent) { page.web.load(URLRequest(url: address)) }
    }

    func back(view: String) async throws {
        let page = try agents(view)
        try await page.navigate(forAgent: true) { page.web.goBack() }
    }

    func handed(view: String) async {
        guard let page = pages[view] else { return }
        if page.gate.personDrives(), page.agentsLoad, page.web.isLoading { page.web.stopLoading() }
        await page.tell()
    }

    func url(view: String) async throws -> String {
        try found(view).web.url?.absoluteString ?? "about:blank"
    }

    func evaluate(view: String, script: String) async throws -> String {
        let page = try found(view)
        let value: Any?
        do {
            value = try await page.web.callAsyncJavaScript("return \(script)", arguments: [:], in: nil, contentWorld: page.world)
        } catch {
            if let why = (error as NSError).userInfo["WKJavaScriptExceptionMessage"] as? String { throw WebError.Script(why: why) }
            throw WebError.Failed(why: "the page did not answer")
        }
        guard let text = value as? String else { throw WebError.Failed(why: "the page did not answer with text") }
        return text
    }

    func press(view: String, x: Double, y: Double, token: String) async throws -> String {
        // No document may still take this for the person's.
        await pages[view]?.tell()
        let page = try agents(view)
        let web = page.web
        // In a frame sandboxed without scripts no listener of the guard runs, so no press is sent into one.
        let blind = try? await web.callAsyncJavaScript(Self.blind, arguments: ["x": x, "y": y], in: nil, contentWorld: page.world)
        guard blind as? Bool == false else {
            throw WebError.Failed(why: "nothing is pressed inside a frame that is sandboxed without scripts")
        }
        _ = try agents(view)
        let at = web.convert(NSPoint(x: x, y: web.isFlipped ? y : web.bounds.height - y), to: nil)
        page.reports = []
        for type: NSEvent.EventType in [.leftMouseDown, .leftMouseUp] {
            guard
                let event = NSEvent.mouseEvent(
                    with: type, location: at, modifierFlags: [], timestamp: ProcessInfo.processInfo.systemUptime,
                    windowNumber: web.window?.windowNumber ?? 0, context: nil, eventNumber: 0, clickCount: 1,
                    pressure: type == .leftMouseDown ? 1 : 0)
            else { throw WebError.Failed(why: "no event could be made") }
            web.agent(event)
        }
        return await page.report(token)
    }

    func insert(view: String, text: String, token: String) async throws -> String {
        await pages[view]?.tell()
        let page = try agents(view)
        page.reports = []
        // What a key press would send, straight to the view: no page event is made up.
        if text.isEmpty {
            page.web.doCommand(by: #selector(NSStandardKeyBindingResponding.deleteBackward(_:)))
        } else {
            _ = page.web.perform(#selector(NSStandardKeyBindingResponding.insertText(_:)), with: text)
        }
        return await page.report(token)
    }

    func deliver(view: String) async throws {
        let page = try found(view)
        let held = page.held
        page.held = nil
        await page.tell()
        held?()
    }

    func screenshot(view: String) async throws -> Data {
        let page = try found(view)
        let config = WKSnapshotConfiguration()
        config.afterScreenUpdates = true
        let image = try await page.web.takeSnapshot(configuration: config)
        guard let tiff = image.tiffRepresentation, let bitmap = NSBitmapImageRep(data: tiff),
            let png = bitmap.representation(using: .png, properties: [:])
        else { throw WebError.Failed(why: "the view gave no picture") }
        return png
    }

    func close(view: String) async {
        guard let page = pages.removeValue(forKey: view) else { return }
        page.end()
    }
}

/// One view and what the app keeps beside it.
@MainActor
final class WebPage: NSObject, WKNavigationDelegate, WKUIDelegate, WKScriptMessageHandler {
    let web: PageWebView
    let world: WKContentWorld
    let gate: Gate
    /// The guard's reports on the act under way. Only the app's content world can send one.
    var reports: Set<String> = []
    /// The person's event, waiting until the control plane has recorded the page it lands on.
    var held: (@MainActor () -> Void)?
    private var loading: WKNavigation?
    private var failure: String?
    /// Whether the load under way, or the last one, is an agent's.
    private(set) var agentsLoad = false
    /// The documents in the view that run the guard, and what each was last told about who drives.
    private var documents: [Int: (frame: WKFrameInfo, theirs: Bool)] = [:]
    private var document = 0
    private var address: NSKeyValueObservation?

    init(config: WKWebViewConfiguration, world: WKContentWorld, gate: Gate, frame: NSRect) {
        self.world = world
        self.gate = gate
        web = PageWebView(frame: frame, configuration: config)
        super.init()
        web.configuration.userContentController.add(self, contentWorld: world, name: "periscope")
        web.navigationDelegate = self
        web.uiDelegate = self
        web.autoresizingMask = [.width, .height]
        web.alphaValue = 0
        // Also what no navigation reports: an address the page's own scripts set.
        address = web.observe(\.url) { [weak self] _, _ in
            MainActor.assumeIsolated { self?.shows() }
        }
    }

    private func shows() {
        if let url = web.url?.absoluteString { gate.committed(url: url) }
    }

    /// Tells every document whether the person drives. One that was not told takes nothing as the person's.
    func tell() async {
        let theirs = gate.personDrives()
        for (key, known) in documents where known.theirs != theirs {
            // The tab changed hands again meanwhile: the call that change makes tells the rest.
            guard gate.personDrives() == theirs else { return }
            // Marked before the call, so that a later change sees it as told and sends its own word after this one.
            documents[key]?.theirs = theirs
            do {
                _ = try await web.callAsyncJavaScript(
                    "globalThis.__periscopeGuard?.drive(theirs)", arguments: ["theirs": theirs], in: known.frame,
                    contentWorld: world)
            } catch { documents[key] = nil }
        }
    }

    func end() {
        address?.invalidate()
        documents = [:]
        web.person = nil
        held = nil
        loading = nil
        web.stopLoading()
        web.configuration.userContentController.removeAllScriptMessageHandlers()
        web.removeFromSuperview()
    }

    /// Returns when the page is there, or after half a minute with what has come of it.
    func navigate(forAgent: Bool, _ start: () -> WKNavigation?) async throws {
        failure = nil
        agentsLoad = forAgent
        guard let navigation = start() else { return }
        loading = navigation
        let until = ContinuousClock.now + .seconds(30)
        while loading === navigation, ContinuousClock.now < until {
            if forAgent, gate.personDrives() { throw WebError.PersonDrives }
            try? await Task.sleep(for: .milliseconds(20))
        }
        if let failure { throw WebError.Failed(why: failure) }
    }

    /// The report that carries `token`, or nothing after two seconds.
    func report(_ token: String) async -> String {
        let until = ContinuousClock.now + .seconds(2)
        while ContinuousClock.now < until {
            if reports.contains(token) { return token }
            if reports.contains("held \(token)") { return "held \(token)" }
            try? await Task.sleep(for: .milliseconds(10))
        }
        return ""
    }

    private func ended(_ navigation: WKNavigation?, _ why: String? = nil) {
        guard loading === navigation else { return }
        failure = why
        loading = nil
    }

    func userContentController(_ controller: WKUserContentController, didReceive message: WKScriptMessage) {
        guard let text = message.body as? String else { return }
        // A report carries a random token; these two words are a document saying it is there.
        guard text == "new" || text == "again" else {
            reports.insert(text)
            return
        }
        // A new page in the view: the documents of the last one are gone.
        if text == "new", message.frameInfo.isMainFrame { documents = [:] }
        document += 1
        documents[document] = (message.frameInfo, false)
        if gate.personDrives() { Task { await tell() } }
    }

    /// Every navigation, a frame's and a redirect's included, passes the same network rules as on a server while an
    /// agent drives.
    func webView(_ webView: WKWebView, decidePolicyFor action: WKNavigationAction) async -> WKNavigationActionPolicy {
        // A link that asks for a new window loads in this view's own frame.
        let main = action.targetFrame?.isMainFrame ?? true
        if !action.shouldPerformDownload, let url = action.request.url?.absoluteString,
            await gate.allows(url: url, mainFrame: main)
        {
            return .allow
        }
        if action.targetFrame?.isMainFrame == true {
            failure = "the address was refused"
            loading = nil
        }
        return .cancel
    }

    func webView(_ webView: WKWebView, decidePolicyFor response: WKNavigationResponse) async -> WKNavigationResponsePolicy {
        response.canShowMIMEType ? .allow : .cancel
    }

    func webView(_ webView: WKWebView, didStartProvisionalNavigation navigation: WKNavigation!) {
        // A load the page began itself belongs to whoever drives as it starts.
        agentsLoad = !gate.personDrives()
    }

    func webView(_ webView: WKWebView, didCommit navigation: WKNavigation!) { shows() }

    func webView(_ webView: WKWebView, didFinish navigation: WKNavigation!) { ended(navigation) }

    func webView(_ webView: WKWebView, didFail navigation: WKNavigation!, withError error: any Error) {
        ended(navigation, "the page did not load")
    }

    func webView(_ webView: WKWebView, didFailProvisionalNavigation navigation: WKNavigation!, withError error: any Error) {
        ended(navigation, "the page did not load")
    }

    func webViewWebContentProcessDidTerminate(_ webView: WKWebView) {
        ended(loading, "the page's process ended")
    }

    /// A link that asks for a new window opens in this one.
    func webView(
        _ webView: WKWebView, createWebViewWith configuration: WKWebViewConfiguration, for action: WKNavigationAction,
        windowFeatures: WKWindowFeatures
    ) -> WKWebView? {
        if action.targetFrame == nil, action.request.url != nil { webView.load(action.request) }
        return nil
    }

    func webView(
        _ webView: WKWebView, decideMediaCapturePermissionsFor origin: WKSecurityOrigin, initiatedBy frame: WKFrameInfo,
        type: WKMediaCaptureType
    ) async -> WKPermissionDecision { .deny }
}

/// A web view that takes the person's keys and mouse only while the person holds the tab. An agent's events go in
/// through `agent`, which AppKit never calls.
final class PageWebView: WKWebView {
    /// Set while the person holds the tab: records the page the event lands on, then runs `deliver`. `acts` is false
    /// for what only looks around.
    var person: ((_ acts: Bool, _ deliver: @escaping @MainActor () -> Void) -> Void)?
    var clickedIn: () -> Void = {}

    func agent(_ event: NSEvent) {
        if event.type == .leftMouseDown { super.mouseDown(with: event) } else { super.mouseUp(with: event) }
    }

    override var acceptsFirstResponder: Bool { person != nil }

    /// Every click lands on this view and not on a part of WebKit's own, so none goes round the gate.
    override func hitTest(_ point: NSPoint) -> NSView? { super.hitTest(point) == nil ? nil : self }

    /// Nothing can be dropped on a page: a drop would reach it with no record.
    override func registerForDraggedTypes(_ newTypes: [NSPasteboard.PasteboardType]) {}

    override func mouseDown(with event: NSEvent) {
        guard let person else { return clickedIn() }
        person(true) { super.mouseDown(with: event) }
    }
    override func mouseUp(with event: NSEvent) { person?(true) { super.mouseUp(with: event) } }
    override func mouseDragged(with event: NSEvent) { person?(false) { super.mouseDragged(with: event) } }
    override func rightMouseDown(with event: NSEvent) { person?(true) { super.rightMouseDown(with: event) } }
    override func rightMouseUp(with event: NSEvent) { person?(true) { super.rightMouseUp(with: event) } }
    override func rightMouseDragged(with event: NSEvent) { person?(false) { super.rightMouseDragged(with: event) } }
    override func otherMouseDown(with event: NSEvent) { person?(true) { super.otherMouseDown(with: event) } }
    override func otherMouseUp(with event: NSEvent) { person?(true) { super.otherMouseUp(with: event) } }
    override func otherMouseDragged(with event: NSEvent) { person?(false) { super.otherMouseDragged(with: event) } }
    override func scrollWheel(with event: NSEvent) { person?(false) { super.scrollWheel(with: event) } }
    override func pressureChange(with event: NSEvent) { person?(false) { super.pressureChange(with: event) } }
    override func keyDown(with event: NSEvent) { person?(true) { super.keyDown(with: event) } }
    override func keyUp(with event: NSEvent) { person?(true) { super.keyUp(with: event) } }
    override func flagsChanged(with event: NSEvent) { person?(false) { super.flagsChanged(with: event) } }
    override func performKeyEquivalent(with event: NSEvent) -> Bool { person != nil && super.performKeyEquivalent(with: event) }
}

/// Holds the views no tab shows. Nothing in it can be clicked.
final class WebStage: NSView {
    override func hitTest(_ point: NSPoint) -> NSView? { nil }

    override func layout() {
        super.layout()
        for view in subviews { view.frame = bounds }
    }
}

/// Shows one of this Mac's tabs in the window's frame.
final class WebTabView: NSView, TabContent {
    private let page: WebPage
    private let home: NSView
    private let record: (Bool) async throws -> Void
    private var line: Task<Void, Never>?
    let status = TabStatus(link: .live, hasPicture: true)
    var statusChanged: () -> Void = {}
    var clickedIn: () -> Void = {} {
        didSet { page.web.clickedIn = clickedIn }
    }
    var moved: (Address?) -> Void = { _ in }

    /// `record` asks the control plane to record the page and hand the held event back to it.
    init(page: WebPage, home: NSView, record: @escaping (Bool) async throws -> Void) {
        self.page = page
        self.home = home
        self.record = record
        super.init(frame: .zero)
        wantsLayer = true
        layer?.masksToBounds = true
        layer?.cornerRadius = 8
        addSubview(page.web)
        page.web.alphaValue = 1
    }

    @available(*, unavailable) required init?(coder: NSCoder) { fatalError() }

    override func layout() {
        super.layout()
        if page.web.superview === self { page.web.frame = bounds }
    }

    var driving = false {
        didSet {
            if driving {
                page.web.person = { [weak self] acts, deliver in self?.pass(acts, deliver) }
            } else {
                page.web.person = nil
                if window?.firstResponder === page.web { window?.makeFirstResponder(nil) }
            }
        }
    }

    /// One at a time and in order.
    private func pass(_ acts: Bool, _ deliver: @escaping @MainActor () -> Void) {
        let before = line
        line = Task { [page, record] in
            await before?.value
            page.held = deliver
            // Refused, the event is dropped: the person no longer holds the tab, or the page could not be recorded.
            try? await record(acts)
            page.held = nil
        }
    }

    func close() {
        driving = false
        page.web.clickedIn = {}
        // A closed tab has already left.
        guard page.web.superview === self else { return }
        page.web.alphaValue = 0
        page.web.frame = home.bounds
        home.addSubview(page.web)
    }
}
