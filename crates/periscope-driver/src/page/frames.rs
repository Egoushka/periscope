//! Child frames for a caller that owns the page it drives (the test library). A same-process frame is reached through
//! its document object, an out-of-process frame through its own protocol session.

use std::sync::Arc;
use std::time::Duration;

use serde_json::{json, Value};

use super::{script_result, Page};
use crate::error::{Error, Result};

/// One frame's document, as it was when it was entered. A navigation of the frame ends it: calls then answer
/// with a protocol error, and the caller enters the frame again.
#[derive(Clone)]
pub struct FrameRef {
    inner: Arc<FrameInner>,
}

struct FrameInner {
    page: Page,
    session: String,
    /// The document's object id. `None` for the root document of an out-of-process frame's session.
    document: Option<String>,
}

impl Drop for FrameInner {
    fn drop(&mut self) {
        let (Some(id), Ok(rt)) = (self.document.take(), tokio::runtime::Handle::try_current()) else { return };
        let (page, session) = (self.page.clone(), std::mem::take(&mut self.session));
        rt.spawn(async move {
            let _ = page.inner.browser.conn.call("Runtime.releaseObject", json!({"objectId": id}), Some(&session)).await;
        });
    }
}

/// What Chromium answers about a document that is no longer its frame's.
const DOCUMENT_REPLACED: [&str; 2] = ["Node with given id does not belong to the document", "No node with given id found"];

/// What an element turned out to be when a frame was looked for behind it.
pub enum FrameLookup {
    Entered(FrameRef),
    /// The element is a frame whose document is not there yet, or the element is gone.
    NotReady,
    /// The element is not an iframe; its lower-case tag name.
    NotAFrame(String),
}

impl Page {
    fn session_of<'a>(&'a self, frame: Option<&'a FrameRef>) -> &'a str {
        frame.map_or(&self.inner.session, |f| &f.inner.session)
    }

    async fn frame_eval(&self, frame: Option<&FrameRef>, expression: &str, by_value: bool, timeout: Duration) -> Result<Value> {
        let session = self.session_of(frame);
        let (method, params) = match frame.and_then(|f| f.inner.document.as_deref()) {
            Some(document) => (
                "Runtime.callFunctionOn",
                json!({"functionDeclaration": format!("function() {{ return ({expression}\n); }}"), "objectId": document, "awaitPromise": true, "returnByValue": by_value, "userGesture": true}),
            ),
            None => ("Runtime.evaluate", json!({"expression": expression, "awaitPromise": true, "returnByValue": by_value, "userGesture": true})),
        };
        self.frame_call(session, method, params, timeout).await
    }

    /// A call on a frame's session. Chromium never answers a call whose session is detached (the frame was removed or
    /// moved to another process), so the detach ends it.
    async fn frame_call(&self, session: &str, method: &str, params: Value, timeout: Duration) -> Result<Value> {
        let call = self.inner.browser.conn.call_timeout(method, params, Some(session), timeout);
        if session == self.inner.session {
            return call.await;
        }
        let mut changed = self.inner.net.subscribe();
        let gone = async {
            while self.inner.state.lock().unwrap().child_sessions.contains(session) {
                if changed.changed().await.is_err() {
                    break;
                }
            }
        };
        tokio::select! {
            r = call => r,
            _ = gone => Err(Error::protocol("the frame navigated or closed")),
        }
    }

    /// `evaluate_trusted` in a frame (the main frame when `None`), in the frame's own world.
    pub async fn evaluate_trusted_in(&self, frame: Option<&FrameRef>, expression: &str, timeout: Duration) -> Result<Value> {
        script_result(self.frame_eval(frame, expression, true, timeout).await?)
    }

    /// Evaluates `expression` to an element and answers a reference to it as an object id of the frame's session.
    /// `None` when it is not an object. The caller releases it with `release_element`.
    pub async fn element_object(&self, frame: Option<&FrameRef>, expression: &str, timeout: Duration) -> Result<Option<String>> {
        let r = self.frame_eval(frame, expression, false, timeout).await?;
        let id = r["result"]["objectId"].as_str().map(str::to_string);
        script_result(r)?;
        Ok(id)
    }

    pub async fn release_element(&self, frame: Option<&FrameRef>, object: &str) {
        let _ = self.inner.browser.conn.call("Runtime.releaseObject", json!({"objectId": object}), Some(self.session_of(frame))).await;
    }

    /// One raw protocol call on the session a frame lives in.
    pub async fn protocol_call_in(&self, frame: Option<&FrameRef>, method: &str, params: Value) -> Result<Value> {
        self.frame_call(self.session_of(frame), method, params, self.timeout()).await
    }

    /// Enters the frame of the iframe element that `expression` evaluates to in `parent`.
    pub async fn enter_frame(&self, parent: Option<&FrameRef>, expression: &str, timeout: Duration) -> Result<FrameLookup> {
        let session = self.session_of(parent).to_string();
        let Some(element) = self.element_object(parent, expression, timeout).await? else { return Ok(FrameLookup::NotReady) };
        let described = self.frame_call(&session, "DOM.describeNode", json!({"objectId": element}), timeout).await;
        self.release_element(parent, &element).await;
        let node = described?["node"].take();
        let tag = node["nodeName"].as_str().unwrap_or("").to_ascii_lowercase();
        if tag != "iframe" && tag != "frame" {
            return Ok(FrameLookup::NotAFrame(tag));
        }
        if let Some(document) = node["contentDocument"]["backendNodeId"].as_i64() {
            let r = match self.frame_call(&session, "DOM.resolveNode", json!({"backendNodeId": document}), timeout).await {
                // The frame went on to its next document after it was described.
                Err(Error::Protocol { message, .. }) if DOCUMENT_REPLACED.iter().any(|p| message.contains(p)) => return Ok(FrameLookup::NotReady),
                r => r?,
            };
            return Ok(match r["object"]["objectId"].as_str() {
                Some(id) => FrameLookup::Entered(FrameRef { inner: Arc::new(FrameInner { page: self.clone(), session, document: Some(id.to_string()) }) }),
                None => FrameLookup::NotReady,
            });
        }
        let own = node["frameId"].as_str().and_then(|f| self.inner.state.lock().unwrap().frame_sessions.get(f).cloned());
        Ok(match own {
            Some(session) => FrameLookup::Entered(FrameRef { inner: Arc::new(FrameInner { page: self.clone(), session, document: None }) }),
            None => FrameLookup::NotReady,
        })
    }
}
