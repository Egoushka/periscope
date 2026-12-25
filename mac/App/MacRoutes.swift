import CFNetwork
import Foundation

/// The routes this Mac's own proxy settings give to an address: what System Settings names, or what its proxy script
/// (PAC) answers. The library asks for each new connection, on a thread of its own; nothing here runs on the main one.
final class MacRoutes: SystemRoutes {
    /// derive: inside the four seconds the library waits for an answer
    private static let scriptLimit: CFTimeInterval = 3

    func routes(url: String) -> [Route] {
        guard let target = URL(string: url), let settings = CFNetworkCopySystemProxySettings()?.takeRetainedValue() else {
            return [.unread]
        }
        return Self.routes(to: target, settings: settings)
    }

    static func routes(to target: URL, settings: CFDictionary) -> [Route] {
        // The thread is not Cocoa's: without a pool of its own nothing autoreleased here would be freed.
        autoreleasepool {
            let found = CFNetworkCopyProxiesForURL(target as CFURL, settings).takeRetainedValue() as NSArray
            return routes(from: found as? [[String: Any]] ?? []) { run($0, for: target) }
        }
    }

    /// CFNetwork's dictionaries as routes, in their order. `script` answers an auto-configuration entry, nil when it can't.
    static func routes(from list: [[String: Any]], script: ([String: Any]) -> [[String: Any]]?) -> [Route] {
        let routes = list.flatMap { entry -> [Route] in
            guard let type = entry[kCFProxyTypeKey as String] as? String else { return [] }
            if type == kCFProxyTypeNone as String { return [.direct] }
            if type == kCFProxyTypeSOCKS as String {
                return proxy(entry).map { [Route.socks(host: $0.host, port: $0.port)] } ?? []
            }
            // "HTTPS" is the proxy for https addresses, and is asked with CONNECT like the other.
            if type == kCFProxyTypeHTTP as String || type == kCFProxyTypeHTTPS as String {
                return proxy(entry).map { [Route.http(host: $0.host, port: $0.port)] } ?? []
            }
            if type == kCFProxyTypeAutoConfigurationURL as String || type == kCFProxyTypeAutoConfigurationJavaScript as String {
                guard let answered = script(entry) else { return [.unread] }
                // A script answers with proxies, never with another script.
                return Self.routes(from: answered) { _ in nil }
            }
            return []
        }
        return routes.isEmpty ? [.direct] : routes
    }

    /// A user name in the settings is not passed on: a proxy that wants one is reported, not guessed at.
    private static func proxy(_ entry: [String: Any]) -> (host: String, port: UInt16)? {
        guard let host = entry[kCFProxyHostNameKey as String] as? String, !host.isEmpty,
            let number = entry[kCFProxyPortNumberKey as String] as? NSNumber, let port = UInt16(exactly: number.intValue), port > 0
        else { return nil }
        return (host, port)
    }

    private final class Answer {
        var list: [[String: Any]]?
        var came = false
    }

    /// Runs the person's script for `target` on this thread's run loop, for at most `scriptLimit`.
    static func run(_ entry: [String: Any], for target: URL) -> [[String: Any]]? {
        let answer = Answer()
        var context = CFStreamClientContext(
            version: 0, info: Unmanaged.passUnretained(answer).toOpaque(), retain: nil, release: nil, copyDescription: nil)
        let done: CFProxyAutoConfigurationResultCallback = { info, proxies, error in
            let pointer: UnsafeMutableRawPointer? = info
            guard let pointer else { return }
            let answer = Unmanaged<Answer>.fromOpaque(pointer).takeUnretainedValue()
            let failure: CFError? = error
            let list: CFArray? = proxies
            if failure == nil, let list { answer.list = (list as NSArray) as? [[String: Any]] }
            answer.came = true
        }
        return withExtendedLifetime(answer) { () -> [[String: Any]]? in
            let source: CFRunLoopSource
            if let script = entry[kCFProxyAutoConfigurationJavaScriptKey as String] as? String {
                source = owned(CFNetworkExecuteProxyAutoConfigurationScript(script as CFString, target as CFURL, done, &context))
            } else if let at = entry[kCFProxyAutoConfigurationURLKey as String] as? URL {
                source = owned(CFNetworkExecuteProxyAutoConfigurationURL(at as CFURL, target as CFURL, done, &context))
            } else {
                return nil
            }
            // A mode of its own, so that waiting here runs nothing else.
            let mode = CFRunLoopMode("periscope.proxy" as CFString)
            CFRunLoopAddSource(CFRunLoopGetCurrent(), source, mode)
            // After this the callback cannot run, so it never sees an answer that is gone.
            defer { CFRunLoopSourceInvalidate(source) }
            let end = CFAbsoluteTimeGetCurrent() + scriptLimit
            while !answer.came {
                let left = end - CFAbsoluteTimeGetCurrent()
                if left <= 0 || CFRunLoopRunInMode(mode, left, true) == .finished { break }
            }
            return answer.list
        }
    }

    // The SDKs differ on whether the source arrives counted by Swift.
    private static func owned(_ source: CFRunLoopSource) -> CFRunLoopSource { source }
    private static func owned(_ source: Unmanaged<CFRunLoopSource>) -> CFRunLoopSource { source.takeRetainedValue() }
}
