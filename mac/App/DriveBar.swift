import AppKit

/// Who drives, how the link is, and the one button that changes it.
final class DriveBar: Box {
    private let badge = Box(radius: 10)
    private let badgeIcon = iconView("bot", 20, Palette.agent11)
    private let title = label("", Size.body, .semibold)
    private let detail = label("", Size.small)
    private let signal = iconView("signal", 16, Palette.n11)
    private let quality = label("", Size.small, .medium)
    private let delay = label("", Size.small, .regular, Palette.n11)
    /// The line to the hub, and the rule after it: a tab of this Mac's has neither.
    private var line: [NSView] = []
    private let take = Button("Take over", icon: "hand", look: .you, id: "take-over")
    private let give = Button("Hand back", icon: "undo-2", look: .ink, id: "hand-back")

    init(take: @escaping () -> Void, give: @escaping () -> Void) {
        super.init(radius: 16)
        raised = true
        self.take.act = take
        self.give.act = give
        badge.pin(width: 36, height: 36)
        badge.center(badgeIcon)
        title.setAccessibilityIdentifier("bar-title")
        detail.setAccessibilityIdentifier("bar-detail")
        quality.setAccessibilityIdentifier("link-quality")
        delay.setAccessibilityIdentifier("link-delay")
        delay.font = .monospacedDigitSystemFont(ofSize: Size.small, weight: .regular)
        detail.lineBreakMode = .byTruncatingTail
        detail.setContentCompressionResistancePriority(.defaultLow, for: .horizontal)
        let who = stack(.horizontal, 12, [badge, stack(.vertical, 0, [title, detail])])
        line = [stack(.horizontal, 4, [signal, quality, delay]), Self.divider()]
        let row = stack(.horizontal, 16, [who, Self.divider()] + line + [self.take, self.give])
        add(row) {
            [
                $0.topAnchor.constraint(equalTo: topAnchor, constant: 8),
                $0.bottomAnchor.constraint(equalTo: bottomAnchor, constant: -8),
                $0.leadingAnchor.constraint(equalTo: leadingAnchor, constant: 12),
                $0.trailingAnchor.constraint(equalTo: trailingAnchor, constant: -8),
                $0.heightAnchor.constraint(greaterThanOrEqualToConstant: 44),
            ]
        }
        setAccessibilityElement(true)
        setAccessibilityRole(.group)
        setAccessibilityIdentifier("drive-bar")
    }

    private static func divider() -> NSView {
        let d = Box(fill: Palette.n6)
        d.pin(width: 1, height: 32)
        return d
    }

    func show(_ tab: HubSession, _ status: TabStatus, busy: Bool, attended: Bool, onThisMac: Bool = false) {
        line.forEach { $0.isHidden = onThisMac }
        let look = TabLook(tab)
        let mine = tab.yours
        let asks = !mine && tab.state == .needsYou
        title.stringValue = mine ? "You have control" : asks ? "The agent needs you" : look.line
        detail.stringValue =
            status.note ?? (mine ? attended ? "The agent waits until you hand it back." : "Click the page to use your mouse and keys in it." : asks ? tab.reason ?? tab.purpose : tab.purpose)
        detail.textColor = mine || asks ? look.ink : Palette.n11
        fill = mine ? Palette.you3 : asks ? Palette.ask3 : Palette.n1
        stroke = mine ? Palette.you6 : asks ? Palette.ask6 : Palette.n6
        badge.fill = mine ? Palette.you9 : asks ? Palette.ask9 : Palette.agent3
        badge.stroke = mine || asks ? nil : Palette.agent6
        badgeIcon.image = .icon(mine ? "hand" : asks ? "circle-alert" : "bot")
        badgeIcon.contentTintColor = mine ? Palette.youOn : asks ? Palette.askOn : Palette.agent11
        let link = Self.words(status)
        signal.image = .icon(link.icon)
        quality.stringValue = link.quality
        delay.stringValue = link.delay
        delay.isHidden = link.delay.isEmpty
        toolTip = Self.measured(status)
        take.isHidden = mine
        give.isHidden = !mine
        take.isEnabled = !busy && status.link == .live && (tab.state == .agent || tab.state == .needsYou)
        give.isEnabled = !busy
    }

    /// The next picture after a click may show something else that moved, so the words do not call it the answer.
    static func measured(_ s: TabStatus) -> String? {
        guard s.link == .live, let there = s.roundTrip else { return nil }
        let next = s.inputToFrame.map { " The next picture came \($0) ms after your last click or key." } ?? ""
        return "The link takes \(there) ms there and back.\(next) Pictures in the last second: \(s.framesPerSecond)."
    }

    static func words(_ s: TabStatus) -> (icon: String, quality: String, delay: String) {
        switch s.link {
        case .connecting: return ("signal-low", "Connecting", "")
        case .lost: return ("signal-low", "Reconnecting", "")
        case .ended: return ("cloud-off", "Ended", "")
        case .live:
            guard let ms = s.roundTrip else { return ("signal", "Live", "") }
            return ms <= 100 ? ("signal", "Smooth", "\(ms) ms") : ms <= 250 ? ("signal-medium", "Delayed", "\(ms) ms") : ("signal-low", "Slow", "\(ms) ms")
        }
    }
}
