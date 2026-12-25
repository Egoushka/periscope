//! Session lifecycle seen from outside, on a real engine: isolation, hand-off, take-over, secrets, session accounting.
//! Chromium only: these checks are about the control plane, not about engine differences (`engines.rs` covers those).

use periscope_e2e::{call_on, ref_for, untrusted_inner, Rig};
use serde_json::json;
use std::time::Duration;

const ENGINE: &str = "chromium";

fn session_id(text: &str) -> String {
    text.lines().find_map(|l| l.strip_prefix("session: ")).unwrap_or_else(|| panic!("no session id in: {text}")).trim().to_string()
}

/// A cookie set in one session is not sent by another session on the same engine.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn sessions_do_not_share_cookies() {
    let rig = Rig::start(ENGINE).await;
    let a = rig.open("read").await;
    let b = rig.open("read").await;

    rig.navigate(&a, "/cookie-set?v=alpha").await;
    rig.navigate(&a, "/whoami").await;
    let seen_a = untrusted_inner(&rig.snapshot_full(&a).await);
    assert!(seen_a.contains("sid=alpha"), "the setting session does not send its own cookie:\n{seen_a}");

    rig.navigate(&b, "/whoami").await;
    let seen_b = untrusted_inner(&rig.snapshot_full(&b).await);
    assert!(seen_b.contains("seen cookie: none"), "the cookie leaked into another session:\n{seen_b}");
    assert!(!seen_b.contains("alpha"), "the cookie value leaked into another session:\n{seen_b}");

    rig.close(&a).await;
    rig.close(&b).await;
}

/// While a hand-off is pending the agent tier can read nothing; once the person hands back, the agent continues and sees the page the person left.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn handoff_withholds_the_page_then_returns_what_the_person_did() {
    let rig = Rig::start(ENGINE).await;
    let agent = rig.agent_client().await;
    let opened = call_on(&agent, "session_open", json!({"engine": ENGINE, "purpose": "e2e hand-off", "policy": "read"})).await;
    assert!(!opened.is_error, "the agent could not open a session: {}", opened.text);
    let id = session_id(&opened.text);
    let nav = call_on(&agent, "navigate", json!({"session": id, "url": rig.url("/handoff.html")})).await;
    assert!(!nav.is_error, "navigate failed: {}", nav.text);

    let waiting = {
        let (agent, id) = (agent.clone(), id.clone());
        tokio::spawn(async move { call_on(&agent, "handoff", json!({"session": id, "reason": "type a note into the box"})).await })
    };
    assert!(rig.wait_state(&id, "needs-you").await, "the session never asked for the person");

    let snap = call_on(&agent, "snapshot", json!({"session": id, "full": true})).await;
    assert!(snap.is_error && !snap.text.contains("<untrusted-page-content>"), "the agent read the page during a hand-off: {}", snap.text);
    let shot = call_on(&agent, "screenshot", json!({"session": id})).await;
    assert!(shot.is_error, "the agent got a screenshot during a hand-off: {}", shot.text);
    assert_eq!(rig.agent_rest_status(&format!("/api/sessions/{id}/snapshot")).await, 409, "the REST snapshot is open to the agent during a hand-off");
    assert!(!waiting.is_finished(), "the hand-off returned before the person acted");

    // The field sits at (10,10) with a 300x40 box; Enter submits the GET form.
    let events = rig.live_input(&id, &[json!({"type": "click", "x": 60, "y": 30}), json!({"type": "text", "text": "note from the person"}), json!({"type": "key", "key": "Enter"})]).await;
    assert!(!events.iter().any(|e| e["type"] == "rejected"), "the person's input was rejected: {events:?}");
    let mut landed = false;
    for _ in 0..50 {
        let snap = rig.rest_get(&format!("/api/sessions/{id}/snapshot")).await;
        if snap["text"].as_str().unwrap_or("").contains("note from the person") {
            landed = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    assert!(landed, "the person's note never reached the page");

    let (status, _) = rig.rest_post(&format!("/api/sessions/{id}/handback")).await;
    assert_eq!(status, 200, "hand back was refused");
    let back = tokio::time::timeout(Duration::from_secs(30), waiting).await.expect("the hand-off did not return after the hand back").expect("hand-off task");
    assert!(!back.is_error, "the hand-off failed: {}", back.text);
    assert!(back.text.contains("handed the session back"), "no hand-back line: {}", back.text);
    assert!(untrusted_inner(&back.text).contains("note from the person"), "the agent does not see the person's result:\n{}", back.text);

    let after = call_on(&agent, "snapshot", json!({"session": id, "full": true})).await;
    assert!(!after.is_error && untrusted_inner(&after.text).contains("note from the person"), "the agent cannot continue after the hand-back: {}", after.text);
    call_on(&agent, "session_close", json!({"session": id})).await;
}

/// While the person drives, the agent's act call is refused with the reason; after release the same call works and the refused one left no trace.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn takeover_refuses_agent_actions_until_released() {
    let rig = Rig::start(ENGINE).await;
    let id = rig.open("act").await;
    rig.navigate(&id, "/form.html").await;
    // The form takes a card number, so the person is asked before the agent writes on it.
    let _asks = rig.answer_asks("once").await;
    let name = ref_for(&rig.snapshot_full(&id).await, &["textbox", "\"Full name\""]);

    let (status, view) = rig.rest_post(&format!("/api/sessions/{id}/takeover")).await;
    assert_eq!(status, 200, "take over was refused: {view}");
    assert_eq!(view["state"], "human", "the session is not the person's after take over: {view}");

    let refused = rig.call("type", json!({"session": id, "ref": name, "text": "refused-text"})).await;
    assert!(refused.is_error, "the agent typed while the person drives: {}", refused.text);
    let why = refused.text.to_lowercase();
    assert!(why.contains("human") && why.contains("drive"), "the refusal does not say who drives: {}", refused.text);

    let (status, view) = rig.rest_post(&format!("/api/sessions/{id}/handback")).await;
    assert_eq!(status, 200, "release was refused: {view}");
    rig.call_ok("type", json!({"session": id, "ref": name, "text": "allowed-text"})).await;
    let snap = rig.snapshot_full(&id).await;
    assert!(snap.contains("allowed-text"), "the agent's action after release did not land:\n{snap}");
    assert!(!snap.contains("refused-text"), "the refused action reached the page:\n{snap}");
    rig.close(&id).await;
}

/// A password the person types is in the page but never in anything the agent can read.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_password_the_person_typed_never_reaches_the_agent() {
    let rig = Rig::start(ENGINE).await;
    let id = rig.open("act").await;
    rig.navigate(&id, "/login.html").await;
    let password = ref_for(&rig.snapshot_full(&id).await, &["[type=password]"]);
    let secret = "correct-horse-e2e-secret";

    // Focus survives the take over, so the person types without needing the field's coordinates.
    rig.call_ok("click", json!({"session": id, "ref": password})).await;
    let (status, _) = rig.rest_post(&format!("/api/sessions/{id}/takeover")).await;
    assert_eq!(status, 200, "take over was refused");
    let events = rig.live_input(&id, &[json!({"type": "text", "text": secret})]).await;
    assert!(!events.iter().any(|e| e["type"] == "rejected"), "the person's input was rejected: {events:?}");

    // The person's own view proves the typing landed, and even it does not carry the value.
    let own = rig.rest_get(&format!("/api/sessions/{id}/snapshot")).await.to_string();
    assert!(own.contains("[filled]"), "the typed password never landed in the field: {own}");
    assert!(!own.contains(secret), "the secret is in the REST snapshot: {own}");

    let (status, _) = rig.rest_post(&format!("/api/sessions/{id}/handback")).await;
    assert_eq!(status, 200, "hand back was refused");
    let snap = rig.call("snapshot", json!({"session": id, "full": true})).await;
    assert!(!snap.text.contains(secret), "the secret is in the agent snapshot:\n{}", snap.text);
    let shot = rig.call("screenshot", json!({"session": id})).await;
    assert!(shot.text.contains("withheld"), "a screenshot of a filled password field was not withheld: {}", shot.text);
    rig.close(&id).await;
}

/// The control plane stays healthy, lists an open session and drops it once closed.
/// `/api/stats` carries only the process RSS, so the session accounting is read from `/api/sessions`.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_open_session_is_listed_and_a_closed_one_is_gone() {
    let rig = Rig::start(ENGINE).await;
    let health = rig.http.get(format!("{}/healthz", rig.control)).send().await.expect("healthz");
    assert_eq!(health.status().as_u16(), 200, "healthz is not 200");
    assert!(rig.rest_get("/api/stats").await.get("rssMb").is_some(), "the stats answer has no rssMb");

    let ids = |list: serde_json::Value| list.as_array().expect("the session list is an array").iter().filter_map(|s| s["id"].as_str().map(str::to_string)).collect::<Vec<_>>();
    let id = rig.open("read").await;
    assert!(ids(rig.rest_get("/api/sessions").await).contains(&id), "the open session is not listed");
    assert_ne!(rig.rest_get(&format!("/api/sessions/{id}")).await["state"], "closed", "an open session reports closed");

    rig.call_ok("session_close", json!({"session": id})).await;
    assert!(!ids(rig.rest_get("/api/sessions").await).contains(&id), "the closed session is still listed");
    let gone = rig.http.get(format!("{}/api/sessions/{id}", rig.control)).bearer_auth("e2e-owner-token").send().await.expect("GET closed session");
    assert_eq!(gone.status().as_u16(), 404, "a closed session can still be fetched");
}

/// A still page sends one picture and then nothing, so whoever looks later depends on that one being kept, and on a new
/// one once nobody had been looking.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn every_viewer_of_a_still_page_gets_its_current_picture() {
    let rig = Rig::start(ENGINE).await;
    let id = rig.open("read").await;
    rig.navigate(&id, "/page.html").await;

    let mut one = rig.live(&id).await;
    let page = one.settled().await.expect("the first viewer gets no picture");
    let mut two = rig.live(&id).await;
    let seen = two.settled().await.expect("a second viewer gets no picture while the first looks on");
    assert!(seen == page, "two viewers of one still page see different pictures");
    drop((one, two));

    tokio::time::sleep(Duration::from_millis(500)).await;
    let again = rig.live(&id).await.settled().await.expect("no picture when the live view opens again");
    assert!(again == page, "the still page looks different when the live view opens again");

    tokio::time::sleep(Duration::from_millis(500)).await;
    rig.navigate(&id, "/form.html").await;
    let next = rig.live(&id).await.picture(Duration::from_secs(10)).await.expect("no picture of the page opened while nobody looked");
    assert!(next != page, "the live view shows the page from before");

    for n in 0..15 {
        let mut v = rig.live(&id).await;
        assert!(v.picture(Duration::from_secs(5)).await.is_some(), "opening {n} of the live view stayed blank");
    }
    rig.close(&id).await;
}

/// A file a hidden input holds goes out with the next click, so the person is asked and told its name first.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_file_a_hidden_input_holds_is_named_before_the_step() {
    let rig = Rig::start(ENGINE).await;
    let id = rig.open("act").await;
    for place in ["page", "shadow", "frame"] {
        rig.navigate(&id, &format!("/upload.html?where={place}")).await;
        let asks = rig.answer_asks("once").await;
        let send = ref_for(&rig.snapshot_full(&id).await, &["button", "\"Send\""]);
        rig.call_ok("click", json!({"session": id, "ref": send})).await;
        assert_eq!(asks.classes(), ["upload"], "{place}");
        let said = asks.actions().concat();
        assert!(said.contains(&format!("\"{place}-payslip.pdf\"")), "{place}: {said}");
    }
    rig.close(&id).await;
}
