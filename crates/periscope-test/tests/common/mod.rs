//! A tiny HTTP server on 127.0.0.1 and a browser that fails loudly when none is installed.
#![allow(dead_code)]

use std::sync::Arc;
use std::time::Duration;

use periscope_test::{Browser, Context, LaunchOptions, Page, Timeouts};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::task::JoinHandle;

pub struct Request {
    pub path: String,
    pub cookie: Option<String>,
}

pub struct Reply {
    status: u16,
    headers: Vec<(String, String)>,
    body: String,
}

impl Reply {
    pub fn html(body: &str) -> Reply {
        Reply { status: 200, headers: vec![("Content-Type".into(), "text/html; charset=utf-8".into())], body: body.to_string() }
    }

    pub fn not_found() -> Reply {
        Reply { status: 404, headers: Vec::new(), body: String::new() }
    }

    pub fn json(body: &str) -> Reply {
        Reply {
            status: 200,
            headers: vec![("Content-Type".into(), "application/json".into())],
            body: body.to_string(),
        }
    }

    pub fn status(mut self, status: u16) -> Reply {
        self.status = status;
        self
    }

    pub fn header(mut self, name: &str, value: &str) -> Reply {
        self.headers.push((name.to_string(), value.to_string()));
        self
    }
}

pub struct Site {
    origin: String,
    task: JoinHandle<()>,
}

impl Site {
    pub async fn serve(handler: impl Fn(&Request) -> Reply + Send + Sync + 'static) -> Site {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind a local port");
        let origin = format!("http://{}", listener.local_addr().unwrap());
        let handler = Arc::new(handler);
        let task = tokio::spawn(async move {
            loop {
                let Ok((mut sock, _)) = listener.accept().await else { return };
                let handler = handler.clone();
                tokio::spawn(async move {
                    let mut buf = Vec::new();
                    let mut chunk = [0u8; 2048];
                    while !buf.windows(4).any(|w| w == b"\r\n\r\n") {
                        match sock.read(&mut chunk).await {
                            Ok(0) | Err(_) => return,
                            Ok(n) => buf.extend_from_slice(&chunk[..n]),
                        }
                    }
                    let head = String::from_utf8_lossy(&buf).to_string();
                    let path = head.split_whitespace().nth(1).unwrap_or("/").to_string();
                    let cookie = head.lines().find_map(|l| l.strip_prefix("Cookie: ").or_else(|| l.strip_prefix("cookie: "))).map(str::to_string);
                    let r = handler(&Request { path, cookie });
                    let mut out = format!("HTTP/1.1 {} X\r\nContent-Length: {}\r\nConnection: close\r\n", r.status, r.body.len());
                    for (k, v) in &r.headers {
                        out.push_str(&format!("{k}: {v}\r\n"));
                    }
                    out.push_str("\r\n");
                    out.push_str(&r.body);
                    let _ = sock.write_all(out.as_bytes()).await;
                    let _ = sock.shutdown().await;
                });
            }
        });
        Site { origin, task }
    }

    /// Serves `html` at `/` and nothing else.
    pub async fn page(html: &'static str) -> Site {
        Site::serve(move |r| if r.path == "/" { Reply::html(html) } else { Reply::not_found() }).await
    }

    pub fn url(&self, path: &str) -> String {
        format!("{}{path}", self.origin)
    }
}

impl Drop for Site {
    fn drop(&mut self) {
        self.task.abort();
    }
}

/// Every wait here is given by the test; the library has none of its own.
pub fn timeouts() -> Timeouts {
    Timeouts {
        launch: Duration::from_secs(60),
        navigation: Duration::from_secs(30),
        action: Duration::from_secs(15),
        expect: Duration::from_secs(15),
    }
}

/// Starts a browser, or fails the test with the reason. A test that needs a browser never skips.
pub async fn launch_or_fail(options: LaunchOptions) -> Browser {
    match Browser::launch(options).await {
        Ok(b) => b,
        Err(e) => panic!("this test needs a Chromium and could not get one: {e}"),
    }
}

pub struct Fixture {
    pub site: Site,
    pub browser: Browser,
    pub context: Context,
    pub page: Page,
}

impl Fixture {
    /// A browser with one page open on `html`, served at `/`.
    pub async fn open(html: &'static str) -> Fixture {
        Fixture::with(Site::page(html).await).await
    }

    pub async fn with(site: Site) -> Fixture {
        let browser = launch_or_fail(LaunchOptions::new(timeouts())).await;
        let context = browser.new_context().await.expect("a context");
        let page = context.new_page().await.expect("a page");
        page.goto(&site.url("/")).await.expect("the page loads");
        Fixture { site, browser, context, page }
    }
}
