import AppKit

/// First run: where the hub is, and the code the person compares on the hub's page. No password or token goes into the app.
final class SignInPage: NSView, NSTextFieldDelegate {
    private let store: Store
    private let address = Field(icon: "server", id: "hub-address", hint: "hub.example.net")
    private let code = label("", Size.page, .bold)
    private let waiting = paragraph("", Size.small, width: 512)
    private let problem = paragraph("", Size.small, Palette.bad11, width: 504)
    private let account = paragraph("", Size.body, Palette.n12, width: 512)
    private let go = Button("Pair this Mac", icon: "link", look: .ink, big: true, id: "connect")
    private let again = Button("Open the hub's page", icon: "globe", look: .ink, big: true, id: "open-hub-page")
    private let cancel = Button("Cancel", icon: nil, look: .plain, big: true, id: "cancel-pairing")
    private let keep = Button("Continue", icon: nil, look: .ink, big: true, id: "confirm-account")
    private let refuse = Button("Not me", icon: nil, look: .plain, big: true, id: "refuse-account")
    private let hubName = label("Your hub", Size.body, .semibold)

    init(store: Store) {
        self.store = store
        super.init(frame: .zero)
        go.act = { [weak self] in self?.submit() }
        go.keyEquivalent = "\r"
        again.act = { [weak self] in self?.store.openPage() }
        cancel.act = { [weak self] in self?.store.cancelPairing() }
        keep.act = { [weak self] in self?.store.confirmAccount() }
        refuse.act = { [weak self] in self?.store.refuseAccount() }
        account.setAccessibilityIdentifier("pairing-account")
        problem.setAccessibilityIdentifier("sign-in-problem")
        code.setAccessibilityIdentifier("pairing-code")
        address.input.delegate = self

        let title = label("Connect this Mac to your hub", Size.page, .bold)
        let intro = paragraph("Hub tabs run on your box, where agents can work while you watch and take over.", width: 560)
        let left = stack(.vertical, 24, [
            stack(.vertical, 12, [title, intro]),
            step(1, "Hub address", "The box that runs your hub tabs.", [address]),
            step(2, "Sign in on the hub", "Its page opens in your browser. You sign in there as usual; this app never asks for a password.", []),
            step(3, "Check the code", "Accept on the hub only if it shows the same code as this Mac.", [code, waiting, account]),
            stack(.vertical, 12, [problem, stack(.horizontal, 12, [go, again, cancel, keep, refuse])]),
        ])
        address.widthAnchor.constraint(equalToConstant: 512).isActive = true
        let columns = stack(.horizontal, 48, [left, diagram()])
        columns.setVisibilityPriority(.detachOnlyIfNecessary, for: columns.arrangedSubviews[1])
        columns.setClippingResistancePriority(.defaultLow, for: .horizontal)
        add(columns) {
            [
                $0.centerYAnchor.constraint(equalTo: centerYAnchor),
                $0.leadingAnchor.constraint(equalTo: leadingAnchor, constant: 48),
                $0.trailingAnchor.constraint(lessThanOrEqualTo: trailingAnchor, constant: -48),
            ]
        }
        left.widthAnchor.constraint(equalToConstant: 560).isActive = true
    }

    @available(*, unavailable) required init?(coder: NSCoder) { fatalError() }

    private func step(_ n: Int, _ name: String, _ text: String, _ rest: [NSView]) -> NSView {
        let circle = Box(fill: Palette.n3, radius: 16)
        circle.pin(width: 32, height: 32)
        circle.center(label("\(n)", Size.body, .semibold))
        let words = stack(.vertical, 4, [label(name, Size.body, .semibold), paragraph(text, width: 512)] + rest)
        if !rest.isEmpty { words.setCustomSpacing(12, after: words.arrangedSubviews[1]) }
        let row = stack(.horizontal, 16, [circle, words])
        row.alignment = .top
        return row
    }

    private func diagram() -> NSView {
        func end(_ icon: String, _ name: NSTextField, _ text: String) -> NSView {
            let tile = Box(fill: Palette.n1, stroke: Palette.n4, radius: 18)
            tile.raised = true
            tile.pin(width: 72, height: 72)
            tile.center(iconView(icon, 32, Palette.n12))
            let about = paragraph(text, Size.small, width: 120, align: .center)
            let s = stack(.vertical, 8, [tile, name, about])
            s.alignment = .centerX
            return s
        }
        let card = Box(fill: Palette.n2, stroke: Palette.n5, radius: 14)
        let row = stack(.horizontal, 24, [
            end("laptop", label("This Mac", Size.body, .semibold), "You watch, type and take over"),
            Dashes(),
            end("server", hubName, "Hub tabs, where agents work"),
        ])
        card.add(row) {
            [
                $0.centerXAnchor.constraint(equalTo: card.centerXAnchor),
                $0.topAnchor.constraint(equalTo: card.topAnchor, constant: 64),
                $0.bottomAnchor.constraint(equalTo: card.bottomAnchor, constant: -64),
                $0.leadingAnchor.constraint(equalTo: card.leadingAnchor, constant: 40),
            ]
        }
        return card
    }

    func update() {
        if address.input.stringValue.isEmpty { address.input.stringValue = store.address }
        problem.words = store.problem ?? ""
        problem.isHidden = store.problem == nil
        let asked = store.waiting
        // Two groups of seven are easier to compare than fourteen letters in a row.
        let text = asked.map { "\($0.code.prefix(7)) \($0.code.dropFirst(7))" } ?? ""
        code.attributedStringValue = NSAttributedString(
            string: text,
            attributes: [.kern: 4, .font: NSFont.systemFont(ofSize: Size.page, weight: .bold), .foregroundColor: Palette.n12])
        code.isHidden = asked == nil
        waiting.words = asked.map { "Waiting for you to accept it at \($0.page.absoluteString)" } ?? ""
        waiting.isHidden = asked == nil
        let joined = store.account.map(Store.named)
        account.words = joined.map { "The hub says this Mac now belongs to \($0). Continue only if that is your account." } ?? ""
        account.isHidden = joined == nil
        keep.isHidden = joined == nil
        refuse.isHidden = joined == nil
        go.isHidden = asked != nil || joined != nil
        again.isHidden = asked == nil
        cancel.isHidden = asked == nil && store.phase != .connecting
        go.rename(store.phase == .connecting ? "Asking the hub" : "Pair this Mac")
        address.input.isEnabled = store.phase == .signedOut
        check()
    }

    func controlTextDidChange(_ obj: Notification) { check() }

    private func check() { go.isEnabled = store.phase == .signedOut && !address.input.stringValue.isEmpty }

    private func submit() { store.pair(address: address.input.stringValue) }

    func focus() { window?.makeFirstResponder(address.input) }
}

private final class Dashes: NSView {
    init() {
        super.init(frame: .zero)
        pin(width: 64, height: 2)
        setAccessibilityElement(false)
    }

    @available(*, unavailable) required init?(coder: NSCoder) { fatalError() }

    override func draw(_ dirtyRect: NSRect) {
        let p = NSBezierPath()
        p.move(to: CGPoint(x: 1, y: 1))
        p.line(to: CGPoint(x: bounds.maxX - 1, y: 1))
        p.lineWidth = 2
        p.lineCapStyle = .round
        p.setLineDash([8, 8], count: 2, phase: 0)
        Palette.n8.setStroke()
        p.stroke()
    }
}

private final class Field: Box {
    let input: NSTextField

    init(icon: String, id: String, hint: String) {
        input = NSTextField()
        super.init(fill: Palette.n1, stroke: Palette.n8, radius: 8)
        input.isBordered = false
        input.drawsBackground = false
        input.focusRingType = .none
        input.font = .systemFont(ofSize: Size.body)
        input.textColor = Palette.n12
        input.placeholderAttributedString = NSAttributedString(
            string: hint, attributes: [.foregroundColor: Palette.n10, .font: NSFont.systemFont(ofSize: Size.body)])
        input.cell?.isScrollable = true
        input.contentType = .URL
        input.setAccessibilityIdentifier(id)
        input.setContentHuggingPriority(.defaultLow, for: .horizontal)
        pin(height: 40)
        let row = stack(.horizontal, 8, [iconView(icon, 18, Palette.n11), input])
        add(row) {
            [
                $0.leadingAnchor.constraint(equalTo: leadingAnchor, constant: 12),
                $0.trailingAnchor.constraint(equalTo: trailingAnchor, constant: -12),
                $0.centerYAnchor.constraint(equalTo: centerYAnchor),
            ]
        }
    }
}

/// A page that says one thing: what happened, what still holds, and what to do.
final class NoticePage: NSView {
    private let badge = Box(radius: 14)
    private let icon = iconView("server", 28, Palette.n11)
    private let title = label("", Size.page, .bold)
    private let text = paragraph("", Size.body, Palette.n12, width: 560)
    private let button = Button("Try again", icon: "refresh-cw", look: .ink, big: true, id: "try-again")
    private let small = label("", Size.small, .regular, Palette.n11)

    init(retry: @escaping () -> Void) {
        super.init(frame: .zero)
        button.act = retry
        title.setAccessibilityIdentifier("notice-title")
        text.setAccessibilityIdentifier("notice-text")
        badge.pin(width: 56, height: 56)
        badge.center(icon)
        let all = stack(.vertical, 16, [badge, title, text, button, small])
        all.setCustomSpacing(24, after: text)
        add(all) {
            [
                $0.centerXAnchor.constraint(equalTo: centerXAnchor),
                $0.centerYAnchor.constraint(equalTo: centerYAnchor),
                $0.leadingAnchor.constraint(greaterThanOrEqualTo: leadingAnchor, constant: 48),
            ]
        }
    }

    @available(*, unavailable) required init?(coder: NSCoder) { fatalError() }

    func show(icon name: String, _ headline: String, _ body: String, bad: Bool = false, retry note: String? = nil) {
        icon.image = .icon(name)
        icon.contentTintColor = bad ? Palette.bad11 : Palette.n11
        badge.fill = bad ? Palette.bad3 : Palette.n3
        title.stringValue = headline
        text.words = body
        button.isHidden = note == nil
        small.isHidden = note == nil
        small.stringValue = note ?? ""
    }
}
