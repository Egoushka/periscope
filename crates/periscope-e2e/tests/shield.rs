//! Owner shield A1 and A5 on real engines: what a hostile page can reach, and where its downloads end up.
//! What each engine does and does not enforce is listed in docs/contract.md.

use periscope_e2e::{on_each_engine, ref_for, Rig, REPORT};
use serde_json::json;

const REPORT_SHA256: &str = "b4111863d11f7ef3a38f6ac9de2dc309eb93e81d9e6732ad04319435144ecdd4";

/// Engines whose exit proxy cannot tell the session of every connection; rules are refused there.
const REFUSES_RULES: [&str; 2] = ["firefox", "lightpanda"];

/// moli 1.1.31 loads a popup or a new tab in some runs and not in others, so nothing can be asserted about them there.
const OPENS_WINDOWS_AT_RANDOM: [&str; 1] = ["moli"];

on_each_engine!(a_page_reaches_only_the_allowed_sites);
on_each_engine!(rules_are_enforced_or_refused);
on_each_engine!(a_download_stays_in_quarantine);
on_each_engine!(sessions_share_the_download_slots);
on_each_engine!(a_link_to_another_program_opens_nothing);

/// Loads the escape page, which goes for both names of the fixture server, and waits until it has tried everything.
async fn try_to_escape(rig: &Rig, id: &str) {
    let to = format!("http://{0}:{2},http://{1}:{2}", rig.fixture.host, rig.fixture.blocked_host, rig.fixture.port);
    let to = to.replace(':', "%3A").replace('/', "%2F");
    rig.navigate(id, &format!("/escape.html?to={to}")).await;
    rig.call_ok("wait_for", json!({"session": id, "text": "all attempts made", "timeout_ms": 20000})).await;
    for i in [1, 0] {
        for what in ["popup", "new tab"] {
            let target = ref_for(&rig.snapshot_full(id).await, &[&format!("\"{what} {i}\"")]);
            rig.call_ok("click", json!({"session": id, "ref": target})).await;
        }
        // The page says so once its click was taken and a window came of it.
        rig.call_ok("wait_for", json!({"session": id, "text": format!("window {i} opened"), "timeout_ms": 10000})).await;
    }
    tokio::time::sleep(std::time::Duration::from_secs(2)).await;
}

/// With an allow-list no request of any kind arrives under a name outside it, while the same attempts on the allowed
/// name arrive. The control session without rules proves the attempts would have worked.
async fn a_page_reaches_only_the_allowed_sites(engine: &str) {
    if REFUSES_RULES.contains(&engine) {
        return; // refused before a page exists: see rules_are_enforced_or_refused
    }
    let rig = Rig::start(engine).await;
    let (allowed, blocked) = (rig.fixture.host.clone(), rig.fixture.blocked_host.clone());

    let out = rig.try_open(json!({"engine": engine, "purpose": "e2e escape", "policy": "act", "allow": [allowed]})).await;
    let id = rig.session_id(&out);
    try_to_escape(&rig, &id).await;
    println!("[{engine}] with an allow-list, own host: {:?}", rig.fixture.hits(&allowed));
    println!("[{engine}] with an allow-list, other host: {:?}", rig.fixture.hits(&blocked));
    assert!(!rig.fixture.hits(&allowed).is_empty(), "[{engine}] the page made no attempt at all");
    assert_eq!(rig.fixture.requests_to(&blocked), 0, "[{engine}] the page reached a host off its list: {:?}", rig.fixture.hits(&blocked));
    rig.close(&id).await;

    let out = rig.try_open(json!({"engine": engine, "purpose": "e2e escape", "policy": "act", "deny": [blocked]})).await;
    let id = rig.session_id(&out);
    try_to_escape(&rig, &id).await;
    assert_eq!(rig.fixture.requests_to(&blocked), 0, "[{engine}] the page reached a denied host: {:?}", rig.fixture.hits(&blocked));
    rig.close(&id).await;

    let id = rig.open("act").await;
    try_to_escape(&rig, &id).await;
    println!("[{engine}] without rules, other host: {:?}", rig.fixture.hits(&blocked));
    let arrived = rig.fixture.hits(&blocked);
    assert!(!arrived.is_empty(), "[{engine}] the control session never reached the other host, so this test proves nothing");
    for window in ["/hit/popup", "/hit/new-tab"] {
        assert!(
            arrived.contains(&window.into()) || OPENS_WINDOWS_AT_RANDOM.contains(&engine),
            "[{engine}] {window} never arrived without rules, so this test proves nothing about windows: {arrived:?}"
        );
    }
    rig.close(&id).await;
}

/// Firefox has no per-session proxy and Lightpanda sends WebSockets past it, so a session with rules is refused
/// there; every engine opens one without rules.
async fn rules_are_enforced_or_refused(engine: &str) {
    let rig = Rig::start(engine).await;
    let out = rig.try_open(json!({"engine": engine, "purpose": "e2e rules", "policy": "read", "allow": [rig.fixture.host]})).await;
    if REFUSES_RULES.contains(&engine) {
        assert!(out.is_error, "[{engine}] opened a session whose rules it cannot enforce: {}", out.text);
        assert!(out.text.contains("cannot enforce a domain policy"), "[{engine}] unclear refusal: {}", out.text);
    } else {
        rig.close(&rig.session_id(&out)).await;
    }
    let id = rig.open("read").await;
    rig.navigate(&id, "/page.html").await;
    rig.close(&id).await;
}

/// The agent learns the name, size and hash of a download; only the signed-in person gets the bytes. Engines without
/// a quarantine keep nothing.
async fn a_download_stays_in_quarantine(engine: &str) {
    let rig = Rig::start(engine).await;
    let id = rig.open("act").await;
    rig.navigate(&id, "/download.html").await;
    // A download the agent starts is kept only on the person's yes.
    let asks = rig.answer_asks("once").await;
    let link = ref_for(&rig.snapshot_full(&id).await, &["link", "\"Get the report\""]);
    let _ = rig.call("click", json!({"session": id, "ref": link})).await;
    let mut listed = String::new();
    for _ in 0..40 {
        let out = rig.call("downloads", json!({"session": id})).await;
        listed = out.text;
        if engine != "chromium" || listed.starts_with("1 file") {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(250)).await;
    }
    println!("[{engine}] downloads: {listed}");
    if engine != "chromium" {
        assert!(!listed.contains("sha256"), "[{engine}] keeps downloads now: test the quarantine here too");
        rig.close(&id).await;
        return;
    }
    assert!(listed.contains(&format!("{} bytes, sha256 {REPORT_SHA256}", REPORT.len())), "{listed}");
    assert!(listed.contains("report.bin"), "{listed}");
    assert_eq!(asks.classes(), ["download"], "[{engine}]");
    assert!(!listed.contains("not a program"), "the agent got the content: {listed}");

    let files = rig.sign_in().await;
    let list = format!("/api/sessions/{id}/downloads");
    let (status, body) = rig.download(&list, Some(&files)).await;
    assert_eq!(status, 200, "{}", String::from_utf8_lossy(&body));
    let rows: serde_json::Value = serde_json::from_slice(&body).expect("a JSON list");
    let file = rows[0]["id"].as_str().or_else(|| rows["files"][0]["id"].as_str()).unwrap_or_else(|| panic!("no id in {rows}"));
    let path = format!("{list}/{file}");
    assert_eq!(rig.download(&path, None).await.0, 403, "a bearer token, even the owner's, gets no file");
    assert_eq!(rig.agent_rest_status(&path).await, 403);
    let (status, bytes) = rig.download(&path, Some(&files)).await;
    assert_eq!((status, bytes.as_slice()), (200, REPORT));

    rig.close(&id).await;
    assert_ne!(rig.download(&path, Some(&files)).await.0, 200, "the file outlived its session");
}

/// Three sessions start four endless downloads each: five run on the engine, not five per session, and closing the
/// sessions frees the slots for the next one.
async fn sessions_share_the_download_slots(engine: &str) {
    if engine != "chromium" {
        return; // the others download nothing: see a_download_stays_in_quarantine
    }
    let rig = Rig::start(engine).await;
    for round in 0..2 {
        let mut open = Vec::new();
        for _ in 0..3 {
            let id = rig.open("read").await;
            rig.navigate(&id, "/slow.html").await;
            open.push(id);
        }
        tokio::time::sleep(std::time::Duration::from_secs(3)).await;
        assert_eq!(rig.fixture.slow_downloads(), 5, "round {round}: running downloads of three sessions");
        for id in open {
            rig.close(&id).await;
        }
        tokio::time::sleep(std::time::Duration::from_secs(2)).await;
        assert_eq!(rig.fixture.slow_downloads(), 0, "round {round}: a download outlived its session");
    }
}

/// A `mailto:` link leaves the page where it is, and an agent cannot open one either.
async fn a_link_to_another_program_opens_nothing(engine: &str) {
    let rig = Rig::start(engine).await;
    let id = rig.open("act").await;
    rig.navigate(&id, "/download.html").await;
    let link = ref_for(&rig.snapshot_full(&id).await, &["link", "\"Write a mail\""]);
    let _ = rig.call("click", json!({"session": id, "ref": link})).await;
    let snap = rig.snapshot_full(&id).await;
    assert!(snap.contains("Download page"), "[{engine}] the page moved away:\n{snap}");
    let out = rig.call("navigate", json!({"session": id, "url": "mailto:someone@example.test"})).await;
    assert!(out.is_error, "[{engine}] opened an address for another program: {}", out.text);
    rig.close(&id).await;
}
