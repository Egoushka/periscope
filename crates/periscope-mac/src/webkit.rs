//! The Mac's own tabs: engine `webkit`. Swift owns the web views and does what only the app can: load a page, run
//! the shared page scripts in a content world of their own, deliver native events and take the picture. What an
//! agent may do, and whether the person holds the tab, is decided here and in the shared crates.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use periscope::adapter::Connector;
use periscope::driver_seam::{ContextHost, InputEvent, PageDriver};
use periscope::netpolicy::NetPolicy;
use periscope::registry::Engine;
use periscope_driver::{
    ElementBox, Error, FILES_JS, FRAMES_JS, GUARD_JS, Result, Seal, Snapshot, StorageState, WALKER_JS,
    known_script_error,
};
use rand::TryRng;
use serde_json::{Value, json};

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

/// What the app asks before it lets a view act: whether the person holds the tab, and where it may go.
#[derive(uniffi::Object)]
pub struct Gate {
    person: AtomicBool,
    net: NetPolicy,
    refused: Mutex<Vec<String>>,
}

impl Gate {
    pub(crate) fn set_person(&self, yes: bool) {
        self.person.store(yes, Ordering::SeqCst);
    }
}

#[uniffi::export]
impl Gate {
    /// While this is true nothing of an agent's reaches the view.
    pub fn person_drives(&self) -> bool {
        self.person.load(Ordering::SeqCst)
    }

    /// Whether the view may navigate there, a frame or a redirect included. The person goes where they like; while
    /// an agent drives, the same rules as on a server hold.
    pub fn allows(&self, url: String) -> bool {
        if self.person_drives() {
            return true;
        }
        let ok = self.net.check(&url).is_ok();
        if !ok {
            let mut refused = self.refused.lock().unwrap_or_else(|e| e.into_inner());
            if refused.len() < 20 {
                refused.push(url);
            }
        }
        ok
    }
}

/// The app's web views. One view shows one tab; `view` names it.
#[uniffi::export(with_foreign)]
#[async_trait]
pub trait WebHost: Send + Sync {
    /// Makes a blank view. `script` goes into a content world of the app's own, in every frame, before the page's
    /// scripts; a message named `periscope` from that world is the report `press` and `insert` wait for.
    /// (Not `open`: the generated C header would quote it as a Swift keyword and not compile.)
    async fn make(&self, view: String, script: String, gate: Arc<Gate>) -> std::result::Result<(), WebError>;
    /// Loads `url` and returns when the page is there.
    async fn load(&self, view: String, url: String) -> std::result::Result<(), WebError>;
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
    /// The view as a PNG.
    async fn screenshot(&self, view: String) -> std::result::Result<Vec<u8>, WebError>;
    async fn close(&self, view: String);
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

#[async_trait]
impl ContextHost for WebKit {
    async fn new_page(&self, state: Option<&StorageState>, net: &NetPolicy) -> Result<Box<dyn PageDriver>> {
        if state.is_some() {
            return Err(Error::Unsupported("the Mac's own tabs take no profile".into()));
        }
        let view = random();
        let gate = Arc::new(Gate { person: AtomicBool::new(false), net: net.clone(), refused: Mutex::default() });
        self.0.make(view.clone(), page_script(), gate.clone()).await?;
        Ok(Box::new(Page { host: self.0.clone(), view, gate }))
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
        self.gate.net.check(&url).map_err(|why| Error::Unsupported(format!("agents are refused this page: {why}")))
    }

    /// The value of `expression` in the app's content world.
    async fn value(&self, expression: &str, reference: &str) -> Result<Value> {
        let script = format!("String(JSON.stringify({expression}))");
        let text = match self.host.evaluate(self.view.clone(), script).await {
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
        let _ = self.value("globalThis.__periscopeGuard && globalThis.__periscopeGuard.arm(null)", "").await;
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
        Ok(self.host.load(self.view.clone(), url.into()).await?)
    }

    async fn back(&self) -> Result<()> {
        Ok(self.host.back(self.view.clone()).await?)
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
        let report = self.host.press(self.view.clone(), x, y, token.clone()).await;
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
        let report = self.host.insert(self.view.clone(), text.into(), token.clone()).await;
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
        std::mem::take(&mut *self.gate.refused.lock().unwrap_or_else(|e| e.into_inner()))
    }

    async fn input(&self, _event: &InputEvent) -> Result<()> {
        // An arm left by an act the take-over cut short must not judge the person's own press.
        self.disarm().await;
        Ok(self.host.deliver(self.view.clone()).await?)
    }

    fn person_drives(&self, yes: bool) {
        self.gate.set_person(yes);
    }

    fn taken(&self) -> bool {
        self.gate.person_drives()
    }

    fn view_key(&self) -> Option<String> {
        Some(self.view.clone())
    }
}
