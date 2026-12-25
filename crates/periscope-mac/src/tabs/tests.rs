//! The Mac's own tabs with a web view that only takes notes: what reaches it, and who can see which tab.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use periscope::adapter::Connector;
use periscope::auth::Tier;
use periscope::driver_seam::PageDriver;
use periscope::handoff::DoneWhen;
use periscope::manager::Who;
use periscope::netpolicy::NetPolicy;
use periscope::people::BUILT_IN;
use periscope::registry::Engine;
use periscope_driver::{Error, Seal};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::UnixStream;

use crate::local::LocalControl;
use crate::webkit::{Gate, WebError, WebHost, WebKit};

#[derive(Default)]
struct Web {
    calls: Mutex<Vec<String>>,
    gates: Mutex<Vec<Arc<Gate>>>,
    url: Mutex<String>,
    /// The person takes the tab while the page is checking the element.
    taken_midway: AtomicBool,
    /// What the guard answers instead of the token it was given.
    report: Mutex<Option<String>>,
}

impl Web {
    fn note(&self, what: &str) {
        self.calls.lock().unwrap().push(what.into());
    }

    fn count(&self, what: &str) -> usize {
        self.calls.lock().unwrap().iter().filter(|c| c.as_str() == what).count()
    }

    fn gate(&self) -> Arc<Gate> {
        self.gates.lock().unwrap().last().expect("a view was opened").clone()
    }

    fn answer(&self, token: String) -> String {
        match self.report.lock().unwrap().as_deref() {
            Some("held") => format!("held {token}"),
            Some(other) => other.into(),
            None => token,
        }
    }
}

#[async_trait]
impl WebHost for Web {
    async fn make(&self, _view: String, _script: String, gate: Arc<Gate>) -> Result<(), WebError> {
        self.gates.lock().unwrap().push(gate);
        Ok(())
    }
    async fn load(&self, _view: String, url: String, for_agent: bool) -> Result<(), WebError> {
        *self.url.lock().unwrap() = url;
        self.note(if for_agent {
            "load agent"
        } else {
            "load person"
        });
        Ok(())
    }
    async fn back(&self, _view: String) -> Result<(), WebError> {
        Ok(())
    }
    async fn url(&self, _view: String) -> Result<String, WebError> {
        let url = self.url.lock().unwrap().clone();
        Ok(if url.is_empty() { "about:blank".into() } else { url })
    }
    async fn evaluate(&self, _view: String, script: String) -> Result<String, WebError> {
        let arming = script.contains("__periscopeWalker.arm(") || script.contains("__periscopeWalker.armText(");
        if script.contains("__periscopeGuard.arm(null)") {
            self.note("disarm");
        }
        if arming && self.taken_midway.load(Ordering::SeqCst) {
            self.gate().set_person(true);
        }
        Ok(if script.contains("__periscopeWalker.arm(") {
            r#"{"x":5,"y":6}"#.into()
        } else if script.contains("__periscopeWalker.holds(") {
            "true".into()
        } else if script.contains("__periscopeWalker.snapshot(") {
            r#"{"url":"about:blank","title":"","nodes":[]}"#.into()
        } else {
            "undefined".into()
        })
    }
    async fn press(&self, _view: String, _x: f64, _y: f64, token: String) -> Result<String, WebError> {
        self.note("press");
        Ok(self.answer(token))
    }
    async fn insert(&self, _view: String, _text: String, token: String) -> Result<String, WebError> {
        self.note("insert");
        Ok(self.answer(token))
    }
    async fn deliver(&self, _view: String) -> Result<(), WebError> {
        self.note("deliver");
        Ok(())
    }
    async fn screenshot(&self, _view: String) -> Result<Vec<u8>, WebError> {
        self.note("screenshot");
        Ok(Vec::new())
    }
    async fn handed(&self, _view: String) {
        self.note("handed");
    }
    async fn close(&self, _view: String) {
        self.note("close");
    }
}

async fn page(web: &Arc<Web>) -> Box<dyn PageDriver> {
    let host = WebKit(web.clone()).host(Engine::Webkit).await.unwrap();
    host.new_page(None, &NetPolicy::default()).await.unwrap()
}

#[tokio::test]
async fn a_tab_taken_while_an_act_is_checked_gets_no_event() {
    let web = Arc::new(Web::default());
    let page = page(&web).await;
    web.taken_midway.store(true, Ordering::SeqCst);
    assert!(page.click("e1", &Seal::default()).await.is_err());
    web.gate().set_person(false);
    assert!(page.type_text("e1", &Seal::default(), "words").await.is_err());
    assert_eq!((web.count("press"), web.count("insert"), web.count("disarm")), (0, 0, 2));
    // Nor is the page read while the person holds it.
    assert!(page.snapshot().await.is_err() && page.screenshot_png().await.is_err());
    assert_eq!(web.count("screenshot"), 0);
}

#[tokio::test]
async fn only_the_guards_own_report_says_an_act_was_done() {
    let web = Arc::new(Web::default());
    let page = page(&web).await;
    page.click("e1", &Seal::default()).await.unwrap();
    page.type_text("e1", &Seal::default(), "words").await.unwrap();
    *web.report.lock().unwrap() = Some("held".into());
    assert!(matches!(page.click("e1", &Seal::default()).await, Err(Error::PageChanged(_))));
    for silence in ["", "another token"] {
        *web.report.lock().unwrap() = Some(silence.into());
        assert!(matches!(page.click("e1", &Seal::default()).await, Err(Error::ClickUnconfirmed(_))), "{silence:?}");
    }
}

#[tokio::test]
async fn an_agent_neither_reads_nor_touches_a_view_at_a_refused_address() {
    let web = Arc::new(Web::default());
    let page = page(&web).await;
    // The person took the tab there.
    web.gate().set_person(true);
    // While they hold it an agent's load is refused; theirs is not.
    assert!(page.goto("https://example.com/").await.is_err());
    page.open_for_person("http://localhost/admin")
        .await
        .unwrap();
    web.gate().set_person(false);
    assert!(page.snapshot().await.is_err());
    assert!(page.screenshot_png().await.is_err());
    assert!(page.click("e1", &Seal::default()).await.is_err());
    assert!(page.type_text("e1", &Seal::default(), "words").await.is_err());
    assert_eq!((web.count("press"), web.count("insert"), web.count("screenshot")), (0, 0, 0));
}

#[tokio::test]
async fn navigation_rules_hold_while_an_agent_drives() {
    let web = Arc::new(Web::default());
    let page = page(&web).await;
    let gate = web.gate();
    let refused = ["http://localhost/", "http://169.254.169.254/latest", "https://192.168.0.1/", "file:///etc/passwd", "mailto:a@b.test"];
    for url in refused {
        assert!(!gate.clone().allows(url.into(), true).await, "{url}");
    }
    assert!(
        gate.clone()
            .allows("https://example.com/".into(), true)
            .await
    );
    assert!(gate.clone().allows("about:blank".into(), true).await);
    assert_eq!(page.take_blocked().len(), refused.len());
    gate.set_person(true);
    assert!(gate.clone().allows("http://localhost/".into(), true).await);
}

#[tokio::test]
async fn a_name_that_points_at_this_machine_is_refused() {
    let web = Arc::new(Web::default());
    let page = page(&web).await;
    let gate = web.gate();
    assert!(
        !gate
            .clone()
            .allows("https://rebind.example/".into(), true)
            .await
    );
    assert!(
        !gate
            .clone()
            .allows("https://rebind.example/frame".into(), false)
            .await
    );
    let refused = page
        .goto("https://rebind.example/")
        .await
        .unwrap_err()
        .to_string();
    assert!(refused.contains("non-public"), "{refused}");
    assert_eq!(web.count("load agent"), 0);
    // Nor is a page read that the view reached some other way.
    *web.url.lock().unwrap() = "https://rebind.example/".into();
    assert!(page.snapshot().await.is_err() && page.screenshot_png().await.is_err());
}

#[tokio::test]
async fn an_address_still_being_looked_up_when_the_person_takes_the_tab_is_not_the_agents() {
    let web = Arc::new(Web::default());
    let page = page(&web).await;
    let asked = tokio::spawn(web.gate().allows("https://slow.example/".into(), true));
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    page.person_drives(true);
    assert!(!asked.await.unwrap());
}

#[tokio::test(flavor = "multi_thread")]
async fn the_persons_tab_and_an_agents_do_not_share_sign_ins() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("p");
    let web = Arc::new(Web::default());
    let control = control(&web, &dir).await;
    let agent = Agent::hello(&control, &dir).await;
    let mine = control
        .clone()
        .open_tab("https://example.com/".into())
        .await
        .unwrap();
    assert!(mine.opened_by_person && web.gate().persons_own());
    let opened = agent
        .tool(
            "session_open",
            serde_json::json!({"engine": "webkit", "purpose": "t", "policy": "act"}),
        )
        .await;
    assert!(!failed(&opened), "{opened}");
    assert!(!web.gate().persons_own());
    let tabs = control.clone().tabs().await;
    let theirs = tabs.iter().find(|t| t.tab.id != mine.tab.id).unwrap();
    assert!(!theirs.opened_by_person);
    control.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_shared_tab_of_the_persons_stays_on_the_site_that_was_shared() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("p");
    let web = Arc::new(Web::default());
    let control = control(&web, &dir).await;
    let agent = Agent::hello(&control, &dir).await;
    let id = control
        .clone()
        .open_tab("https://example.com/inbox".into())
        .await
        .unwrap()
        .tab
        .id;
    while web.count("load person") == 0 {
        tokio::task::yield_now().await;
    }
    control.clone().set_shared(id.clone(), true).await.unwrap();
    control.clone().hand_back(id.clone()).await.unwrap();

    for url in [
        "https://other.test/",
        "https://sub.example.com/",
        "http://example.com/",
    ] {
        let answer = agent
            .tool("navigate", serde_json::json!({"session": id, "url": url}))
            .await;
        assert!(failed(&answer), "{url}: {answer}");
        assert!(!web.gate().allows(url.into(), true).await, "{url}");
    }
    assert_eq!(web.count("load agent"), 0);
    // A frame of another site is the page's own business.
    assert!(
        web.gate()
            .allows("https://other.test/frame".into(), false)
            .await
    );
    let answer = agent
        .tool(
            "navigate",
            serde_json::json!({"session": id, "url": "https://example.com/next"}),
        )
        .await;
    assert!(!failed(&answer), "{answer}");

    // Taken elsewhere by the person and handed back: the tab is still shared for the one site.
    control.clone().take_over(id.clone()).await.unwrap();
    *web.url.lock().unwrap() = "https://bank.test/".into();
    control.clone().hand_back(id.clone()).await.unwrap();
    let answer = agent
        .tool("snapshot", serde_json::json!({"session": id, "full": true}))
        .await;
    assert!(
        failed(&answer) && answer.contains("shared this tab for https://example.com"),
        "{answer}"
    );
    control.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn what_the_person_saw_stays_theirs_after_the_hand_back() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("p");
    let web = Arc::new(Web::default());
    let control = control(&web, &dir).await;
    let agent = Agent::hello(&control, &dir).await;
    let id = control
        .clone()
        .open_tab("https://example.com/now".into())
        .await
        .unwrap()
        .tab
        .id;
    while web.count("load person") == 0 {
        tokio::task::yield_now().await;
    }
    web.gate().committed("https://example.com/inbox".into());
    web.gate().committed("https://example.com/now".into());
    control.clone().set_shared(id.clone(), true).await.unwrap();
    control.clone().hand_back(id.clone()).await.unwrap();

    let read = agent
        .tool("snapshot", serde_json::json!({"session": id, "full": true}))
        .await;
    assert!(!failed(&read) && !read.contains("withheld"), "{read}");
    // Where `back` would land.
    *web.url.lock().unwrap() = "https://example.com/inbox".into();
    let read = agent
        .tool("snapshot", serde_json::json!({"session": id, "full": true}))
        .await;
    assert!(read.contains("withheld"), "{read}");
    control.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_tab_taken_private_is_not_handed_back_by_what_an_agent_asked_for() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("p");
    let web = Arc::new(Web::default());
    let control = control(&web, &dir).await;
    let id = control
        .clone()
        .open_tab("https://example.com/".into())
        .await
        .unwrap()
        .tab
        .id;
    while web.count("load person") == 0 {
        tokio::task::yield_now().await;
    }
    control.clone().set_shared(id.clone(), true).await.unwrap();
    control.clone().hand_back(id.clone()).await.unwrap();
    let done = DoneWhen::new(Some("example"), None).unwrap();
    control
        .manager
        .request_handoff(
            &Who::new(BUILT_IN, Tier::Act),
            &id,
            "sign in",
            done,
            "agent",
        )
        .await
        .unwrap();

    control.clone().set_shared(id.clone(), false).await.unwrap();
    assert_eq!(control.manager.check_done(&id).await.unwrap(), None);
    assert!(web.gate().person_drives());
    assert!(!control.clone().tabs().await[0].shared);
    control.stop().await;
}

/// One request on the app's socket, the whole answer back.
async fn ask(control: &LocalControl, request: &str, path: &str, token: &str, more: &str, body: &str) -> String {
    let mut s = UnixStream::connect(control.socket_path()).await.unwrap();
    let req = format!(
        "{request} {path} HTTP/1.1\r\nHost: localhost\r\nAuthorization: Bearer {token}\r\n\
         Content-Type: application/json\r\nAccept: application/json, text/event-stream\r\n{more}\
         Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    s.write_all(req.as_bytes()).await.unwrap();
    let mut out = String::new();
    s.read_to_string(&mut out).await.unwrap();
    out
}

struct Agent<'a> {
    control: &'a LocalControl,
    token: String,
    session: String,
}

impl<'a> Agent<'a> {
    async fn hello(control: &'a LocalControl, dir: &std::path::Path) -> Agent<'a> {
        let token = std::fs::read_to_string(dir.join("agent.token")).unwrap();
        let body = r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"test","version":"1"}}}"#;
        let answer = ask(control, "POST", "/mcp", &token, "", body).await;
        let session = answer
            .lines()
            .find_map(|l| l.to_ascii_lowercase().strip_prefix("mcp-session-id:").map(|_| l[15..].trim().to_string()))
            .unwrap_or_else(|| panic!("no session: {answer}"));
        let agent = Agent { control, token, session };
        agent.send(r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#).await;
        agent
    }

    async fn send(&self, body: &str) -> String {
        let more = format!("Mcp-Session-Id: {}\r\n", self.session);
        ask(self.control, "POST", "/mcp", &self.token, &more, body).await
    }

    async fn tool(&self, name: &str, arguments: serde_json::Value) -> String {
        let call = serde_json::json!({"jsonrpc": "2.0", "id": 2, "method": "tools/call",
            "params": {"name": name, "arguments": arguments}});
        self.send(&call.to_string()).await
    }
}

fn failed(answer: &str) -> bool {
    answer.contains(r#""isError":true"#) || answer.contains(r#""error":{"#)
}

async fn control(web: &Arc<Web>, dir: &std::path::Path) -> Arc<LocalControl> {
    LocalControl::start_with_tabs(dir.display().to_string(), web.clone()).await.unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn an_agent_sees_a_tab_of_the_persons_only_once_it_is_shared() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("p");
    let web = Arc::new(Web::default());
    let control = control(&web, &dir).await;
    let agent = Agent::hello(&control, &dir).await;
    let mine = control.clone().open_tab("https://private.example/inbox".into()).await.unwrap();
    let id = mine.tab.id.clone();
    assert!(!mine.shared);

    let hidden = async || {
        for (tool, arguments) in [
            ("tabs", serde_json::json!({"session": id})),
            ("snapshot", serde_json::json!({"session": id})),
            ("screenshot", serde_json::json!({"session": id})),
            ("navigate", serde_json::json!({"session": id, "url": "https://example.com/"})),
            ("click", serde_json::json!({"session": id, "ref": "e1"})),
            ("session_close", serde_json::json!({"session": id})),
        ] {
            let answer = agent.tool(tool, arguments).await;
            // As for a tab that is not there: nothing says who holds it or where it is.
            assert!(failed(&answer), "{tool}: {answer}");
            assert!(!answer.contains("the session is") && !answer.contains("private.example"), "{tool}: {answer}");
        }
    };
    hidden().await;
    // With no one to hand it to, a hand-back changes nothing.
    assert!(control.clone().hand_back(id.clone()).await.is_err());
    assert!(control.clone().tabs().await[0].tab.yours);
    assert!(web.gate().person_drives());

    control.clone().set_shared(id.clone(), true).await.unwrap();
    let answer = agent.tool("tabs", serde_json::json!({"session": id})).await;
    assert!(answer.contains("the session is Human"), "known to the agent, still the person's: {answer}");
    assert!(web.gate().person_drives(), "sharing alone hands nothing over");
    control.clone().hand_back(id.clone()).await.unwrap();
    assert!(!web.gate().person_drives());
    let answer = agent.tool("tabs", serde_json::json!({"session": id})).await;
    assert!(!failed(&answer), "{answer}");

    // Taking the sharing back takes the tab first.
    control.clone().set_shared(id.clone(), false).await.unwrap();
    assert!(web.gate().person_drives());
    hidden().await;
    assert_eq!((web.count("press"), web.count("screenshot"), web.count("close")), (0, 0, 0));
    control.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn taking_the_tab_ends_a_wait_under_way() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("p");
    let web = Arc::new(Web::default());
    let control = control(&web, &dir).await;
    let agent = Agent::hello(&control, &dir).await;
    let opened = agent.tool("session_open", serde_json::json!({"engine": "webkit", "purpose": "t", "policy": "act"})).await;
    assert!(!failed(&opened), "{opened}");
    let id = control.clone().tabs().await.remove(0).tab.id;

    let began = std::time::Instant::now();
    let (answer, ()) = tokio::join!(
        agent.tool("wait_for", serde_json::json!({"session": id, "text": "never there", "timeout_ms": 30000})),
        async {
            tokio::time::sleep(std::time::Duration::from_millis(500)).await;
            control.clone().take_over(id.clone()).await.unwrap();
        }
    );
    assert!(failed(&answer) && answer.contains("the person has the page"), "{answer}");
    assert!(began.elapsed() < std::time::Duration::from_secs(5), "{:?}", began.elapsed());
    control.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn the_persons_input_reaches_the_view_only_while_they_hold_it() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("p");
    let web = Arc::new(Web::default());
    let control = control(&web, &dir).await;
    let agent = Agent::hello(&control, &dir).await;
    let opened = agent.tool("session_open", serde_json::json!({"engine": "webkit", "purpose": "t", "policy": "act"})).await;
    assert!(!failed(&opened), "{opened}");
    let id = control.clone().tabs().await.remove(0).tab.id;
    assert!(!web.gate().person_drives());

    assert!(control.clone().person_input(id.clone(), true).await.is_err());
    assert_eq!(web.count("deliver"), 0);
    control.clone().take_over(id.clone()).await.unwrap();
    assert!(web.gate().person_drives());
    control.clone().person_input(id.clone(), true).await.unwrap();
    assert_eq!(web.count("deliver"), 1);
    control.clone().hand_back(id.clone()).await.unwrap();
    assert!(!web.gate().person_drives());

    control.clone().stop_agents().await.unwrap();
    assert!(web.gate().person_drives(), "stop-all closes the gate");
    assert!(control.agents_stopped());
    control.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn the_socket_gives_an_agent_mcp_and_nothing_else() {
    use std::os::unix::fs::PermissionsExt;
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("p");
    let web = Arc::new(Web::default());
    let control = control(&web, &dir).await;
    let file = dir.join("agent.token");
    assert_eq!(std::fs::metadata(&file).unwrap().permissions().mode() & 0o777, 0o600);
    let agent = Agent::hello(&control, &dir).await;
    // The routes of a server that ask for no token answer only the app here.
    for (method, path) in [("POST", "/api/logout"), ("GET", "/"), ("GET", "/api/sessions"), ("GET", "/api/approvals")] {
        let answer = ask(&control, method, path, &agent.token, "", "").await;
        assert!(answer.starts_with("HTTP/1.1 401") || answer.starts_with("HTTP/1.1 403"), "{path}: {answer}");
    }
    assert!(ask(&control, "POST", "/mcp", "wrong", "", "{}").await.starts_with("HTTP/1.1 401"));
    // No other engine is there to reach the network another way.
    for engine in ["fetch", "chromium"] {
        let opened = agent.tool("session_open", serde_json::json!({"engine": engine, "purpose": "t"})).await;
        assert!(failed(&opened), "{engine}: {opened}");
    }
    control.stop().await;
    assert!(!file.exists());
}
