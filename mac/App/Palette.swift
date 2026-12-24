import AppKit

/// The approved tokens (branch design/mac-app, docs/design/mac/tokens.css), light then dark: OKLCH lightness, chroma, hue, alpha.
/// Roles: violet when an agent drives, teal only when the person does, amber when an agent asks.
enum Palette {
    static let n1 = color((0.995, 0.002, 260, 1), (0.165, 0.005, 260, 1))
    static let n2 = color((0.98, 0.003, 260, 1), (0.19, 0.005, 260, 1))
    static let n3 = color((0.955, 0.003, 260, 1), (0.225, 0.005, 260, 1))
    static let n4 = color((0.93, 0.004, 260, 1), (0.255, 0.005, 260, 1))
    static let n5 = color((0.905, 0.004, 260, 1), (0.285, 0.005, 260, 1))
    static let n6 = color((0.875, 0.004, 260, 1), (0.32, 0.005, 260, 1))
    static let n7 = color((0.83, 0.005, 260, 1), (0.38, 0.005, 260, 1))
    static let n8 = color((0.74, 0.005, 260, 1), (0.47, 0.005, 260, 1))
    static let n10 = color((0.55, 0.005, 260, 1), (0.66, 0.005, 260, 1))
    static let n11 = color((0.46, 0.005, 260, 1), (0.79, 0.005, 260, 1))
    static let n12 = color((0.21, 0.005, 260, 1), (0.955, 0.004, 260, 1))
    static let you3 = color((0.95, 0.03, 190, 1), (0.25, 0.04, 190, 1))
    static let you6 = color((0.82, 0.07, 190, 1), (0.42, 0.07, 190, 1))
    static let you8 = color((0.64, 0.11, 188, 1), (0.64, 0.11, 188, 1))
    static let you9 = color((0.72, 0.12, 185, 1), (0.78, 0.12, 185, 1))
    static let youOn = color((0.2, 0.01, 190, 1), (0.2, 0.01, 190, 1))
    static let you11 = color((0.45, 0.09, 190, 1), (0.82, 0.1, 185, 1))
    static let agent3 = color((0.955, 0.025, 295, 1), (0.25, 0.05, 295, 1))
    static let agent6 = color((0.82, 0.07, 295, 1), (0.45, 0.1, 295, 1))
    static let agent8 = color((0.62, 0.15, 295, 1), (0.6, 0.15, 295, 1))
    static let agent9 = color((0.55, 0.18, 295, 1), (0.7, 0.15, 295, 1))
    static let agentOn = color((0.99, 0.005, 295, 1), (0.18, 0.02, 295, 1))
    static let agent11 = color((0.47, 0.16, 295, 1), (0.8, 0.1, 295, 1))
    static let ask3 = color((0.96, 0.04, 85, 1), (0.27, 0.05, 75, 1))
    static let ask6 = color((0.85, 0.09, 80, 1), (0.48, 0.09, 75, 1))
    static let ask9 = color((0.8, 0.15, 80, 1), (0.82, 0.14, 80, 1))
    static let askOn = color((0.2, 0.01, 80, 1), (0.2, 0.01, 80, 1))
    static let ask11 = color((0.5, 0.11, 65, 1), (0.85, 0.12, 80, 1))
    static let bad3 = color((0.955, 0.025, 25, 1), (0.26, 0.05, 25, 1))
    static let bad6 = color((0.83, 0.08, 25, 1), (0.45, 0.11, 25, 1))
    static let bad11 = color((0.5, 0.17, 25, 1), (0.8, 0.1, 25, 1))
    static let shadowC = color((0.3, 0.02, 260, 0.14), (0.02, 0.01, 260, 0.55))
    static let win = color((0.935, 0.018, 250, 1), (0.215, 0.018, 250, 1))
    static let winHover = color((0.905, 0.018, 250, 1), (0.255, 0.018, 250, 1))
    static let winWell = color((0.965, 0.0108, 250, 1), (0.255, 0.018, 250, 1))
    static let winSel = color((0.995, 0.004, 250, 1), (0.305, 0.018, 250, 1))
    static let winLine = color((0.86, 0.018, 250, 1), (0.315, 0.018, 250, 1))
    static let winText = color((0.21, 0.005, 260, 1), (0.955, 0.004, 260, 1))
    static let winMuted = color((0.45, 0.03, 250, 1), (0.76, 0.02, 250, 1))
    static let winRing = color((0.56, 0.12, 250, 1), (0.72, 0.11, 250, 1))

    /// Site marks have no icon from the hub yet, so a host always gets the same one of the design's site colours.
    static let sites: [NSColor] = [
        (0.480, 0.080, 55), (0.560, 0.150, 240), (0.620, 0.150, 160), (0.560, 0.120, 40), (0.600, 0.180, 255), (0.450, 0.120, 20),
    ].map { color(($0.0, $0.1, $0.2, 1), ($0.0, $0.1, $0.2, 1)) }

    typealias OKLCH = (Double, Double, Double, Double)

    static func color(_ light: OKLCH, _ dark: OKLCH) -> NSColor {
        let (l, d) = (srgb(light), srgb(dark))
        return NSColor(name: nil) { $0.bestMatch(from: [.aqua, .darkAqua]) == .darkAqua ? d : l }
    }

    static func srgb(_ c: OKLCH) -> NSColor {
        let (a, b) = (c.1 * cos(c.2 * .pi / 180), c.1 * sin(c.2 * .pi / 180))
        let l = pow(c.0 + 0.3963377774 * a + 0.2158037573 * b, 3)
        let m = pow(c.0 - 0.1055613458 * a - 0.0638541728 * b, 3)
        let s = pow(c.0 - 0.0894841775 * a - 1.2914855480 * b, 3)
        func gamma(_ x: Double) -> CGFloat {
            let v = min(max(x, 0), 1)
            return v <= 0.0031308 ? 12.92 * v : 1.055 * pow(v, 1 / 2.4) - 0.055
        }
        return NSColor(
            srgbRed: gamma(4.0767416621 * l - 3.3077115913 * m + 0.2309699292 * s),
            green: gamma(-1.2684380046 * l + 2.6097574011 * m - 0.3413193965 * s),
            blue: gamma(-0.0041960863 * l - 0.7034186147 * m + 1.7076147010 * s),
            alpha: c.3)
    }
}
