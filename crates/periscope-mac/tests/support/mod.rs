//! The real hub (router, sign-in, hand-off rules, live socket) with a drawn page instead of an engine.
//! The page has one text field and one button, and keeps what reached it.
use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use futures_util::StreamExt;
use futures_util::stream::BoxStream;
use periscope::adapter::Connector;
use periscope::auth::Auth;
use periscope::driver_seam::{ContextHost, DriverResult, InputEvent, PageDriver};
use periscope::manager::Manager;
use periscope::profiles::ProfileStore;
use periscope::registry::{CostBook, Engine, Registry};
use periscope::routes::{AppState, router};
use periscope_driver::{Error, Snapshot, StorageState};
use tokio::sync::Notify;

// The fake_hub example pairs no key of its own.
#[allow(dead_code)]
pub mod key;

/// A Mac with no proxy set.
// Used by the tests of the hub client only.
#[allow(dead_code)]
pub struct Plain;

impl periscope_mac::route::SystemRoutes for Plain {
    fn routes(&self, _: String) -> Vec<periscope_mac::route::Route> {
        vec![periscope_mac::route::Route::Direct]
    }
}

pub const OWNER: &str = "fake-owner-token";
pub const AGENT: &str = "fake-agent-token";
pub const WIDTH: usize = 1280;
pub const HEIGHT: usize = 800;
/// x, y, width, height of the drawn field and button.
pub const FIELD: [f64; 4] = [48.0, 272.0, 776.0, 48.0];
pub const BUTTON: [f64; 4] = [48.0, 432.0, 200.0, 48.0];
const GLYPH: usize = 11;
const LINE: usize = 24;

#[derive(Debug, Clone, Default, PartialEq, serde::Serialize)]
pub struct Seen {
    pub url: String,
    pub focused: bool,
    pub typed: String,
    pub keys: Vec<String>,
    pub clicks: Vec<[f64; 2]>,
    pub scrolled: f64,
    pub saved: bool,
}

pub struct Page {
    pub seen: Mutex<Seen>,
    changed: Notify,
    /// The last frame and what it shows. Drawing one takes a quarter second unoptimised, more on a loaded box, and it
    /// runs inside the hub's live socket, where it holds back the next address.
    drawn: Mutex<Option<(Picture, Vec<u8>)>>,
}

/// What of a page shows in its picture: saved, focused and the typed text.
type Picture = (bool, bool, String);

fn inside([x, y, w, h]: [f64; 4], ev: &InputEvent) -> bool {
    let (px, py) = (ev.x.unwrap_or(-1.0), ev.y.unwrap_or(-1.0));
    (x..x + w).contains(&px) && (y..y + h).contains(&py)
}

impl Page {
    fn act(&self, ev: &InputEvent) {
        let mut s = self.seen.lock().unwrap();
        match ev.kind.as_str() {
            // The app sends the press and the release; an agent's client sends one click.
            "click" | "up" => {
                s.clicks.push([ev.x.unwrap_or(-1.0), ev.y.unwrap_or(-1.0)]);
                s.focused = inside(FIELD, ev);
                s.saved |= inside(BUTTON, ev);
            }
            "text" if s.focused => s.typed.push_str(ev.text.as_deref().unwrap_or("")),
            "key" => {
                let k = ev.key.clone().unwrap_or_default();
                if k == "Backspace" && s.focused {
                    s.typed.pop();
                }
                s.keys.push(k);
            }
            "scroll" => s.scrolled += ev.dy.unwrap_or(0.0),
            _ => {}
        }
        drop(s);
        self.changed.notify_one();
    }

    fn draw(&self) -> Vec<u8> {
        let s = self.seen.lock().unwrap().clone();
        let picture = (s.saved, s.focused, s.typed.clone());
        let mut drawn = self.drawn.lock().unwrap();
        if let Some((_, jpeg)) = drawn.as_ref().filter(|(of, _)| *of == picture) {
            return jpeg.clone();
        }
        let mut px = pixels(if s.saved {
            include_bytes!("saved.png")
        } else {
            include_bytes!("page.png")
        });
        let glyphs = pixels(include_bytes!("glyphs.png"));
        let atlas = 95 * GLYPH;
        let (left, top) = (FIELD[0] as usize + 14, FIELD[1] as usize + 12);
        let mut end = left;
        for c in s.typed.chars().take(66) {
            let i = if (' '..='~').contains(&c) { c as usize - 32 } else { '?' as usize - 32 };
            for y in 0..LINE {
                for x in 0..GLYPH {
                    let from = (y * atlas + i * GLYPH + x) * 3;
                    let to = ((top + y) * WIDTH + end + x) * 3;
                    px[to..to + 3].copy_from_slice(&glyphs[from..from + 3]);
                }
            }
            end += GLYPH;
        }
        if s.focused {
            for y in top..top + LINE {
                let to = (y * WIDTH + end + 1) * 3;
                px[to..to + 6].fill(30);
            }
        }
        let mut jpeg = Vec::new();
        jpeg_encoder::Encoder::new(&mut jpeg, 90)
            .encode(&px, WIDTH as u16, HEIGHT as u16, jpeg_encoder::ColorType::Rgb)
            .expect("jpeg");
        *drawn = Some((picture, jpeg.clone()));
        jpeg
    }
}

fn pixels(png: &[u8]) -> Vec<u8> {
    let mut r = png::Decoder::new(std::io::Cursor::new(png)).read_info().expect("png");
    let mut buf = vec![0; r.output_buffer_size().expect("a size that fits")];
    let info = r.next_frame(&mut buf).expect("png frame");
    let n = info.color_type.samples();
    buf.chunks(n).flat_map(|p| [p[0], p[1], p[2]]).collect()
}

/// The first frame comes at once, later ones when the page changed or a second passed, as a screencast does.
struct Shown(Arc<Page>);

#[async_trait]
impl PageDriver for Shown {
    async fn goto(&self, url: &str) -> DriverResult<()> {
        self.0.seen.lock().unwrap().url = url.into();
        Ok(())
    }
    async fn back(&self) -> DriverResult<()> {
        Ok(())
    }
    async fn url(&self) -> DriverResult<String> {
        Ok(self.0.seen.lock().unwrap().url.clone())
    }
    async fn snapshot(&self) -> DriverResult<Snapshot> {
        Ok(Snapshot::default())
    }
    async fn click(&self, _: &str, _: &periscope_driver::Seal) -> DriverResult<()> {
        Ok(())
    }
    async fn type_text(&self, _: &str, _: &periscope_driver::Seal, _: &str) -> DriverResult<()> {
        Ok(())
    }
    async fn select(&self, _: &str, _: &periscope_driver::Seal, _: &str) -> DriverResult<()> {
        Ok(())
    }
    async fn screenshot_png(&self) -> DriverResult<Vec<u8>> {
        Ok(include_bytes!("page.png").to_vec())
    }
    async fn js_exception_count(&self) -> DriverResult<u32> {
        Ok(0)
    }
    async fn close(&self) -> DriverResult<()> {
        Ok(())
    }
    async fn input(&self, e: &InputEvent) -> DriverResult<()> {
        self.0.act(e);
        Ok(())
    }
    fn frames(&self) -> DriverResult<BoxStream<'static, Vec<u8>>> {
        let later = futures_util::stream::unfold(self.0.clone(), |page| async {
            let _ = tokio::time::timeout(Duration::from_secs(1), page.changed.notified()).await;
            Some((page.draw(), page))
        });
        let page = self.0.clone();
        Ok(futures_util::stream::once(async move { page.draw() }).chain(later).boxed())
    }
}

struct Host(Arc<Mutex<Vec<Arc<Page>>>>);

#[async_trait]
impl ContextHost for Host {
    async fn new_page(&self, _: Option<&StorageState>, _: &periscope::netpolicy::NetPolicy) -> DriverResult<Box<dyn PageDriver>> {
        let page = Arc::new(Page {
            seen: Mutex::default(),
            changed: Notify::new(),
            drawn: Mutex::default(),
        });
        self.0.lock().unwrap().push(page.clone());
        Ok(Box::new(Shown(page)))
    }
    async fn stats(&self) -> DriverResult<(Option<u64>, Option<u64>)> {
        Ok((Some(200 << 20), Some(8 << 30)))
    }
}

struct Wire(Arc<Host>);

#[async_trait]
impl Connector for Wire {
    async fn host(&self, e: Engine) -> DriverResult<Arc<dyn ContextHost>> {
        match e {
            Engine::Chromium => Ok(self.0.clone()),
            _ => Err(Error::Unsupported("not wired".into())),
        }
    }
}

/// A hub that can go away and come back on the same port with its tabs kept, as a box does when its link drops.
pub struct FakeHub {
    pub state: AppState,
    pages: Arc<Mutex<Vec<Arc<Page>>>>,
    addr: SocketAddr,
    server: Mutex<Option<tokio::runtime::Runtime>>,
    _dir: tempfile::TempDir,
}

impl FakeHub {
    pub fn start(port: u16) -> Self {
        Self::published(port, None)
    }

    /// A hub whose people know it as `public`, behind something that ends TLS.
    pub fn published(port: u16, public: Option<&str>) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let pages = Arc::new(Mutex::new(Vec::new()));
        let vars = HashMap::from([(
            "PERISCOPE_ENGINE_CHROMIUM".to_string(),
            "http://127.0.0.1:1".to_string(),
        )]);
        let manager = Manager::new(
            Arc::new(Registry::from_vars(&vars)),
            Arc::new(Wire(Arc::new(Host(pages.clone())))),
            ProfileStore::new(dir.path(), None),
            CostBook::in_memory(),
            dir.path().to_path_buf(),
        );
        let state = AppState {
            manager: Arc::new(manager),
            auth: Arc::new(Auth::new(Some(OWNER.into()), Some(AGENT.into())).with_public_url(public)),
            wwwroot: dir.path().join("www"),
        };
        let probe = std::net::TcpListener::bind(("127.0.0.1", port)).expect("port");
        let addr = probe.local_addr().unwrap();
        let hub = FakeHub {
            state,
            pages,
            addr,
            server: Mutex::new(None),
            _dir: dir,
        };
        hub.listen(probe);
        hub
    }

    pub fn address(&self) -> String {
        format!("http://{}", self.addr)
    }

    pub fn page(&self, i: usize) -> Arc<Page> {
        self.pages.lock().unwrap()[i].clone()
    }

    /// The page follows a link: another address, the same picture.
    pub fn go(&self, i: usize, url: &str) {
        self.page(i).seen.lock().unwrap().url = url.into();
    }

    pub fn seen(&self, i: usize) -> Seen {
        self.page(i).seen.lock().unwrap().clone()
    }

    pub fn up(&self) {
        if self.server.lock().unwrap().is_none() {
            // Bound before `up` returns, so the next request reaches it.
            self.listen(std::net::TcpListener::bind(self.addr).expect("port is still free"));
        }
    }

    fn listen(&self, socket: std::net::TcpListener) {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap();
        socket.set_nonblocking(true).unwrap();
        let listener = {
            let _in = rt.enter();
            tokio::net::TcpListener::from_std(socket).unwrap()
        };
        let app = router(self.state.clone());
        rt.spawn(async move { axum::serve(listener, app).await });
        *self.server.lock().unwrap() = Some(rt);
    }

    /// The person accepts the waiting pairing that shows `code`, as on the hub's page.
    pub fn accept(&self, code: &str) -> bool {
        let devices = self.state.auth.devices();
        let waiting = devices.waiting().into_iter().find(|p| p.code == code);
        waiting.is_some_and(|p| devices.accept(&p.id, "owner").is_ok())
    }

    /// The person removes every paired Mac.
    pub fn remove_devices(&self) {
        let devices = self.state.auth.devices();
        for d in devices.list("owner") {
            devices.remove(&d.id, "owner").expect("remove");
        }
    }

    /// Every connection breaks at once.
    pub fn down(&self) {
        if let Some(rt) = self.server.lock().unwrap().take() {
            rt.shutdown_background();
        }
    }

    /// Opens a tab as an agent would and puts it on `url`.
    pub async fn open(&self, purpose: &str, url: &str) -> String {
        let r = reqwest::Client::builder()
            // One test binary names dead proxies in its environment.
            .no_proxy()
            .build()
            .unwrap()
            .post(format!("{}/api/sessions", self.address()))
            .bearer_auth(OWNER)
            .json(&serde_json::json!({"engine": "chromium", "purpose": purpose, "policy": "act"}))
            .send()
            .await
            .unwrap();
        assert_eq!(r.status(), 201, "{}", r.text().await.unwrap());
        let v: serde_json::Value = r.json().await.unwrap();
        self.pages.lock().unwrap().last().unwrap().seen.lock().unwrap().url = url.into();
        v["id"].as_str().unwrap().to_string()
    }
}

impl Drop for FakeHub {
    fn drop(&mut self) {
        self.down();
    }
}
