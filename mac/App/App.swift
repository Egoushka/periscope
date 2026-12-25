import AppKit
import WebKit
import os

@main
enum Main {
    @MainActor static let delegate = AppDelegate()

    @MainActor static func main() {
        let app = NSApplication.shared
        app.setActivationPolicy(.regular)
        app.delegate = delegate
        app.run()
    }
}

@MainActor
final class AppDelegate: NSObject, NSApplicationDelegate, NSMenuItemValidation {
    private let log = Logger(subsystem: "periscope", category: "app")
    private let store = Store()
    private var window: MainWindow?
    private var control: LocalControl?

    func applicationDidFinishLaunching(_ notification: Notification) {
        guard !Settings.isUnitTest else { return }
        NSApp.mainMenu = menu()
        NSApp.appearance = Settings.appearance
        let window = MainWindow(store: store)
        self.window = window
        window.makeKeyAndOrderFront(nil)
        store.start()
        window.main.focus()
        NSApp.activate()
        let keeps = Settings.keepsWebData
        let views = WebViews(
            stage: window.main.stage, persons: keeps ? WebViews.savedForPerson() : .nonPersistent(),
            agents: keeps ? WebViews.savedForAgents() : .nonPersistent())
        window.main.webViews = views
        Task {
            do {
                let started = try await LocalControl.startWithTabs(dir: Settings.controlDirectory, host: views)
                control = started
                store.attach(started) { [weak views] in views?.page($0)?.web.title.flatMap { $0.isEmpty ? nil : $0 } }
            } catch {
                log.error("local control did not start: \(Store.words(error), privacy: .public)")
            }
        }
    }

    /// Unit tests run inside the app and close their own windows; it stays for the next one.
    func applicationShouldTerminateAfterLastWindowClosed(_ sender: NSApplication) -> Bool { !Settings.isUnitTest }

    func applicationShouldTerminate(_ sender: NSApplication) -> NSApplication.TerminateReply {
        store.stop()
        guard let control else { return .terminateNow }
        self.control = nil
        Task {
            await control.stop()
            sender.reply(toApplicationShouldTerminate: true)
        }
        return .terminateLater
    }

    // MARK: Menu

    func menu() -> NSMenu {
        func item(_ title: String, _ action: Selector?, _ key: String = "", _ flags: NSEvent.ModifierFlags = .command, tag: Int = 0) -> NSMenuItem {
            let i = NSMenuItem(title: title, action: action, keyEquivalent: key)
            i.keyEquivalentModifierMask = flags
            i.tag = tag
            return i
        }
        func sub(_ title: String, _ items: [NSMenuItem]) -> NSMenuItem {
            let i = NSMenuItem()
            i.submenu = NSMenu(title: title)
            items.forEach { i.submenu?.addItem($0) }
            return i
        }
        let bar = NSMenu()
        bar.addItem(sub("Periscope", [
            item("About Periscope", #selector(NSApplication.orderFrontStandardAboutPanel(_:))),
            .separator(),
            item("Sign In to a Hub", #selector(signIn)),
            item("Sign Out of the Hub", #selector(signOut)),
            .separator(),
            item("Hide Periscope", #selector(NSApplication.hide(_:)), "h"),
            item("Quit Periscope", #selector(NSApplication.terminate(_:)), "q"),
        ]))
        bar.addItem(sub("Edit", [
            item("Undo", Selector(("undo:")), "z"),
            item("Cut", #selector(NSText.cut(_:)), "x"),
            item("Copy", #selector(NSText.copy(_:)), "c"),
            item("Paste", #selector(NSText.paste(_:)), "v"),
            item("Select All", #selector(NSText.selectAll(_:)), "a"),
        ]))
        bar.addItem(sub("View", [item("Hide or Show Sidebar", #selector(toggleSidebar), "s")]))
        bar.addItem(sub("Tab", [
            item("New Tab", #selector(newTab), "t"),
            item("Share with Agents", #selector(shareShown)),
            item("Stop All Agents", #selector(stopAgents)),
            .separator(),
            item("Take Over", #selector(takeOver), "t", [.command, .shift]),
            item("Hand Back", #selector(handBack), "\r", [.command, .shift]),
            .separator(),
            item("Next Tab", #selector(step(_:)), "]", [.command, .shift], tag: 1),
            item("Previous Tab", #selector(step(_:)), "[", [.command, .shift], tag: -1),
        ] + (1...9).map { item("Tab \($0)", #selector(selectTab(_:)), "\($0)", tag: $0) }))
        let windows = sub("Window", [
            item("Minimize", #selector(NSWindow.performMiniaturize(_:)), "m"),
            item("Close", #selector(closeShown), "w"),
        ])
        bar.addItem(windows)
        NSApp.windowsMenu = windows.submenu
        return bar
    }

    func validateMenuItem(_ item: NSMenuItem) -> Bool {
        switch item.action {
        case #selector(signOut): return store.hub != nil
        case #selector(signIn): return store.hub == nil && store.local(store.selected) != nil
        case #selector(takeOver): return store.tab?.yours == false && !(store.isOffline && store.local(store.selected) == nil)
        case #selector(handBack):
            let own = store.local(store.selected)
            return store.tab?.yours == true && (own?.shared ?? !store.isOffline)
        case #selector(step(_:)): return store.tabs.count > 1
        case #selector(selectTab(_:)): return store.tabs.count >= item.tag
        case #selector(newTab): return store.control != nil
        case #selector(shareShown):
            item.title = store.local(store.selected)?.shared == true ? "Stop Sharing" : "Share with Agents"
            return store.local(store.selected) != nil
        case #selector(stopAgents):
            item.title = control?.agentsStopped() == true ? "Let Agents Back In" : "Stop All Agents"
            return control != nil
        case #selector(closeShown):
            item.title = store.local(store.selected) != nil ? "Close Tab" : "Close"
            return true
        default: return true
        }
    }

    @objc private func signOut() { store.signOut() }
    @objc private func signIn() { store.deselect() }
    @objc private func newTab() { window?.main.newTab() }

    @objc private func shareShown() {
        guard let own = store.local(store.selected) else { return }
        window?.main.toggleShare(own.tab.id)
    }

    @objc private func stopAgents() {
        guard let control else { return }
        let stop = !control.agentsStopped()
        Task { window?.main.note(await store.stopAgents(stop)) }
    }

    @objc private func closeShown() {
        guard let own = store.local(store.selected) else {
            NSApp.keyWindow?.performClose(nil)
            return
        }
        Task { window?.main.note(await store.close(own.tab.id)) }
    }
    @objc private func toggleSidebar() { window?.main.toggleSidebar() }
    @objc private func takeOver() { window?.main.takeOver() }
    @objc private func handBack() { window?.main.handBack() }
    @objc private func step(_ sender: NSMenuItem) { store.step(sender.tag) }
    @objc private func selectTab(_ sender: NSMenuItem) { store.select(at: sender.tag - 1) }
}

final class MainWindow: NSWindow, NSWindowDelegate {
    let main: MainView

    init(store: Store) {
        main = MainView(store: store)
        super.init(
            contentRect: NSRect(x: 0, y: 0, width: 1440, height: 900),
            styleMask: [.titled, .closable, .miniaturizable, .resizable, .fullSizeContentView], backing: .buffered, defer: false)
        title = "Periscope"
        titleVisibility = .hidden
        titlebarAppearsTransparent = true
        isReleasedWhenClosed = false
        tabbingMode = .disallowed
        minSize = NSSize(width: 960, height: 600)
        contentView = main
        delegate = self
        if let screen = NSScreen.main?.visibleFrame, screen.width < 1440 || screen.height < 900 { setFrame(screen, display: false) }
        center()
        placeButtons()
    }

    /// The design's 48 pt top strip, with the window buttons centred in it.
    private func placeButtons() {
        guard !styleMask.contains(.fullScreen), let close = standardWindowButton(.closeButton),
            let bar = close.superview, let holder = bar.superview
        else { return }
        holder.frame = NSRect(x: 0, y: frame.height - 48, width: holder.frame.width, height: 48)
        for (i, kind) in [NSWindow.ButtonType.closeButton, .miniaturizeButton, .zoomButton].enumerated() {
            guard let b = standardWindowButton(kind) else { continue }
            b.setFrameOrigin(NSPoint(x: 16 + CGFloat(i) * 20, y: (48 - b.frame.height) / 2))
        }
    }

    func windowDidResize(_ notification: Notification) { placeButtons() }
    func windowDidBecomeKey(_ notification: Notification) { placeButtons() }
    func windowDidExitFullScreen(_ notification: Notification) { placeButtons() }
}
