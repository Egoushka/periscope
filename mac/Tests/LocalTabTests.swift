import AppKit
import Network
import WebKit
import XCTest

@testable import Periscope

/// A tab of this Mac's own, end to end: real web views, the real control plane, an agent on the real socket and pages
/// served from this machine.
@MainActor
final class LocalTabTests: XCTestCase {
    private var pages: Pages!
    private var window: NSWindow!
    private var stage: WebStage!
    private var views: WebViews!
    private var control: LocalControl!
    private var agent: Agent!
    private let dir = "/tmp/periscope-tab-\(ProcessInfo.processInfo.processIdentifier)"

    override func setUp() async throws {
        // The test's own pages are plain HTTP on loopback; every other private address stays refused, `localhost` too.
        setenv("PERISCOPE_ALLOW_PRIVATE_HOSTS", "127.0.0.1", 1)
        pages = try await Pages.start()
        window = NSWindow(contentRect: NSRect(x: 0, y: 0, width: 1000, height: 700), styleMask: [.titled], backing: .buffered, defer: false)
        window.isReleasedWhenClosed = false
        stage = WebStage(frame: NSRect(x: 0, y: 0, width: 1000, height: 700))
        window.contentView = stage
        window.orderFrontRegardless()
        views = WebViews(stage: stage, persons: .nonPersistent(), agents: .nonPersistent())
        control = try await LocalControl.startWithTabs(dir: dir, host: views)
        agent = Agent(socket: control.socketPath(), token: try String(contentsOfFile: dir + "/agent.token", encoding: .utf8))
        try await agent.hello()
    }

    override func tearDown() async throws {
        await control?.stop()
        window?.orderOut(nil)
        pages?.stop()
        try? FileManager.default.removeItem(atPath: dir)
    }

    /// Spec row B2: an agent loads a page, reads it, clicks a ref and types, and the page changes; the person's
    /// take-over stops the agent at once; handing back lets it go on.
    func testAnAgentDrivesATabAndThePersonTakesItOver() async throws {
        let opened = try await agent.tool("session_open", ["engine": "webkit", "purpose": "a test", "policy": "act"])
        let id = try XCTUnwrap(opened.after("session: "), opened.all)
        try await act("navigate", ["session": id, "url": pages.url("/page")])
        var page = try await read(id)

        // The page's own world sees nothing of the walker, the guard or the way back to the app.
        XCTAssertTrue(page.contains("page sees undefined undefined undefined undefined"), page)

        let press = try ref(of: "button \"Press", in: page)
        try await act("click", ["session": id, "ref": press])
        page = try await read(id)
        // A native event: the page is told the press is the user's own.
        XCTAssertTrue(page.contains("Pressed 1 trusted=true"), page)

        try await act("type", ["session": id, "ref": try ref(of: "textbox \"Name", in: page), "text": "Ada"])
        page = try await read(id)
        XCTAssertTrue(page.contains("typed Ada trusted=true"), page)

        let shot = try await agent.tool("screenshot", ["session": id])
        let png = try XCTUnwrap(shot.image, shot.all)
        let bitmap = try XCTUnwrap(NSBitmapImageRep(data: png))
        let colour = try XCTUnwrap(bitmap.colorAt(x: bitmap.pixelsWide / 20, y: bitmap.pixelsWide / 20)?.usingColorSpace(.sRGB))
        XCTAssertTrue(colour.redComponent > 0.8 && colour.greenComponent < 0.3, "not the page's picture: \(colour)")

        // An act under way ends when the person takes the tab.
        let waiting = Task { [agent = agent!] in try await agent.tool("wait_for", ["session": id, "text": "never there", "timeout_ms": 30000]) }
        try await Task.sleep(for: .seconds(1))
        let taken = ContinuousClock.now
        try await control.takeOver(id: id)
        let cut = try await waiting.value
        XCTAssertTrue(cut.failed && cut.all.contains("the person has the page"), cut.all)
        XCTAssertLessThan(ContinuousClock.now - taken, .seconds(5))

        let refused = try await agent.tool("click", ["session": id, "ref": press])
        XCTAssertTrue(refused.failed, refused.all)
        try await Task.sleep(for: .milliseconds(500))
        let after = try await text(of: id)
        XCTAssertTrue(after.contains("Pressed 1 "), after)

        // The person's own press reaches the page, through the record the control plane makes of it.
        let own = await control.tabs()
        let view = try XCTUnwrap(own.first { $0.tab.id == id }).view
        try await pressAsPerson(view, id, selector: "button")
        try await eventually("the person's press", view) { $0.contains("Pressed 2 ") }

        try await control.handBack(id: id)
        // The shared hand-off rule: a page the person acted on stays theirs. The agent goes on from the next one.
        page = try await read(id)
        XCTAssertTrue(page.contains("withheld") && !page.contains("Pressed"), page)
        try await act("navigate", ["session": id, "url": pages.url("/page2")])
        page = try await read(id)
        try await act("click", ["session": id, "ref": try ref(of: "button \"Press", in: page)])
        page = try await read(id)
        XCTAssertTrue(page.contains("Pressed 1 trusted=true"), page)

        _ = try await agent.tool("session_close", ["session": id])
        XCTAssertNil(views.page(view))
    }

    func testAPrivateTabIsNotAnAgentsUntilItIsShared() async throws {
        let mine = try await control.openTab(url: pages.url("/page"))
        let id = mine.tab.id
        XCTAssertFalse(mine.shared)
        try await eventually("the page", mine.view) { $0.contains("Waiting") }

        for (tool, more) in [("tabs", [:]), ("snapshot", [:]), ("screenshot", [:]), ("navigate", ["url": pages.url("/other")]), ("session_close", [:])] {
            let answer = try await agent.tool(tool, ["session": id].merging(more as [String: Any]) { a, _ in a })
            XCTAssertTrue(answer.failed, "\(tool): \(answer.all)")
            XCTAssertFalse(answer.all.contains("Waiting"), answer.all)
        }
        // With no one to hand it to, a hand-back changes nothing.
        do {
            try await control.handBack(id: id)
            XCTFail("a private tab was handed back")
        } catch {}

        try await control.setShared(id: id, shared: true)
        let held = try await agent.tool("snapshot", ["session": id, "full": true])
        XCTAssertFalse(held.all.contains("Waiting"), "read while the person holds it: \(held.all)")
        try await control.handBack(id: id)
        let page = try await read(id)
        XCTAssertTrue(page.contains("Waiting"), page)

        try await control.setShared(id: id, shared: false)
        let gone = try await agent.tool("snapshot", ["session": id, "full": true])
        XCTAssertTrue(gone.failed, gone.all)
    }

    func testAnAgentsTabStaysOffPrivateAddresses() async throws {
        let opened = try await agent.tool("session_open", ["engine": "webkit", "purpose": "a test", "policy": "act"])
        let id = try XCTUnwrap(opened.after("session: "), opened.all)
        try await act("navigate", ["session": id, "url": pages.url("/page")])
        var page = try await read(id)

        // A link and a redirect to a name the rules refuse: the server there hears nothing.
        // The answer can be the refusal itself, when the page is read back while the address is still being judged.
        _ = try await agent.tool("click", ["session": id, "ref": try ref(of: "link \"Out", in: page)])
        try await Task.sleep(for: .seconds(2))
        page = try await read(id)
        _ = try await agent.tool("click", ["session": id, "ref": try ref(of: "link \"Hop", in: page)])
        try await Task.sleep(for: .seconds(2))
        XCTAssertTrue(pages.seen.contains("/hop"), "\(pages.seen)")
        XCTAssertFalse(pages.seen.contains("/leak"), "\(pages.seen)")

        // The same address is reachable: the person who takes the tab goes there.
        try await control.takeOver(id: id)
        let own = await control.tabs()
        let view = try XCTUnwrap(own.first { $0.tab.id == id }).view
        try await views.load(view: view, url: pages.url("/page"), forAgent: false)
        try await pressAsPerson(view, id, selector: "a")
        for _ in 0..<100 where !pages.seen.contains("/leak") { try await Task.sleep(for: .milliseconds(50)) }
        XCTAssertTrue(pages.seen.contains("/leak"), "\(pages.seen)")
    }

    /// An agent's tab has nothing of what the person signed in to in a tab of their own.
    func testThePersonsTabsAndAnAgentsDoNotShareSignIns() async throws {
        let mine = try await control.openTab(url: pages.url("/page"))
        try await eventually("the page", mine.view) { $0.contains("Waiting") }
        let kept = try await inPage(mine.view, "document.cookie = 'who=person; path=/'; return document.cookie")
        XCTAssertEqual(kept, "who=person")

        let (_, view) = try await agentsTab("/page2")
        let seen = try await inPage(view, "return document.cookie")
        XCTAssertEqual(seen, "")
    }

    /// A frame of another origin is told who drives as the page is; nobody arms it, so nothing of an agent's gets in.
    func testAnAgentsPressAndTextDoNotReachAFrameNobodyArmed() async throws {
        let other = try await Pages.start()
        defer { other.stop() }
        let (id, view) = try await agentsTab("/frames/\(other.port)")
        try await eventually("the frames", view) { $0.contains("other ready") && $0.contains("boxed ready") }
        for _ in 0..<100 where !other.seen.contains("/form") { try await Task.sleep(for: .milliseconds(50)) }
        try await Task.sleep(for: .seconds(1))
        // The frame with the form is sandboxed without scripts of its own; the app's guard is there all the same.
        _ = try? await views.press(view: view, x: 50, y: 260, token: "t")

        for y in [20.0, 140.0] { _ = try await views.press(view: view, x: 50, y: y, token: "t") }
        try await Task.sleep(for: .seconds(1))
        var said = try await inPage(view, "return document.body.innerText")
        XCTAssertFalse(said.contains("pressed"), said)

        // The person's presses get there, and leave the other origin's field with the focus.
        try await control.takeOver(id: id)
        try await pressAsPerson(view, id, at: CGPoint(x: 50, y: 140))
        try await eventually("the person's press", view) { $0.contains("boxed pressed") }
        try await pressAsPerson(view, id, at: CGPoint(x: 250, y: 20))
        try await control.handBack(id: id)
        _ = try await views.insert(view: view, text: "agent", token: "u")
        try await Task.sleep(for: .seconds(1))
        said = try await inPage(view, "return document.body.innerText")
        XCTAssertFalse(said.contains("typed agent"), said)

        // The same field takes the person's text, so it was there to be typed into.
        try await control.takeOver(id: id)
        let page = try XCTUnwrap(views.page(view))
        await page.tell()
        _ = page.web.perform(#selector(NSStandardKeyBindingResponding.insertText(_:)), with: "mine")
        try await eventually("the person's text", view) { $0.contains("other typed mine") }

        // Nothing was sent from the form until the person pressed it.
        XCTAssertFalse(other.seen.contains { $0.hasPrefix("/sent") }, "\(other.seen)")
        try await pressAsPerson(view, id, at: CGPoint(x: 50, y: 260))
        for _ in 0..<100 where !other.seen.contains(where: { $0.hasPrefix("/sent") }) {
            try await Task.sleep(for: .milliseconds(50))
        }
        XCTAssertTrue(other.seen.contains { $0.hasPrefix("/sent") }, "\(other.seen)")
    }

    func testASharedTabOfThePersonsStaysOnTheSiteThatWasShared() async throws {
        let other = try await Pages.start()
        defer { other.stop() }
        let mine = try await control.openTab(url: other.url("/page"))
        let id = mine.tab.id
        try await eventually("the page", mine.view) { $0.contains("Waiting") }
        try await views.load(view: mine.view, url: pages.url("/page"), forAgent: false)
        try await control.setShared(id: id, shared: true)
        try await control.handBack(id: id)
        let page = try await read(id)
        XCTAssertTrue(page.contains("Waiting"), page)

        let away = try await agent.tool("navigate", ["session": id, "url": other.url("/elsewhere")])
        XCTAssertTrue(away.failed && away.all.contains("shared this tab for"), away.all)
        XCTAssertFalse(other.seen.contains("/elsewhere"), "\(other.seen)")
        _ = try await agent.tool("back", ["session": id])
        try await Task.sleep(for: .seconds(1))
        XCTAssertEqual(views.page(mine.view)?.web.url?.absoluteString, pages.url("/page"))
    }

    /// What the person had in the tab while they held it is not an agent's to go back to and read.
    func testWhatThePersonSawStaysTheirsAfterTheHandBack() async throws {
        let (id, view) = try await agentsTab("/page")
        try await control.takeOver(id: id)
        try await views.load(view: view, url: pages.url("/page-mine"), forAgent: false)
        try await views.load(view: view, url: pages.url("/page2"), forAgent: false)
        try await control.handBack(id: id)
        var page = try await read(id)
        XCTAssertTrue(page.contains("Waiting"), page)

        _ = try await agent.tool("back", ["session": id])
        try await Task.sleep(for: .seconds(1))
        XCTAssertEqual(views.page(view)?.web.url?.absoluteString, pages.url("/page-mine"))
        page = try await read(id)
        XCTAssertTrue(page.contains("withheld") && !page.contains("Waiting"), page)
    }

    func testTakingATabStopsAnAgentsLoad() async throws {
        let (id, view) = try await agentsTab("/page")
        let slow = pages.url("/slow")
        let loading = Task { [agent = agent!] in try await agent.tool("navigate", ["session": id, "url": slow]) }
        for _ in 0..<100 where !pages.seen.contains("/slow") { try await Task.sleep(for: .milliseconds(50)) }
        try await control.takeOver(id: id)
        let answer = try await loading.value
        XCTAssertTrue(answer.failed && answer.all.contains("person"), answer.all)
        // Past the time the server takes to answer.
        try await Task.sleep(for: .seconds(4))
        XCTAssertEqual(views.page(view)?.web.url?.absoluteString, pages.url("/page"))
    }

    // MARK: helpers

    /// A tab an agent opens and takes to `path`, with the view it is shown in.
    private func agentsTab(_ path: String) async throws -> (id: String, view: String) {
        let opened = try await agent.tool("session_open", ["engine": "webkit", "purpose": "a test", "policy": "act"])
        let id = try XCTUnwrap(opened.after("session: "), opened.all)
        try await act("navigate", ["session": id, "url": pages.url(path)])
        let own = await control.tabs()
        return (id, try XCTUnwrap(own.first { $0.tab.id == id }).view)
    }

    private func inPage(_ view: String, _ script: String) async throws -> String {
        let web = try XCTUnwrap(views.page(view)).web
        return try await web.callAsyncJavaScript(script, arguments: [:], in: nil, contentWorld: .page) as? String ?? ""
    }

    private func read(_ id: String) async throws -> String {
        try await agent.tool("snapshot", ["session": id, "full": true]).all
    }

    /// A call that must work; what it answered is said when it did not.
    private func act(_ tool: String, _ arguments: [String: Any], line: UInt = #line) async throws {
        let answer = try await agent.tool(tool, arguments)
        XCTAssertFalse(answer.failed, "\(tool): \(answer.all)", line: line)
    }

    /// The ref on the snapshot's line for `element`, its role and the start of its name.
    private func ref(of element: String, in snapshot: String) throws -> String {
        let line = try XCTUnwrap(snapshot.split(separator: "\n").first { $0.contains(element) && $0.contains("[ref=") }, snapshot)
        let from = try XCTUnwrap(line.range(of: "[ref="))
        return String(line[from.upperBound...].prefix { $0 != "]" })
    }

    /// The page's text, read by the test itself.
    private func text(of id: String) async throws -> String {
        let own = await control.tabs()
        let view = try XCTUnwrap(own.first { $0.tab.id == id }).view
        let web = try XCTUnwrap(views.page(view)).web
        return try await web.callAsyncJavaScript("return document.body.innerText", arguments: [:], in: nil, contentWorld: .page) as? String ?? ""
    }

    private func eventually(_ what: String, _ view: String, _ holds: (String) -> Bool) async throws {
        let web = try XCTUnwrap(views.page(view)).web
        var last = ""
        for _ in 0..<100 {
            last = try await web.callAsyncJavaScript(
                "return document.body ? document.body.innerText : ''", arguments: [:], in: nil, contentWorld: .page) as? String ?? ""
            if holds(last) { return }
            try await Task.sleep(for: .milliseconds(100))
        }
        XCTFail("\(what) did not come: \(last)")
    }

    /// A press that comes to the view as AppKit's would, with the tab shown in the frame.
    private func pressAsPerson(_ view: String, _ id: String, selector: String) async throws {
        let web = try XCTUnwrap(views.page(view)).web
        let found = try await web.callAsyncJavaScript(
            "const r = document.querySelector(selector).getBoundingClientRect(); return [r.x + r.width / 2, r.y + r.height / 2]",
            arguments: ["selector": selector], in: nil, contentWorld: .page)
        let point = try XCTUnwrap(found as? [Double])
        try await pressAsPerson(view, id, at: CGPoint(x: point[0], y: point[1]))
    }

    private func pressAsPerson(_ view: String, _ id: String, at point: CGPoint) async throws {
        let page = try XCTUnwrap(views.page(view))
        let tab = WebTabView(page: page, home: stage) { [control = control!] in try await control.personInput(id: id, acts: $0) }
        tab.frame = stage.bounds
        window.contentView?.addSubview(tab)
        tab.layout()
        tab.driving = true
        let web = page.web
        let at = web.convert(NSPoint(x: point.x, y: web.isFlipped ? point.y : web.bounds.height - point.y), to: nil)
        for type: NSEvent.EventType in [.leftMouseDown, .leftMouseUp] {
            let event = try XCTUnwrap(
                NSEvent.mouseEvent(
                    with: type, location: at, modifierFlags: [], timestamp: ProcessInfo.processInfo.systemUptime,
                    windowNumber: window.windowNumber, context: nil, eventNumber: 0, clickCount: 1, pressure: 1))
            if type == .leftMouseDown { web.mouseDown(with: event) } else { web.mouseUp(with: event) }
        }
        try await Task.sleep(for: .seconds(1))
        tab.close()
        tab.removeFromSuperview()
    }
}

/// An agent on the app's socket: one HTTP request for each MCP message.
private final class Agent: @unchecked Sendable {
    struct Answer {
        let all: String
        let failed: Bool
        let image: Data?

        func after(_ mark: String) -> String? {
            all.range(of: mark).map { String(all[$0.upperBound...].prefix { !$0.isWhitespace }) }
        }
    }

    private let socket: String
    private let token: String
    private let lock = NSLock()
    private var session: String?
    private var next = 0

    init(socket: String, token: String) {
        self.socket = socket
        self.token = token
    }

    func hello() async throws {
        _ = try await call(
            "initialize",
            ["protocolVersion": "2025-06-18", "capabilities": [String: Any](), "clientInfo": ["name": "test", "version": "1"]])
        _ = try await send(["jsonrpc": "2.0", "method": "notifications/initialized"])
    }

    func tool(_ name: String, _ arguments: [String: Any]) async throws -> Answer {
        let reply = try await call("tools/call", ["name": name, "arguments": arguments])
        guard let result = reply["result"] as? [String: Any] else {
            return Answer(all: "\(reply["error"] ?? "no result")", failed: true, image: nil)
        }
        let blocks = result["content"] as? [[String: Any]] ?? []
        return Answer(
            all: blocks.compactMap { $0["text"] as? String }.joined(separator: "\n"),
            failed: result["isError"] as? Bool ?? false,
            image: blocks.compactMap { $0["data"] as? String }.first.flatMap { Data(base64Encoded: $0) })
    }

    private func call(_ method: String, _ params: [String: Any]) async throws -> [String: Any] {
        let id = lock.withLock { () -> Int in
            next += 1
            return next
        }
        let body = try await send(["jsonrpc": "2.0", "id": id, "method": method, "params": params])
        // The answer comes as server-sent events, or as plain JSON.
        for line in body.split(whereSeparator: \.isNewline) {
            let json = line.hasPrefix("data:") ? line.dropFirst(5) : line[...]
            if let found = try? JSONSerialization.jsonObject(with: Data(json.utf8)) as? [String: Any], found["id"] as? Int == id {
                return found
            }
        }
        throw Failure(what: "no answer to \(method): \(body)")
    }

    struct Failure: Error { let what: String }

    private func send(_ message: [String: Any]) async throws -> String {
        let body = try JSONSerialization.data(withJSONObject: message)
        let session = lock.withLock { self.session }
        // Off the main actor: the app answers some of this on it.
        let (head, answer) = try await Task.detached { [socket, token] in
            try Self.exchange(socket, token, session, body)
        }.value
        for line in head.split(whereSeparator: \.isNewline) where line.lowercased().hasPrefix("mcp-session-id:") {
            lock.withLock { self.session = line.dropFirst("mcp-session-id:".count).trimmingCharacters(in: .whitespaces) }
        }
        guard head.hasPrefix("HTTP/1.1 2") else { throw Failure(what: head + answer) }
        return answer
    }

    private static func exchange(_ path: String, _ token: String, _ session: String?, _ body: Data) throws -> (String, String) {
        let fd = Darwin.socket(AF_UNIX, SOCK_STREAM, 0)
        defer { close(fd) }
        var address = sockaddr_un()
        address.sun_family = sa_family_t(AF_UNIX)
        withUnsafeMutableBytes(of: &address.sun_path) { $0.copyBytes(from: Array(path.utf8)) }
        var limit = timeval(tv_sec: 45, tv_usec: 0)
        setsockopt(fd, SOL_SOCKET, SO_RCVTIMEO, &limit, socklen_t(MemoryLayout<timeval>.size))
        let joined = withUnsafePointer(to: &address) {
            $0.withMemoryRebound(to: sockaddr.self, capacity: 1) { connect(fd, $0, socklen_t(MemoryLayout<sockaddr_un>.size)) }
        }
        guard joined == 0 else { throw Failure(what: "connect: \(errno)") }
        var request = "POST /mcp HTTP/1.1\r\nHost: localhost\r\nAuthorization: Bearer \(token)\r\n"
        request += "Content-Type: application/json\r\nAccept: application/json, text/event-stream\r\n"
        if let session { request += "Mcp-Session-Id: \(session)\r\n" }
        request += "Content-Length: \(body.count)\r\nConnection: close\r\n\r\n"
        var out = Data(request.utf8) + body
        while !out.isEmpty {
            let sent = out.withUnsafeBytes { write(fd, $0.baseAddress, $0.count) }
            guard sent > 0 else { throw Failure(what: "write: \(errno)") }
            out.removeFirst(sent)
        }
        var all = Data()
        var chunk = [UInt8](repeating: 0, count: 65536)
        while true {
            let got = read(fd, &chunk, chunk.count)
            if got <= 0 { break }
            all.append(contentsOf: chunk[0..<got])
        }
        guard let split = all.range(of: Data("\r\n\r\n".utf8)) else { throw Failure(what: "no response: \(errno)") }
        let head = String(decoding: all[all.startIndex..<split.lowerBound], as: UTF8.self)
        var rest = Data(all[split.upperBound...])
        if head.lowercased().contains("transfer-encoding: chunked") { rest = unchunked(rest) }
        return (head, String(decoding: rest, as: UTF8.self))
    }

    private static func unchunked(_ data: Data) -> Data {
        var rest = data[...]
        var out = Data()
        while let end = rest.range(of: Data("\r\n".utf8)),
            let size = Int(String(decoding: rest[rest.startIndex..<end.lowerBound], as: UTF8.self), radix: 16), size > 0
        {
            out.append(rest[end.upperBound...].prefix(size))
            rest = rest[end.upperBound...].dropFirst(size + 2)
        }
        return out
    }
}

/// Pages on loopback, and the list of what was asked for.
private final class Pages: @unchecked Sendable {
    private let listener: NWListener
    private let lock = NSLock()
    private var asked: [String] = []

    var seen: [String] { lock.withLock { asked } }

    private init() throws {
        let parameters = NWParameters.tcp
        parameters.requiredInterfaceType = .loopback
        listener = try NWListener(using: parameters)
    }

    static func start() async throws -> Pages {
        let pages = try Pages()
        pages.listener.newConnectionHandler = { [weak pages] connection in pages?.serve(connection) }
        try await withCheckedThrowingContinuation { (ready: CheckedContinuation<Void, any Error>) in
            pages.listener.stateUpdateHandler = { [weak pages] state in
                switch state {
                case .ready: ready.resume()
                case .failed(let error): ready.resume(throwing: error)
                default: return
                }
                pages?.listener.stateUpdateHandler = nil
            }
            pages.listener.start(queue: .global())
        }
        return pages
    }

    func stop() { listener.cancel() }

    var port: UInt16 { listener.port?.rawValue ?? 0 }

    func url(_ path: String) -> String { "http://127.0.0.1:\(port)\(path)" }

    private func serve(_ connection: NWConnection) {
        connection.start(queue: .global())
        connection.receive(minimumIncompleteLength: 1, maximumLength: 65536) { [weak self] data, _, _, _ in
            guard let self, let data else { return connection.cancel() }
            let words = String(decoding: data, as: UTF8.self).split(separator: " ")
            let path = words.count > 1 ? String(words[1]) : "/"
            self.lock.withLock { self.asked.append(path) }
            let answer: String
            if path == "/hop" {
                answer = "HTTP/1.1 302 Found\r\nLocation: http://localhost:\(self.port)/leak\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
            } else {
                let body: String
                if path.hasPrefix("/page") {
                    body = self.page
                } else if path.hasPrefix("/frames/") {
                    body = Self.frames(of: path.dropFirst("/frames/".count))
                } else if path == "/form" {
                    body = Self.form
                } else if path.hasPrefix("/inner") {
                    body = Self.inner
                } else {
                    body = "<!doctype html><title>Other</title><p>Other</p>"
                }
                answer = "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: \(body.utf8.count)\r\n"
                    + "Cache-Control: no-store\r\nConnection: close\r\n\r\n\(body)"
            }
            DispatchQueue.global().asyncAfter(deadline: .now() + (path == "/slow" ? 3 : 0)) {
                connection.send(content: Data(answer.utf8), completion: .contentProcessed { _ in connection.cancel() })
            }
        }
    }

    /// A page with two frames of another origin, one of them sandboxed. What happens in them is listed below them.
    private static func frames(of port: Substring) -> String {
        """
        <!doctype html><meta charset=utf-8><title>Frames</title><body style="margin:0">
        <p id=said style="position:absolute;top:360px"></p>
        <script>addEventListener('message', e => said.textContent += e.data + '; ')</script>
        <iframe src="http://127.0.0.1:\(port)/inner" style="position:absolute;left:0;top:0;width:400px;height:100px;border:0"></iframe>
        <iframe sandbox="allow-scripts" src="http://127.0.0.1:\(port)/inner?boxed" style="position:absolute;left:0;top:120px;width:400px;height:100px;border:0"></iframe>
        <iframe sandbox="allow-forms" src="http://127.0.0.1:\(port)/form" style="position:absolute;left:0;top:240px;width:400px;height:100px;border:0"></iframe>
        """
    }

    /// A form that sends without any script of its own.
    private static let form = """
        <!doctype html><meta charset=utf-8><title>Form</title><body style="margin:0">
        <form action="/sent"><button style="position:absolute;left:0;top:0;width:100px;height:40px">Send</button></form>
        """

    private static let inner = """
        <!doctype html><meta charset=utf-8><title>Inner</title><body style="margin:0">
        <button style="position:absolute;left:0;top:0;width:100px;height:40px">Go</button>
        <input style="position:absolute;left:150px;top:0;width:200px;height:40px">
        <script>
          const who = location.search ? 'boxed' : 'other';
          document.querySelector('button').onclick = () => parent.postMessage(who + ' pressed', '*');
          document.querySelector('input').oninput = e => parent.postMessage(who + ' typed ' + e.target.value, '*');
          onload = () => parent.postMessage(who + ' ready', '*');
        </script>
        """

    private var page: String {
        """
        <!doctype html><meta charset=utf-8><title>Test page</title>
        <div style="width:200px;height:120px;background:#f00"></div>
        <h1 id=h>Waiting</h1><h2 id=t>nothing typed</h2><p id=w></p>
        <button>Press</button>
        <label>Name <input></label>
        <p><a href="http://localhost:\(port)/leak">Out</a> <a href="/hop">Hop</a></p>
        <script>
          let n = 0;
          document.querySelector('button').onclick = e => h.textContent = 'Pressed ' + (++n) + ' trusted=' + e.isTrusted;
          document.querySelector('input').oninput = e => t.textContent = 'typed ' + e.target.value + ' trusted=' + e.isTrusted;
          w.textContent = 'page sees ' + [typeof __periscopeWalker, typeof __periscopeGuard, typeof __periscopeClicked,
            typeof window.webkit?.messageHandlers?.periscope].join(' ');
        </script>
        """
    }
}
