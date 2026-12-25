import CFNetwork
import Network
import XCTest

@testable import Periscope

/// An answer handed from one thread to another, read only after the expectation.
private final class Box<T>: @unchecked Sendable {
    var value: T?
}

final class RoutesTests: XCTestCase {
    private let hub = URL(string: "https://hub.example.net/")!
    private let three: [Route] = [.http(host: "a.example", port: 3128), .socks(host: "b.example", port: 1080), .direct]
    private let script = #"function FindProxyForURL(url, host) { return "PROXY a.example:3128; SOCKS b.example:1080; DIRECT"; }"#

    private func entry(_ type: CFString, _ host: String? = nil, _ port: Int? = nil) -> [String: Any] {
        var entry: [String: Any] = [kCFProxyTypeKey as String: type as String]
        entry[kCFProxyHostNameKey as String] = host
        entry[kCFProxyPortNumberKey as String] = port.map { NSNumber(value: $0) }
        return entry
    }

    func testAScriptsThreeEntriesKeepTheirOrder() {
        let routes = MacRoutes.routes(from: [entry(kCFProxyTypeAutoConfigurationURL)]) { _ in
            [
                self.entry(kCFProxyTypeSOCKS, "127.0.0.1", 1080),
                self.entry(kCFProxyTypeHTTP, "proxy.example", 8080),
                self.entry(kCFProxyTypeNone),
            ]
        }
        XCTAssertEqual(routes, [.socks(host: "127.0.0.1", port: 1080), .http(host: "proxy.example", port: 8080), .direct])
    }

    func testEveryKindOfProxy() {
        let read = { (list: [[String: Any]]) in MacRoutes.routes(from: list) { _ in nil } }
        XCTAssertEqual(read([entry(kCFProxyTypeHTTPS, "p.example", 443)]), [.http(host: "p.example", port: 443)])
        // What Periscope can't speak, or half an entry, is passed over; a proxy alone does not gain a direct way.
        XCTAssertEqual(
            read([
                entry(kCFProxyTypeFTP, "f.example", 21), entry(kCFProxyTypeSOCKS, "no-port.example"),
                entry(kCFProxyTypeSOCKS, "big.example", 70_000), entry(kCFProxyTypeSOCKS, "s.example", 1080),
            ]),
            [.socks(host: "s.example", port: 1080)])
        XCTAssertEqual(read([]), [.direct])
    }

    func testAScriptThatCannotBeRunIsSaidAndTheRestFollows() {
        let routes = MacRoutes.routes(from: [entry(kCFProxyTypeAutoConfigurationURL), entry(kCFProxyTypeNone)]) { _ in nil }
        XCTAssertEqual(routes, [.unread, .direct])
    }

    /// Off the main thread, as the library calls it.
    private func elsewhere<T>(_ work: @escaping () -> T) -> T {
        let done = expectation(description: "answered")
        let box = Box<T>()
        DispatchQueue.global().async {
            box.value = work()
            done.fulfill()
        }
        wait(for: [done], timeout: 30)
        return box.value!
    }

    /// CFNetwork itself runs the script. Many times over: a source released once too often would end the test.
    func testCFNetworkRunsAScript() {
        let inline: [String: Any] = [
            kCFProxyTypeKey as String: kCFProxyTypeAutoConfigurationJavaScript as String,
            kCFProxyAutoConfigurationJavaScriptKey as String: script,
        ]
        let routes = elsewhere {
            (0..<50).map { _ in MacRoutes.routes(from: [inline]) { MacRoutes.run($0, for: self.hub) } }
        }
        XCTAssertEqual(routes, Array(repeating: three, count: 50))
    }

    /// A server on this Mac that hands out `script`, or takes the request and says nothing.
    private func scriptServer(_ script: String?) throws -> (NWListener, URL) {
        let listener = try NWListener(using: .tcp)
        // Kept open until the listener goes.
        let held = NSMutableArray()
        listener.newConnectionHandler = { connection in
            held.add(connection)
            connection.start(queue: .global())
            connection.receive(minimumIncompleteLength: 1, maximumLength: 4096) { _, _, _, _ in
                guard let script else { return }
                let reply =
                    "HTTP/1.1 200 OK\r\nContent-Type: application/x-ns-proxy-autoconfig\r\n"
                    + "Content-Length: \(script.utf8.count)\r\nConnection: close\r\n\r\n\(script)"
                connection.send(content: Data(reply.utf8), isComplete: true, completion: .contentProcessed { _ in })
            }
        }
        let ready = expectation(description: "listening")
        listener.stateUpdateHandler = { if case .ready = $0 { ready.fulfill() } }
        listener.start(queue: .global())
        wait(for: [ready], timeout: 10)
        return (listener, URL(string: "http://127.0.0.1:\(listener.port!.rawValue)/proxy.pac")!)
    }

    private func settings(_ at: URL) -> CFDictionary {
        [
            kCFNetworkProxiesProxyAutoConfigEnable as String: 1,
            kCFNetworkProxiesProxyAutoConfigURLString as String: at.absoluteString,
        ] as CFDictionary
    }

    /// The whole way: settings that name a script at an http address on this Mac, fetched and run by CFNetwork.
    func testSettingsWithAScriptAddressGiveItsRoutes() throws {
        let (listener, at) = try scriptServer(script)
        defer { listener.cancel() }
        let routes = elsewhere { MacRoutes.routes(to: self.hub, settings: self.settings(at)) }
        // macOS lists a direct way of its own behind a script, for when the script's ways fail.
        XCTAssertEqual(routes, three + [.direct])
    }

    /// Scripts name SOCKS5 and then plain SOCKS, for programs that read only one of the two words.
    func testAScriptThatSaysSOCKS5ThenSOCKS() throws {
        let answer = "SOCKS5 b.example:1080; SOCKS b.example:1080; DIRECT"
        let (listener, at) = try scriptServer("function FindProxyForURL(url, host) { return \"\(answer)\"; }")
        defer { listener.cancel() }
        let routes = elsewhere { MacRoutes.routes(to: self.hub, settings: self.settings(at)) }
        let socks = Route.socks(host: "b.example", port: 1080)
        XCTAssertEqual(routes.first, socks, "\(routes)")
        XCTAssertTrue(routes.allSatisfy { $0 == socks || $0 == .direct }, "\(routes)")
    }

    /// The settings of the machine that runs the test, read as the app reads them. A build machine names no proxy.
    func testTheSystemsOwnSettingsCanBeRead() {
        let routes = elsewhere { MacRoutes().routes(url: "https://hub.example.net/") }
        XCTAssertEqual(routes, [.direct])
    }

    func testAScriptThatNeverComesIsGivenUp() throws {
        let (listener, at) = try scriptServer(nil)
        defer { listener.cancel() }
        let start = Date()
        let routes = elsewhere { MacRoutes.routes(to: self.hub, settings: self.settings(at)) }
        XCTAssertTrue(routes.contains(.unread), "\(routes)")
        XCTAssertLessThan(Date().timeIntervalSince(start), 4)
    }
}
