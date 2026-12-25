//! The browser behind two traits so the control plane is testable without one.
//! The adapter to `periscope-driver` implements these later.
use async_trait::async_trait;
use futures_util::stream::BoxStream;
use periscope_driver::{Device, Error, Snapshot, StorageState};

use crate::netpolicy::NetPolicy;
use crate::safety::{self, Policy, Write};

pub type DriverResult<T> = std::result::Result<T, Error>;

#[async_trait]
pub trait PageDriver: Send + Sync {
    async fn goto(&self, url: &str) -> DriverResult<()>;
    async fn back(&self) -> DriverResult<()>;
    async fn url(&self) -> DriverResult<String>;
    /// Always a fresh walk of the page.
    async fn snapshot(&self) -> DriverResult<Snapshot>;
    async fn click(&self, reference: &str) -> DriverResult<()>;
    async fn type_text(&self, reference: &str, text: &str) -> DriverResult<()>;
    async fn select(&self, reference: &str, value: &str) -> DriverResult<()>;
    /// Submits the form of this element, as Enter in a field does.
    async fn submit(&self, _reference: &str) -> DriverResult<()> {
        Err(Error::Unsupported("this engine cannot submit a form".into()))
    }
    /// The ref of the element at a viewport point, for recording what a person clicks.
    async fn ref_at(&self, _x: f64, _y: f64) -> DriverResult<Option<String>> {
        Ok(None)
    }
    /// The ref of the focused element, for recording what a person types.
    async fn active_ref(&self) -> DriverResult<Option<String>> {
        Ok(None)
    }
    async fn screenshot_png(&self) -> DriverResult<Vec<u8>>;
    /// Uncaught page exceptions since the last navigation.
    async fn js_exception_count(&self) -> DriverResult<u32>;
    async fn close(&self) -> DriverResult<()>;
    /// Page text as shown to agents; engines without a node tree (fetch) override it.
    async fn snapshot_text(&self) -> DriverResult<String> {
        Ok(self.snapshot().await?.text())
    }
    /// Navigate this session's page to `url`, wait for a bounded network-idle quiet period and
    /// return the rendered DOM. Engines without a browser (the fetch tier) keep the refusal.
    async fn render_page(&self, _url: &str) -> DriverResult<RenderedPage> {
        Err(Error::Unsupported("this engine cannot render pages".into()))
    }
    /// Cookies and storage of this page's context, for saving a profile.
    async fn export_state(&self) -> DriverResult<StorageState> {
        Err(Error::Unsupported(
            "this engine cannot export its state".into(),
        ))
    }
    /// A throwaway page shown as `device`, in a context of its own holding copies of `state` (this page's cookies
    /// and storage), with `net` already in force. Nothing it does reaches this page. The caller loads and closes it.
    async fn device_page(
        &self,
        _device: &Device,
        _state: &StorageState,
        _net: std::sync::Arc<NetPolicy>,
    ) -> DriverResult<Box<dyn PageDriver>> {
        Err(Error::Unsupported(
            "this engine cannot show a page as another device; open the session on chromium".into(),
        ))
    }
    /// Refuses every request the policy forbids, at the network level; errors when the engine cannot (the session must not open).
    async fn set_net_policy(&self, _policy: std::sync::Arc<NetPolicy>) -> DriverResult<()> {
        Err(Error::Unsupported(
            "this engine cannot enforce a domain policy".into(),
        ))
    }
    /// URLs refused by the policy since the last call.
    fn take_blocked(&self) -> Vec<String> {
        Vec::new()
    }
    /// Raw input from the person driving; viewport pixels.
    async fn input(&self, _event: &InputEvent) -> DriverResult<()> {
        Err(Error::Unsupported("this engine takes no raw input".into()))
    }
    /// Files this session's pages downloaded, held in quarantine; none on an engine that downloads nothing.
    async fn downloads(&self) -> DriverResult<Vec<Download>> {
        Ok(Vec::new())
    }
    /// The content of one quarantined file, for the person only.
    async fn download_content(&self, _id: &str) -> DriverResult<ByteStream> {
        Err(Error::Unsupported("this engine downloads nothing".into()))
    }
    /// The page's pictures (jpeg) for one viewer: the current one first, then newer ones. Ends with the connection.
    fn frames(&self) -> DriverResult<BoxStream<'static, Vec<u8>>> {
        Err(Error::Unsupported("this engine has no screencast".into()))
    }
}

/// Bytes on their way to the person.
pub type ByteStream = std::pin::Pin<
    Box<dyn futures_util::Stream<Item = Result<axum::body::Bytes, std::io::Error>> + Send>,
>;

/// A quarantined file. This is all an agent is ever told about it; there is no path.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct Download {
    pub id: String,
    /// Chosen by the page, so untrusted.
    pub name: String,
    pub size: u64,
    pub sha256: String,
}

pub use periscope_http::request::RenderedPage;

pub use periscope_core::wire::InputEvent;

/// One engine connection that can hold several isolated contexts.
#[async_trait]
pub trait ContextHost: Send + Sync {
    /// New isolated context with one page, seeded from `state` when given. With host rules in `net`, the context's
    /// only way out must already hold them when this returns, or it is an error.
    async fn new_page(
        &self,
        state: Option<&StorageState>,
        net: &NetPolicy,
    ) -> DriverResult<Box<dyn PageDriver>>;
    /// Engine process memory (rss, limit) as reported by its stats port.
    async fn stats(&self) -> DriverResult<(Option<u64>, Option<u64>)>;
    /// Says goodbye to the engine so it frees whatever this connection held (a BiDi session).
    async fn disconnect(&self) {}
    /// True when the connection behind this host is gone and a new one must be made.
    fn closed(&self) -> bool {
        false
    }
}

#[derive(Debug, thiserror::Error)]
pub enum GuardError {
    #[error("{0}")]
    Refused(String),
    #[error("{0}")]
    Driver(#[from] Error),
}

async fn node_of(
    page: &dyn PageDriver,
    reference: &str,
) -> Result<periscope_driver::Node, GuardError> {
    let snap = page.snapshot().await?;
    snap.find(reference)
        .cloned()
        .ok_or_else(|| GuardError::Driver(Error::ElementNotFound(reference.into())))
}

/// A label is not a field: browsers forward focus from it to its control, which the safety rules never judged.
fn refuse_label(node: &periscope_driver::Node, reference: &str) -> Result<(), GuardError> {
    if node.role == "label" || node.tag.eq_ignore_ascii_case("label") {
        return Err(GuardError::Refused(format!(
            "{reference} is a label, not a field: type into the field's own ref (the textbox, combobox or checkbox line), not its label"
        )));
    }
    Ok(())
}

/// Looks the node up on a fresh snapshot, applies the safety rules, then writes.
pub async fn guarded_type(
    page: &dyn PageDriver,
    policy: Policy,
    reference: &str,
    text: &str,
) -> Result<(), GuardError> {
    let node = node_of(page, reference).await?;
    refuse_label(&node, reference)?;
    safety::check_write(policy, Write::Type, &node).map_err(|r| GuardError::Refused(r.0))?;
    Ok(page.type_text(reference, text).await?)
}

pub async fn guarded_select(
    page: &dyn PageDriver,
    policy: Policy,
    reference: &str,
    value: &str,
) -> Result<(), GuardError> {
    let node = node_of(page, reference).await?;
    safety::check_write(policy, Write::Select, &node).map_err(|r| GuardError::Refused(r.0))?;
    Ok(page.select(reference, value).await?)
}

pub async fn guarded_click(
    page: &dyn PageDriver,
    policy: Policy,
    reference: &str,
) -> Result<(), GuardError> {
    let node = node_of(page, reference).await?;
    safety::check_write(policy, Write::Click, &node).map_err(|r| GuardError::Refused(r.0))?;
    Ok(page.click(reference).await?)
}

/// Every field is checked before any is written, so a refusal leaves the form untouched.
pub async fn guarded_fill(
    page: &dyn PageDriver,
    policy: Policy,
    fields: &[(String, String)],
) -> Result<(), GuardError> {
    let snap = page.snapshot().await?;
    for (r, _) in fields {
        let node = snap
            .find(r)
            .ok_or_else(|| GuardError::Driver(Error::ElementNotFound(r.clone())))?;
        refuse_label(node, r)?;
        safety::check_write(policy, Write::FillForm, node).map_err(|e| GuardError::Refused(e.0))?;
    }
    for (r, v) in fields {
        page.type_text(r, v).await?;
    }
    Ok(())
}

#[cfg(test)]
pub mod fake {
    use std::collections::{HashMap, VecDeque};
    use std::sync::{Arc, Mutex};

    use super::*;

    /// Scripted responses for `render_page`, keyed by requested URL. When a URL has several queued
    /// responses they are handed out in order; a single response repeats. Calls are recorded for tests.
    #[derive(Default, Debug)]
    pub struct RenderPlan {
        responses: HashMap<String, VecDeque<RenderedPage>>,
        pub calls: Vec<String>,
    }

    impl RenderPlan {
        pub fn set(&mut self, requested: &str, rendered: RenderedPage) {
            self.responses
                .insert(requested.to_string(), VecDeque::from([rendered]));
        }

        pub fn push(&mut self, requested: &str, rendered: RenderedPage) {
            self.responses
                .entry(requested.to_string())
                .or_default()
                .push_back(rendered);
        }

        fn next(&mut self, requested: &str) -> Option<RenderedPage> {
            self.calls.push(requested.to_string());
            let q = self.responses.get_mut(requested)?;
            if q.len() > 1 {
                q.pop_front()
            } else {
                q.front().cloned()
            }
        }
    }

    /// Records writes; snapshot is whatever the test set.
    #[derive(Default)]
    pub struct FakePage {
        pub snapshot: Mutex<Snapshot>,
        pub writes: Mutex<Vec<String>>,
        pub js_exceptions: Mutex<u32>,
        pub net: Mutex<Option<std::sync::Arc<NetPolicy>>>,
        pub blocked: Mutex<Vec<String>>,
        /// Cookies/storage a browser context would report for this page; empty by default.
        /// Shared with tests that need to change login state after a hand-off.
        pub state: Arc<Mutex<StorageState>>,
        /// Scripted rendered responses; `None` keeps the no-renderer refusal.
        pub render_plan: Option<Arc<Mutex<RenderPlan>>>,
        pub files: Vec<Download>,
    }

    #[async_trait]
    impl PageDriver for FakePage {
        async fn goto(&self, url: &str) -> DriverResult<()> {
            if let Some(p) = self.net.lock().unwrap().as_ref() {
                if let Err(why) = p.check(url) {
                    self.blocked.lock().unwrap().push(url.to_string());
                    return Err(Error::Protocol {
                        code: None,
                        message: format!("net::ERR_BLOCKED_BY_CLIENT ({why})"),
                    });
                }
            }
            self.writes.lock().unwrap().push(format!("goto {url}"));
            self.snapshot.lock().unwrap().url = url.into();
            Ok(())
        }
        async fn back(&self) -> DriverResult<()> {
            Ok(())
        }
        async fn downloads(&self) -> DriverResult<Vec<Download>> {
            Ok(self.files.clone())
        }
        async fn url(&self) -> DriverResult<String> {
            Ok(self.snapshot.lock().unwrap().url.clone())
        }
        async fn snapshot(&self) -> DriverResult<Snapshot> {
            Ok(self.snapshot.lock().unwrap().clone())
        }
        async fn click(&self, r: &str) -> DriverResult<()> {
            self.writes.lock().unwrap().push(format!("click {r}"));
            Ok(())
        }
        async fn type_text(&self, r: &str, t: &str) -> DriverResult<()> {
            self.writes.lock().unwrap().push(format!("type {r} {t}"));
            Ok(())
        }
        async fn select(&self, r: &str, v: &str) -> DriverResult<()> {
            self.writes.lock().unwrap().push(format!("select {r} {v}"));
            Ok(())
        }
        async fn screenshot_png(&self) -> DriverResult<Vec<u8>> {
            Ok(vec![])
        }
        async fn js_exception_count(&self) -> DriverResult<u32> {
            Ok(*self.js_exceptions.lock().unwrap())
        }
        async fn close(&self) -> DriverResult<()> {
            Ok(())
        }
        async fn export_state(&self) -> DriverResult<StorageState> {
            Ok(self.state.lock().unwrap().clone())
        }
        async fn set_net_policy(&self, p: std::sync::Arc<NetPolicy>) -> DriverResult<()> {
            *self.net.lock().unwrap() = Some(p);
            Ok(())
        }
        async fn render_page(&self, url: &str) -> DriverResult<RenderedPage> {
            if let Some(p) = self.net.lock().unwrap().as_ref() {
                if let Err(why) = p.check(url) {
                    self.blocked.lock().unwrap().push(url.to_string());
                    return Err(Error::Protocol {
                        code: None,
                        message: format!("net::ERR_BLOCKED_BY_CLIENT ({why})"),
                    });
                }
            }
            self.writes.lock().unwrap().push(format!("render {url}"));
            let Some(plan) = &self.render_plan else {
                return Err(Error::Unsupported("this engine cannot render pages".into()));
            };
            let rendered = plan
                .lock()
                .unwrap()
                .next(url)
                .ok_or_else(|| Error::Unsupported("this engine cannot render pages".into()))?;
            self.snapshot.lock().unwrap().url = rendered.url.clone();
            Ok(rendered)
        }
        fn take_blocked(&self) -> Vec<String> {
            std::mem::take(&mut self.blocked.lock().unwrap())
        }
    }

    pub fn page_with(nodes: Vec<periscope_driver::Node>) -> FakePage {
        let p = FakePage::default();
        p.snapshot.lock().unwrap().nodes = nodes;
        p
    }
}

#[cfg(test)]
mod tests {
    use periscope_driver::Node;

    use super::fake::*;
    use super::*;

    fn field(r: &str, ty: &str) -> Node {
        Node {
            reference: Some(r.into()),
            tag: "input".into(),
            input_type: Some(ty.into()),
            ..Default::default()
        }
    }

    #[tokio::test]
    async fn type_checks_fresh_snapshot_then_writes() {
        let p = page_with(vec![field("e1", "text"), field("e2", "password")]);
        guarded_type(&p, Policy::Act, "e1", "hello").await.unwrap();
        let err = guarded_type(&p, Policy::Act, "e2", "pw").await.unwrap_err();
        assert!(matches!(&err, GuardError::Refused(m) if m.contains("handoff")));
        assert!(matches!(
            guarded_type(&p, Policy::Act, "e9", "x").await,
            Err(GuardError::Driver(Error::ElementNotFound(_)))
        ));
        assert_eq!(*p.writes.lock().unwrap(), vec!["type e1 hello"]);
    }

    #[tokio::test]
    async fn a_label_is_refused_so_the_guard_and_the_write_hit_the_same_element() {
        let label = Node {
            reference: Some("e1".into()),
            role: "label".into(),
            tag: "label".into(),
            ..Default::default()
        };
        let p = page_with(vec![label, field("e2", "password")]);
        let err = guarded_type(&p, Policy::Act, "e1", "pw").await.unwrap_err();
        assert!(
            matches!(&err, GuardError::Refused(m) if m.contains("label") && m.contains("own ref")),
            "{err}"
        );
        let r = guarded_fill(&p, Policy::Act, &[("e1".into(), "pw".into())]).await;
        assert!(matches!(r, Err(GuardError::Refused(_))));
        assert!(p.writes.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn fill_is_all_or_nothing() {
        let p = page_with(vec![field("e1", "text"), field("e2", "password")]);
        let r = guarded_fill(
            &p,
            Policy::Act,
            &[("e1".into(), "a".into()), ("e2".into(), "b".into())],
        )
        .await;
        assert!(matches!(r, Err(GuardError::Refused(_))));
        assert!(p.writes.lock().unwrap().is_empty());
        guarded_fill(&p, Policy::Act, &[("e1".into(), "a".into())])
            .await
            .unwrap();
        assert_eq!(p.writes.lock().unwrap().len(), 1);
    }

    #[tokio::test]
    async fn read_policy_blocks_writes_and_submits() {
        let p = page_with(vec![field("e1", "text"), field("e2", "submit")]);
        assert!(guarded_type(&p, Policy::Read, "e1", "x").await.is_err());
        assert!(guarded_select(&p, Policy::Read, "e1", "x").await.is_err());
        assert!(guarded_click(&p, Policy::Read, "e2").await.is_err());
        guarded_click(&p, Policy::Read, "e1").await.unwrap();
    }
}
