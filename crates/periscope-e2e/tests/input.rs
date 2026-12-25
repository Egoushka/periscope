//! What an agent's click is on Chromium: the engine's own input, delivered only to the element that was checked.

use periscope_driver::{Engine, Error, Page, Seal};
use periscope_e2e::Fixture;
use serde_json::{json, Value};
use std::time::Duration;

/// One engine only: the others take no engine input for an agent (docs/contract.md).
struct Rig {
    fixture: Fixture,
    page: Page,
}

impl Rig {
    async fn start() -> Rig {
        assert!(std::env::var("PERISCOPE_E2E").is_ok(), "PERISCOPE_E2E is not set");
        let endpoint = std::env::var("PERISCOPE_E2E_CHROMIUM").expect("PERISCOPE_E2E_CHROMIUM");
        let fixture = Fixture::start().await;
        let browser = periscope_driver::connect(&endpoint, Engine::Chromium).await.expect("connect");
        let page = browser.default_context().new_page().await.expect("page");
        Rig { fixture, page }
    }

    async fn open(&self, path: &str) {
        self.page.goto(&self.fixture.url(path)).await.expect("goto");
        tokio::time::sleep(Duration::from_millis(500)).await;
    }

    /// The ref and seal of the element with this role and name, as an agent's step would hold them.
    async fn find(&self, role: &str, name: &str) -> (String, Seal) {
        let snap = self.page.snapshot().await.expect("snapshot");
        let node = snap.nodes.into_iter().find(|n| n.role == role && (name == "*" || n.name == name)).unwrap_or_else(|| panic!("no {role} {name:?}"));
        (node.reference.expect("ref"), node.seal)
    }

    async fn click(&self, role: &str, name: &str) -> Result<(), Error> {
        let (r, seal) = self.find(role, name).await;
        let out = self.page.click_sealed(&r, &seal).await;
        tokio::time::sleep(Duration::from_millis(300)).await;
        out
    }

    async fn clicks(&self) -> Value {
        self.page.evaluate("window.clicks").await.expect("clicks")
    }

    async fn seen(&self, key: &str) -> Vec<String> {
        tokio::time::sleep(Duration::from_millis(500)).await;
        self.fixture.submissions().into_iter().filter_map(|s| s.get(key).cloned()).collect()
    }

    /// A press carrying the mark of an agent's, at a point: what a second press with a used arm would be.
    async fn marked_press(&self, x: f64, y: f64) {
        for (kind, buttons) in [("mousePressed", 1), ("mouseReleased", 0)] {
            let params = json!({"type": kind, "x": x, "y": y, "button": "left", "buttons": buttons, "clickCount": 1, "pointerType": "mouse", "tiltX": -47, "tiltY": 43, "twist": 271});
            self.page.post("Input.dispatchMouseEvent", params);
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_click_is_the_engines_own_input_chromium() {
    let rig = Rig::start().await;
    rig.open("/input.html").await;
    for (role, name) in [("button", "Go"), ("button", "In the shadow"), ("button", "In the frame"), ("combobox", "*"), ("link", "Open a tab")] {
        rig.click(role, name).await.unwrap_or_else(|e| panic!("{role} {name:?}: {e}"));
    }
    // A click on a <select> stays in the page: a real press opens the browser's own list, which takes the next input.
    assert_eq!(rig.clicks().await, json!(["go trusted", "shadow trusted", "frame trusted", "select made-up", "tab trusted"]));
    assert_eq!(rig.seen("tab").await, ["opened"], "no new tab");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_armed_press_cannot_be_used_twice_chromium() {
    let rig = Rig::start().await;
    rig.open("/input.html").await;
    // Go is at the top left.
    rig.marked_press(40.0, 15.0).await;
    assert_eq!(rig.clicks().await, json!([]), "a press nothing was armed for went through");
    rig.click("button", "Go").await.expect("click");
    rig.marked_press(40.0, 15.0).await;
    assert_eq!(rig.clicks().await, json!(["go trusted"]), "the arm was used twice");
    // The person's own input is never held back, armed or not.
    rig.page.mouse_click(40.0, 15.0).await.expect("person");
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(rig.clicks().await, json!(["go trusted", "go trusted"]));
}

/// The page changes under the press: nothing is done. It is reported as changed where the guard saw the press and held
/// it, and as unknown where the press went to a document that was not armed, which says nothing back.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_page_that_changes_under_the_press_gets_nothing_chromium() {
    let rig = Rig::start().await;
    let mut wrong = Vec::new();
    for on in ["arrive-rename", "press-move", "press-cover", "arrive-frame"] {
        // Another name for this server, so another site.
        let victim = rig.fixture.url("/input-victim.html").replace("127.0.0.1", "localhost");
        rig.open(&format!("/input.html?on={on}&frame={victim}")).await;
        let out = rig.click("button", "Next").await;
        let did = rig.clicks().await;
        let framed = rig.seen("framed").await;
        let told = match on {
            "arrive-frame" => matches!(out, Err(Error::ClickUnconfirmed(_))),
            _ => matches!(out, Err(Error::PageChanged(_))),
        };
        if !told || did != json!([]) || !framed.is_empty() {
            wrong.push(format!("{on}: {out:?}, clicks {did}, frame {framed:?}"));
        }
        // With the page as it was again, nothing is left armed for a later press to use.
        let back = "document.querySelectorAll('body > iframe:not(#frame), body > button:not(#go):not(#shy):not(#far)').forEach((e) => e.remove()); const s = document.getElementById('shy'); s.style.left = '0'; s.textContent = 'Next'";
        rig.page.evaluate(back).await.expect("put back");
        rig.marked_press(40.0, 215.0).await;
        let later = rig.clicks().await;
        if later != json!([]) {
            wrong.push(format!("{on}: a later press used the arm: {later}"));
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

/// A frame's own document is guarded before it runs, one of another site in another process included.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_agents_press_into_an_unarmed_frame_does_nothing_chromium() {
    let rig = Rig::start().await;
    let victim = rig.fixture.url("/input-victim.html").replace("127.0.0.1", "localhost");
    rig.open(&format!("/input.html?on=framed&frame={victim}")).await;
    rig.marked_press(40.0, 215.0).await;
    assert_eq!(rig.seen("framed").await, Vec::<String>::new(), "the other site's button was pressed");
    // The person's press reaches it.
    rig.page.mouse_click(40.0, 215.0).await.expect("person");
    assert_eq!(rig.seen("framed").await, ["pressed"]);
}

/// Zoomed in, what is on screen and the window's own coordinates differ, and the press must follow the screen.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_click_lands_on_a_zoomed_page_chromium() {
    let rig = Rig::start().await;
    rig.page.post("Emulation.setDeviceMetricsOverride", json!({"width": 390, "height": 844, "deviceScaleFactor": 1, "mobile": true}));
    rig.open("/input.html").await;
    rig.page.post("Emulation.setPageScaleFactor", json!({"pageScaleFactor": 2}));
    tokio::time::sleep(Duration::from_millis(500)).await;
    rig.click("button", "Far away").await.expect("click");
    assert_eq!(rig.clicks().await, json!(["far trusted"]));
}

/// Arms the top document for any one press, as a driver that stops between arming and pressing would leave it.
const ARM: &str = "__periscopeGuard.arm({holds: () => true, done: () => {}})";

/// A page that names elements after members the guard reads must not make its check fail open.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_named_element_does_not_open_the_guard_chromium() {
    let rig = Rig::start().await;
    let mut wrong = Vec::new();
    for on in ["named-cover", "named-form-cover"] {
        rig.open(&format!("/input.html?on={on}")).await;
        let out = rig.click("button", "Next").await;
        let did = rig.clicks().await;
        if !matches!(out, Err(Error::PageChanged(_))) || did != json!([]) {
            wrong.push(format!("{on}: {out:?}, clicks {did}"));
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_check_that_throws_holds_the_press_chromium() {
    let rig = Rig::start().await;
    let mut wrong = Vec::new();
    // The guard asks at the press, at the release and at the click.
    for failing in 0..3 {
        rig.open("/input.html").await;
        let arm = format!("__periscopeGuard.arm({{holds: (() => {{ let k = 0; return () => {{ if (k++ === {failing}) throw new Error(); return true; }}; }})(), done: () => {{}}}})");
        rig.page.in_guard_world(&arm).await.expect("arm");
        rig.marked_press(40.0, 15.0).await;
        let did = rig.clicks().await;
        if did != json!([]) {
            wrong.push(format!("threw at question {failing}: clicks {did}"));
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_arm_no_press_came_for_expires_chromium() {
    let rig = Rig::start().await;
    rig.open("/input.html").await;
    rig.page.in_guard_world(ARM).await.expect("arm");
    rig.marked_press(40.0, 15.0).await;
    assert_eq!(rig.clicks().await, json!(["go trusted"]), "a fresh arm takes its press");
    rig.page.in_guard_world(ARM).await.expect("arm");
    // Past the life of an arm (js/guard.js).
    tokio::time::sleep(Duration::from_secs(6)).await;
    rig.marked_press(40.0, 15.0).await;
    assert_eq!(rig.clicks().await, json!(["go trusted"]), "a stale arm was used");
}

/// The page's handlers run between the press and the engine's answer to it; what they raise must not lose the report.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_click_that_floods_the_console_is_answered_as_done_chromium() {
    let rig = Rig::start().await;
    rig.open("/input.html?on=flood").await;
    let out = rig.click("button", "Next").await;
    assert_eq!(rig.clicks().await, json!(["shy trusted"]));
    assert!(out.is_ok(), "{out:?}");
}

/// An arm's lifetime is for taking it. A press already taken is as long as the page's handlers make it.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_slow_handler_does_not_lose_the_click_chromium() {
    let rig = Rig::start().await;
    rig.open("/input.html?on=slow").await;
    let out = rig.click("button", "Next").await;
    assert_eq!(rig.clicks().await, json!(["shy trusted"]));
    assert!(out.is_ok(), "{out:?}");
}

/// The button is in a frame when the press fails: the arm is still the one of the document that was armed.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_failed_press_leaves_nothing_armed_when_the_element_moved_to_a_frame_chromium() {
    let rig = Rig::start().await;
    rig.open("/input.html?on=steal").await;
    let out = rig.click("button", "Next").await;
    assert!(matches!(out, Err(Error::ClickUnconfirmed(_))), "{out:?}");
    let back = "const f = document.querySelector('body > iframe:not(#frame)'); const s = f.contentDocument.getElementById('shy'); s.onpointerover = null; document.body.append(s); f.remove()";
    rig.page.evaluate(back).await.expect("put back");
    rig.marked_press(40.0, 215.0).await;
    assert_eq!(rig.clicks().await, json!([]), "a later press used the arm");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_guard_installs_beside_an_element_of_its_name_chromium() {
    let rig = Rig::start().await;
    rig.open("/input.html").await;
    let named = "delete globalThis.__periscopeGuard; const d = document.createElement('div'); d.id = '__periscopeGuard'; document.body.append(d)";
    rig.page.in_guard_world(named).await.expect("name");
    rig.page.in_guard_world(include_str!("../../periscope-driver/js/guard.js")).await.expect("install");
    let installed = rig.page.in_guard_world("typeof globalThis.__periscopeGuard.arm").await.expect("guard");
    assert_eq!(installed, json!("function"));
}
