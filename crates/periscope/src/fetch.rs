//! Tier 0: plain HTTP plus a small HTML-to-text pass. No JavaScript, reading only.
use crate::netpolicy::{NetGuard, resolve_checked, system_resolver};
use hickory_resolver::TokioResolver;
use std::sync::Arc;
use std::time::Duration;
use url::Url;

pub use periscope_http::html::{CLOSE_TAG, Item, OPEN_TAG, parse_html, render, wrap_untrusted};

#[derive(Debug, thiserror::Error)]
pub enum FetchError {
    #[error("only http and https pages can be fetched")]
    Scheme,
    #[error("bad url: {0}")]
    Url(String),
    #[error("request failed: {0}")]
    Http(String),
    #[error("refused: {0}")]
    Refused(String),
    #[error("response is larger than the {0} byte limit")]
    TooLarge(usize),
    #[error("no page is open")]
    NoPage,
    #[error("no element {0} on this page")]
    NoRef(String),
    #[error(
        "this session is on the fetch tier (plain HTTP, no JavaScript): it follows links but cannot press or fill a {0}. Open a session on a browser engine (engine chromium) for that"
    )]
    ReadOnly(String),
    #[error("nothing to go back to")]
    NoHistory,
}

fn error_chain(e: &dyn std::error::Error) -> String {
    let mut out = e.to_string();
    let mut src = e.source();
    while let Some(s) = src {
        out.push_str(": ");
        out.push_str(&s.to_string());
        src = s.source();
    }
    out
}

struct Loaded {
    url: String,
    title: String,
    items: Vec<Item>,
}

/// Defaults for the fetch tier's request limits; the env names below override them.
pub const DEFAULT_FETCH_TIMEOUT_SECS: u64 = 30;
pub const DEFAULT_FETCH_MAX_BODY_BYTES: usize = 5 * 1024 * 1024;
pub const MAX_REDIRECTS: usize = 10;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FetchLimits {
    pub timeout: Duration,
    pub max_body: usize,
}

impl Default for FetchLimits {
    fn default() -> Self {
        FetchLimits {
            timeout: Duration::from_secs(DEFAULT_FETCH_TIMEOUT_SECS),
            max_body: DEFAULT_FETCH_MAX_BODY_BYTES,
        }
    }
}

impl FetchLimits {
    /// `PERISCOPE_FETCH_TIMEOUT_SECS`, `PERISCOPE_FETCH_MAX_BODY_BYTES`.
    pub fn from_env() -> Self {
        let num = |k: &str| {
            std::env::var(k)
                .ok()
                .and_then(|v| v.trim().parse::<u64>().ok())
                .filter(|n| *n > 0)
        };
        let d = Self::default();
        FetchLimits {
            timeout: num("PERISCOPE_FETCH_TIMEOUT_SECS").map_or(d.timeout, Duration::from_secs),
            max_body: num("PERISCOPE_FETCH_MAX_BODY_BYTES").map_or(d.max_body, |n| n as usize),
        }
    }
}

/// Resolves once, refuses if any address is non-public, and hands that same list to the connection,
/// so a second lookup cannot swap the address (DNS rebinding). Runs for every redirect hop too.
struct GuardedResolver {
    guard: NetGuard,
    resolver: TokioResolver,
}

impl reqwest::dns::Resolve for GuardedResolver {
    fn resolve(&self, name: reqwest::dns::Name) -> reqwest::dns::Resolving {
        let guard = self.guard.clone();
        let resolver = self.resolver.clone();
        Box::pin(async move {
            let host = name.as_str().to_string();
            let ips = resolve_checked(&host, guard.exempt_name(&host), &resolver)
                .await
                .map_err(|e| -> Box<dyn std::error::Error + Send + Sync> { e.into() })?;
            let addrs: Vec<std::net::SocketAddr> = ips
                .into_iter()
                .map(|ip| std::net::SocketAddr::new(ip, 0))
                .collect();
            Ok(Box::new(addrs.into_iter()) as reqwest::dns::Addrs)
        })
    }
}

/// One read-only page with back history. Callers bound requests with `tokio::time::timeout`.
pub struct FetchPage {
    client: reqwest::Client,
    guard: NetGuard,
    limits: FetchLimits,
    current: Option<Loaded>,
    history: Vec<String>,
}

impl Default for FetchPage {
    fn default() -> Self {
        Self::new()
    }
}

impl FetchPage {
    pub fn new() -> Self {
        Self::with_config(NetGuard::from_env(), FetchLimits::from_env())
    }

    pub fn with_config(guard: NetGuard, limits: FetchLimits) -> Self {
        let guard_for_client = guard.clone();
        let redirects = reqwest::redirect::Policy::custom(move |a| {
            if a.previous().len() >= MAX_REDIRECTS {
                return a.error("too many redirects");
            }
            if !matches!(a.url().scheme(), "http" | "https") {
                return a.error("redirect to a non-http(s) scheme");
            }
            match guard_for_client.check_request(a.url().as_str()) {
                Ok(()) => a.follow(),
                Err(e) => a.error(e),
            }
        });
        let resolver = system_resolver().expect("system resolver");
        let client = reqwest::Client::builder()
            .user_agent("periscope-fetch/0.1")
            // A proxy would resolve the target name itself and skip the resolver check below.
            .no_proxy()
            .dns_resolver(Arc::new(GuardedResolver {
                guard: guard.clone(),
                resolver,
            }))
            .redirect(redirects)
            .timeout(limits.timeout)
            .build()
            .expect("reqwest client");
        FetchPage {
            client,
            guard,
            limits,
            current: None,
            history: vec![],
        }
    }

    pub fn url(&self) -> Option<&str> {
        self.current.as_ref().map(|c| c.url.as_str())
    }

    async fn load(&mut self, url: &str) -> Result<(), FetchError> {
        let u = Url::parse(url).map_err(|e| FetchError::Url(e.to_string()))?;
        if !matches!(u.scheme(), "http" | "https") {
            return Err(FetchError::Scheme);
        }
        self.guard
            .check_request(u.as_str())
            .map_err(FetchError::Refused)?;
        let mut resp = self
            .client
            .get(u)
            .send()
            .await
            .map_err(|e| FetchError::Http(error_chain(&e.without_url())))?;
        if resp.status().is_redirection() && resp.headers().contains_key("location") {
            return Err(FetchError::Refused(
                "redirect to an unsupported target".into(),
            ));
        }
        let max = self.limits.max_body;
        if resp.content_length().is_some_and(|n| n > max as u64) {
            return Err(FetchError::TooLarge(max));
        }
        let final_url = resp.url().clone();
        let is_html = resp
            .headers()
            .get("content-type")
            .and_then(|v| v.to_str().ok())
            .map(|c| c.contains("html"))
            .unwrap_or(true);
        let mut bytes = Vec::new();
        while let Some(chunk) = resp
            .chunk()
            .await
            .map_err(|e| FetchError::Http(error_chain(&e.without_url())))?
        {
            if bytes.len() + chunk.len() > max {
                return Err(FetchError::TooLarge(max));
            }
            bytes.extend_from_slice(&chunk);
        }
        let body = String::from_utf8_lossy(&bytes).into_owned();
        let (title, items) = if is_html {
            parse_html(&body, &final_url)
        } else {
            (String::new(), vec![Item::Text(body)])
        };
        self.current = Some(Loaded {
            url: final_url.to_string(),
            title,
            items,
        });
        Ok(())
    }

    pub async fn goto(&mut self, url: &str) -> Result<(), FetchError> {
        let prev = self.url().map(String::from);
        self.load(url).await?;
        if let Some(p) = prev {
            self.history.push(p);
        }
        Ok(())
    }

    pub async fn click(&mut self, reference: &str) -> Result<(), FetchError> {
        let cur = self.current.as_ref().ok_or(FetchError::NoPage)?;
        match cur.items.iter().find_map(|i| match i {
            Item::Link {
                reference: r, href, ..
            } if r == reference => Some(Ok(href.clone())),
            Item::Control {
                reference: r, role, ..
            } if r == reference => Some(Err(role.clone())),
            _ => None,
        }) {
            Some(Ok(href)) => self.goto(&href).await,
            Some(Err(role)) => Err(FetchError::ReadOnly(role)),
            None => Err(FetchError::NoRef(reference.into())),
        }
    }

    pub async fn back(&mut self) -> Result<(), FetchError> {
        let prev = self.history.pop().ok_or(FetchError::NoHistory)?;
        self.load(&prev).await
    }

    /// Unwrapped snapshot text; wrap with `wrap_untrusted` before it reaches an agent.
    pub fn snapshot_text(&self) -> Result<String, FetchError> {
        let c = self.current.as_ref().ok_or(FetchError::NoPage)?;
        Ok(render(&c.url, &c.title, &c.items))
    }

    /// The page as the node tree every engine gives, with the same refs `snapshot_text` shows. Ref lookups and
    /// `wait_for` read this tree: without it a ref the agent was just shown is "not found" and text on the page
    /// is never seen (issue 26).
    pub fn snapshot(&self) -> periscope_driver::Snapshot {
        use periscope_driver::Node;
        let Some(c) = self.current.as_ref() else {
            return Default::default();
        };
        let nodes = c
            .items
            .iter()
            .map(|i| match i {
                Item::Heading { level, text } => Node {
                    role: "heading".into(),
                    name: text.clone(),
                    level: Some(u32::from(*level)),
                    ..Default::default()
                },
                Item::Text(t) => Node {
                    role: "text".into(),
                    name: t.clone(),
                    ..Default::default()
                },
                Item::Link {
                    reference,
                    text,
                    href,
                } => Node {
                    reference: Some(reference.clone()),
                    role: "link".into(),
                    name: text.clone(),
                    tag: "a".into(),
                    href: Some(href.clone()),
                    ..Default::default()
                },
                Item::Control {
                    reference,
                    role,
                    name,
                    input_type,
                } => Node {
                    reference: Some(reference.clone()),
                    role: role.clone(),
                    name: name.clone(),
                    input_type: input_type.clone(),
                    ..Default::default()
                },
            })
            .collect();
        periscope_driver::Snapshot {
            url: c.url.clone(),
            title: c.title.clone(),
            nodes,
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub(crate) async fn serve(routes: Vec<(&'static str, String)>) -> String {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = l.local_addr().unwrap();
        tokio::spawn(async move {
            loop {
                let (mut s, _) = l.accept().await.unwrap();
                let routes = routes.clone();
                tokio::spawn(async move {
                    let mut buf = vec![0u8; 4096];
                    let n = s.read(&mut buf).await.unwrap_or(0);
                    let req = String::from_utf8_lossy(&buf[..n]).to_string();
                    let path = req.split_whitespace().nth(1).unwrap_or("/").to_string();
                    let body = routes
                        .iter()
                        .find(|(p, _)| *p == path)
                        .map(|(_, b)| b.clone())
                        .unwrap_or_default();
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\ncontent-type: text/html\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                        body.len()
                    );
                    let _ = s.write_all(resp.as_bytes()).await;
                });
            }
        });
        format!("http://{addr}")
    }

    /// Issue 26: an inline SVG's `<title>` (a picture label) replaced the document title.
    /// Issue 26: the node tree carries the refs and the text the rendered snapshot shows.
    #[tokio::test]
    async fn the_node_tree_has_the_refs_and_text_the_rendered_snapshot_shows() {
        let base = serve(vec![("/", "<title>One</title><h1>Top</h1><p>Wikipedia is here</p><a href=\"/two\">go</a><input name=q>".into())]).await;
        let mut p = FetchPage::with_config(
            NetGuard::default().with_exempt("127.0.0.1"),
            FetchLimits::default(),
        );
        assert!(p.snapshot().nodes.is_empty());
        p.goto(&format!("{base}/")).await.unwrap();
        let (shown, tree) = (p.snapshot_text().unwrap(), p.snapshot());
        assert_eq!(tree.title, "One");
        for n in tree.nodes.iter().filter_map(|n| n.reference.as_deref()) {
            assert!(
                shown.contains(&format!("[ref={n}]")),
                "{n} is in the tree and not in {shown}"
            );
        }
        let link = tree.find("e1").unwrap();
        assert_eq!(
            (
                link.role.as_str(),
                link.name.as_str(),
                link.href.as_deref().map(|h| h.ends_with("/two"))
            ),
            ("link", "go", Some(true))
        );
        assert!(tree.find("e2").is_some());
        assert!(tree.text().contains("Wikipedia is here"));
        assert!(
            tree.nodes
                .iter()
                .any(|n| n.role == "heading" && n.level == Some(1) && n.name == "Top")
        );
    }

    #[tokio::test]
    async fn navigates_clicks_and_goes_back() {
        let base = serve(vec![
            (
                "/",
                "<title>One</title><a href=\"/two\">go</a><input name=q>".into(),
            ),
            ("/two", "<title>Two</title><h2>Second</h2>".into()),
        ])
        .await;
        let mut p = FetchPage::with_config(
            NetGuard::default().with_exempt("127.0.0.1"),
            FetchLimits::default(),
        );
        assert!(matches!(p.snapshot_text(), Err(FetchError::NoPage)));
        p.goto(&format!("{base}/")).await.unwrap();
        assert!(p.snapshot_text().unwrap().contains("title One"));
        assert!(matches!(p.click("e2").await, Err(FetchError::ReadOnly(_))));
        assert!(matches!(p.click("e9").await, Err(FetchError::NoRef(_))));
        p.click("e1").await.unwrap();
        assert!(p.snapshot_text().unwrap().contains("## Second"));
        p.back().await.unwrap();
        assert!(p.snapshot_text().unwrap().contains("title One"));
        assert!(matches!(p.back().await, Err(FetchError::NoHistory)));
        assert!(matches!(
            p.goto("file:///etc/passwd").await,
            Err(FetchError::Scheme)
        ));
    }

    /// Serves `reply(path)` as a raw HTTP response; returns the base URL and a request counter.
    async fn serve_raw(
        reply: impl Fn(&str) -> String + Send + Sync + 'static,
    ) -> (String, Arc<std::sync::atomic::AtomicUsize>) {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = l.local_addr().unwrap();
        let hits = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let (h, reply) = (hits.clone(), Arc::new(reply));
        tokio::spawn(async move {
            loop {
                let (mut s, _) = l.accept().await.unwrap();
                h.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                let reply = reply.clone();
                tokio::spawn(async move {
                    let mut buf = vec![0u8; 4096];
                    let n = s.read(&mut buf).await.unwrap_or(0);
                    let req = String::from_utf8_lossy(&buf[..n]).to_string();
                    let _ = s
                        .write_all(reply(req.split_whitespace().nth(1).unwrap_or("/")).as_bytes())
                        .await;
                });
            }
        });
        (format!("http://{addr}"), hits)
    }

    fn ok(body: &str) -> String {
        format!(
            "HTTP/1.1 200 OK\r\ncontent-type: text/html\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
            body.len()
        )
    }

    #[tokio::test]
    async fn a_proxy_in_the_environment_is_never_used() {
        let (proxy, hits) = serve_raw(|_| ok("via proxy")).await;
        // Only this test touches the proxy variables; the client reads them once, when it is built.
        unsafe { std::env::set_var("HTTP_PROXY", &proxy) };
        unsafe { std::env::set_var("http_proxy", &proxy) };
        let mut p = FetchPage::with_config(NetGuard::default(), FetchLimits::default());
        unsafe { std::env::remove_var("HTTP_PROXY") };
        unsafe { std::env::remove_var("http_proxy") };
        // A name, not an address: only the resolver check judges it, and a proxy would skip that.
        assert!(p.goto("http://proxied-name.invalid/").await.is_err());
        assert_eq!(
            hits.load(std::sync::atomic::Ordering::SeqCst),
            0,
            "the request went through the proxy"
        );
    }

    #[tokio::test]
    async fn private_target_is_refused_without_a_connection() {
        let (base, hits) = serve_raw(|_| ok("secret")).await;
        let mut p = FetchPage::with_config(NetGuard::default(), FetchLimits::default());
        assert!(matches!(
            p.goto(&format!("{base}/")).await,
            Err(FetchError::Refused(_))
        ));
        assert!(p.goto("http://localhost:1/").await.is_err());
        assert!(matches!(
            p.goto("http://169.254.169.254/").await,
            Err(FetchError::Refused(_))
        ));
        assert_eq!(hits.load(std::sync::atomic::Ordering::SeqCst), 0);
    }

    #[tokio::test]
    async fn redirect_to_a_non_exempt_server_is_refused() {
        let (second, second_hits) = serve_raw(|_| ok("secret")).await;
        let target = format!("{second}/x");
        let (first, first_hits) = serve_raw(move |_| format!("HTTP/1.1 302 Found\r\nlocation: {target}\r\ncontent-length: 0\r\nconnection: close\r\n\r\n")).await;
        let port = first.rsplit(':').next().unwrap();
        let mut p = FetchPage::with_config(
            NetGuard::default().with_exempt(&format!("127.0.0.1:{port}")),
            FetchLimits::default(),
        );
        let e = p.goto(&format!("{first}/")).await.unwrap_err();
        assert!(matches!(e, FetchError::Http(_)), "{e}");
        assert_eq!(first_hits.load(std::sync::atomic::Ordering::SeqCst), 1);
        assert_eq!(second_hits.load(std::sync::atomic::Ordering::SeqCst), 0);
    }

    #[tokio::test]
    async fn redirect_to_another_scheme_is_refused() {
        let (first, _) = serve_raw(|_| "HTTP/1.1 302 Found\r\nlocation: file:///etc/passwd\r\ncontent-length: 0\r\nconnection: close\r\n\r\n".to_string()).await;
        let mut p = FetchPage::with_config(
            NetGuard::default().with_exempt("127.0.0.1"),
            FetchLimits::default(),
        );
        assert!(p.goto(&format!("{first}/")).await.is_err());
    }

    #[tokio::test]
    async fn non_http_schemes_are_refused() {
        let mut p = FetchPage::with_config(NetGuard::default(), FetchLimits::default());
        for u in [
            "file:///etc/passwd",
            "ftp://example.com/",
            "data:text/html,x",
        ] {
            assert!(matches!(p.goto(u).await, Err(FetchError::Scheme)), "{u}");
        }
    }

    #[tokio::test]
    async fn oversized_body_is_refused_with_a_clear_error() {
        let (base, _) = serve_raw(|_| ok(&"a".repeat(2000))).await;
        let mut p = FetchPage::with_config(
            NetGuard::default().with_exempt("127.0.0.1"),
            FetchLimits {
                timeout: Duration::from_secs(5),
                max_body: 1000,
            },
        );
        assert!(matches!(
            p.goto(&format!("{base}/")).await,
            Err(FetchError::TooLarge(1000))
        ));
        let mut p = FetchPage::with_config(
            NetGuard::default().with_exempt("127.0.0.1"),
            FetchLimits::default(),
        );
        p.goto(&format!("{base}/")).await.unwrap();
    }
}
