import Foundation

/// What the window shows: the hub sign-in, the open tabs and the chosen one. Views read it and call it; they keep no copy.
@MainActor
final class Store {
    enum Phase: Equatable {
        case signedOut
        case connecting
        case online
        /// Since when the hub is out of reach, and the last try.
        case offline(since: Date, last: Date)
    }

    private(set) var phase = Phase.signedOut
    private(set) var tabs: [HubSession] = []
    private(set) var selected: String? {
        didSet {
            guard selected != oldValue else { return }
            attended = nil
            heard = nil
        }
    }
    /// The tab whose page gets the keys and the mouse: the one the person took over here or clicked into. Another tab in
    /// the window ends it, whoever changed the tab, so nothing meant for one page reaches the next.
    private(set) var attended: String?
    /// Where the live link says the shown page is. It is newer than the list.
    private var heard: Address?
    /// Counts take-overs and hand-backs, so a list that was asked for before one is not believed after it.
    private var turns = 0
    /// Shown on the sign-in page.
    private(set) var problem: String?
    private(set) var address = ""
    private(set) var hub: Hub?
    /// A take-over or hand-back is on its way.
    private(set) var changing = false
    var changed: () -> Void = {}

    private let keychain: Keychain
    private var poll: Task<Void, Never>?

    init(keychain: Keychain = Keychain()) { self.keychain = keychain }

    var hubName: String { hub?.name() ?? "" }
    var tab: HubSession? { tabs.first { $0.id == selected } }
    var takesInput: Bool { tab?.yours == true && attended == selected && !isOffline }
    var agents: Int { tabs.filter { !$0.yours && $0.state == .agent }.count }
    var isOffline: Bool { if case .offline = phase { true } else { false } }

    func start() {
        do {
            guard let saved = try keychain.load() else { return changed() }
            address = saved.address
            hub = try Hub(address: saved.address, token: saved.token)
            phase = .connecting
            follow()
        } catch {
            problem = Self.words(error)
        }
        changed()
    }

    func signIn(address: String, token: String) async {
        problem = nil
        phase = .connecting
        changed()
        do {
            let new = try Hub(address: address, token: token.trimmingCharacters(in: .whitespacesAndNewlines))
            try await new.signIn()
            try keychain.save(SignIn(address: new.address(), token: token.trimmingCharacters(in: .whitespacesAndNewlines)))
            hub = new
            self.address = new.address()
            follow()
        } catch {
            phase = .signedOut
            problem = Self.words(error)
        }
        changed()
    }

    func signOut() {
        do { try keychain.forget() } catch { problem = Self.words(error) }
        leave()
        changed()
    }

    func stop() { poll?.cancel() }

    func select(_ id: String) {
        guard selected != id, tabs.contains(where: { $0.id == id }) else { return }
        selected = id
        changed()
    }

    func select(at index: Int) {
        if tabs.indices.contains(index) { select(tabs[index].id) }
    }

    func step(_ by: Int) {
        guard let i = tabs.firstIndex(where: { $0.id == selected }) else { return }
        select(tabs[(i + by + tabs.count) % tabs.count].id)
    }

    /// The person clicked into the page.
    func attend() {
        guard tab?.yours == true, !isOffline, attended != selected else { return }
        attended = selected
        changed()
    }

    /// Nil when the live link is gone and only the list knows.
    func hear(_ address: Address?, from id: String) {
        guard id == selected, heard != address else { return }
        heard = address
        place()
        changed()
    }

    private func place() {
        if let heard, let i = tabs.firstIndex(where: { $0.id == selected }) { tabs[i].address = heard }
    }

    func take(_ list: [HubSession]) {
        tabs = list
        if tab == nil { selected = list.first?.id }
        if tab?.yours != true { attended = nil }
        place()
        phase = .online
    }

    func refresh() async {
        guard let asked = hub else { return }
        let turn = turns
        do {
            let list = try await asked.sessions()
            guard hub === asked, turn == turns else { return }
            take(list)
        } catch {
            guard hub === asked, !Task.isCancelled else { return }
            if Self.endsSignIn(error) {
                leave()
                problem = Self.words(error)
            } else if case .offline(let since, _) = phase {
                phase = .offline(since: since, last: .now)
            } else {
                phase = .offline(since: .now, last: .now)
            }
        }
        changed()
    }

    /// Returns what went wrong, for the bar under the page.
    func drive(_ mine: Bool) async -> String? {
        guard let hub, let id = selected, !changing else { return nil }
        changing = true
        turns += 1
        changed()
        defer {
            changing = false
            turns += 1
            changed()
        }
        do {
            let now = mine ? try await hub.takeOver(id: id) : try await hub.handBack(id: id)
            if let i = tabs.firstIndex(where: { $0.id == id }) { tabs[i] = now }
            if selected == id { attended = mine && now.yours ? id : nil }
            place()
            return nil
        } catch {
            return Self.words(error)
        }
    }

    private func leave() {
        poll?.cancel()
        hub = nil
        tabs = []
        selected = nil
        phase = .signedOut
    }

    private func follow() {
        poll?.cancel()
        poll = Task { [weak self] in
            while !Task.isCancelled {
                await self?.refresh()
                try? await Task.sleep(for: .seconds(self?.isOffline == true ? 5 : 2))
            }
        }
    }
}
