//! Per-session site restriction: which hosts the browser may reach, decided for every request.
use hickory_resolver::TokioResolver;
use std::net::IpAddr;
use url::{Host, Url};

use crate::rules::{Exemptions, host_matches, ip_forbidden, list_entry, list_name, name_forbidden};

/// Exact hosts (`bank.example`) or subdomain patterns (`*.cdn.example`, which does not match `cdn.example` itself).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct NetPolicy {
    allow: Vec<String>,
    deny: Vec<String>,
    /// Set by the manager for every session so page-initiated requests also hit the internal-address rule.
    pub guard: NetGuard,
}

/// Every entry as a URL parser spells the host (punycode, dotted addresses), since that is what it is compared with.
/// One that has no such spelling refuses the lists, by its position: the text may be a pasted URL with a secret in it.
fn clean(list: &[String], what: &str) -> Result<Vec<String>, String> {
    let read = |raw: &str| {
        let raw = raw.trim();
        let (star, host) = raw.strip_prefix("*.").map_or(("", raw), |h| ("*.", h));
        let e = format!("{star}{}", Host::parse(host).ok()?);
        list_entry(&e).then_some(e)
    };
    list.iter()
        .enumerate()
        .map(|(i, raw)| {
            read(raw).ok_or_else(|| {
                format!("{what} entry #{} cannot be read; write a host like bank.example or *.example", i + 1)
            })
        })
        .collect()
}

impl NetPolicy {
    pub fn new(allow: &[String], deny: &[String]) -> Result<Self, String> {
        Ok(NetPolicy {
            allow: clean(allow, "allow")?,
            deny: clean(deny, "deny")?,
            guard: NetGuard::default(),
        })
    }

    /// The `allow` and `deny` entries, as they are compared.
    pub fn lists(&self) -> (&[String], &[String]) {
        (&self.allow, &self.deny)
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
            u.host_str().map(list_name)
        }) else {
            return Ok(());
        };
        if let Some(p) = self.deny.iter().find(|p| host_matches(p, &host)) {
            return Err(format!("{host} is denied by {p}"));
        }
        if !self.allow.is_empty() && !self.allow.iter().any(|p| host_matches(p, &host)) {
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

/// False for every address that is not a routable public unicast one, including IPv4 forms inside IPv6.
pub fn is_public_ip(ip: IpAddr) -> bool {
    !ip_forbidden(ip)
}

/// Resolve `host` once through hickory and enforce the same rule for every answer: unless the caller found
/// the host exempt for the port it connects to ([`NetGuard::exempt_for`]), every address must be public. Callers connect to these returned addresses instead
/// of resolving again, so a second answer cannot swap in a private address (DNS rebinding).
pub async fn resolve_checked(
    host: &str,
    exempt: bool,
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
    if !exempt && ips.iter().any(|ip| !is_public_ip(*ip)) {
        return Err("the name resolves to a non-public address".into());
    }
    Ok(ips)
}

/// Refuses requests to non-public addresses and engine services. `exempt` is for local development and tests only.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct NetGuard {
    exempt: Exemptions,
    /// Extra host names to refuse, e.g. the hosts of the configured engine URLs.
    services: Vec<String>,
    /// Plain `http:` and `ws:` are refused for every host that is not exempt (HTTPS-only, shield A4). Off only
    /// through `PERISCOPE_ALLOW_HTTP=1`, for an install that must reach an http-only public site.
    allow_http: bool,
}

const EXEMPT_VAR: &str = "PERISCOPE_ALLOW_PRIVATE_HOSTS";

/// This guard has never read an IPv6 entry without brackets; doing so now would exempt an address that an existing
/// setup has refused.
fn bare_ipv6(entry: &str) -> bool {
    entry.trim().parse::<std::net::Ipv6Addr>().is_ok()
}

impl NetGuard {
    /// The warning a program logs once at start when `PERISCOPE_ALLOW_PRIVATE_HOSTS` holds entries that exempt
    /// nothing. Apart from [`Self::from_env`], which one process calls several times.
    pub fn env_warning() -> Option<String> {
        Self::unread_warning(&std::env::var(EXEMPT_VAR).unwrap_or_default())
    }

    fn unread_warning(list: &str) -> Option<String> {
        crate::rules::unread_warning(EXEMPT_VAR, list, |e| !bare_ipv6(e) && Exemptions::parse(e) != Exemptions::default())
    }

    /// Env `PERISCOPE_ALLOW_PRIVATE_HOSTS`: comma list of host[:port]. `PERISCOPE_ALLOW_HTTP=1` lifts HTTPS-only.
    pub fn from_env() -> Self {
        let mut g = Self::default()
            .with_exempt(&std::env::var(EXEMPT_VAR).unwrap_or_default());
        g.allow_http = std::env::var("PERISCOPE_ALLOW_HTTP").is_ok_and(|v| v == "1");
        g
    }

    /// True when the URL is a plain-text transport (`http`, `ws`) to a host that is not exempt.
    fn plain_text_refused(&self, u: &Url) -> bool {
        if self.allow_http || !matches!(u.scheme(), "http" | "ws") {
            return false;
        }
        match u.host() {
            // Not `exempt_for`: a name written with a trailing dot stays refused over plain HTTP, as in the exit proxy.
            Some(h) => !self.exempt.allows(
                h.to_string().trim_matches(['[', ']']),
                u.port_or_known_default(),
            ),
            None => false,
        }
    }

    pub fn with_exempt(mut self, list: &str) -> Self {
        for e in list.split(',').filter(|e| !bare_ipv6(e)) {
            self.exempt.extend(Exemptions::parse(e));
        }
        self
    }

    pub fn with_services(mut self, hosts: impl IntoIterator<Item = String>) -> Self {
        self.services
            .extend(hosts.into_iter().map(|h| h.trim_end_matches('.').to_ascii_lowercase()));
        self
    }

    /// True when the owner listed this host for this port (or for every port).
    pub fn exempt_for(&self, host: &str, port: Option<u16>) -> bool {
        let host = host.trim_matches(['[', ']']).trim_end_matches('.').to_ascii_lowercase();
        self.exempt.allows(&host, port)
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
                let internal = name_forbidden(&d)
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
                resolve_checked(d, false, &resolver).await?;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_exit_proxy_reads_the_lists_as_they_were_given() {
        use crate::rules::HostLists;
        let p = pol(&["bank.test", "*.cdn.test"], &["ads.cdn.test"]);
        let l = HostLists::parse_lines(&p.rule_lines()).unwrap();
        for h in ["bank.test", "a.cdn.test", "cdn.test", "ads.cdn.test", "evilbank.test", "x.bank.test"] {
            assert_eq!(l.permits(h), p.check_lists(&format!("https://{h}/")).is_ok(), "{h}");
        }
        assert!(l.permits("a.cdn.test") && !l.permits("ads.cdn.test") && !l.permits("cdn.test"));
    }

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

    /// A deny entry either matches the host the browser will ask for or is refused; it never passes and does nothing.
    #[test]
    fn an_entry_is_compared_the_way_a_url_spells_the_host() {
        use crate::rules::HostLists;
        for (entry, url) in [
            ("bücher.example", "http://bücher.example/"),
            ("BÜCHER.example", "https://xn--bcher-kva.example/"),
            ("*.bücher.example", "https://www.bücher.example/"),
            ("банк.укр", "https://xn--80ab2al.xn--j1amh/"),
            ("203.1", "https://203.0.0.1/"),
            ("0x08080808", "https://8.8.8.8/"),
            ("8.8.8.8", "https://134744072/"),
            ("8.8.8.8", "https://[::ffff:8.8.8.8]/"),
        ] {
            let p = pol(&[], &[entry]);
            assert!(p.check_lists(url).is_err(), "deny {entry} lets {url} through");
            assert!(pol(&[entry], &[]).check_lists(url).is_ok(), "allow {entry} refuses {url}");
            let l = HostLists::parse_lines(&p.rule_lines()).unwrap();
            let host = Url::parse(url).unwrap().host_str().unwrap().to_string();
            assert!(!l.permits(&host), "the exit proxy lets {host} through deny {entry}");
        }
        for raw in ["134744072", "0x8080808", "::ffff:808:808", "8.8.8.8."] {
            assert!(!HostLists::parse_lines("deny 8.8.8.8\n").unwrap().permits(raw), "{raw}");
        }
    }

    #[test]
    fn an_unreadable_entry_is_named_by_its_position_only() {
        for bad in ["https://u:secret@bank.test/x", "a.test,secret.test", "secret..test", "*.127.1", "xn--secret-\u{e9}.test", "[::1]", "secret.test."] {
            let e = NetPolicy::new(&[], &["ok.test".into(), bad.into()]).expect_err(bad);
            assert!(e.contains("deny entry #2") && !e.contains("secret") && !e.contains("127"), "{e}");
        }
    }

    #[test]
    fn public_ip_table() {
        for (ip, want) in [
            ("127.0.0.1", false),
            ("10.0.0.1", false),
            ("172.16.0.1", false),
            ("192.168.1.1", false),
            ("169.254.169.254", false),
            ("100.101.102.101", false),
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
    fn names_the_exit_proxy_refuses_are_refused_here_too() {
        let g = NetGuard::default();
        for u in [
            "https://intranet/",
            "https://nas.local/",
            "https://metadata.google.internal/",
            "wss://host.docker.internal./",
            "https://[2002:a00:1::]/",
        ] {
            assert!(g.check_request(u).is_err(), "{u}");
        }
        let g = NetGuard::default().with_exempt("intranet,nas.local:8443");
        assert!(g.check_request("https://intranet/").is_ok());
        assert!(g.check_request("https://nas.local:8443/").is_ok());
        assert!(g.check_request("https://nas.local/").is_err());
    }

    #[test]
    fn an_exemption_is_for_the_listed_port_only() {
        let g = NetGuard::default().with_exempt("127.0.0.1:80,::1");
        assert!(g.check_request("http://127.0.0.1/").is_ok());
        assert!(g.check_request("https://127.0.0.1/").is_err());
        assert!(!g.exempt_for("::1", Some(80)), "an IPv6 entry needs brackets");
    }

    #[test]
    fn the_warning_counts_exactly_the_entries_the_guard_drops() {
        for e in ["127.1", "nas.local/", "::1", "[localhost]", "nas.local", "[::1]", "10.0.0.1:80"] {
            let dropped = NetGuard::default().with_exempt(e) == NetGuard::default();
            assert_eq!(NetGuard::unread_warning(e).is_some_and(|w| w.contains("entry #1 ")), dropped, "{e}");
        }
    }

    #[test]
    fn entries_the_old_guard_did_not_read_open_no_url() {
        for (entry, url) in [
            ("[127.0.0.1]", "https://127.0.0.1/"),
            ("[localhost]", "https://localhost/"),
            ("[chromium]", "https://chromium/"),
            ("localhost:+80", "http://localhost/"),
            ("chromium:+80", "http://chromium/"),
            ("[::ffff:7f00:1]", "http://[::ffff:7f00:1]/"),
            ("[::ffff:7f00:1]", "https://[::ffff:7f00:1]/"),
            ("a.test", "http://a.test./"),
            ("a.test.", "http://a.test./"),
        ] {
            let g = NetGuard::default().with_exempt(entry);
            assert!(g.check_request(url).is_err(), "{entry} opens {url}");
        }
        let g = NetGuard::default().with_exempt("a.test, chromium");
        for url in ["http://a.test/", "https://a.test./", "https://chromium./"] {
            assert!(g.check_request(url).is_ok(), "{url}");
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
