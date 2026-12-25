import AppKit

/// Address on top, then the tabs. A row says who drives with a ring on the site mark and a line in words.
final class Sidebar: NSView, NSTableViewDataSource, NSTableViewDelegate {
    private let store: Store
    private let pill = Box(fill: Palette.winWell, radius: 10)
    private let place = Chip(icon: "server", id: "hub-chip")
    private let scheme = label("", Size.body, .medium, Palette.bad11)
    private let host = label("", Size.body, .medium, Palette.winText)
    private let path = FadeLabel(Size.body, .regular, Palette.winMuted)
    private let header = label("", Size.body, .semibold, Palette.winText)
    private let headerRow: NSStackView
    private let table = NSTableView()
    private let footer = Chip(icon: "bot", id: "hub-state")
    private var shown: [HubSession] = []
    private var shownOffline = false
    private var shownPrivate: Set<String> = []
    private var shownCanOpen = false
    var newTab: () -> Void = {}
    /// What a command from a row's menu could not do.
    var failed: (String?) -> Void = { _ in }
    private var pillHeight: NSLayoutConstraint!
    /// The pill's width inside its margins.
    private static let lineWidth: CGFloat = 280 - 12 - 4 - 12 - 8

    init(store: Store) {
        self.store = store
        headerRow = stack(.horizontal, 8, [iconView("server", 18, Palette.winRing), header])
        super.init(frame: .zero)

        host.setAccessibilityIdentifier("address-host")
        scheme.setAccessibilityIdentifier("address-scheme")
        for l in [scheme, host] { l.setContentCompressionResistancePriority(.required, for: .horizontal) }
        scheme.setContentHuggingPriority(.required, for: .horizontal)
        path.text.setAccessibilityIdentifier("address-path")
        path.setContentHuggingPriority(.defaultLow, for: .horizontal)
        place.pin(height: 24)
        let line = stack(.horizontal, 8, [place, scheme, host, path])
        line.setCustomSpacing(0, after: scheme)
        line.setCustomSpacing(4, after: host)
        pill.add(line) {
            [
                $0.leadingAnchor.constraint(equalTo: pill.leadingAnchor, constant: 12),
                $0.trailingAnchor.constraint(equalTo: pill.trailingAnchor, constant: -8),
                $0.centerYAnchor.constraint(equalTo: pill.centerYAnchor),
            ]
        }

        table.addTableColumn(NSTableColumn(identifier: .init("tab")))
        table.headerView = nil
        table.style = .plain
        table.backgroundColor = .clear
        table.rowHeight = 56
        table.intercellSpacing = .zero
        table.selectionHighlightStyle = .regular
        table.focusRingType = .none
        table.dataSource = self
        table.delegate = self
        table.setAccessibilityIdentifier("tabs")
        table.setAccessibilityLabel("Tabs")
        table.menu = NSMenu()
        table.menu?.delegate = self
        let scroll = NSScrollView()
        scroll.documentView = table
        scroll.drawsBackground = false
        scroll.hasVerticalScroller = true
        scroll.autohidesScrollers = true
        scroll.scrollerStyle = .overlay

        footer.pin(height: 32)
        footer.radius = 8

        pillHeight = pill.heightAnchor.constraint(equalToConstant: 40)
        add(pill) {
            [
                $0.topAnchor.constraint(equalTo: topAnchor, constant: 48),
                $0.leadingAnchor.constraint(equalTo: leadingAnchor, constant: 12),
                $0.trailingAnchor.constraint(equalTo: trailingAnchor, constant: -4),
                pillHeight,
            ]
        }
        add(headerRow) {
            [
                $0.topAnchor.constraint(equalTo: pill.bottomAnchor, constant: 20),
                $0.leadingAnchor.constraint(equalTo: leadingAnchor, constant: 20),
            ]
        }
        add(footer) {
            [
                $0.trailingAnchor.constraint(equalTo: trailingAnchor, constant: -8),
                $0.bottomAnchor.constraint(equalTo: bottomAnchor, constant: -12),
            ]
        }
        add(scroll) {
            [
                $0.topAnchor.constraint(equalTo: headerRow.bottomAnchor, constant: 12),
                $0.leadingAnchor.constraint(equalTo: leadingAnchor, constant: 12),
                $0.trailingAnchor.constraint(equalTo: trailingAnchor, constant: -4),
                $0.bottomAnchor.constraint(equalTo: footer.topAnchor, constant: -8),
            ]
        }
    }

    @available(*, unavailable) required init?(coder: NSCoder) { fatalError() }

    func update() {
        let signedIn = store.hub != nil
        let offline = store.isOffline
        let own = store.local(store.selected)
        pill.isHidden = !signedIn && own == nil
        headerRow.isHidden = !signedIn
        header.stringValue = store.hubName
        place.show(
            store.hubName, icon: offline ? "cloud-off" : "server", ink: offline ? Palette.bad11 : Palette.winText,
            fill: offline ? Palette.bad3 : Palette.winSel)
        // Out of reach, nobody knows where the page is now.
        show(offline && own == nil ? nil : store.tab?.address, onThisMac: own != nil)
        if offline {
            footer.show("Offline", icon: "cloud-off", ink: Palette.bad11, fill: Palette.bad3)
        } else {
            footer.show("\(store.agents)", icon: "bot", ink: Palette.agent11, fill: Palette.agent3)
            footer.toolTip = "Agents working now"
        }
        footer.isHidden = !offline && store.agents == 0

        let hidden = Set(store.local.filter { !$0.shared }.map(\.tab.id))
        let canOpen = store.control != nil
        if shown.map(\.id) != store.tabs.map(\.id) || shownCanOpen != canOpen {
            (shown, shownOffline, shownPrivate, shownCanOpen) = (store.tabs, offline, hidden, canOpen)
            table.reloadData()
        } else if shown != store.tabs || shownOffline != offline || shownPrivate != hidden {
            (shown, shownOffline, shownPrivate) = (store.tabs, offline, hidden)
            for i in shown.indices {
                if let row = table.view(atColumn: 0, row: i, makeIfNecessary: false) as? TabRow { fill(row, i) }
            }
        }
        if let row = shown.firstIndex(where: { $0.id == store.selected }) {
            if table.selectedRow != row { table.selectRowIndexes([row], byExtendingSelection: false) }
        } else if table.selectedRow >= 0 {
            table.deselectAll(nil)
        }
    }

    private func fill(_ row: TabRow, _ i: Int) {
        let tab = shown[i]
        let own = store.local(tab.id) != nil
        row.show(tab, offline: shownOffline && !own, onThisMac: own, privately: shownPrivate.contains(tab.id))
    }

    /// The registrable domain is always there in full: first the front of the host goes, then the hub's name, which the
    /// header repeats, and at last the pill grows.
    private func show(_ address: Address?, onThisMac: Bool) {
        let address = address ?? Address(scheme: "", sub: "", site: "", path: "")
        let whole = address.sub + address.site
        scheme.stringValue = address.scheme
        scheme.isHidden = address.scheme.isEmpty
        host.toolTip = address.scheme + whole
        host.setAccessibilityHelp(address.scheme + whole)

        host.maximumNumberOfLines = 1
        host.cell?.wraps = false
        host.lineBreakMode = .byTruncatingHead
        host.preferredMaxLayoutWidth = 0
        let room = Self.lineWidth - (scheme.isHidden ? 0 : scheme.intrinsicContentSize.width)
        func fit(_ room: CGFloat) -> String? {
            HostFit.text(address) {
                host.stringValue = $0
                return host.intrinsicContentSize.width <= room
            }
        }
        let beside = onThisMac ? nil : fit(room - place.fittingSize.width - 12)
        place.isHidden = beside == nil
        if let text = beside ?? fit(room) {
            host.stringValue = text
            pillHeight.constant = 40
        } else {
            host.stringValue = (address.sub.isEmpty ? "" : "…") + address.site
            host.maximumNumberOfLines = 0
            host.cell?.wraps = true
            host.lineBreakMode = .byCharWrapping
            host.preferredMaxLayoutWidth = room
            pillHeight.constant = host.intrinsicContentSize.height + 20
        }
        path.string = address.path
        path.isHidden = host.stringValue != whole || (place.isHidden && !onThisMac)
    }

    /// The tabs, then the row that opens one.
    func numberOfRows(in tableView: NSTableView) -> Int { shown.count + (shownCanOpen ? 1 : 0) }

    func tableView(_ tableView: NSTableView, shouldSelectRow row: Int) -> Bool { shown.indices.contains(row) }

    func tableView(_ tableView: NSTableView, viewFor column: NSTableColumn?, row: Int) -> NSView? {
        guard shown.indices.contains(row) else {
            let holder = NSView()
            let button = Button("New tab", icon: "plus", look: .plain, id: "new-tab")
            button.act = { [weak self] in self?.newTab() }
            holder.add(button) {
                [$0.leadingAnchor.constraint(equalTo: holder.leadingAnchor, constant: 8), $0.centerYAnchor.constraint(equalTo: holder.centerYAnchor)]
            }
            return holder
        }
        let id = NSUserInterfaceItemIdentifier("row")
        let view = tableView.makeView(withIdentifier: id, owner: nil) as? TabRow ?? TabRow(id: id)
        fill(view, row)
        return view
    }

    func tableView(_ tableView: NSTableView, rowViewForRow row: Int) -> NSTableRowView? { RowBack() }

    /// Sent while the mouse button is down. `update` runs in that time too, and would put the old tab back under the click.
    func tableViewSelectionIsChanging(_ notification: Notification) { pick() }

    func tableViewSelectionDidChange(_ notification: Notification) { pick() }

    private func pick() {
        if shown.indices.contains(table.selectedRow) { store.select(shown[table.selectedRow].id) }
    }
}

extension Sidebar: NSMenuDelegate {
    /// What can be done with a tab of this Mac's, on the row that was clicked.
    func menuNeedsUpdate(_ menu: NSMenu) {
        menu.removeAllItems()
        guard shown.indices.contains(table.clickedRow), let own = store.local(shown[table.clickedRow].id) else { return }
        let share = NSMenuItem(title: own.shared ? "Stop Sharing" : "Share with Agents", action: #selector(toggleShare), keyEquivalent: "")
        let close = NSMenuItem(title: "Close Tab", action: #selector(closeRow), keyEquivalent: "")
        // An agent has no list of tabs: for one the person opened, it is told the id.
        let copy = NSMenuItem(title: "Copy Tab ID for an Agent", action: #selector(copyID), keyEquivalent: "")
        for item in own.shared ? [share, copy, close] : [share, close] {
            item.target = self
            item.representedObject = own.tab.id
            menu.addItem(item)
        }
    }

    @objc private func toggleShare(_ item: NSMenuItem) {
        guard let id = item.representedObject as? String, let own = store.local(id) else { return }
        Task { failed(await store.share(id, !own.shared)) }
    }

    @objc private func copyID(_ item: NSMenuItem) {
        guard let id = item.representedObject as? String else { return }
        NSPasteboard.general.clearContents()
        NSPasteboard.general.setString(id, forType: .string)
    }

    @objc private func closeRow(_ item: NSMenuItem) {
        guard let id = item.representedObject as? String else { return }
        Task { failed(await store.close(id)) }
    }
}

private final class RowBack: NSTableRowView {
    override var isEmphasized: Bool { get { false } set {} }

    override func drawSelection(in dirtyRect: NSRect) {
        Palette.winSel.setFill()
        NSBezierPath(roundedRect: bounds, xRadius: 10, yRadius: 10).fill()
    }
}

private final class TabRow: NSTableCellView {
    private let ring = Box(radius: 8)
    private let mark = Box(radius: 6)
    private let letter = label("", Size.meta, .bold, .white)
    private let title = FadeLabel(Size.body)
    private let state = FadeLabel(Size.small)
    private let tail = iconView("server", 18, Palette.winMuted)

    init(id: NSUserInterfaceItemIdentifier) {
        super.init(frame: .zero)
        identifier = id
        ring.strokeWidth = 2
        ring.pin(width: 28, height: 28)
        mark.pin(width: 20, height: 20)
        mark.center(letter)
        ring.center(mark)
        letter.setAccessibilityElement(false)
        title.text.setAccessibilityIdentifier("tab-title")
        state.text.setAccessibilityIdentifier("tab-state")
        let words = stack(.vertical, 4, [title, state])
        words.setHuggingPriority(.defaultLow, for: .horizontal)
        add(ring) {
            [$0.leadingAnchor.constraint(equalTo: leadingAnchor, constant: 8), $0.centerYAnchor.constraint(equalTo: centerYAnchor)]
        }
        add(tail) {
            [$0.trailingAnchor.constraint(equalTo: trailingAnchor, constant: -8), $0.centerYAnchor.constraint(equalTo: centerYAnchor)]
        }
        add(words) {
            [
                $0.leadingAnchor.constraint(equalTo: ring.trailingAnchor, constant: 8),
                $0.trailingAnchor.constraint(equalTo: tail.leadingAnchor, constant: -8),
                $0.centerYAnchor.constraint(equalTo: centerYAnchor),
                title.widthAnchor.constraint(equalTo: $0.widthAnchor),
                state.widthAnchor.constraint(equalTo: $0.widthAnchor),
            ]
        }
    }

    @available(*, unavailable) required init?(coder: NSCoder) { fatalError() }

    /// A tab of this Mac's carries no mark at its end; a private one says so and has no ring.
    func show(_ tab: HubSession, offline: Bool, onThisMac: Bool, privately: Bool) {
        let look = TabLook(tab)
        title.string = tab.purpose
        title.text.textColor = offline ? Palette.winMuted : Palette.winText
        state.string = offline ? "Box unreachable" : privately ? "Private" : look.line
        state.text.textColor = offline ? Palette.bad11 : privately ? Palette.winMuted : look.ink
        ring.stroke = offline || privately ? nil : look.ring
        letter.stringValue = String(tab.host.drop { !$0.isLetter && !$0.isNumber }.prefix(1)).uppercased()
        mark.fill = Palette.sites[tab.host.utf8.reduce(0) { $0 &+ Int($1) } % Palette.sites.count]
        mark.alphaValue = offline ? 0.5 : 1
        tail.image = onThisMac ? nil : .icon(offline ? "cloud-off" : "server")
    }
}

/// The words and colours for who drives, used by the row, the frame and the bar.
struct TabLook {
    let line: String
    let ink: NSColor
    let ring: NSColor?

    init(_ tab: HubSession) {
        if tab.yours {
            (line, ink, ring) = ("You have control", Palette.you11, Palette.you8)
            return
        }
        switch tab.state {
        case .you: (line, ink, ring) = ("You have control", Palette.you11, Palette.you8)
        case .agent: (line, ink, ring) = ("An agent is driving", Palette.agent11, Palette.agent8)
        case .needsYou: (line, ink, ring) = ("Needs you", Palette.ask11, Palette.ask9)
        case .starting: (line, ink, ring) = ("Starting", Palette.winMuted, nil)
        case .closed: (line, ink, ring) = ("Closed", Palette.winMuted, nil)
        }
    }
}
