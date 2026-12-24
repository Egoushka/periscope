import AppKit

/// What the frame needs from any tab. `HubTabView` shows a tab that runs on a hub. The tab that runs on this Mac (WebKit,
/// slice B-b) is the second implementation; the window, sidebar and bar do not change for it.
@MainActor
protocol TabContent: NSView {
    /// The person drives: input goes to the page.
    var driving: Bool { get set }
    var status: TabStatus { get }
    var statusChanged: () -> Void { get set }
    /// The person clicked the page while it takes no input.
    var clickedIn: () -> Void { get set }
    /// The page is somewhere else now; nil when the link that said so is gone.
    var moved: (Address?) -> Void { get set }
    func close()
}

struct TabStatus: Equatable {
    var link: Link = .connecting
    var roundTrip: UInt32?
    var inputToFrame: UInt32?
    var framesPerSecond: UInt32 = 0
    var hasPicture = false
    /// One short line for the bar; it goes away on its own.
    var note: String?
}
