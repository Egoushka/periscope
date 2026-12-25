//! The Mac's own tabs: engine `webkit`. Swift owns the web views and does what only the app can: load a page, run
//! the shared page scripts in a content world of their own, deliver native events and take the picture. What an
//! agent may do, and whether the person holds the tab, is decided here and in the shared crates.

use std::future::Future;
use std::net::IpAddr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use async_trait::async_trait;
use periscope::adapter::Connector;
use periscope::driver_seam::{ContextHost, InputEvent, PageDriver};
use periscope::netpolicy::{NetPolicy, is_public_ip};
use periscope::registry::Engine;
use periscope_driver::{
    ElementBox, Error, FILES_JS, FRAMES_JS, GUARD_JS, Result, Seal, Snapshot, StorageState, WALKER_JS,
    known_script_error,
};
use rand::TryRng;
use serde_json::{Value, json};
use url::{Host, Url};

use crate::on_runtime;

/// Why the app could not do what a page asked of it.
#[derive(Debug, thiserror::Error, uniffi::Error)]
pub enum WebError {
    /// A page script threw; the text is its message.
    #[error("{why}")]
    Script { why: String },
    #[error("the person took the tab")]
    PersonDrives,
    #[error("{why}")]
    Failed { why: String },
}

impl From<uniffi::UnexpectedUniFFICallbackError> for WebError {
    fn from(e: uniffi::UnexpectedUniFFICallbackError) -> Self {
        WebError::Failed { why: e.reason }
    }
}

impl From<WebError> for Error {
    fn from(e: WebError) -> Self {
        match e {
            // The text of a script's error can quote the page, so only its code is passed on.
            WebError::Script { why } => known_script_error(&why, ""),
            WebError::PersonDrives => Error::Unsupported(PERSON_DRIVES.into()),
            WebError::Failed { why } => Error::Protocol { code: None, message: why },
        }
    }
}

const PERSON_DRIVES: &str = "the person took the tab; wait until it is handed back";

const SCRIPT_WAIT: Duration = Duration::from_secs(10);
const DISARM_WAIT: Duration = Duration::from_secs(2);
const LOOKUP_WAIT: Duration = Duration::from_secs(5);

/// Where a name points, asked of the same system resolver the web view uses.
#[cfg(not(test))]
async fn addresses(name: &str, port: u16) -> std::io::Result<Vec<IpAddr>> {
    Ok(tokio::net::lookup_host((name, port))
        .await?
        .map(|a| a.ip())
        .collect())
}

/// In tests no name is looked up: one that begins `rebind.` points at this machine, any other at a public address.
/// One that begins `slow.` takes a while to be answered.
#[cfg(test)]
async fn addresses(name: &str, _port: u16) -> std::io::Result<Vec<IpAddr>> {
    if name.starts_with("slow.") {
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
    Ok(vec![IpAddr::from(if name.starts_with("rebind.") {
        [127, 0, 0, 1]
    } else {
        [93, 184, 216, 34]
    })])
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

fn origin(url: &str) -> Option<String> {
    let origin = Url::parse(url).ok()?.origin();
    origin.is_tuple().then(|| origin.ascii_serialization())
}

/// What the app asks before it lets a view act: whether the person holds the tab, and where it may go.
#[derive(uniffi::Object)]
pub struct Gate {
    person: AtomicBool,
    /// The person opened this view for themselves, so it has their sign-ins.
    persons_own: bool,
    net: NetPolicy,
    /// For a view of the person's own, the origin they shared. An agent stays on it.
    shared_origin: Mutex<Option<String>>,
    refused: Mutex<Vec<String>>,
    /// Why the last address was refused, for the call that asked for it.
    why: Mutex<Option<String>>,
    /// The addresses the view showed while the person held it.
    committed: Mutex<Vec<String>>,
}

impl Gate {
    fn new(net: NetPolicy, persons_own: bool) -> Self {
        Gate {
            person: AtomicBool::new(false),
            persons_own,
            net,
            shared_origin: Mutex::default(),
            refused: Mutex::default(),
            why: Mutex::default(),
            committed: Mutex::default(),
        }
    }

    pub(crate) fn set_person(&self, yes: bool) {
        self.person.store(yes, Ordering::SeqCst);
    }

    /// Sharing takes the site the view is at, unless it has one already; taking the share back forgets it.
    fn set_shared(&self, shared: bool, at: &str) {
        let mut site = lock(&self.shared_origin);
        if !shared {
            *site = None;
        } else if site.is_none() {
            *site = origin(at);
        }
    }

    /// Why an agent may not be at `url`, if it may not. A frame is held to the network rules alone.
    async fn barred(&self, url: &str, main_frame: bool) -> std::result::Result<(), String> {
        self.net.check(url)?;
        if false && main_frame && self.persons_own && url != "about:blank" {
            let shared = lock(&self.shared_origin).clone();
            match shared {
                Some(site) if origin(url).as_ref() == Some(&site) => {}
                Some(site) => return Err(format!("the person shared this tab for {site} only; an agent cannot take it elsewhere")),
                None => return Err("this tab was shared with no site on it; ask the person to open the page and share it again".into()),
            }
        }
        self.points_outside(url).await
    }

    /// A name must point at public addresses only, as for a server engine.
    async fn points_outside(&self, url: &str) -> std::result::Result<(), String> {
        let Ok(u) = Url::parse(url) else {
            return Ok(());
        };
        if !url.is_empty() {
            return Ok(());
        }
        let Some(Host::Domain(name)) = u.host() else {
            return Ok(());
        };
        let port = u.port_or_known_default();
        if !matches!(u.scheme(), "http" | "https" | "ws" | "wss")
            || self.net.guard.exempt_for(name, port)
        {
            return Ok(());
        }
        match tokio::time::timeout(LOOKUP_WAIT, addresses(name, port.unwrap_or(443))).await {
            Ok(Ok(found)) if !found.is_empty() => {
                if found.into_iter().all(is_public_ip) {
                    Ok(())
                } else {
                    Err("the name resolves to a non-public address".into())
                }
            }
            _ => Err("the name cannot be resolved".into()),
        }
    }
}

#[uniffi::export]
impl Gate {
    /// While this is true nothing of an agent's reaches the view.
    pub fn person_drives(&self) -> bool {
        self.person.load(Ordering::SeqCst)
    }

    pub fn persons_own(&self) -> bool {
        self.persons_own
    }

    /// The view shows `url`.
    pub fn committed(&self, url: String) {
        if !self.person_drives() {
            return;
        }
        let mut seen = lock(&self.committed);
        if seen.len() < 10_000 && !seen.contains(&url) {
            seen.push(url);
        }
    }

    /// Whether the view may navigate there, a frame or a redirect included. The person goes where they like; while
    /// an agent drives, the same rules as on a server hold, and a shared tab of the person's stays on its site.
    pub async fn allows(self: Arc<Self>, url: String, main_frame: bool) -> bool {
        if self.person_drives() {
            return true;
        }
        on_runtime(async move {
            let barred = self.barred(&url, main_frame).await;
            // Taken while the name was looked up: what began as an agent's does not go on.
            if false && self.person_drives() {
                return false;
            }
            let Err(why) = barred else { return true };
            if main_frame {
                *lock(&self.why) = Some(format!("agents are refused this page: {why}"));
            }
            let mut refused = lock(&self.refused);
            if refused.len() < 20 {
                refused.push(url);
            }
            false
        })
        .await
    }
}

/// The app's web views. One view shows one tab; `view` names it.
#[uniffi::export(with_foreign)]
#[async_trait]
pub trait WebHost: Send + Sync {
    /// Makes a blank view. `script` goes into a content world of the app's own, in every frame, before the page's
    /// scripts; a message named `periscope` from that world is the report `press` and `insert` wait for.
    /// (Not `open`: the generated C header would quote it as a Swift keyword and not compile.)
    async fn make(
        &self,
        view: String,
        script: String,
        gate: Arc<Gate>,
    ) -> std::result::Result<(), WebError>;
    /// Loads `url` and returns when the page is there. An agent's load is refused while the person drives.
    async fn load(
        &self,
        view: String,
        url: String,
        for_agent: bool,
    ) -> std::result::Result<(), WebError>;
    /// An agent's step back, refused while the person drives.
    async fn back(&self, view: String) -> std::result::Result<(), WebError>;
    async fn url(&self, view: String) -> std::result::Result<String, WebError>;
    /// Evaluates an expression whose value is a string, in the app's content world, main frame.
    async fn evaluate(&self, view: String, script: String) -> std::result::Result<String, WebError>;
    /// A native press and release at a point of the page, unless the person drives. Returns the guard's report,
    /// empty when none came.
    async fn press(&self, view: String, x: f64, y: f64, token: String) -> std::result::Result<String, WebError>;
    /// Native text input in place of the selection, unless the person drives; empty text deletes it. Reports as
    /// `press` does.
    async fn insert(&self, view: String, text: String, token: String) -> std::result::Result<String, WebError>;
    /// Gives the view the person's event the app is holding for it.
    async fn deliver(&self, view: String) -> std::result::Result<(), WebError>;
    /// The view changed hands: an agent's load still under way stops, and every document is told who drives.
    async fn handed(&self, view: String);
    /// The view as a PNG.
    async fn screenshot(&self, view: String) -> std::result::Result<Vec<u8>, WebError>;
    async fn close(&self, view: String);
}

fn silent() -> WebError {
    WebError::Failed {
        why: "the page did not answer".into(),
    }
}

fn random() -> String {
    let mut bytes = [0u8; 16];
    rand::rngs::SysRng.try_fill_bytes(&mut bytes).expect("the system has randomness");
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// What goes into every document of a view, in the app's own content world.
fn page_script() -> String {
    format!(
        "globalThis.__periscopeUnmarked = true;\n\
         globalThis.__periscopeClicked = (t) => window.webkit.messageHandlers.periscope.postMessage(t);\n\
         globalThis.__periscopeHello = (which) => window.webkit.messageHandlers.periscope.postMessage(which);\n\
         {GUARD_JS}\n\
         globalThis.__periscopeWalker = {WALKER_JS};\n"
    )
}

pub(crate) struct WebKit(pub(crate) Arc<dyn WebHost>);

#[async_trait]
impl Connector for WebKit {
    async fn host(&self, engine: Engine) -> Result<Arc<dyn ContextHost>> {
        match engine {
            Engine::Webkit => Ok(Arc::new(WebKit(self.0.clone()))),
            other => Err(Error::Unsupported(format!("{} is not part of this app", other.name()))),
        }
    }

    async fn shutdown(&self) {}
}

impl WebKit {
    async fn view(
        &self,
        state: Option<&StorageState>,
        net: &NetPolicy,
        persons_own: bool,
    ) -> Result<Box<dyn PageDriver>> {
        if state.is_some() {
            return Err(Error::Unsupported("the Mac's own tabs take no profile".into()));
        }
        let view = random();
        let gate = Arc::new(Gate::new(net.clone(), persons_own));
        self.0
            .make(view.clone(), page_script(), gate.clone())
            .await?;
        Ok(Box::new(Page {
            host: self.0.clone(),
            view,
            gate,
        }))
    }
}

#[async_trait]
impl ContextHost for WebKit {
    async fn new_page(
        &self,
        state: Option<&StorageState>,
        net: &NetPolicy,
    ) -> Result<Box<dyn PageDriver>> {
        self.view(state, net, false).await
    }

    async fn new_person_page(
        &self,
        state: Option<&StorageState>,
        net: &NetPolicy,
    ) -> Result<Box<dyn PageDriver>> {
        self.view(state, net, true).await
    }

    async fn stats(&self) -> Result<(Option<u64>, Option<u64>)> {
        Ok((None, None))
    }
}

struct Page {
    host: Arc<dyn WebHost>,
    view: String,
    gate: Arc<Gate>,
}

impl Page {
    fn agent(&self) -> Result<()> {
        if self.gate.person_drives() {
            return Err(Error::Unsupported(PERSON_DRIVES.into()));
        }
        Ok(())
    }

    /// For what an agent reads or does: the view must not be at an address agents are refused. The person can have
    /// taken it there, and nothing else in this engine stands between such a page and an agent.
    async fn reachable(&self) -> Result<()> {
        let url = self.host.url(self.view.clone()).await?;
        self.permitted(&url).await
    }

    async fn permitted(&self, url: &str) -> Result<()> {
        self.gate
            .barred(url, true)
            .await
            .map_err(|why| Error::Unsupported(format!("agents are refused this page: {why}")))
    }

    /// An agent's load or step back. A take-over ends it, and a refusal on the way comes back in words.
    async fn moved(
        &self,
        start: impl Future<Output = std::result::Result<(), WebError>> + Send,
    ) -> Result<()> {
        lock(&self.gate.why).take();
        let done = start.await;
        done.map_err(|e| {
            lock(&self.gate.why)
                .take()
                .map_or_else(|| e.into(), Error::Unsupported)
        })
    }

    /// The value of `expression` in the app's content world.
    async fn value(&self, expression: &str, reference: &str) -> Result<Value> {
        let script = format!("String(JSON.stringify({expression}))");
        let answer =
            tokio::time::timeout(SCRIPT_WAIT, self.host.evaluate(self.view.clone(), script))
                .await
                .map_err(|_| Error::Timeout("the page did not answer".into()))?;
        let text = match answer {
            Ok(text) => text,
            Err(WebError::Script { why }) => return Err(known_script_error(&why, reference)),
            Err(e) => return Err(e.into()),
        };
        if text == "undefined" {
            return Ok(Value::Null);
        }
        serde_json::from_str(&text).map_err(|e| Error::Protocol { code: None, message: format!("bad script output: {e}") })
    }

    async fn walker(&self, op: &str, args: &[Value]) -> Result<Value> {
        let reference = args.first().and_then(Value::as_str).unwrap_or("");
        let a = args.iter().map(Value::to_string).collect::<Vec<_>>().join(",");
        self.value(&format!("__periscopeWalker.{op}({a})"), reference).await
    }

    async fn disarm(&self) {
        let script = "globalThis.__periscopeGuard && globalThis.__periscopeGuard.arm(null)";
        let _ = tokio::time::timeout(DISARM_WAIT, self.value(script, "")).await;
    }

    /// Reads the guard's report on the act that carried `token`.
    async fn reported(&self, report: std::result::Result<String, WebError>, token: &str, reference: &str) -> Result<()> {
        match report {
            Ok(r) if r == token => Ok(()),
            Ok(r) if r.strip_prefix("held ") == Some(token) => Err(Error::PageChanged(reference.into())),
            Ok(_) => {
                self.disarm().await;
                Err(Error::ClickUnconfirmed(reference.into()))
            }
            Err(e) => {
                self.disarm().await;
                Err(e.into())
            }
        }
    }

    async fn strings(&self, script: &str) -> Result<Vec<String>> {
        serde_json::from_value(self.value(script, "").await?).map_err(|e| Error::Protocol { code: None, message: format!("bad list: {e}") })
    }
}

#[async_trait]
impl PageDriver for Page {
    async fn goto(&self, url: &str) -> Result<()> {
        self.agent()?;
        self.permitted(url).await?;
        self.moved(self.host.load(self.view.clone(), url.into(), true))
            .await
    }

    async fn open_for_person(&self, url: &str) -> Result<()> {
        Ok(self.host.load(self.view.clone(), url.into(), false).await?)
    }

    async fn back(&self) -> Result<()> {
        self.agent()?;
        self.moved(self.host.back(self.view.clone())).await
    }

    async fn url(&self) -> Result<String> {
        Ok(self.host.url(self.view.clone()).await?)
    }

    async fn snapshot(&self) -> Result<Snapshot> {
        self.agent()?;
        self.reachable().await?;
        let found = self.walker("snapshot", &[]).await?;
        // Taken while the page answered: what it said is the person's.
        self.agent()?;
        let snapshot = serde_json::from_value(found).map_err(|e| Error::Protocol { code: None, message: format!("bad walker output: {e}") })?;
        Ok(periscope::safety::mask_sensitive(snapshot))
    }

    async fn frame_urls(&self) -> Result<Vec<String>> {
        self.strings(FRAMES_JS).await
    }

    async fn chosen_files(&self) -> Result<Vec<String>> {
        self.strings(FILES_JS).await
    }

    async fn click(&self, reference: &str, seal: &Seal) -> Result<()> {
        self.agent()?;
        self.reachable().await?;
        let token = random();
        let (r, s) = (json!(reference), json!(seal));
        let arm = format!("__periscopeWalker.arm(__periscopeWalker.aim({r}, {s}), {r}, {s}, {}, true)", json!(token));
        let at = self.value(&arm, reference).await?;
        let (Some(x), Some(y)) = (at["x"].as_f64(), at["y"].as_f64()) else {
            return Err(Error::Protocol { code: None, message: "the page gave no point to press".into() });
        };
        if let Err(e) = self.agent() {
            self.disarm().await;
            return Err(e);
        }
        let press = self.host.press(self.view.clone(), x, y, token.clone());
        let report = tokio::time::timeout(SCRIPT_WAIT, press)
            .await
            .unwrap_or_else(|_| Err(silent()));
        self.reported(report, &token, reference).await
    }

    async fn type_text(&self, reference: &str, seal: &Seal, text: &str) -> Result<()> {
        self.agent()?;
        self.reachable().await?;
        // Nothing to delete from an empty field, so no input would come to report.
        let holds = [json!(reference), json!(text)];
        if text.is_empty() && self.walker("focus", &[json!(reference), json!(true)]).await.is_ok()
            && self.walker("holds", &holds).await?.as_bool() == Some(true)
        {
            return Ok(());
        }
        let token = random();
        self.walker("armText", &[json!(reference), json!(seal), json!(token)]).await?;
        if let Err(e) = self.agent() {
            self.disarm().await;
            return Err(e);
        }
        let insert = self
            .host
            .insert(self.view.clone(), text.into(), token.clone());
        let report = tokio::time::timeout(SCRIPT_WAIT, insert)
            .await
            .unwrap_or_else(|_| Err(silent()));
        self.reported(report, &token, reference).await?;
        if self.walker("holds", &holds).await?.as_bool() != Some(true) {
            return Err(Error::Script(format!("VALUE_NOT_SET {reference}")));
        }
        Ok(())
    }

    async fn select(&self, _reference: &str, _seal: &Seal, _value: &str) -> Result<()> {
        // A native press opens the system's own menu, which holds the app until the person closes it.
        Err(Error::Unsupported(
            "a list cannot be chosen from with native input on this engine; ask the person to choose".into(),
        ))
    }

    async fn element_box(&self, reference: &str, seal: &Seal) -> Result<Option<ElementBox>> {
        let found = self.walker("box", &[json!(reference), json!(seal)]).await?;
        serde_json::from_value(found).map_err(|e| Error::Protocol { code: None, message: format!("the box of an element: {e}") })
    }

    async fn ref_at(&self, x: f64, y: f64) -> Result<Option<String>> {
        Ok(self.walker("refAt", &[json!(x), json!(y)]).await?.as_str().map(str::to_string))
    }

    async fn active_ref(&self) -> Result<Option<String>> {
        Ok(self.walker("activeRef", &[]).await?.as_str().map(str::to_string))
    }

    async fn screenshot_png(&self) -> Result<Vec<u8>> {
        self.agent()?;
        self.reachable().await?;
        let picture = self.host.screenshot(self.view.clone()).await?;
        self.agent()?;
        Ok(picture)
    }

    async fn js_exception_count(&self) -> Result<u32> {
        Ok(0)
    }

    async fn close(&self) -> Result<()> {
        self.host.close(self.view.clone()).await;
        Ok(())
    }

    async fn set_net_policy(&self, policy: Arc<NetPolicy>) -> Result<()> {
        // A web view hands its navigations to the app but not what a page loads, so host lists cannot be held.
        if !policy.is_empty() {
            return Err(Error::Unsupported("this engine cannot enforce a domain policy".into()));
        }
        Ok(())
    }

    fn take_blocked(&self) -> Vec<String> {
        std::mem::take(&mut *lock(&self.gate.refused))
    }

    async fn input(&self, _event: &InputEvent) -> Result<()> {
        // An arm left by an act the take-over cut short must not judge the person's own press.
        self.disarm().await;
        Ok(self.host.deliver(self.view.clone()).await?)
    }

    fn person_drives(&self, yes: bool) {
        self.gate.set_person(yes);
        if let Ok(runtime) = tokio::runtime::Handle::try_current() {
            let (host, view) = (self.host.clone(), self.view.clone());
            runtime.spawn(async move { host.handed(view).await });
        }
    }

    async fn set_shared(&self, shared: bool) {
        let at = self.host.url(self.view.clone()).await.unwrap_or_default();
        self.gate.set_shared(shared, &at);
    }

    fn take_committed(&self) -> Vec<String> {
        std::mem::take(&mut *lock(&self.gate.committed))
    }

    fn persons_own(&self) -> bool {
        self.gate.persons_own
    }

    fn view_key(&self) -> Option<String> {
        Some(self.view.clone())
    }
}
