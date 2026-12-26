//! Which single addresses and names are refused, and the owner's exemption list. No DNS, no dependencies.
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

fn v4_forbidden(a: Ipv4Addr) -> bool {
    let [o0, o1, o2, _] = a.octets();
    a.is_unspecified()
        || a.is_loopback()
        || a.is_private()
        || a.is_link_local()
        || a.is_multicast()
        || a.is_broadcast()
        || a.is_documentation()
        || o0 == 0
        || o0 >= 240
        || (o0 == 100 && (o1 & 0xc0) == 64)
        || (o0 == 192 && o1 == 0 && o2 == 0)
        || (o0 == 198 && (o1 & 0xfe) == 18)
}

/// True when connecting to this address is refused. IPv6 forms that embed an IPv4 address are
/// judged by the address inside.
pub fn ip_forbidden(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(a) => v4_forbidden(a),
        IpAddr::V6(a) => v6_forbidden(a),
    }
}

fn v6_forbidden(a: Ipv6Addr) -> bool {
    let s = a.segments();
    let embedded = |hi: u16, lo: u16| Ipv4Addr::new((hi >> 8) as u8, hi as u8, (lo >> 8) as u8, lo as u8);
    if let Some(v4) = a.to_ipv4_mapped() {
        return v4_forbidden(v4);
    }
    if s[..6] == [0; 6] {
        return v4_forbidden(embedded(s[6], s[7]));
    }
    if s[0] == 0x64 && s[1] == 0xff9b && s[2..6] == [0; 4] {
        return v4_forbidden(embedded(s[6], s[7]));
    }
    if s[0] == 0x2002 {
        return v4_forbidden(embedded(s[1], s[2]));
    }
    a.is_unspecified()
        || a.is_loopback()
        || a.is_multicast()
        || (s[0] & 0xfe00) == 0xfc00
        || (s[0] & 0xffc0) == 0xfe80
        || (s[0] & 0xffc0) == 0xfec0
        || (s[0] == 0x2001 && s[1] == 0x0db8)
        // Local-use NAT64 (RFC 8215) and Teredo: the network's own translator or relay picks the IPv4 address reached.
        || s[..3] == [0x64, 0xff9b, 1]
        || (s[0] == 0x2001 && s[1] == 0)
}

/// Names that never leave this host's trust zone: single labels (sibling service names), the reserved
/// local suffixes, names every resolver sends to loopback, and names whose last label is a number, which
/// are malformed addresses (a well-formed one is an address: see [`parse_ip_literal`]).
pub fn name_forbidden(host: &str) -> bool {
    let h = host.trim_end_matches('.').to_ascii_lowercase();
    h.is_empty()
        || !h.contains('.')
        || h == "localhost.localdomain"
        || [".localhost", ".internal", ".local"].iter().any(|s| h.ends_with(s))
        || h.rsplit('.').next().is_some_and(is_number)
}

fn is_number(label: &str) -> bool {
    let hex = label.strip_prefix("0x").is_some_and(|x| x.bytes().all(|b| b.is_ascii_hexdigit()));
    hex || (!label.is_empty() && label.bytes().all(|b| b.is_ascii_digit()))
}

/// An IP literal in any notation a resolver accepts: dotted, IPv6, or the inet_aton forms
/// (decimal, hex, octal, fewer than four parts).
pub fn parse_ip_literal(host: &str) -> Option<IpAddr> {
    let bare = host.strip_prefix('[').and_then(|h| h.strip_suffix(']')).unwrap_or(host);
    if let Ok(ip) = bare.parse::<IpAddr>() {
        return Some(ip);
    }
    let parts: Vec<&str> = bare.split('.').collect();
    if parts.is_empty() || parts.len() > 4 {
        return None;
    }
    let mut nums = Vec::new();
    for p in &parts {
        let n = if let Some(h) = p.strip_prefix("0x").or_else(|| p.strip_prefix("0X")) {
            u64::from_str_radix(h, 16).ok()?
        } else if p.len() > 1 && p.starts_with('0') {
            u64::from_str_radix(&p[1..], 8).ok()?
        } else if !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()) {
            p.parse().ok()?
        } else {
            return None;
        };
        nums.push(n);
    }
    let (last, head) = nums.split_last()?;
    if head.iter().any(|&n| n > 255) || *last >= 1u64 << (8 * (4 - head.len())) {
        return None;
    }
    let mut v = *last;
    for (i, n) in head.iter().enumerate() {
        v |= n << (8 * (3 - i));
    }
    Some(IpAddr::V4(Ipv4Addr::from(v as u32)))
}

/// Hosts the owner exempted, as `host`, `host:port`, `[v6]`, `[v6]:port` or a bare IPv6 address (which has no
/// port: its colons are part of the address). An entry matches exactly: a listed port exempts that port only,
/// and an entry that cannot be read exempts nothing. Brackets hold only an IPv6 address, and a port is digits only.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Exemptions(Vec<Exempt>);

#[derive(Debug, Clone, PartialEq, Eq)]
struct Exempt {
    host: String,
    port: Option<u16>,
}

impl Exemptions {
    /// A comma list; empty items are skipped.
    pub fn parse(list: &str) -> Self {
        Exemptions(list.split(',').map(str::trim).filter(|e| !e.is_empty()).filter_map(parse_exempt).collect())
    }

    /// The start-up warning for the entries of `list` (the value of the env variable `var`) that exempt nothing.
    pub fn unread_warning(var: &str, list: &str) -> Option<String> {
        unread_warning(var, list, |e| parse_exempt(e).is_some())
    }

    pub fn extend(&mut self, other: Exemptions) {
        self.0.extend(other.0);
    }

    /// `host` without brackets or a trailing dot, in lower case.
    pub fn allows(&self, host: &str, port: Option<u16>) -> bool {
        let v6 = host.parse::<Ipv6Addr>().ok();
        self.0.iter().any(|e| {
            let same = e.host == host || v6.is_some_and(|a| e.host.parse::<Ipv6Addr>().is_ok_and(|b| a == b));
            same && (e.port.is_none() || e.port == port)
        })
    }
}

/// One line that points at every entry `read` turns down by its position. Never the text: an entry pasted as a whole
/// URL can hold a password or a token, and a comma inside one splits it, so no part of it is safe to print.
pub(crate) fn unread_warning(var: &str, list: &str, read: impl Fn(&str) -> bool) -> Option<String> {
    let unread: Vec<String> = list
        .split(',')
        .enumerate()
        .filter(|(_, e)| !e.trim().is_empty() && !read(e.trim()))
        .map(|(i, _)| format!("#{}", i + 1))
        .collect();
    (!unread.is_empty()).then(|| {
        format!(
            "{var}: cannot read entry {} (counted by commas), which exempts nothing; write host, host:port, [ipv6] or [ipv6]:port, a non-ASCII name as xn--",
            unread.join(", ")
        )
    })
}

fn parse_exempt(e: &str) -> Option<Exempt> {
    let e = e.to_ascii_lowercase();
    // A mapped address is refused: neither the control plane nor a reader of the list expects `[::ffff:7f00:1]` to
    // open 127.0.0.1.
    let v6 = |h: &str| h.parse::<Ipv6Addr>().is_ok_and(|a| a.to_ipv4_mapped().is_none());
    if let Some(rest) = e.strip_prefix('[') {
        let (h, tail) = rest.split_once(']')?;
        let port = match tail {
            "" => None,
            t => Some(parse_port(t.strip_prefix(':')?)?),
        };
        return v6(h).then(|| Exempt { host: h.to_string(), port });
    }
    if v6(&e) {
        return Some(Exempt { host: e, port: None });
    }
    let (h, port) = match e.split_once(':') {
        Some((h, p)) => (h, Some(parse_port(p)?)),
        None => (e.as_str(), None),
    };
    exempt_name_or_v4(h).then(|| Exempt { host: h.to_string(), port })
}

/// Digits only: `u16::from_str` also takes `+80`.
fn parse_port(p: &str) -> Option<u16> {
    p.bytes().all(|b| b.is_ascii_digit()).then(|| p.parse().ok())?
}

/// A dotted IPv4 address, or a name as a request URL spells it: ASCII labels, no trailing dot, and no number as the
/// last label (`127.1` is an address to a URL parser but would be compared here as a name).
fn exempt_name_or_v4(h: &str) -> bool {
    let label = |l: &str| !l.is_empty() && l.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_');
    h.parse::<Ipv4Addr>().is_ok() || (h.split('.').all(label) && !h.rsplit('.').next().is_some_and(is_number))
}

/// A host as the session lists compare it: lower case, no trailing dot or brackets, and one spelling per address, so
/// that `2130706433` or `[::ffff:7f00:1]` meets an entry for `127.0.0.1`.
pub fn list_name(host: &str) -> String {
    let h = host.trim_end_matches('.').trim_matches(['[', ']']).to_ascii_lowercase();
    match parse_ip_literal(&h) {
        Some(ip) => ip.to_canonical().to_string(),
        None => h,
    }
}

/// Whether a list entry is written the way [`list_name`] writes hosts. Any other spelling (non-ASCII, upper case,
/// `127.1`, two hosts in one entry) would match nothing, and a deny entry that matches nothing is a hole.
pub fn list_entry(e: &str) -> bool {
    let (wild, host) = match e.strip_prefix("*.") {
        Some(h) => (true, h),
        None => (false, e),
    };
    exempt_name_or_v4(host) && !host.bytes().any(|b| b.is_ascii_uppercase()) && !(wild && host.parse::<Ipv4Addr>().is_ok())
}

/// Whether `host` (lower case, no trailing dot) is named by `pattern`: `bank.example`, or `*.bank.example` for its
/// subdomains only.
pub fn host_matches(pattern: &str, host: &str) -> bool {
    match pattern.strip_prefix("*.") {
        Some(suffix) => host
            .strip_suffix(suffix)
            .is_some_and(|sub| sub.len() > 1 && sub.ends_with('.')),
        None => pattern == host,
    }
}

const MAX_HOST_RULES: usize = 1024;

/// One session's site lists as its exit proxy holds them.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct HostLists {
    allow: Vec<String>,
    deny: Vec<String>,
}

impl HostLists {
    /// Lines of `allow HOST` and `deny HOST`. A line that cannot be read refuses the whole text.
    pub fn parse_lines(body: &str) -> Result<HostLists, &'static str> {
        let mut s = HostLists::default();
        for line in body.lines().filter(|l| !l.is_empty()) {
            let (list, host) = match line.split_once(' ') {
                Some(("allow", h)) => (&mut s.allow, h),
                Some(("deny", h)) => (&mut s.deny, h),
                _ => return Err("a rule is `allow HOST` or `deny HOST`"),
            };
            if !list_entry(host) {
                return Err("a rule names a host");
            }
            list.push(host.to_string());
        }
        if s.allow.len() + s.deny.len() > MAX_HOST_RULES {
            return Err("too many rules");
        }
        Ok(s)
    }

    /// Deny wins over allow; with an allow list, a host not on it is refused.
    pub fn permits(&self, host: &str) -> bool {
        let host = &list_name(host);
        let on = |l: &[String]| l.iter().any(|p| host_matches(p, host));
        !on(&self.deny) && (self.allow.is_empty() || on(&self.allow))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_rule_that_could_match_nothing_refuses_the_lists() {
        for h in ["bücher.example", "Bank.test", "127.1", "*.8.8.8.8", "a.test,b.test", "a..test", "a.test.", "[::1]", "*", ""] {
            assert!(HostLists::parse_lines(&format!("deny {h}\n")).is_err(), "{h}");
        }
        assert!(HostLists::parse_lines("deny xn--bcher-kva.example\ndeny *.a_b.test\ndeny 8.8.8.8\n").is_ok());
    }

    // Before this crate existed the control plane and the exit proxy each had a copy of these rules. The comment on
    // a row says which side let it through; rows without one were already refused, or already passed, on both.
    #[test]
    fn every_address_class() {
        for (class, a, refused) in [
            ("unspecified", "0.0.0.0", true),
            ("this network", "0.1.2.3", true),
            ("loopback", "127.0.0.1", true),
            ("private 10/8", "10.0.0.1", true),
            ("private 172.16/12", "172.31.255.254", true),
            ("private 192.168/16", "192.168.1.1", true),
            ("link local and metadata", "169.254.169.254", true),
            ("carrier NAT", "100.101.102.101", true),
            ("protocol assignments", "192.0.0.1", true),
            ("documentation", "203.0.113.9", true),
            ("benchmarking", "198.19.0.1", true),
            ("multicast", "224.0.0.1", true),
            ("reserved", "240.0.0.1", true),
            ("broadcast", "255.255.255.255", true),
            ("v6 unspecified", "::", true),
            ("v6 loopback", "::1", true),
            ("v6 multicast", "ff02::1", true),
            ("v6 unique local", "fd12::1", true),
            ("v6 link local", "fe80::1", true),
            ("v6 site local", "fec0::1", true),
            ("v6 documentation", "2001:db8::1", true),
            ("v4-mapped private", "::ffff:10.0.0.1", true),
            ("v4-compatible private", "::127.0.0.1", true),
            ("NAT64 of a private address", "64:ff9b::a9fe:a9fe", true),
            ("6to4 of a private address", "2002:a00:1::", true), // control plane
            ("6to4 of loopback", "2002:7f00:1::1", true),        // control plane
            ("local-use NAT64 of metadata", "64:ff9b:1::a9fe:a9fe", true), // both
            ("local-use NAT64, last address", "64:ff9b:1:ffff:ffff:ffff:ffff:ffff", true), // both
            ("Teredo", "2001::1", true),                                  // both
            ("Teredo, last address", "2001:0:ffff:ffff:ffff:ffff:ffff:ffff", true), // both
            ("next to local-use NAT64", "64:ff9b:2::1", false),
            ("next to Teredo", "2001:1::1", false),
            ("public v4", "1.1.1.1", false),
            ("next to carrier NAT", "100.128.0.1", false),
            ("public v6", "2606:4700:4700::1111", false),
            ("v4-mapped public", "::ffff:1.1.1.1", false),
            ("NAT64 of a public address", "64:ff9b::101:101", false),
            ("6to4 of a public address", "2002:101:101::1", false),
        ] {
            assert_eq!(ip_forbidden(a.parse().unwrap()), refused, "{class}: {a}");
        }
    }

    #[test]
    fn every_name_rule() {
        for (n, refused) in [
            ("", true),
            ("localhost", true),
            ("LocalHost.", true),
            ("a.localhost", true),
            ("ip6-localhost", true),
            ("ip6-loopback", true),
            ("chromium", true),
            ("localhost.localdomain", true), // exit proxy
            ("intranet", true),              // control plane
            ("nas.local", true),             // control plane
            ("metadata.google.internal", true), // control plane
            ("host.docker.internal.", true), // control plane
            ("08.8.8.8", true),              // exit proxy: sent to DNS as a name
            ("256.1.1.1", true),             // exit proxy: the same
            ("a.0x7f", true),                // exit proxy: the same
            ("example.com", false),
            ("local.example", false),
            ("internal.example.com", false),
            ("notlocalhost.example", false),
            ("1.example.com", false),
        ] {
            assert_eq!(name_forbidden(n), refused, "{n:?}");
        }
    }

    #[test]
    fn an_exemption_covers_its_own_port_and_a_broken_entry_covers_nothing() {
        let x = |list: &str, host: &str, port| Exemptions::parse(list).allows(host, Some(port));
        assert!(x("a.test", "a.test", 1) && x("b.test, a.test:80", "a.test", 80));
        assert!(!x("a.test:80", "a.test", 443)); // control plane: port 80 read as "any port"
        assert!(!x("a.test:", "a.test", 1)); // control plane
        assert!(!x("a.test/path", "a.test", 1)); // control plane
        assert!(!x("2130706433", "127.0.0.1", 1)); // control plane
        assert!(!x("[::1]:99999", "::1", 1) && !x("[::1]x", "::1", 1)); // exit proxy
        assert!(!x("*.test", "a.test", 1));
        assert!(!x("", "", 1));
    }

    #[test]
    fn an_entry_in_a_form_nobody_accepted_before_exempts_nothing() {
        for (list, host, port) in [
            ("[127.0.0.1]", "127.0.0.1", 443),
            ("[10.0.0.1]:443", "10.0.0.1", 443),
            ("[localhost]", "localhost", 443),
            ("[chromium]", "chromium", 443),
            ("localhost:+80", "localhost", 80),
            ("127.0.0.1:+80", "127.0.0.1", 80),
            ("[::1]:+80", "::1", 80),
            ("[::ffff:7f00:1]", "::ffff:7f00:1", 443),
            ("[::ffff:7f00:1]", "::ffff:127.0.0.1", 443),
            ("::ffff:127.0.0.1", "::ffff:127.0.0.1", 443),
            ("a.test.", "a.test.", 80),
        ] {
            assert!(!Exemptions::parse(list).allows(host, Some(port)), "{list} exempts {host}:{port}");
        }
    }

    #[test]
    fn a_warning_counts_each_unread_entry_and_shows_none() {
        let w = Exemptions::unread_warning("LIST", "127.1, a.test:80,, b\u{fc}cher.internal, nas.local/, ::1").unwrap();
        assert!(w.starts_with("LIST: cannot read entry #1, #4, #5 (counted"), "{w}");
        for secret in ["http://admin:S3CRET@nas.local", "u:S3C,RET@nas.local", "nas.local/?token=S3CRET", "S3CRET/"] {
            let w = Exemptions::unread_warning("LIST", secret).unwrap();
            assert!(!w.contains("S3C") && !w.contains("RET") && !w.contains("nas.local"), "{w}");
        }
        assert_eq!(Exemptions::unread_warning("LIST", "a.test, [::1]:80, 10.0.0.1, ::1, chromium:9222"), None);
        assert_eq!(Exemptions::unread_warning("LIST", ""), None);
    }

    #[test]
    fn allow_entries_parse_bracketed_and_bare_ipv6() {
        let cases = [
            ("example.test", "example.test", None),
            ("Example.test:8080", "example.test", Some(8080)),
            ("::1", "::1", None),
            ("[::1]", "::1", None),
            ("[::1]:8080", "::1", Some(8080)),
            ("fd00::5", "fd00::5", None),
            ("2001:db8::1", "2001:db8::1", None),
        ];
        for (input, host, port) in cases {
            let e = parse_exempt(input).unwrap();
            assert_eq!((e.host.as_str(), e.port), (host, port), "{input}");
        }
    }
}
