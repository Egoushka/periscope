//! Per-session site restriction: which hosts the browser may reach, decided for every request.
use url::Url;

/// Exact hosts (`bank.example`) or subdomain patterns (`*.cdn.example`, which does not match `cdn.example` itself).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct NetPolicy {
    allow: Vec<String>,
    deny: Vec<String>,
}

fn clean(list: &[String], what: &str) -> Result<Vec<String>, String> {
    list.iter()
        .map(|raw| {
            let p = raw.trim().to_ascii_lowercase();
            let host = p.strip_prefix("*.").unwrap_or(&p);
            let ok = !host.is_empty() && !host.contains(['*', '/', ':', ' ', '?', '#', '@']) && !host.starts_with('.') && !host.ends_with('.');
            if ok {
                Ok(p)
            } else {
                Err(format!("{what} entry {raw:?} must be a host like bank.example or *.example"))
            }
        })
        .collect()
}

fn matches(pattern: &str, host: &str) -> bool {
    match pattern.strip_prefix("*.") {
        Some(suffix) => host.len() > suffix.len() + 1 && host.ends_with(suffix) && host.as_bytes()[host.len() - suffix.len() - 1] == b'.',
        None => pattern == host,
    }
}

impl NetPolicy {
    pub fn new(allow: &[String], deny: &[String]) -> Result<Self, String> {
        Ok(NetPolicy { allow: clean(allow, "allow")?, deny: clean(deny, "deny")? })
    }

    pub fn is_empty(&self) -> bool {
        self.allow.is_empty() && self.deny.is_empty()
    }

    /// `Err(why)` when the request must be refused. Deny wins over allow; with an allow list, anything not on it is refused.
    /// URLs without a host (about:blank, data:) reach no site, so they pass.
    pub fn check(&self, url: &str) -> Result<(), String> {
        let Some(host) = Url::parse(url).ok().and_then(|u| u.host_str().map(|h| h.trim_end_matches('.').to_ascii_lowercase())) else {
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

#[cfg(test)]
mod tests {
    use super::*;

    fn pol(a: &[&str], d: &[&str]) -> NetPolicy {
        NetPolicy::new(&a.iter().map(|s| s.to_string()).collect::<Vec<_>>(), &d.iter().map(|s| s.to_string()).collect::<Vec<_>>()).unwrap()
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
}
