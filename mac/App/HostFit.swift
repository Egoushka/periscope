/// Cuts a host name to the room there is. Only the front is cut, a letter at a time: whoever owns the page also chooses
/// what stands in front of its domain.
enum HostFit {
    /// Nil when even the registrable domain does not fit.
    static func text(_ address: Address, fits: (String) -> Bool) -> String? {
        let whole = address.sub + address.site
        if fits(whole) { return whole }
        guard !address.sub.isEmpty else { return nil }
        var front = Substring(address.sub)
        while !front.isEmpty {
            front.removeFirst()
            let cut = "…" + front + address.site
            if fits(cut) { return cut }
        }
        return nil
    }
}

extension HubSession {
    var host: String { address.sub + address.site }
}
