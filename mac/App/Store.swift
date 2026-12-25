import Foundation

/// What the window shows: the pairing with the hub, the open tabs and the chosen one. Views read it and call it; they keep no copy.
@MainActor
final class Store {
    enum Phase: Equatable {
        case signedOut
        case connecting
        /// The hub has this Mac's request; a person has not accepted it yet.
        case pairing
        /// The hub accepted this Mac; the person has not yet said the account it joined is theirs.
        case confirming
        case online
        /// Since when the hub is out of reach, and the last try.
        case offline(since: Date, last: Date)
    }

    /// What the person compares with the hub's page while a pairing waits.
    struct Waiting: Equatable {
        let code: String
        let page: URL
    }

    private(set) var phase = Phase.signedOut
    private(set) var waiting: Waiting?
    /// Whose account the hub says this Mac joined, while the person has not confirmed it.
    private(set) var account: String?
    private var accepted: (hub: Hub, signIn: SignIn)?
    private var hubTabs: [HubSession] = []
    /// This Mac's own tabs, and the steps an agent waits for a yes on.
    private(set) var local: [LocalTab] = []
    private(set) var questions: [LocalQuestion] = []
    /// The app's own control plane; nil when it could not start.
    private(set) var control: LocalControl?
    /// The page's own title, for a tab no agent named.
    private var titles: (String) -> String? = { _ in nil }
    /// The titles last drawn: a page names itself after the list has its address.
    private var named: [String] = []
    private var localPoll: Task<Void, Never>?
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

    /// What was tried when the hub was last out of reach.
    private(set) var tried = ""
    private let keychain: Keychain
    private let routes: any SystemRoutes
    private let open: (URL) -> Void
    private var poll: Task<Void, Never>?
    private var pairing: Task<Void, Never>?
    /// The hub that has said this Mac's sign-in is a device's. Nothing is listed from one that has not.
    private var verified: Hub?

    init(keychain: Keychain = Keychain(), routes: any SystemRoutes = MacRoutes(), open: @escaping (URL) -> Void = { Settings.open($0) }) {
        self.keychain = keychain
        self.routes = routes
        self.open = open
    }

    var hubName: String { hub?.name() ?? "" }
    /// The hub's tabs, then this Mac's own.
    var tabs: [HubSession] { hubTabs + local.map(shown) }
    var tab: HubSession? { tabs.first { $0.id == selected } }
    func local(_ id: String?) -> LocalTab? { local.first { $0.tab.id == id } }
    /// A tab of this Mac's needs no click to attend it: its view takes keys only once it is clicked.
    var takesInput: Bool { tab?.yours == true && (local(selected) != nil || (attended == selected && !isOffline)) }
    var agents: Int { tabs.filter { !$0.yours && $0.state == .agent }.count }
    var isOffline: Bool { if case .offline = phase { true } else { false } }

    func start() {
        do {
            guard let saved = try keychain.load() else { return changed() }
            address = saved.address
            let key: MacKey
            do { key = try MacKey(saved.key) } catch {
                problem = "This Mac's key can't be read. Pair this Mac again."
                return changed()
            }
            follow(try Hub(address: saved.address, device: saved.device, key: key, routes: routes))
        } catch {
            problem = Self.words(error)
        }
        changed()
    }

    /// Asks the hub to pair this Mac with a new key, then waits for a person to accept the code on the hub's page.
    @discardableResult
    func pair(address: String) -> Task<Void, Never> {
        pairing?.cancel()
        dropPairing()
        problem = nil
        self.address = address
        phase = .connecting
        changed()
        let task = Task { [weak self] in
            guard let self else { return }
            await self.ask(address)
        }
        pairing = task
        return task
    }

    func cancelPairing() {
        guard hub == nil else { return }
        pairing?.cancel()
        pairing = nil
        dropPairing()
        phase = .signedOut
        changed()
    }

    private func dropPairing() {
        waiting = nil
        account = nil
        accepted = nil
    }

    /// Anyone signed in to the hub can accept a code, so nothing is saved or listed until the person says the account
    /// is theirs.
    func confirmAccount() {
        guard let accepted else { return }
        do { try keychain.save(accepted.signIn) } catch { return stopPairing(Self.words(error)) }
        dropPairing()
        follow(accepted.hub)
        changed()
    }

    /// Forgets the new key. The hub lists the Mac in that account until it is removed there.
    func refuseAccount() {
        guard let account else { return }
        stopPairing(
            "Nothing was saved on this Mac. Remove it from the Devices list of \(Self.named(account)), then pair again.")
    }

    static func named(_ account: String) -> String { account == "owner" ? "the hub's owner" : account }

    func openPage() {
        if let waiting { open(waiting.page) }
    }

    private func ask(_ address: String) async {
        do {
            let key = try MacKey.make()
            let asked = try await Pairing.start(address: address, name: Settings.deviceName, key: key, routes: routes)
            try Task.checkCancellation()
            guard let page = URL(string: asked.page()) else { return stopPairing("That is not a hub address.") }
            waiting = Waiting(code: asked.code(), page: page)
            phase = .pairing
            changed()
            open(page)
            while true {
                try await Task.sleep(for: .seconds(2))
                let now: Paired
                do { now = try await asked.check() } catch let e as HubError where e.passes { continue }
                try Task.checkCancellation()
                switch now {
                case .waiting: continue
                case .gone: return stopPairing("The code ran out. Pair again for a new one.")
                case .accepted(let device):
                    let new = try Hub(address: address, device: device, key: key, routes: routes)
                    let person = try await Self.person(on: new)
                    try Task.checkCancellation()
                    waiting = nil
                    accepted = (new, SignIn(address: new.address(), device: device, key: key.stored))
                    account = person
                    phase = .confirming
                    return changed()
                }
            }
        } catch {
            // A cancelled or replaced request says nothing.
            if !Task.isCancelled { stopPairing(Self.words(error)) }
        }
    }

    private static func person(on hub: Hub) async throws -> String {
        while true {
            do { return try await hub.signIn() } catch let e as HubError where e.passes {}
            try await Task.sleep(for: .seconds(2))
        }
    }

    private func stopPairing(_ why: String) {
        dropPairing()
        phase = .signedOut
        problem = why
        changed()
    }

    /// Forgets this Mac's key. The hub lists the Mac until it is removed there.
    func signOut() {
        do { try keychain.forget() } catch { problem = Self.words(error) }
        leave()
        changed()
    }

    func stop() {
        poll?.cancel()
        localPoll?.cancel()
    }

    // MARK: This Mac's own tabs

    func attach(_ control: LocalControl, titles: @escaping (String) -> String?) {
        self.control = control
        self.titles = titles
        localPoll = Task { [weak self] in
            while !Task.isCancelled {
                await self?.refreshLocal()
                try? await Task.sleep(for: .seconds(1))
            }
        }
        changed()
    }

    private func shown(_ own: LocalTab) -> HubSession {
        var tab = own.tab
        if tab.purpose.isEmpty { tab.purpose = titles(own.view) ?? tab.host }
        if tab.purpose.isEmpty { tab.purpose = "New tab" }
        return tab
    }

    func refreshLocal() async {
        guard let control else { return }
        let now = await control.tabs()
        let asked = control.questions()
        guard !Task.isCancelled else { return }
        let names = now.map { titles($0.view) ?? "" }
        let changes = now != local || asked != questions || names != named
        local = now
        questions = asked
        named = names
        if tab == nil, selected != nil { selected = tabs.first?.id }
        if changes { changed() }
    }

    /// Returns what went wrong.
    func open(_ address: String) async -> String? {
        guard let control else { return "This Mac's tabs are not available." }
        do {
            let opened = try await control.openTab(url: address)
            await refreshLocal()
            select(opened.tab.id)
            return nil
        } catch { return Self.words(error) }
    }

    func share(_ id: String, _ shared: Bool) async -> String? {
        await act { try await $0.setShared(id: id, shared: shared) }
    }

    func close(_ id: String) async -> String? {
        await act { try await $0.closeTab(id: id) }
    }

    func stopAgents(_ stop: Bool) async -> String? {
        await act { if stop { try await $0.stopAgents() } else { try $0.releaseAgents() } }
    }

    func answer(_ question: String, allow: Bool) async {
        _ = control?.answer(id: question, allow: allow)
        await refreshLocal()
    }

    private func act(_ call: (LocalControl) async throws -> Void) async -> String? {
        guard let control else { return nil }
        do {
            try await call(control)
            await refreshLocal()
            return nil
        } catch {
            await refreshLocal()
            return Self.words(error)
        }
    }

    /// Shows the sign-in page while tabs of this Mac's are open.
    func deselect() {
        guard hub == nil else { return }
        selected = nil
        changed()
    }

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
        if let heard, let i = hubTabs.firstIndex(where: { $0.id == selected }) { hubTabs[i].address = heard }
    }

    func take(_ list: [HubSession]) {
        hubTabs = list
        if tab == nil { selected = tabs.first?.id }
        if tab?.yours != true { attended = nil }
        place()
        phase = .online
    }

    func refresh() async {
        guard let asked = hub else { return }
        let turn = turns
        do {
            if verified !== asked {
                _ = try await asked.signIn()
                verified = asked
            }
            let list = try await asked.sessions()
            guard hub === asked, turn == turns else { return }
            take(list)
        } catch {
            guard hub === asked, !Task.isCancelled else { return }
            if Self.endsSignIn(error) {
                leave()
                problem = Self.words(error)
                return changed()
            }
            tried = (error as? HubError)?.tried ?? ""
            if case .offline(let since, _) = phase {
                phase = .offline(since: since, last: .now)
            } else {
                phase = .offline(since: .now, last: .now)
            }
        }
        changed()
    }

    /// Returns what went wrong, for the bar under the page.
    func drive(_ mine: Bool) async -> String? {
        if let own = local(selected) {
            return await act { if mine { try await $0.takeOver(id: own.tab.id) } else { try await $0.handBack(id: own.tab.id) } }
        }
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
            if let i = hubTabs.firstIndex(where: { $0.id == id }) { hubTabs[i] = now }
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
        verified = nil
        hubTabs = []
        if local(selected) == nil { selected = nil }
        phase = .signedOut
    }

    private func follow(_ new: Hub) {
        hub = new
        address = new.address()
        problem = nil
        phase = .connecting
        poll?.cancel()
        poll = Task { [weak self] in
            while !Task.isCancelled {
                await self?.refresh()
                try? await Task.sleep(for: .seconds(self?.isOffline == true ? 5 : 2))
            }
        }
    }
}
