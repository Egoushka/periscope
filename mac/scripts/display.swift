// Sets the main screen to WIDTH x HEIGHT points for this login, so a CI runner shows the whole window.
// Usage: swift display.swift WIDTH HEIGHT
import CoreGraphics
import Foundation

let want = CommandLine.arguments.dropFirst().compactMap { Int($0) }
let screen = CGMainDisplayID()
let modes = CGDisplayCopyAllDisplayModes(screen, nil) as? [CGDisplayMode] ?? []
print("offered:", Set(modes.map { "\($0.width)x\($0.height)" }).sorted())
guard want.count == 2, let mode = modes.first(where: { $0.width == want[0] && $0.height == want[1] }) else { exit(1) }
var change: CGDisplayConfigRef?
CGBeginDisplayConfiguration(&change)
CGConfigureDisplayWithDisplayMode(change, screen, mode, nil)
exit(CGCompleteDisplayConfiguration(change, .forSession) == .success ? 0 : 1)
