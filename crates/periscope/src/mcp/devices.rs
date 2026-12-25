//! `screenshot_devices`: the session's current address as several screens show it. Each picture is of a throwaway
//! page in a context of its own, so the session's page, and whoever watches it, see nothing of it.

use periscope_driver::{DEVICES, Device, StorageState};
use url::Url;

use super::*;
use crate::driver_seam::PageDriver;
use crate::registry::Engine;

const SECRET_NOTICE: &str = "Screenshot withheld: a sensitive field holds a value. Use the snapshot instead.";

#[derive(Deserialize, JsonSchema)]
pub struct DevicesP {
    pub session: String,
    /// Any of phone, tablet, laptop, desktop; all four when left out.
    pub devices: Option<Vec<String>>,
}

fn chosen(names: Option<Vec<String>>) -> Result<Vec<Device>, String> {
    let known = || DEVICES.map(|d| d.name).join(", ");
    let Some(names) = names else {
        return Ok(DEVICES.to_vec());
    };
    let mut out: Vec<Device> = Vec::new();
    for n in names {
        let d = Device::by_name(&n).ok_or_else(|| format!("unknown device; devices are some of {}", known()))?;
        if !out.contains(&d) {
            out.push(d);
        }
    }
    if out.is_empty() {
        return Err(format!("name at least one of {}, or leave devices out", known()));
    }
    Ok(out)
}

/// A pixel image cannot hide a typed secret, so any filled sensitive field withholds it.
async fn holds_a_secret(page: &dyn PageDriver) -> Result<bool, String> {
    let snap = page.snapshot().await.map_err(|e| e.to_string())?;
    Ok(snap.nodes.iter().any(|n| n.redacted && n.filled))
}

/// Closes a page of ours whatever happens to the call that made it.
struct Throwaway(Option<Box<dyn PageDriver>>);

impl Throwaway {
    async fn close(mut self) {
        if let Some(p) = self.0.take() {
            let _ = p.close().await;
        }
    }
}

impl Drop for Throwaway {
    fn drop(&mut self) {
        if let (Some(p), Ok(rt)) = (self.0.take(), tokio::runtime::Handle::try_current()) {
            rt.spawn(async move { p.close().await });
        }
    }
}

enum Shot {
    /// The picture and the address it was taken of.
    Picture(String, Vec<u8>),
    Withheld(&'static str),
}

impl Mcp {
    pub async fn screenshot_devices(&self, c: &Caller, p: DevicesP) -> Out {
        let devices = chosen(p.devices)?;
        let (who, id) = (c.who(), p.session.as_str());
        let (page, _) = self.m.agent_page(&who, id).await.map_err(mgr)?;
        let engine = self.m.get(&who, id).await.map_err(mgr)?.engine;
        if engine != Engine::Chromium.name() {
            return Err(format!(
                "screenshot_devices needs a chromium session; this one is on {engine}. Open one with engine=chromium."
            ));
        }
        let lock = self.m.render_lock(&who, id).await.map_err(mgr)?;
        let _one_at_a_time = lock.lock().await;

        let read = read_checked(&self.m, &who, id, &*page, || async {
            if holds_a_secret(&*page).await? {
                return Ok(None);
            }
            page.export_state().await.map(Some).map_err(|e| e.to_string())
        })
        .await
        .map_err(|e| e.to_string())?;
        let (url, state) = match read {
            Read::Withheld(url) => return Ok(self.metered(id, &url, text(WITHHELD_NOTICE))),
            Read::Content(url, None) => return Ok(self.metered(id, &url, text(SECRET_NOTICE))),
            Read::Content(url, Some(state)) => (url, state),
        };
        if !Url::parse(&url).is_ok_and(|u| matches!(u.scheme(), "http" | "https")) {
            return Err("there is no web page to picture yet; navigate first".into());
        }
        self.m.guard_navigate(&url).await.map_err(|e| format!("pictures refused: {e}"))?;

        let mut out = vec![ContentBlock::text(format!("url: {}", redact_url(&url)))];
        let (mut outcomes, mut shown_urls, mut failures) = (Vec::new(), vec![url.clone()], Vec::new());
        for d in &devices {
            let (word, label) = match self.picture(&who, id, d, &url, &state).await {
                Ok(Shot::Picture(at, png)) => {
                    let mut label = format!("{}: {}x{} CSS px, pixel ratio {}", d.name, d.width, d.height, d.scale);
                    if at != url {
                        label.push_str(&format!(", loaded {}", redact_url(&at)));
                    }
                    shown_urls.push(at);
                    out.push(ContentBlock::text(label));
                    out.push(ContentBlock::image(base64::engine::general_purpose::STANDARD.encode(png), "image/png"));
                    ("ok", None)
                }
                Ok(Shot::Withheld(why)) => ("withheld", Some(format!("{}: {why}", d.name))),
                Err(e) => {
                    failures.push(format!("{}: failed: {e}", d.name));
                    ("failed", failures.last().cloned())
                }
            };
            out.extend(label.map(ContentBlock::text));
            outcomes.push(format!("{}={word}", d.name));
        }
        let names = devices.iter().map(|d| d.name).collect::<Vec<_>>().join(",");
        let _ = self
            .m
            .record(id, &c.actor, "screenshot_devices", &format!("devices: {names}"), &outcomes.join(","))
            .await;

        // A person may have taken the session over meanwhile: what they did there since is theirs.
        self.m.agent_page(&who, id).await.map_err(mgr)?;
        for at in &shown_urls {
            if self.m.is_blocked(&who, id, at).await.map_err(mgr)? {
                return Ok(self.metered(id, &url, text(WITHHELD_NOTICE)));
            }
        }
        if failures.len() == devices.len() {
            return Err(failures.join("\n"));
        }
        Ok(self.metered(id, &url, out))
    }

    async fn picture(&self, who: &Who, id: &str, d: &Device, url: &str, state: &StorageState) -> Result<Shot, String> {
        // Made in a task of its own: a call dropped half way must still end with a page something closes.
        let (m, who_made, id_made, d_made, state) = (self.m.clone(), who.clone(), id.to_string(), *d, state.clone());
        let guard = tokio::spawn(async move {
            m.device_page(&who_made, &id_made, &d_made, &state).await.map(|p| Throwaway(Some(p)))
        })
        .await
        .map_err(|e| e.to_string())?
        .map_err(mgr)?;
        let page: &dyn PageDriver = guard.0.as_deref().ok_or("the page is closed")?;
        let shot = async {
            page.goto(url).await.map_err(|e| e.to_string())?;
            let read = read_checked(&self.m, who, id, page, || async {
                if holds_a_secret(page).await? {
                    return Ok(None);
                }
                let png = page.screenshot_png().await.map_err(|e| e.to_string())?;
                // A script may fill a field between the two.
                if holds_a_secret(page).await? {
                    return Ok(None);
                }
                Ok(Some(to_width(png, d.width)))
            })
            .await
            .map_err(|e| e.to_string())?;
            Ok::<_, String>(match read {
                Read::Withheld(_) => Shot::Withheld(WITHHELD_NOTICE),
                Read::Content(_, None) => Shot::Withheld(SECRET_NOTICE),
                Read::Content(at, Some(png)) => Shot::Picture(at, png),
            })
        }
        .await;
        let _ = self.m.note_blocked(id, page.take_blocked()).await;
        guard.close().await;
        shot
    }
}

/// One pixel per CSS pixel: a phone's picture at three times that costs nine times as much to read.
fn to_width(png: Vec<u8>, width: u32) -> Vec<u8> {
    let drawn = png::Decoder::new(std::io::Cursor::new(&png)).read_info().map_or(width, |r| r.info().width);
    match (drawn / width.max(1)) as usize {
        0 | 1 => png,
        n => shrink(&png, n).unwrap_or(png),
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::path::PathBuf;
    use std::sync::Mutex as Sync_;

    use async_trait::async_trait;
    use periscope_driver::{Error, Node, Snapshot};

    use super::*;
    use crate::adapter::Connector;
    use crate::driver_seam::{ContextHost, DriverResult};
    use crate::manager::OpenRequest;
    use crate::profiles::ProfileStore;
    use crate::registry::{CostBook, Registry};

    /// What one device's page does when it is loaded.
    #[derive(Clone, Default)]
    struct Behaves {
        /// The device (or "session") whose page holds a filled password field.
        secret_on: Option<&'static str>,
        /// Where a device page ends up instead of the address it was sent to.
        lands_on: Option<&'static str>,
        /// Holds a device page's making until it is told to go on.
        gate: Option<Arc<tokio::sync::Notify>>,
    }

    #[derive(Default)]
    struct Seen {
        /// Devices a throwaway page was made for, the address each loaded, and how many were closed.
        made: Vec<&'static str>,
        loaded: Vec<String>,
        closed: usize,
        /// Loads of the session's own page.
        session_gotos: usize,
    }

    struct Shot {
        name: &'static str,
        size: (u32, u32),
        url: Sync_<String>,
        behaves: Behaves,
        seen: Arc<Sync_<Seen>>,
    }

    fn png_of((w, h): (u32, u32)) -> Vec<u8> {
        let mut out = Vec::new();
        let mut enc = png::Encoder::new(&mut out, w, h);
        enc.set_color(png::ColorType::Grayscale);
        enc.set_depth(png::BitDepth::Eight);
        enc.write_header().unwrap().write_image_data(&vec![128; (w * h) as usize]).unwrap();
        out
    }

    #[async_trait]
    impl PageDriver for Shot {
        async fn goto(&self, url: &str) -> DriverResult<()> {
            if self.name == "session" {
                self.seen.lock().unwrap().session_gotos += 1;
                *self.url.lock().unwrap() = url.to_string();
            } else {
                self.seen.lock().unwrap().loaded.push(url.to_string());
                *self.url.lock().unwrap() = self.behaves.lands_on.unwrap_or(url).to_string();
            }
            Ok(())
        }
        async fn back(&self) -> DriverResult<()> {
            Ok(())
        }
        async fn url(&self) -> DriverResult<String> {
            Ok(self.url.lock().unwrap().clone())
        }
        async fn snapshot(&self) -> DriverResult<Snapshot> {
            let secret = self.behaves.secret_on == Some(self.name);
            Ok(Snapshot {
                url: self.url.lock().unwrap().clone(),
                title: String::new(),
                nodes: vec![Node { redacted: secret, filled: secret, ..Default::default() }],
            })
        }
        async fn click(&self, _r: &str, _: &periscope_driver::Seal) -> DriverResult<()> {
            Ok(())
        }
        async fn type_text(&self, _r: &str, _: &periscope_driver::Seal, _t: &str) -> DriverResult<()> {
            Ok(())
        }
        async fn select(&self, _r: &str, _: &periscope_driver::Seal, _v: &str) -> DriverResult<()> {
            Ok(())
        }
        async fn screenshot_png(&self) -> DriverResult<Vec<u8>> {
            Ok(png_of(self.size))
        }
        async fn js_exception_count(&self) -> DriverResult<u32> {
            Ok(0)
        }
        async fn close(&self) -> DriverResult<()> {
            self.seen.lock().unwrap().closed += 1;
            Ok(())
        }
        async fn export_state(&self) -> DriverResult<StorageState> {
            Ok(StorageState::default())
        }
        async fn device_page(&self, d: &Device, _s: &StorageState, _net: Arc<NetPolicy>) -> DriverResult<Box<dyn PageDriver>> {
            self.seen.lock().unwrap().made.push(d.name);
            if let Some(gate) = &self.behaves.gate {
                gate.notified().await;
            }
            if d.name == "laptop" && self.behaves.secret_on == Some("broken") {
                return Err(Error::Unsupported("no more pages".into()));
            }
            Ok(Box::new(Shot {
                name: d.name,
                size: (d.width * d.scale, d.height * d.scale),
                url: Sync_::new("about:blank".into()),
                behaves: self.behaves.clone(),
                seen: self.seen.clone(),
            }))
        }
    }

    struct Host(Behaves, Arc<Sync_<Seen>>);
    #[async_trait]
    impl ContextHost for Host {
        async fn new_page(&self, _s: Option<&StorageState>, _net: &NetPolicy) -> DriverResult<Box<dyn PageDriver>> {
            Ok(Box::new(Shot {
                name: "session",
                size: (800, 600),
                url: Sync_::new("http://a.test/shop".into()),
                behaves: self.0.clone(),
                seen: self.1.clone(),
            }))
        }
        async fn stats(&self) -> DriverResult<(Option<u64>, Option<u64>)> {
            Ok((None, None))
        }
    }
    struct Conn(Behaves, Arc<Sync_<Seen>>);
    #[async_trait]
    impl Connector for Conn {
        async fn host(&self, _e: Engine) -> DriverResult<Arc<dyn ContextHost>> {
            Ok(Arc::new(Host(self.0.clone(), self.1.clone())))
        }
    }

    struct Rig {
        m: Arc<Manager>,
        mcp: Mcp,
        id: String,
        seen: Arc<Sync_<Seen>>,
        _dir: tempfile::TempDir,
    }

    fn caller() -> Caller {
        Caller { tier: Tier::Owner, person: "owner".into(), role: Role::Admin, actor: "t".into() }
    }

    async fn rig_on(engine: &str, behaves: Behaves) -> Rig {
        let dir = tempfile::tempdir().unwrap();
        let var = format!("PERISCOPE_ENGINE_{}", engine.to_uppercase());
        let seen: Arc<Sync_<Seen>> = Default::default();
        let m = Arc::new(
            Manager::new(
                Arc::new(Registry::from_vars(&HashMap::from([(var, format!("http://{engine}:9222"))]))),
                Arc::new(Conn(behaves, seen.clone())),
                ProfileStore::new(dir.path(), None),
                CostBook::in_memory(),
                PathBuf::from(dir.path()),
            )
            .with_private_hosts("a.test"),
        );
        let view = m
            .open(OpenRequest {
                engine: engine.into(),
                profile: None,
                purpose: "test".into(),
                policy: Policy::Read,
                driver: Driver::Agent,
                person: "owner".into(),
                owner_tier: Tier::Owner,
                actor: "t".into(),
                net: Default::default(),
            })
            .await
            .unwrap();
        Rig { mcp: Mcp::new(m.clone()), m, id: view.id, seen, _dir: dir }
    }

    async fn rig(behaves: Behaves) -> Rig {
        rig_on("chromium", behaves).await
    }

    impl Rig {
        async fn shoot(&self, devices: Option<&[&str]>) -> Result<serde_json::Value, String> {
            let p = DevicesP {
                session: self.id.clone(),
                devices: devices.map(|d| d.iter().map(|s| s.to_string()).collect()),
            };
            self.mcp.screenshot_devices(&caller(), p).await.map(|o| serde_json::to_value(o).unwrap())
        }
    }

    fn sizes(out: &serde_json::Value) -> Vec<(u32, u32)> {
        out.as_array()
            .unwrap()
            .iter()
            .filter(|b| b["type"] == "image")
            .map(|b| {
                let raw = base64::engine::general_purpose::STANDARD.decode(b["data"].as_str().unwrap()).unwrap();
                let r = png::Decoder::new(std::io::Cursor::new(raw)).read_info().unwrap();
                (r.info().width, r.info().height)
            })
            .collect()
    }

    #[tokio::test]
    async fn four_pictures_of_the_four_widths_and_the_sessions_page_is_left_alone() {
        let r = rig(Behaves::default()).await;
        let out = r.shoot(None).await.unwrap();
        assert_eq!(sizes(&out), [(390, 844), (820, 1180), (1366, 768), (1920, 1080)]);
        let seen = r.seen.lock().unwrap();
        assert_eq!(seen.made, ["phone", "tablet", "laptop", "desktop"]);
        assert_eq!(seen.loaded, vec!["http://a.test/shop"; 4]);
        assert_eq!(seen.closed, 4, "every throwaway page is closed");
        assert_eq!(seen.session_gotos, 0);
        drop(seen);
        let log = r.m.actions(&Who::owner(), &r.id).await.unwrap();
        assert!(log.iter().any(|e| e.tool == "screenshot_devices" && e.outcome == "phone=ok,tablet=ok,laptop=ok,desktop=ok"), "{log:?}");
    }

    #[tokio::test]
    async fn devices_picks_some_of_the_four_and_no_other() {
        let r = rig(Behaves::default()).await;
        let out = r.shoot(Some(&["phone", "phone"])).await.unwrap();
        assert_eq!(sizes(&out), [(390, 844)]);
        let e = r.shoot(Some(&["watch"])).await.unwrap_err();
        assert!(e.contains("phone, tablet, laptop, desktop"), "{e}");
        assert!(r.shoot(Some(&[])).await.is_err());
        assert_eq!(r.seen.lock().unwrap().made, ["phone"]);
    }

    #[tokio::test]
    async fn a_filled_secret_on_the_sessions_page_withholds_every_picture_and_loads_nothing() {
        let r = rig(Behaves { secret_on: Some("session"), ..Default::default() }).await;
        let out = r.shoot(None).await.unwrap();
        assert!(out.to_string().contains("Screenshot withheld"), "{out}");
        assert!(sizes(&out).is_empty());
        assert!(r.seen.lock().unwrap().made.is_empty());
    }

    #[tokio::test]
    async fn a_device_page_that_comes_up_with_a_filled_secret_gives_no_picture() {
        let r = rig(Behaves { secret_on: Some("tablet"), ..Default::default() }).await;
        let out = r.shoot(None).await.unwrap();
        assert_eq!(sizes(&out), [(390, 844), (1366, 768), (1920, 1080)]);
        assert!(out.to_string().contains("tablet: Screenshot withheld"), "{out}");
        assert_eq!(r.seen.lock().unwrap().closed, 4);
    }

    #[tokio::test]
    async fn one_device_that_fails_does_not_take_the_others() {
        let r = rig(Behaves { secret_on: Some("broken"), ..Default::default() }).await;
        let out = r.shoot(None).await.unwrap();
        assert_eq!(sizes(&out).len(), 3);
        assert!(out.to_string().contains("laptop: failed"), "{out}");
        assert!(r.shoot(Some(&["laptop"])).await.is_err(), "nothing to show is an error");
    }

    /// Makes `url` one of the pages the person acted on, which the agent is not shown again.
    async fn withhold(r: &Rig, url: &str) {
        let page = r.m.page(&Who::owner(), &r.id).await.unwrap();
        page.goto(url).await.unwrap();
        r.m.takeover(&Who::owner(), &r.id, "person").await.unwrap();
        let key = crate::driver_seam::InputEvent { kind: "text".into(), text: Some("x".into()), ..Default::default() };
        let _ = r.m.input(&Who::owner(), &r.id, &key).await;
        r.m.handback(&Who::owner(), &r.id, "person").await.unwrap();
    }

    #[tokio::test]
    async fn a_withheld_page_is_neither_loaded_nor_pictured_even_when_reached_by_redirect() {
        let r = rig(Behaves::default()).await;
        withhold(&r, "http://a.test/pay").await;
        let out = r.shoot(None).await.unwrap();
        assert!(out.to_string().contains(WITHHELD_NOTICE) && sizes(&out).is_empty(), "{out}");
        assert!(r.seen.lock().unwrap().made.is_empty());

        let r = rig(Behaves { lands_on: Some("http://a.test/pay"), ..Default::default() }).await;
        withhold(&r, "http://a.test/pay").await;
        r.m.page(&Who::owner(), &r.id).await.unwrap().goto("http://a.test/shop").await.unwrap();
        let out = r.shoot(None).await.unwrap();
        assert!(sizes(&out).is_empty(), "{out}");
        assert!(out.to_string().contains("phone: "), "{out}");
    }

    #[tokio::test]
    async fn nothing_happens_while_a_person_holds_the_session() {
        let r = rig(Behaves::default()).await;
        r.m.takeover(&Who::owner(), &r.id, "person").await.unwrap();
        assert!(r.shoot(None).await.is_err());
        assert!(r.seen.lock().unwrap().made.is_empty());
    }

    #[tokio::test]
    async fn an_engine_that_cannot_be_a_device_is_refused_by_name() {
        let r = rig_on("moli", Behaves::default()).await;
        let e = r.shoot(None).await.unwrap_err();
        assert!(e.contains("chromium") && e.contains("moli"), "{e}");
        assert!(r.seen.lock().unwrap().made.is_empty());
    }

    #[tokio::test]
    async fn a_call_dropped_while_a_page_is_being_made_still_closes_it() {
        let gate = Arc::new(tokio::sync::Notify::new());
        let r = rig(Behaves { gate: Some(gate.clone()), ..Default::default() }).await;
        let (mcp, session) = (r.mcp.clone(), r.id.clone());
        let call = tokio::spawn(async move { mcp.screenshot_devices(&caller(), DevicesP { session, devices: None }).await });
        while r.seen.lock().unwrap().made.is_empty() {
            tokio::task::yield_now().await;
        }
        call.abort();
        assert!(call.await.unwrap_err().is_cancelled());
        gate.notify_one();
        for _ in 0..1000 {
            if r.seen.lock().unwrap().closed == 1 {
                return;
            }
            tokio::task::yield_now().await;
        }
        panic!("the page made for a dropped call stayed open");
    }
}
