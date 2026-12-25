import AppKit

/// The window: the sidebar on the tinted ground, the tab in a frame whose ring says who drives.
final class MainView: Box {
    private let store: Store
    private let sidebar: Sidebar
    /// Where this Mac's own views wait while no tab shows them; it lies under the frame.
    let stage = WebStage()
    var webViews: WebViews?
    /// The question a sheet is asking now.
    private var asking: (id: String, sheet: NSWindow)?
    private let frameBox = Box(fill: Palette.n1, radius: 10)
    private let signIn: SignInPage
    private let toggle = Button("", icon: "panel-left", look: .plain, id: "toggle-sidebar")
    private lazy var notice = NoticePage { [store] in Task { await store.refresh() } }
    private lazy var bar = DriveBar(take: { [weak self] in self?.drive(true) }, give: { [weak self] in self?.drive(false) })
    private var frameLeft: NSLayoutConstraint!
    private var content: (id: String, view: any TabContent)?
    private var barNote: String?

    init(store: Store) {
        self.store = store
        sidebar = Sidebar(store: store)
        signIn = SignInPage(store: store)
        super.init(fill: Palette.win)
        frameBox.strokeWidth = 2
        addSubview(stage)
        add(sidebar) {
            [
                $0.topAnchor.constraint(equalTo: topAnchor), $0.bottomAnchor.constraint(equalTo: bottomAnchor),
                $0.leadingAnchor.constraint(equalTo: leadingAnchor), $0.widthAnchor.constraint(equalToConstant: 280),
            ]
        }
        frameLeft = frameBox.leadingAnchor.constraint(equalTo: leadingAnchor, constant: 284)
        add(frameBox) {
            [
                frameLeft,
                $0.topAnchor.constraint(equalTo: topAnchor, constant: 8),
                $0.trailingAnchor.constraint(equalTo: trailingAnchor, constant: -8),
                $0.bottomAnchor.constraint(equalTo: bottomAnchor, constant: -8),
            ]
        }
        stage.translatesAutoresizingMaskIntoConstraints = false
        NSLayoutConstraint.activate([
            stage.topAnchor.constraint(equalTo: frameBox.topAnchor, constant: 2),
            stage.leadingAnchor.constraint(equalTo: frameBox.leadingAnchor, constant: 2),
            stage.trailingAnchor.constraint(equalTo: frameBox.trailingAnchor, constant: -2),
            stage.bottomAnchor.constraint(equalTo: frameBox.bottomAnchor, constant: -2),
        ])
        frameBox.fill(with: notice, 2)
        frameBox.fill(with: signIn, 2)
        frameBox.add(bar) {
            [
                $0.centerXAnchor.constraint(equalTo: frameBox.centerXAnchor),
                $0.bottomAnchor.constraint(equalTo: frameBox.bottomAnchor, constant: -24),
                $0.widthAnchor.constraint(lessThanOrEqualTo: frameBox.widthAnchor, constant: -48),
            ]
        }
        toggle.act = { [weak self] in self?.toggleSidebar() }
        toggle.toolTip = "Hide or show the sidebar"
        toggle.setAccessibilityLabel("Sidebar")
        add(toggle) {
            [
                $0.trailingAnchor.constraint(equalTo: sidebar.trailingAnchor, constant: -8),
                $0.centerYAnchor.constraint(equalTo: topAnchor, constant: 24),
            ]
        }
        sidebar.newTab = { [weak self] in self?.newTab() }
        sidebar.failed = { [weak self] in self?.note($0) }
        sidebar.toggleShared = { [weak self] in self?.toggleShare($0) }
        store.changed = { [weak self] in self?.update() }
        NotificationCenter.default.addObserver(forName: .tabDriveChanged, object: nil, queue: .main) { _ in
            Task { @MainActor in await store.refresh() }
        }
        update()
    }

    func toggleSidebar() {
        sidebar.isHidden.toggle()
        // The strip with the window buttons stays when the sidebar goes.
        frameLeft.constant = sidebar.isHidden ? 8 : 284
        frameBox.superview?.constraints.first { $0.firstItem === frameBox && $0.firstAttribute == .top }?.constant = sidebar.isHidden ? 48 : 8
        toggle.contentTintColor = Palette.winMuted
    }

    func focus() { if !signIn.isHidden { signIn.focus() } }

    func takeOver() { if store.tab?.yours == false { drive(true) } }
    /// A private tab is the person's alone: there is nobody to hand it to.
    func handBack() { if store.tab?.yours == true, store.local(store.selected)?.shared != false { drive(false) } }

    private func drive(_ mine: Bool) {
        Task { note(await store.drive(mine)) }
    }

    /// Shows what went wrong under the page for a moment.
    func note(_ words: String?) {
        barNote = words
        update()
        guard words != nil else { return }
        Task {
            try? await Task.sleep(for: .seconds(4))
            barNote = nil
            update()
        }
    }

    /// Shares a tab of this Mac's, or takes it back. Sharing says first what the agent gets.
    func toggleShare(_ id: String) {
        guard let own = store.local(id) else { return }
        guard !own.shared else { return share(id, false) }
        guard let window, window.attachedSheet == nil else { return }
        let alert = NSAlert()
        alert.messageText = "Share this tab with agents?"
        alert.informativeText =
            own.openedByPerson
            ? "The agent acts with your sign-in on this site, and cannot take the tab to another."
            : "The agent acts with this site's sign-in."
        alert.addButton(withTitle: "Share")
        alert.addButton(withTitle: "Cancel")
        alert.beginSheetModal(for: window) { [weak self] answer in
            if answer == .alertFirstButtonReturn { self?.share(id, true) }
        }
    }

    private func share(_ id: String, _ shared: Bool) {
        Task { note(await store.share(id, shared)) }
    }

    func newTab() {
        guard let window, window.attachedSheet == nil, store.control != nil else { return }
        let alert = NSAlert()
        alert.messageText = "Open a page on this Mac"
        alert.informativeText = "The tab is private: no agent sees it until you share it."
        let field = NSTextField(frame: NSRect(x: 0, y: 0, width: 360, height: 24))
        field.placeholderString = "Address"
        field.setAccessibilityIdentifier("new-address")
        alert.accessoryView = field
        alert.addButton(withTitle: "Open")
        alert.addButton(withTitle: "Cancel")
        alert.window.initialFirstResponder = field
        alert.beginSheetModal(for: window) { [weak self] answer in
            guard answer == .alertFirstButtonReturn, let address = Self.address(field.stringValue) else { return }
            Task { @MainActor [weak self] in self?.note(await self?.store.open(address)) }
        }
    }

    /// What was typed, as an address; a bare host gets `https`.
    static func address(_ typed: String) -> String? {
        let text = typed.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !text.isEmpty else { return nil }
        return text.contains("://") || text.hasPrefix("data:") || text.hasPrefix("about:") ? text : "https://\(text)"
    }

    /// One question at a time, in a sheet. The sheet goes when the question does.
    private func ask() {
        if let asking {
            guard !store.questions.contains(where: { $0.id == asking.id }) else { return }
            self.asking = nil
            window?.endSheet(asking.sheet, returnCode: .abort)
        }
        guard let window, window.attachedSheet == nil, let question = store.questions.first else { return }
        let alert = NSAlert()
        alert.messageText = "An agent asks to act on \(question.site)"
        alert.informativeText = "\(question.why)\n\n\(question.action)"
        alert.addButton(withTitle: "Don't Allow")
        alert.addButton(withTitle: "Allow Once")
        asking = (question.id, alert.window)
        alert.beginSheetModal(for: window) { [weak self] answer in
            guard answer == .alertFirstButtonReturn || answer == .alertSecondButtonReturn else { return }
            Task { @MainActor [weak self] in
                self?.asking = nil
                await self?.store.answer(question.id, allow: answer == .alertSecondButtonReturn)
            }
        }
    }

    private func update() {
        sidebar.update()
        signIn.isHidden = store.hub != nil || store.local(store.selected) != nil
        if store.hub == nil { signIn.update() }
        swapContent()
        show()
        ask()
    }

    /// One live link at a time: the chosen tab's.
    private func swapContent() {
        guard content?.id != store.tab?.id else { return }
        content?.view.close()
        content?.view.removeFromSuperview()
        content = nil
        guard let tab = store.tab, let view = view(for: tab) else { return }
        view.clickedIn = { [store] in store.attend() }
        view.moved = { [store] in store.hear($0, from: tab.id) }
        view.statusChanged = { [weak self] in self?.show() }
        frameBox.add(view) {
            [
                $0.topAnchor.constraint(equalTo: frameBox.topAnchor, constant: 2),
                $0.leadingAnchor.constraint(equalTo: frameBox.leadingAnchor, constant: 2),
                $0.trailingAnchor.constraint(equalTo: frameBox.trailingAnchor, constant: -2),
                $0.bottomAnchor.constraint(equalTo: frameBox.bottomAnchor, constant: -2),
            ]
        }
        frameBox.addSubview(bar, positioned: .above, relativeTo: view)
        content = (tab.id, view)
    }

    private func view(for tab: HubSession) -> (any TabContent)? {
        if let own = store.local(tab.id) {
            guard let page = webViews?.page(own.view), let control = store.control else { return nil }
            return WebTabView(page: page, home: stage) { try await control.personInput(id: tab.id, acts: $0) }
        }
        guard let hub = store.hub, tab.hasPicture else { return nil }
        return HubTabView(tab: tab) { hub.watch(id: tab.id, observer: $0) }
    }

    private func show() {
        let tab = store.tab
        let own = store.local(store.selected)
        // The hub being out of reach says nothing about this Mac's own tabs.
        let offline = store.isOffline && own == nil
        let privately = own?.shared == false
        content?.view.driving = store.takesInput
        content?.view.isHidden = offline
        frameBox.stroke = offline || privately ? nil : tab.flatMap { TabLook($0).ring }
        if let tab, let view = content?.view, !offline, !privately {
            var status = view.status
            status.note = barNote ?? status.note
            bar.show(tab, status, busy: store.changing, attended: store.takesInput, onThisMac: own != nil)
            bar.isHidden = false
        } else {
            bar.isHidden = true
        }
        notice.isHidden = own != nil || store.hub == nil || (content?.view.status.hasPicture == true && !offline)
        guard !notice.isHidden else { return }
        switch store.phase {
        case .offline(let since, let last):
            let clock = Date.FormatStyle(date: .omitted, time: .shortened)
            notice.show(
                icon: "cloud-off", "\(store.hubName) can't be reached",
                "Your tabs run on your box. This Mac lost the link at \(since.formatted(clock)); if the box is up, the tabs and their agents carry on there.\(store.tried)",
                bad: true, retry: "Also trying on its own. Last try \(last.formatted(clock)).")
        case .connecting: notice.show(icon: "server", "Connecting to \(store.hubName)", "Asking the hub for its tabs.")
        default:
            if tab == nil {
                notice.show(icon: "server", "No open tabs on \(store.hubName)", "A tab appears here as soon as an agent opens one.")
            } else if tab?.hasPicture == false {
                notice.show(icon: "server", "This tab has no picture", "Its engine renders no pages, so an agent can use it but it can't be watched.")
            } else {
                notice.show(icon: "server", "Opening the live view", "Waiting for the first picture from \(store.hubName).")
            }
        }
    }
}
