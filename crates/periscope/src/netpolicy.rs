//! Per-session site restriction: which hosts the browser may reach, decided for every request.
use hickory_resolver::TokioResolver;
use std::net::{IpAddr, Ipv4Addr};
use url::{Host, Url};

/// Exact hosts (`bank.example`) or subdomain patterns (`*.cdn.example`, which does not match `cdn.example` itself).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct NetPolicy {
    allow: Vec<String>,
    deny: Vec<String>,
    /// Set by the manager for every session so page-initiated requests also hit the internal-address rule.
    pub guard: NetGuard,
}

fn clean(list: &[String], what: &str) -> Result<Vec<String>, String> {
    list.iter()
        .map(|raw| {
            let p = raw.trim().to_ascii_lowercase();
            let host = p.strip_prefix("*.").unwrap_or(&p);
            let ok = !host.is_empty()
                && !host.contains(['*', '/', ':', ' ', '?', '#', '@'])
                && !host.starts_with('.')
                && !host.ends_with('.');
            if ok {
                Ok(p)
            } else {
                Err(format!(
                    "{what} entry {raw:?} must be a host like bank.example or *.example"
                ))
            }
        })
        .collect()
}

fn matches(pattern: &str, host: &str) -> bool {
    match pattern.strip_prefix("*.") {
        Some(suffix) => {
            host.len() > suffix.len() + 1
                && host.ends_with(suffix)
                && host.as_bytes()[host.len() - suffix.len() - 1] == b'.'
        }
        None => pattern == host,
    }
}

impl NetPolicy {
    pub fn new(allow: &[String], deny: &[String]) -> Result<Self, String> {
        Ok(NetPolicy {
            allow: clean(allow, "allow")?,
            deny: clean(deny, "deny")?,
            guard: NetGuard::default(),
        })
    }

    pub fn is_empty(&self) -> bool {
        self.allow.is_empty() && self.deny.is_empty()
    }

    /// The lists as the exit proxy reads them: one `allow HOST` or `deny HOST` per line.
    pub fn rule_lines(&self) -> String {
        let line = |verb: &str, l: &[String]| -> String {
            l.iter().map(|h| format!("{verb} {h}\n")).collect()
        };
        line("allow", &self.allow) + &line("deny", &self.deny)
    }

    /// `Err(why)` when the request must be refused. Deny wins over allow; with an allow list, anything not on it is refused.
    /// URLs without a host (about:blank, data:) reach no site, so they pass.
    pub fn check(&self, url: &str) -> Result<(), String> {
        const PAGE_SCHEMES: [&str; 7] = ["http", "https", "ws", "wss", "about", "data", "blob"];
        let scheme = url.split(':').next().unwrap_or("").to_ascii_lowercase();
        if !PAGE_SCHEMES.contains(&scheme.as_str()) {
            return Err("an address that opens another program is not followed".into());
        }
        self.guard.check_request(url)?;
        self.check_lists(url)
    }

    /// Only the session's allow/deny host lists. The network guard is checked separately at the connection
    /// boundary, so a caller using the request kernel cannot satisfy the list while skipping DNS/address checks.
    pub fn check_lists(&self, url: &str) -> Result<(), String> {
        let Some(host) = Url::parse(url).ok().and_then(|u| {
            u.host_str()
                .map(|h| h.trim_end_matches('.').to_ascii_lowercase())
        }) else {
            return Ok(());
        };
        if let Some(p) = self.deny.iter().find(|p| matches(p, &host)) {
            return Err(format!("{host} is denied by {p}"));
        }
        if !self.allow.is_empty() && !self.allow.iter().any(|p| matches(p, &host)) {
            return Err(format!("{host} is not on the allow list"));
        }
        Ok(())
    }
}

/// Names the engines answer to inside the compose network; their debugging ports are unauthenticated.
pub const ENGINE_SERVICE_NAMES: [&str; 4] = ["chromium", "firefox", "moli", "lightpanda"];

const REFUSED_ADDRESS: &str = "a non-public address is not reachable";
const REFUSED_NAME: &str = "an internal name is not reachable";
const REFUSED_UNREADABLE: &str = "the address cannot be read";
const REFUSED_PLAIN_HTTP: &str = "a page without HTTPS is not opened; use the https address";

/// The system DNS configuration behind `hickory-resolver`; cached inside each request client/fetch page.
pub fn system_resolver() -> Result<TokioResolver, String> {
    hickory_resolver::Resolver::builder_tokio()
        .map_err(|e| format!("the system resolver could not be configured: {e}"))?
        .build()
        .map_err(|e| format!("the system resolver could not be configured: {e}"))
}

/// Names that mean this machine on any resolver: the browser resolves them to loopback itself.
fn is_loopback_name(d: &str) -> bool {
    d == "localhost"
        || d.ends_with(".localhost")
        || matches!(
            d,
            "localhost.localdomain" | "ip6-localhost" | "ip6-loopback"
        )
}

/// False for every address that is not a routable public unicast one, including IPv4 forms inside IPv6.
pub fn is_public_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => public_v4(v4),
        IpAddr::V6(v6) => {
            if let Some(v4) = v6.to_ipv4_mapped() {
                return public_v4(v4);
            }
            let s = v6.segments();
            // ::a.b.c.d (compatible) and 64:ff9b::a.b.c.d (NAT64) carry an IPv4 address in the last 32 bits.
            let embedded =
                Ipv4Addr::new((s[6] >> 8) as u8, s[6] as u8, (s[7] >> 8) as u8, s[7] as u8);
            if s[..6] == [0; 6] || s[..6] == [0x64, 0xff9b, 0, 0, 0, 0] {
                return public_v4(embedded) && !v6.is_unspecified() && !v6.is_loopback();
            }
            !(v6.is_unspecified()
                || v6.is_loopback()
                || v6.is_multicast()
                || s[0] & 0xfe00 == 0xfc00 // fc00::/7 unique local
                || s[0] & 0xffc0 == 0xfe80 // fe80::/10 link local
                || s[0] & 0xffc0 == 0xfec0 // fec0::/10 site local (deprecated)
                || (s[0] == 0x2001 && s[1] == 0x0db8)) // documentation
        }
    }
}

fn public_v4(ip: Ipv4Addr) -> bool {
    let o = ip.octets();
    !(ip.is_unspecified()
        || ip.is_loopback()
        || ip.is_private()
        || ip.is_link_local()
        || ip.is_multicast()
        || ip.is_broadcast()
        || ip.is_documentation()
        || o[0] == 0
        || (o[0] == 100 && o[1] & 0xc0 == 64) // 100.64/10 CGNAT
        || (o[0] == 192 && o[1] == 0 && o[2] == 0) // 192.0.0/24 protocol assignments
        || (o[0] == 198 && o[1] & 0xfe == 18) // 198.18/15 benchmarking
        || o[0] >= 240) // reserved
}

/// Refuses requests to non-public addresses and engine services. `exempt` is for local development and tests only.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct NetGuard {
    /// (host, port); no port means any port.
    exempt: Vec<(String, Option<u16>)>,
    /// Extra host names to refuse, e.g. the hosts of the configured engine URLs.
    services: Vec<String>,
    /// Plain `http:` and `ws:` are refused for every host that is not exempt (HTTPS-only, shield A4). Off only
    /// through `PERISCOPE_ALLOW_HTTP=1`, for an install that must reach an http-only public site.
    allow_http: bool,
}

impl NetGuard {
    /// Env `PERISCOPE_ALLOW_PRIVATE_HOSTS`: comma list of host[:port]. `PERISCOPE_ALLOW_HTTP=1` lifts HTTPS-only.
    pub fn from_env() -> Self {
        let mut g = Self::default()
            .with_exempt(&std::env::var("PERISCOPE_ALLOW_PRIVATE_HOSTS").unwrap_or_default());
        g.allow_http = std::env::var("PERISCOPE_ALLOW_HTTP").is_ok_and(|v| v == "1");
        g
    }

    /// True when the URL is a plain-text transport (`http`, `ws`) to a host that is not exempt.
    fn plain_text_refused(&self, u: &Url) -> bool {
        if self.allow_http || !matches!(u.scheme(), "http" | "ws") {
            return false;
        }
        match u.host() {
            Some(h) => !self.exempt_for(
                h.to_string().trim_matches(['[', ']']),
                u.port_or_known_default(),
            ),
            None => false,
        }
    }

    pub fn with_exempt(mut self, list: &str) -> Self {
        for e in list
            .split(',')
            .map(|e| e.trim().to_ascii_lowercase())
            .filter(|e| !e.is_empty())
        {
            // Parsing through Url handles bracketed IPv6 and ports the same way request URLs are parsed.
            if let Ok(u) = Url::parse(&format!("http://{e}")) {
                if let Some(h) = u.host_str() {
                    self.exempt
                        .push((h.trim_matches(['[', ']']).to_string(), u.port()));
                }
            }
        }
        self
    }

    pub fn with_services(mut self, hosts: impl IntoIterator<Item = String>) -> Self {
        self.services
            .extend(hosts.into_iter().map(|h| h.to_ascii_lowercase()));
        self
    }

    fn exempt_for(&self, host: &str, port: Option<u16>) -> bool {
        let host = host.trim_matches(['[', ']']);
        self.exempt
            .iter()
            .any(|(h, p)| h == host && (p.is_none() || *p == port))
    }

    /// True when a resolved name may be used even if it resolves to a private address.
    pub fn exempt_name(&self, host: &str) -> bool {
        let host = host.trim_end_matches('.').to_ascii_lowercase();
        self.exempt.iter().any(|(h, _)| *h == host)
    }

    /// No DNS: refuses non-public IP literals (the URL parser has already folded decimal, hex, octal and IPv4-mapped
    /// forms into one), loopback names and engine service names. Used for page-initiated requests (WebSocket
    /// upgrades included, where the engine reports them) and redirect hops. The text never names the address,
    /// so a refusal cannot be used to map the internal network.
    pub fn check_request(&self, url: &str) -> Result<(), String> {
        let Ok(u) = Url::parse(url) else {
            return Err(REFUSED_UNREADABLE.into());
        };
        let port = u.port_or_known_default();
        if self.plain_text_refused(&u) {
            return Err(REFUSED_PLAIN_HTTP.into());
        }
        match u.host() {
            Some(Host::Ipv4(ip))
                if !is_public_ip(IpAddr::V4(ip)) && !self.exempt_for(&ip.to_string(), port) =>
            {
                Err(REFUSED_ADDRESS.into())
            }
            Some(Host::Ipv6(ip))
                if !is_public_ip(IpAddr::V6(ip)) && !self.exempt_for(&ip.to_string(), port) =>
            {
                Err(REFUSED_ADDRESS.into())
            }
            Some(Host::Domain(d)) => {
                let d = d.trim_end_matches('.').to_ascii_lowercase();
                let internal = is_loopback_name(&d)
                    || ENGINE_SERVICE_NAMES.iter().any(|n| *n == d)
                    || self.services.contains(&d);
                if internal && !self.exempt_for(&d, port) {
                    Err(REFUSED_NAME.into())
                } else {
                    Ok(())
                }
            }
            _ => Ok(()),
        }
    }

    /// True when `check_request` would refuse this URL as internal, so a caller can show a note without the address.
    pub fn is_internal(&self, url: &str) -> bool {
        self.check_request(url).is_err()
    }

    /// Resolve `host` once through hickory and enforce the same rule for every answer: unless the name is
    /// explicitly exempt, every address must be public. Callers connect to these returned addresses instead
    /// of resolving again, so a second answer cannot swap in a private address (DNS rebinding).
    pub async fn resolve_checked(
        &self,
        host: &str,
        resolver: &TokioResolver,
    ) -> Result<Vec<IpAddr>, String> {
        let lookup = resolver
            .lookup_ip(host.trim_end_matches('.'))
            .await
            .map_err(|_| "the name cannot be resolved".to_string())?;
        let ips: Vec<IpAddr> = lookup.iter().collect();
        if ips.is_empty() {
            return Err("the name cannot be resolved".into());
        }
        if !self.exempt_name(host) && ips.iter().any(|ip| !is_public_ip(*ip)) {
            return Err("the name resolves to a non-public address".into());
        }
        Ok(ips)
    }

    /// Scheme, literal and service-name rules, then DNS: every resolved address must be public.
    /// The real engines resolve again themselves, so this is a navigate-time check only.
    pub async fn check_navigate(&self, url: &str) -> Result<(), String> {
        if url == "about:blank" {
            return Ok(());
        }
        let u = Url::parse(url).map_err(|e| format!("bad url: {e}"))?;
        if !matches!(u.scheme(), "http" | "https") {
            return Err(format!(
                "{}: scheme is not allowed; only http and https",
                u.scheme()
            ));
        }
        self.check_request(url)?;
        if let Some(Host::Domain(d)) = u.host() {
            if !self.exempt_for(d, u.port_or_known_default()) {
                let resolver = system_resolver()?;
                self.resolve_checked(d, &resolver).await?;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_address_for_another_program_is_refused() {
        let p = NetPolicy::default();
        for u in ["mailto:a@b.test", "tel:1", "zoommtg://x.test/j", "file:///etc/passwd", "MAILTO:a@b.test"] {
            assert!(p.check(u).is_err(), "{u}");
        }
        for u in ["https://a.test/", "wss://a.test/", "about:blank", "data:text/html,x", "blob:https://a.test/1"] {
            assert!(p.check(u).is_ok(), "{u}");
        }
    }

    fn pol(a: &[&str], d: &[&str]) -> NetPolicy {
        NetPolicy::new(
            &a.iter().map(|s| s.to_string()).collect::<Vec<_>>(),
            &d.iter().map(|s| s.to_string()).collect::<Vec<_>>(),
        )
        .unwrap()
    }

    #[test]
    fn empty_policy_passes_everything() {
        let p = NetPolicy::default();
        assert!(p.is_empty() && p.check("https://anything.test/x").is_ok());
    }

    #[test]
    fn allow_list_refuses_the_rest_and_deny_beats_allow() {
        let p = pol(&["bank.example", "*.bank.example"], &["ads.bank.example"]);
        assert!(p.check("https://bank.example/login").is_ok());
        assert!(p.check("https://static.bank.example/a.js").is_ok());
        assert!(p.check("https://evil.example/steal").is_err());
        assert!(p.check("https://notbank.example/").is_err());
        assert!(p.check("https://ads.bank.example/t.gif").is_err());
        assert!(p.check("about:blank").is_ok());
    }

    #[test]
    fn wildcard_needs_a_subdomain_and_deny_works_alone() {
        let p = pol(&[], &["*.tracker.example"]);
        assert!(p.check("https://a.tracker.example/").is_err());
        assert!(p.check("https://tracker.example/").is_ok());
        assert!(p.check("https://other.example/").is_ok());
    }

    #[test]
    fn bad_entries_are_rejected() {
        assert!(NetPolicy::new(&["https://x.test".into()], &[]).is_err());
        assert!(NetPolicy::new(&[], &["".into()]).is_err());
        assert!(NetPolicy::new(&["a*b.test".into()], &[]).is_err());
    }

    #[test]
    fn public_ip_table() {
        for (ip, want) in [
            ("127.0.0.1", false),
            ("10.0.0.1", false),
            ("172.16.0.1", false),
            ("192.168.1.1", false),
            ("169.254.169.254", false),
            ("100.64.0.4", false),
            ("0.0.0.0", false),
            ("255.255.255.255", false),
            ("224.0.0.1", false),
            ("192.0.2.1", false),
            ("::1", false),
            ("::", false),
            ("fc00::1", false),
            ("fd12::1", false),
            ("fe80::1", false),
            ("ff02::1", false),
            ("2001:db8::1", false),
            ("::ffff:127.0.0.1", false),
            ("::ffff:169.254.169.254", false),
            ("::127.0.0.1", false),
            ("64:ff9b::7f00:1", false),
            ("1.1.1.1", true),
            ("8.8.8.8", true),
            ("2606:4700:4700::1111", true),
            ("::ffff:1.1.1.1", true),
        ] {
            assert_eq!(is_public_ip(ip.parse().unwrap()), want, "{ip}");
        }
    }

    #[test]
    fn request_check_refuses_literals_and_services_unless_exempt() {
        let g = NetGuard::default();
        for u in [
            "http://127.0.0.1:9/",
            "http://169.254.169.254/",
            "http://[::1]/",
            "http://2130706433/",
            "http://chromium:9222/json",
            "http://Firefox./",
        ] {
            assert!(g.check_request(u).is_err(), "{u}");
        }
        assert!(g.check_request("https://example.com/").is_ok());
        let g = NetGuard::default().with_exempt("127.0.0.1:8080, [::1]");
        assert!(g.check_request("http://127.0.0.1:8080/").is_ok());
        assert!(g.check_request("http://127.0.0.1:8081/").is_err());
        assert!(g.check_request("http://[::1]:5/").is_ok());
        assert!(
            NetGuard::default()
                .with_services(["engine-a".to_string()])
                .check_request("http://engine-a/")
                .is_err()
        );
    }

    #[test]
    fn loopback_names_and_every_literal_notation_are_refused_for_each_request() {
        let g = NetGuard::default().with_services(["periscope-engine".to_string()]);
        for u in [
            "http://localhost/",
            "ws://localhost:9224/session",
            "http://LocalHost./",
            "http://localhost.:9224/",
            "http://a.localhost/",
            "wss://x.y.localhost:9224/",
            "http://localhost.localdomain/",
            "http://ip6-localhost/",
            "http://ip6-loopback/",
            "http://\u{ff4c}ocalhost/",
            "http://%6c%6f%63%61%6c%68%6f%73%74/",
            "ws://127.0.0.1:9224/session",
            "ws://127.1/",
            "ws://2130706433/",
            "ws://0x7f000001/",
            "ws://0x7f.0.0.1/",
            "ws://017700000001/",
            "ws://0177.0.0.1/",
            "ws://[::1]:9224/",
            "ws://[0:0:0:0:0:0:0:1]/",
            "ws://[::ffff:127.0.0.1]/",
            "ws://[::ffff:7f00:1]/",
            "ws://[::127.0.0.1]/",
            "ws://0.0.0.0:9224/",
            "ws://[::]/",
            "ws://chromium:9224/",
            "ws://FIREFOX/",
            "ws://moli:9224/",
            "ws://lightpanda./",
            "ws://periscope-engine:9224/",
            "not a url",
        ] {
            assert!(g.check_request(u).is_err(), "{u}");
        }
        for u in [
            "https://example.com/",
            "wss://example.com/socket",
            "https://notlocalhost.example/",
            "https://localhost.example/",
            "https://1.1.1.1/",
        ] {
            assert!(g.check_request(u).is_ok(), "{u}");
        }
    }

    #[test]
    fn plain_http_is_refused_unless_exempt_or_switched_off() {
        let g = NetGuard::default();
        for u in [
            "http://example.com/",
            "ws://example.com/s",
            "http://1.1.1.1/",
            "http://EXAMPLE.com:8080/x",
        ] {
            assert_eq!(g.check_request(u).unwrap_err(), REFUSED_PLAIN_HTTP, "{u}");
        }
        for u in [
            "https://example.com/",
            "wss://example.com/s",
            "data:text/plain,x",
            "blob:https://example.com/id",
        ] {
            assert!(g.check_request(u).is_ok(), "{u}");
        }
        let exempt = NetGuard::default().with_exempt("127.0.0.1:8123,[::1]");
        assert!(exempt.check_request("http://127.0.0.1:8123/").is_ok());
        assert!(exempt.check_request("http://[::1]/").is_ok());
        assert!(
            exempt.check_request("http://127.0.0.1:9/").is_err(),
            "another port is not exempt"
        );
        let mut off = NetGuard::default();
        off.allow_http = true;
        assert!(off.check_request("http://example.com/").is_ok());
    }

    #[test]
    fn the_filter_a_page_request_meets_refuses_loopback_before_the_lists_are_read() {
        let p = pol(&[], &[]);
        assert!(p.check("ws://localhost:9224/session").is_err());
        assert!(p.check("http://a.localhost/").is_err());
        assert!(p.check("ws://[::ffff:7f00:1]:9224/").is_err());
    }

    #[test]
    fn a_refusal_names_no_address_and_no_host() {
        let g = NetGuard::default();
        for u in [
            "http://10.1.2.3:8080/x",
            "http://[fd12::7]/",
            "http://2130706433/",
            "http://chromium:9222/",
            "http://secret-box.localhost/",
        ] {
            let why = g.check_request(u).unwrap_err();
            for leak in [
                "10.1.2.3",
                "fd12",
                "127.0.0.1",
                "2130706433",
                "chromium",
                "secret-box",
                "8080",
            ] {
                assert!(!why.contains(leak), "{u}: {why}");
            }
            assert!(g.is_internal(u));
        }
        assert!(!g.is_internal("https://example.com/"));
    }

    #[tokio::test]
    async fn navigate_check_refuses_schemes_and_private_names() {
        let g = NetGuard::default();
        for u in [
            "file:///etc/passwd",
            "javascript:alert(1)",
            "data:text/html,x",
            "view-source:http://a.test/",
            "chrome://version",
            "about:srcdoc",
            "http://localhost/",
            "http://127.0.0.1/",
        ] {
            assert!(g.check_navigate(u).await.is_err(), "{u}");
        }
        assert!(g.check_navigate("about:blank").await.is_ok());
    }
}
