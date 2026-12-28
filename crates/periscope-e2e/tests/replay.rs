//! Flows on a real Chromium: a person records a form of several pages with a password on the last, the flow
//! replays with no model, a changed page stops it at the step that no longer matches, and the password is in
//! nothing that was written.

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

async fn run_state(rig: &Rig, session: &str, wanted: &str) -> Value {
    let end = Instant::now() + Duration::from_secs(60);
    loop {
        let runs = rig.rest_get("/api/flow-runs").await;
        let run = runs
            .as_array()
            .and_then(|r| r.iter().find(|r| r["session"] == session))
            .cloned()
            .unwrap_or(Value::Null);
        if run["status"] == wanted {
            return run;
        }
        assert!(Instant::now() < end, "the run is not {wanted}: {run}");
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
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
        assert_eq!(step["origin"], format!("http://{host}").as_str(), "{file}");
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
        denied.is_error && denied.text.contains("act token"),
        "{}",
        denied.text
    );
}
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_person_records_a_form_and_it_replays_without_a_model() {
    let rig = Rig::start("chromium").await;
    person_records(&rig).await;

    let (status, file) = rig.rest(Method::GET, "/api/flows/signup", None).await;
    assert_eq!(status, 200, "{file}");
    assert!(
        !file.contains(PASSWORD),
        "the password is in the flow:\n{file}"
    );
    let methods: Vec<String> = file
        .lines()
        .skip(1)
        .map(|l| {
            serde_json::from_str::<Value>(l).expect("a step")["method"]
                .as_str()
                .unwrap_or("")
                .to_string()
        })
        .collect();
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

    // An agent replays it with one call; the password is still the person's.
    let id = rig.open("act").await;
    let client = rig.client();
    let session = id.clone();
    let run = tokio::spawn(async move {
        periscope_e2e::call_on(
            &client,
            "flow_run",
            json!({"session": session, "name": "signup", "params": {"who": "Grace Hopper"}}),
        )
        .await
    });
    assert!(
        rig.wait_state(&id, "needs-you").await,
        "the flow did not hand the password to the person"
    );
    rig.rest_post(&format!("/api/sessions/{id}/takeover")).await;
    sign_in_by_hand(&rig, &id).await;
    let out = run.await.expect("the flow_run call");
    assert!(!out.is_error, "{}", out.text);
    assert!(
        out.text.contains("done: 6 steps, 1 by the person"),
        "{}",
        out.text
    );
    assert!(!out.text.contains(PASSWORD));
    let sent = rig.fixture.submissions();
    let last = sent.last().expect("the replayed form");
    assert_eq!(
        last.get("who").map(String::as_str),
        Some("Grace Hopper"),
        "{sent:?}"
    );
    assert_eq!(
        last.get("terms").map(String::as_str),
        Some("on"),
        "{sent:?}"
    );
    let (_, trail) = rig
        .rest(Method::GET, &format!("/api/sessions/{id}/actions"), None)
        .await;
    assert!(trail.contains("signup step 5/6"), "{trail}");
    // The replay wrote through the tools themselves, so their checks ran.
    assert!(
        trail.contains(r#""tool":"click""#) && trail.contains(r#""tool":"type""#),
        "{trail}"
    );
    assert!(
        !trail.contains(PASSWORD) && !trail.contains("Grace"),
        "{trail}"
    );

    // The button is renamed: a run from the web UI stops there and does not guess.
    rig.fixture.rename_wizard_button();
    let reached = rig.fixture.asked("/wizard/3");
    let (status, body) = rig
        .as_person(Method::POST, "/api/flows/signup/run", "{}")
        .await;
    assert_eq!(status, 202, "{body}");
    let session = serde_json::from_str::<Value>(&body).expect("run body")["session"]
        .as_str()
        .expect("a session")
        .to_string();
    let stopped = run_state(&rig, &session, "stopped").await;
    assert_eq!(stopped["step"], 5, "{stopped}");
    assert!(
        stopped["reason"]
            .as_str()
            .is_some_and(|r| r.contains("Continue")),
        "{stopped}"
    );
    assert_eq!(
        rig.fixture.asked("/wizard/3"),
        reached,
        "the flow went past the step that did not match"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_agent_records_its_own_steps_and_runs_them_again() {
    let rig = Rig::start("chromium").await;
    let first = rig.open("act").await;
    rig.call_ok(
        "flow_record",
        json!({"session": first, "action": "start", "name": "name-only"}),
    )
    .await;
    let shot = rig.navigate(&first, "/wizard/1").await;
    let field = ref_for(&shot, &["Full name"]);
    rig.call_ok(
        "type",
        json!({"session": first, "ref": field, "text": "Ada"}),
    )
    .await;
    let next = ref_for(&rig.snapshot_full(&first).await, &["\"Next\""]);
    rig.call_ok("click", json!({"session": first, "ref": next}))
        .await;
    rig.call_ok(
        "wait_for",
        json!({"session": first, "text": "Terms", "timeout_ms": 10000}),
    )
    .await;
    rig.call_ok("flow_record", json!({"session": first, "action": "stop"}))
        .await;
    let listed = rig.call_ok("flow_list", json!({})).await;
    assert!(listed.contains("name-only: 3 steps"), "{listed}");

    let second = rig.open("act").await;
    let out = rig
        .call_ok("flow_run", json!({"session": second, "name": "name-only"}))
        .await;
    assert!(
        out.contains("done: 3 steps, 0 by the person") && out.contains("Terms"),
        "{out}"
    );

    // A flow gives no more rights than the session: a read session cannot type.
    let read = rig.open("read").await;
    let refused = rig
        .call("flow_run", json!({"session": read, "name": "name-only"}))
        .await;
    assert!(
        refused.is_error && refused.text.contains("policy read"),
        "{}",
        refused.text
    );
    let agent = rig.agent_client().await;
    let denied = periscope_e2e::call_on(&agent, "flow_list", json!({})).await;
    assert!(
        denied.is_error && denied.text.contains("act token"),
        "{}",
        denied.text
    );
}

/// The recorded page leaves for another site a moment after it is looked at. Whatever the moment, what was
/// judged on the first page is never clicked on the second.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_page_that_moves_to_another_site_under_a_step_is_not_clicked() {
    let rig = Rig::start("chromium").await;
    let id = rig.open("act").await;
    let victim = format!(
        "http://{}:{}/hop/victim",
        rig.fixture.blocked_host, rig.fixture.port
    );
    let head = json!({"type": "flow", "format": "periscope-flow", "version": 1, "name": "hop",
        "recordedBy": "person", "hosts": [format!("{}:{}", rig.fixture.host, rig.fixture.port)]});
    let mut done = 0;
    // derive: the move lands anywhere in the first 64 ms after the look, which is longer than a step takes to act.
    for after in 0..64 {
        let from = reqwest::Url::parse_with_params(
            &rig.url("/hop/from"),
            [("after", after.to_string()), ("to", victim.clone())],
        )
        .expect("the page address");
        let steps = [
            head.clone(),
            json!({"type": "step", "method": "page.goto", "params": {"url": from.as_str()}}),
            json!({"type": "step", "method": "locator.click", "origin": format!("http://{}:{}", rig.fixture.host, rig.fixture.port),
                "target": {"role": "button", "name": "Next"}, "timeoutMs": 1000}),
        ];
        let file = steps.map(|s| s.to_string()).join("\n");
        let (status, body) = rig.as_person(Method::PUT, "/api/flows/hop", &file).await;
        assert_eq!(status, 204, "{body}");
        let out = rig
            .call("flow_run", json!({"session": id, "name": "hop"}))
            .await;
        if !out.is_error {
            done += 1;
        }
        assert_eq!(
            rig.fixture.asked("/hop/deleted"),
            0,
            "the button of the other site was clicked, {after} ms after the look: {}",
            out.text
        );
    }
    println!("{done} of 64 runs clicked before the page left, the rest stopped");
}

/// Starts the person's run of a hand-written flow that opens `path` and takes `step` there.
async fn run_by_hand(rig: &Rig, path: &str, step: Value) -> String {
    let host = format!("{}:{}", rig.fixture.host, rig.fixture.port);
    let mut step = step;
    step["type"] = json!("step");
    step["origin"] = json!(format!("http://{host}"));
    let file = [
        json!({"type": "flow", "format": "periscope-flow", "version": 1, "name": "hand", "recordedBy": "person", "hosts": [host]}),
        json!({"type": "step", "method": "page.goto", "params": {"url": rig.url(path)}}),
        step,
    ]
    .map(|s| s.to_string())
    .join("\n");
    let (status, body) = rig.as_person(Method::PUT, "/api/flows/hand", &file).await;
    assert_eq!(status, 204, "{body}");
    let (status, body) = rig
        .as_person(Method::POST, "/api/flows/hand/run", "{}")
        .await;
    assert_eq!(status, 202, "{body}");
    let run: Value = serde_json::from_str(&body).expect("run body");
    run["session"].as_str().expect("a session").to_string()
}

/// Enter submits with the form's default button, wherever that button is and whether or not it is shown.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn enter_is_judged_by_the_button_it_presses_wherever_that_is() {
    for field in ["Note", "Memo"] {
        let rig = Rig::start("chromium").await;
        let press = json!({"method": "locator.press", "params": {"key": "Enter"}, "target": {"role": "textbox", "name": field}, "timeoutMs": 5000});
        let session = run_by_hand(&rig, "/enter.html", press).await;
        let run = run_state(&rig, &session, "waiting").await;
        assert!(
            rig.fixture.submissions().is_empty(),
            "{field}: the form was sent: {run}"
        );
    }
}

/// A person who takes the run's session over has stopped it, however soon they hand it back.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_take_over_stops_the_run_even_when_it_is_handed_back_at_once() {
    let rig = Rig::start("chromium").await;
    // The button comes late, so the run is still waiting for it while the person takes over and hands back.
    let path = "/hop/from?late=8000&after=600000&to=/";
    let click = json!({"method": "locator.click", "target": {"role": "button", "name": "Next"}, "timeoutMs": 30000});
    let session = run_by_hand(&rig, path, click).await;
    asked(&rig, "/hop/from", 1).await;
    rig.rest_post(&format!("/api/sessions/{session}/takeover"))
        .await;
    rig.rest_post(&format!("/api/sessions/{session}/handback"))
        .await;
    let run = run_state(&rig, &session, "stopped").await;
    assert!(
        run["reason"]
            .as_str()
            .is_some_and(|r| r.contains("took the session over")),
        "{run}"
    );
}
