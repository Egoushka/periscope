//! Recording a flow on a real Chromium: a person fills a form of several pages with a password on the last,
//! and the password is in nothing that was written.

use std::time::{Duration, Instant};

use periscope_e2e::{Rig, ref_for};
use reqwest::Method;
use serde_json::{Value, json};

const PASSWORD: &str = "correct-horse-7Q";

/// Waits until the engine asked the fixture server for `path` this many times.
async fn asked(rig: &Rig, path: &str, times: usize) {
    let end = Instant::now() + Duration::from_secs(20);
    while rig.fixture.asked(path) < times {
        assert!(
            Instant::now() < end,
            "{path} was not asked for {times} times"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    // The page still has to load before a position on it means anything.
    tokio::time::sleep(Duration::from_millis(500)).await;
}

fn click(y: u32) -> Value {
    json!({"type": "click", "x": 30, "y": y})
}

fn typed(text: &str) -> Value {
    json!({"type": "text", "text": text})
}

async fn record(rig: &Rig, id: &str, action: &str) -> (u16, String) {
    let body = json!({"action": action, "name": "signup"});
    rig.rest(
        Method::POST,
        &format!("/api/sessions/{id}/record"),
        Some(body),
    )
    .await
}

/// The last page: the person types the password and sends the form.
async fn sign_in_by_hand(rig: &Rig, id: &str) {
    rig.live_input(id, &[click(75), typed(PASSWORD), click(135)])
        .await;
}

async fn person_records(rig: &Rig) {
    let id = rig.open("act").await;
    rig.navigate(&id, "/wizard/1").await;
    let (status, body) = record(rig, &id, "start").await;
    assert_eq!(status, 200, "{body}");
    rig.rest_post(&format!("/api/sessions/{id}/takeover")).await;
    rig.live_input(&id, &[click(75), typed("Ada Lovelace"), click(135)])
        .await;
    asked(rig, "/wizard/2", 1).await;
    rig.live_input(&id, &[click(75), click(135)]).await;
    asked(rig, "/wizard/3", 1).await;
    sign_in_by_hand(rig, &id).await;
    asked(rig, "/wizard/done", 1).await;
    rig.rest_post(&format!("/api/sessions/{id}/handback")).await;
    let (status, body) = record(rig, &id, "stop").await;
    assert_eq!(status, 200, "{body}");
    rig.close(&id).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_person_records_a_form_and_the_password_is_nowhere_in_the_file() {
    let rig = Rig::start("chromium").await;
    person_records(&rig).await;

    let (status, file) = rig.rest(Method::GET, "/api/flows/signup", None).await;
    assert_eq!(status, 200, "{file}");
    assert!(
        !file.contains(PASSWORD),
        "the password is in the flow:\n{file}"
    );
    let steps: Vec<Value> = file
        .lines()
        .skip(1)
        .map(|l| serde_json::from_str(l).expect("a step"))
        .collect();
    let methods: Vec<&str> = steps.iter().filter_map(|s| s["method"].as_str()).collect();
    assert_eq!(
        methods,
        [
            "page.goto",
            "locator.fill",
            "locator.click",
            "locator.check",
            "locator.click",
            "person"
        ],
        "{file}"
    );
    let host = format!("{}:{}", rig.fixture.host, rig.fixture.port);
    for step in &steps[1..] {
        assert_eq!(step["host"], host.as_str(), "{file}");
    }
    let listed = rig.call_ok("flow_list", json!({})).await;
    assert!(
        listed.contains("signup: 6 steps (1 by the person)") && !listed.contains("Ada"),
        "{listed}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_agent_records_its_own_steps() {
    let rig = Rig::start("chromium").await;
    let id = rig.open("act").await;
    rig.call_ok(
        "flow_record",
        json!({"session": id, "action": "start", "name": "name-only"}),
    )
    .await;
    let shot = rig.navigate(&id, "/wizard/1").await;
    let field = ref_for(&shot, &["Full name"]);
    rig.call_ok("type", json!({"session": id, "ref": field, "text": "Ada"}))
        .await;
    let next = ref_for(&rig.snapshot_full(&id).await, &["\"Next\""]);
    rig.call_ok("click", json!({"session": id, "ref": next}))
        .await;
    rig.call_ok(
        "wait_for",
        json!({"session": id, "text": "Terms", "timeout_ms": 10000}),
    )
    .await;
    rig.call_ok("flow_record", json!({"session": id, "action": "stop"}))
        .await;
    let listed = rig.call_ok("flow_list", json!({})).await;
    assert!(listed.contains("name-only: 3 steps"), "{listed}");
    let (status, file) = rig.rest(Method::GET, "/api/flows/name-only", None).await;
    assert_eq!(status, 200, "{file}");
    assert!(
        file.contains(r#""text":"{{who}}""#) && file.contains("Terms"),
        "{file}"
    );

    let agent = rig.agent_client().await;
    let denied = periscope_e2e::call_on(&agent, "flow_list", json!({})).await;
    assert!(
        denied.is_error && denied.text.contains("owner token"),
        "{}",
        denied.text
    );
}
