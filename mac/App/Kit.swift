import AppKit

/// The few drawn parts every view is made of. Sizes are the design's: 4 pt grid, type 12/13/15/28.
enum Size {
    static let meta: CGFloat = 12, small: CGFloat = 13, body: CGFloat = 15, page: CGFloat = 28
}

extension NSImage {
    /// A Lucide icon from the asset catalog.
    static func icon(_ name: String) -> NSImage { NSImage(named: name) ?? NSImage() }
}

func iconView(_ name: String, _ size: CGFloat, _ tint: NSColor) -> NSImageView {
    let v = NSImageView(image: .icon(name))
    v.imageScaling = .scaleProportionallyUpOrDown
    v.contentTintColor = tint
    v.setAccessibilityElement(false)
    v.pin(width: size, height: size)
    return v
}

func label(_ text: String = "", _ size: CGFloat = Size.body, _ weight: NSFont.Weight = .regular, _ color: NSColor = Palette.n12) -> NSTextField {
    let l = NSTextField(labelWithString: text)
    l.font = .systemFont(ofSize: size, weight: weight)
    l.textColor = color
    l.translatesAutoresizingMaskIntoConstraints = false
    return l
}

/// Wrapped text with the design's line height: 24 for body, 20 for small.
final class Paragraph: NSTextField {
    var words = "" {
        didSet {
            let style = NSMutableParagraphStyle()
            style.minimumLineHeight = (font?.pointSize ?? Size.body) >= Size.body ? 24 : 20
            style.maximumLineHeight = style.minimumLineHeight
            style.alignment = alignment
            attributedStringValue = NSAttributedString(
                string: words, attributes: [.paragraphStyle: style, .font: font as Any, .foregroundColor: textColor as Any])
        }
    }
}

func paragraph(
    _ text: String, _ size: CGFloat = Size.body, _ color: NSColor = Palette.n11, width: CGFloat, align: NSTextAlignment = .natural
) -> Paragraph {
    let l = Paragraph(wrappingLabelWithString: "")
    l.font = .systemFont(ofSize: size)
    l.textColor = color
    l.alignment = align
    l.isSelectable = false
    l.preferredMaxLayoutWidth = width
    l.translatesAutoresizingMaskIntoConstraints = false
    l.widthAnchor.constraint(lessThanOrEqualToConstant: width).isActive = true
    l.words = text
    return l
}

func stack(_ axis: NSUserInterfaceLayoutOrientation, _ gap: CGFloat, _ views: [NSView]) -> NSStackView {
    let s = NSStackView(views: views)
    s.orientation = axis
    s.spacing = gap
    s.alignment = axis == .vertical ? .leading : .centerY
    s.translatesAutoresizingMaskIntoConstraints = false
    return s
}

extension NSView {
    func pin(width: CGFloat? = nil, height: CGFloat? = nil) {
        translatesAutoresizingMaskIntoConstraints = false
        if let width { widthAnchor.constraint(equalToConstant: width).isActive = true }
        if let height { heightAnchor.constraint(equalToConstant: height).isActive = true }
    }

    func add(_ v: NSView, _ constraints: (NSView) -> [NSLayoutConstraint]) {
        v.translatesAutoresizingMaskIntoConstraints = false
        addSubview(v)
        NSLayoutConstraint.activate(constraints(v))
    }

    func fill(with v: NSView, _ inset: CGFloat = 0) {
        add(v) {
            [
                $0.topAnchor.constraint(equalTo: topAnchor, constant: inset),
                $0.leadingAnchor.constraint(equalTo: leadingAnchor, constant: inset),
                $0.trailingAnchor.constraint(equalTo: trailingAnchor, constant: -inset),
                $0.bottomAnchor.constraint(equalTo: bottomAnchor, constant: -inset),
            ]
        }
    }

    func center(_ v: NSView) {
        add(v) { [$0.centerXAnchor.constraint(equalTo: centerXAnchor), $0.centerYAnchor.constraint(equalTo: centerYAnchor)] }
    }
}

/// A filled, stroked, rounded box whose colours follow the theme.
class Box: NSView {
    var fill: NSColor? { didSet { needsDisplay = true } }
    var stroke: NSColor? { didSet { needsDisplay = true } }
    var strokeWidth: CGFloat = 1 { didSet { needsDisplay = true } }
    var radius: CGFloat { didSet { needsDisplay = true } }
    var raised = false { didSet { needsDisplay = true } }

    init(fill: NSColor? = nil, stroke: NSColor? = nil, radius: CGFloat = 0) {
        self.fill = fill
        self.stroke = stroke
        self.radius = radius
        super.init(frame: .zero)
        wantsLayer = true
        translatesAutoresizingMaskIntoConstraints = false
    }

    @available(*, unavailable) required init?(coder: NSCoder) { fatalError() }

    override var wantsUpdateLayer: Bool { true }

    override func updateLayer() {
        guard let layer else { return }
        layer.backgroundColor = fill?.cgColor
        layer.borderColor = stroke?.cgColor
        layer.borderWidth = stroke == nil ? 0 : strokeWidth
        layer.cornerRadius = radius
        layer.masksToBounds = false
        layer.shadowColor = Palette.shadowC.withAlphaComponent(1).cgColor
        layer.shadowOpacity = raised ? 0.24 : 0
        layer.shadowRadius = 16
        layer.shadowOffset = CGSize(width: 0, height: -6)
    }
}

/// One line that fades at the edge instead of ending in an ellipsis; the whole text is its tooltip.
final class FadeLabel: NSView {
    let text: NSTextField
    private let fade = CAGradientLayer()

    init(_ size: CGFloat, _ weight: NSFont.Weight = .regular, _ color: NSColor = Palette.winText) {
        text = label("", size, weight, color)
        super.init(frame: .zero)
        wantsLayer = true
        translatesAutoresizingMaskIntoConstraints = false
        text.lineBreakMode = .byClipping
        text.setContentCompressionResistancePriority(.defaultLow, for: .horizontal)
        fill(with: text)
        fade.startPoint = CGPoint(x: 0, y: 0.5)
        fade.endPoint = CGPoint(x: 1, y: 0.5)
        fade.colors = [NSColor.black.cgColor, NSColor.black.cgColor, NSColor.clear.cgColor]
    }

    @available(*, unavailable) required init?(coder: NSCoder) { fatalError() }

    var string: String {
        get { text.stringValue }
        set {
            guard text.stringValue != newValue else { return }
            text.stringValue = newValue
            toolTip = newValue
            needsLayout = true
        }
    }

    override func layout() {
        super.layout()
        let wide = text.intrinsicContentSize.width > bounds.width + 1
        CATransaction.begin()
        CATransaction.setDisableActions(true)
        fade.frame = bounds
        fade.locations = [0, NSNumber(value: max(0, 1 - 32 / max(bounds.width, 33))), 1]
        layer?.mask = wide ? fade : nil
        CATransaction.commit()
    }
}

/// The design's button: a solid fill, an icon and a word.
final class Button: NSButton {
    enum Look { case ink, you, plain }

    private let look: Look
    private let big: Bool
    private var hovering = false { didSet { needsDisplay = true } }
    var act: () -> Void = {}

    init(_ title: String, icon: String?, look: Look, big: Bool = false, id: String) {
        self.look = look
        self.big = big
        super.init(frame: .zero)
        isBordered = false
        wantsLayer = true
        layer?.cornerRadius = 8
        setButtonType(.momentaryChange)
        translatesAutoresizingMaskIntoConstraints = false
        if let icon {
            // The gap to the word is part of the picture: AppKit sets the two edge to edge.
            let gap: CGFloat = title.isEmpty ? 0 : 8
            let drawn = NSImage(size: NSSize(width: 18 + gap, height: 18), flipped: false) { _ in
                NSImage.icon(icon).draw(in: NSRect(x: 0, y: 0, width: 18, height: 18))
                return true
            }
            drawn.isTemplate = true
            image = drawn
            imagePosition = title.isEmpty ? .imageOnly : .imageLeading
            imageHugsTitle = true
        }
        contentTintColor = ink
        rename(title)
        target = self
        action = #selector(fire)
        setAccessibilityIdentifier(id)
    }

    @available(*, unavailable) required init?(coder: NSCoder) { fatalError() }

    private var ink: NSColor {
        switch look {
        case .ink: Palette.n1
        case .you: Palette.youOn
        case .plain: Palette.winMuted
        }
    }

    func rename(_ title: String) {
        attributedTitle = NSAttributedString(
            string: title, attributes: [.font: NSFont.systemFont(ofSize: Size.body, weight: .semibold), .foregroundColor: ink])
        invalidateIntrinsicContentSize()
    }

    @objc private func fire() { act() }

    override var isEnabled: Bool { didSet { alphaValue = isEnabled ? 1 : 0.5 } }

    override var intrinsicContentSize: NSSize {
        guard !attributedTitle.string.isEmpty else { return NSSize(width: 32, height: 32) }
        let text = ceil(attributedTitle.size().width)
        return NSSize(width: text + (image == nil ? 0 : 26) + (big ? 40 : 32), height: big ? 40 : 36)
    }

    override var wantsUpdateLayer: Bool { true }

    override func updateLayer() {
        let base: NSColor? =
            switch look {
            case .ink: Palette.n12
            case .you: Palette.you9
            case .plain: hovering ? Palette.winHover : nil
            }
        let pressed = isHighlighted || (hovering && look != .plain)
        layer?.backgroundColor = (pressed ? base?.withAlphaComponent(0.88) : base)?.cgColor
    }

    override func drawFocusRingMask() { NSBezierPath(roundedRect: bounds, xRadius: 8, yRadius: 8).fill() }
    override var focusRingMaskBounds: NSRect { bounds }

    override func updateTrackingAreas() {
        super.updateTrackingAreas()
        trackingAreas.forEach(removeTrackingArea)
        addTrackingArea(NSTrackingArea(rect: .zero, options: [.mouseEnteredAndExited, .activeInKeyWindow, .inVisibleRect], owner: self))
    }

    override func mouseEntered(with event: NSEvent) { hovering = true }
    override func mouseExited(with event: NSEvent) { hovering = false }
    override var mouseDownCanMoveWindow: Bool { false }
}

/// An icon and a short text in a coloured pill.
final class Chip: Box {
    private let picture: NSImageView
    private let words: NSTextField

    init(icon: String, id: String) {
        picture = iconView(icon, 16, Palette.winText)
        words = label("", Size.small, .medium)
        super.init(radius: 12)
        words.setAccessibilityIdentifier(id)
        let row = stack(.horizontal, 4, [picture, words])
        add(row) {
            [
                $0.leadingAnchor.constraint(equalTo: leadingAnchor, constant: 8),
                $0.trailingAnchor.constraint(equalTo: trailingAnchor, constant: -8),
                $0.centerYAnchor.constraint(equalTo: centerYAnchor),
            ]
        }
        setContentCompressionResistancePriority(.required, for: .horizontal)
        setContentHuggingPriority(.required, for: .horizontal)
    }

    func show(_ text: String, icon: String, ink: NSColor, fill: NSColor) {
        words.stringValue = text
        words.textColor = ink
        picture.image = .icon(icon)
        picture.contentTintColor = ink
        self.fill = fill
    }
}
