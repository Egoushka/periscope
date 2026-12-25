import AppKit

/// The window: the sidebar on the tinted ground, the tab in a frame whose ring says who drives.
final class MainView: Box {
    private let store: Store
    private let sidebar: Sidebar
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
    func handBack() { if store.tab?.yours == true { drive(false) } }

    private func drive(_ mine: Bool) {
        Task {
            barNote = await store.drive(mine)
            update()
            guard barNote != nil else { return }
            try? await Task.sleep(for: .seconds(4))
            barNote = nil
            update()
        }
    }

    private func update() {
        sidebar.update()
        signIn.isHidden = store.hub != nil
        if store.hub == nil { signIn.update() }
        swapContent()
        show()
    }

    /// One live link at a time: the chosen tab's.
    private func swapContent() {
        guard content?.id != store.tab?.id else { return }
        content?.view.close()
        content?.view.removeFromSuperview()
        content = nil
        guard let hub = store.hub, let tab = store.tab, tab.hasPicture else { return }
        let view: any TabContent = HubTabView(tab: tab) { hub.watch(id: tab.id, observer: $0) }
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

    private func show() {
        let tab = store.tab
        let offline = store.isOffline
        content?.view.driving = store.takesInput
        content?.view.isHidden = offline
        frameBox.stroke = offline ? nil : tab.flatMap { TabLook($0).ring }
        if let tab, let view = content?.view, !offline {
            var status = view.status
            status.note = barNote ?? status.note
            bar.show(tab, status, busy: store.changing, attended: store.takesInput)
            bar.isHidden = false
        } else {
            bar.isHidden = true
        }
        notice.isHidden = store.hub == nil || (content?.view.status.hasPicture == true && !offline)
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
