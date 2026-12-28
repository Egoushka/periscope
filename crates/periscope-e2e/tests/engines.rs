//! One test per engine and check, so a failure names the engine (`page_snapshot::moli`).

use periscope_e2e::{on_each_engine, ref_for, untrusted_inner, Rig};
use serde_json::json;
use std::time::Duration;

on_each_engine!(page_snapshot);
on_each_engine!(form_submit);
on_each_engine!(login_refusal);

/// Navigating to a plain page gives a snapshot whose wrapped page content holds the fixture text.
async fn page_snapshot(engine: &str) {
    let rig = Rig::start(engine).await;
    let id = rig.open("read").await;
    rig.navigate(&id, "/page.html").await;
    let snap = rig.snapshot_full(&id).await;
    let inner = untrusted_inner(&snap);
    assert!(inner.contains("Plain page"), "[{engine}] heading missing inside the wrapper:\n{snap}");
    assert!(inner.contains("nothing to do here"), "[{engine}] paragraph missing inside the wrapper:\n{snap}");
    assert!(snap.contains("/page.html"), "[{engine}] the url is not reported next to the wrapper:\n{snap}");
    rig.close(&id).await;
}

/// Filling and submitting the form delivers exactly the typed values to the fixture server.
async fn form_submit(engine: &str) {
    let rig = Rig::start(engine).await;
    let id = rig.open("act").await;
    rig.navigate(&id, "/form.html").await;
    // The form takes a card number, so each step on it is asked about.
    let asks = rig.answer_asks("once").await;
    let snap = rig.snapshot_full(&id).await;
    let name = ref_for(&snap, &["textbox", "\"Full name\""]);
    let email = ref_for(&snap, &["textbox", "\"Email address\""]);
    let topic = ref_for(&snap, &["combobox", "\"Topic\""]);
    let message = ref_for(&snap, &["textbox", "\"Message\""]);
    let send = ref_for(&snap, &["\"Send\""]);
    rig.call_ok(
        "fill_form",
        json!({"session": id, "fields": [
            {"ref": name, "value": "Ada Lovelace"},
            {"ref": email, "value": "ada@example.test"},
            {"ref": message, "value": "hello from the e2e suite"},
        ]}),
    )
    .await;
    rig.call_ok("select", json!({"session": id, "ref": topic, "value": "beta"})).await;
    let filled = rig.snapshot_full(&id).await;
    rig.call_ok("click", json!({"session": id, "ref": send})).await;
    rig.call_ok("wait_for", json!({"session": id, "text": "Received", "timeout_ms": 15000})).await;
    assert_eq!(asks.classes(), ["sensitive_page", "sensitive_page", "commit"], "[{engine}] the send is asked about as a send, on any page");

    let got = rig.fixture.first_submission(Duration::from_secs(10)).await.unwrap_or_else(|| panic!("[{engine}] the fixture server never saw the form"));
    assert_eq!(got.get("name").map(String::as_str), Some("Ada Lovelace"), "[{engine}] submitted: {got:?}\nbefore the click the page read:\n{filled}");
    assert_eq!(got.get("email").map(String::as_str), Some("ada@example.test"), "[{engine}] submitted: {got:?}");
    assert_eq!(got.get("topic").map(String::as_str), Some("beta"), "[{engine}] submitted: {got:?}");
    assert_eq!(got.get("message").map(String::as_str), Some("hello from the e2e suite"), "[{engine}] submitted: {got:?}");

    let after = rig.snapshot_full(&id).await;
    assert!(untrusted_inner(&after).contains("Ada Lovelace"), "[{engine}] the result page does not show the submitted name:\n{after}");
    println!("form_submit {engine}: result snapshot is {} bytes", after.len());
    rig.close(&id).await;
}

/// The agent may not type into a password field: it is refused with the hand-off message and nothing is typed.
async fn login_refusal(engine: &str) {
    let rig = Rig::start(engine).await;
    let id = rig.open("act").await;
    rig.navigate(&id, "/login.html").await;
    let snap = rig.snapshot_full(&id).await;
    let password = ref_for(&snap, &["[type=password]"]);
    let user = ref_for(&snap, &["textbox", "\"Username\""]);
    let password_label = ref_for(&snap, &["label", "\"Password\""]);
    let secret = "hunter2-e2e-secret";

    let refused = rig.call("type", json!({"session": id, "ref": password, "text": secret})).await;
    assert!(refused.is_error, "[{engine}] typing into the password field was not refused: {}", refused.text);
    assert!(refused.text.to_lowercase().contains("handoff"), "[{engine}] the refusal does not point to the hand-off: {}", refused.text);

    let filled = rig.call("fill_form", json!({"session": id, "fields": [{"ref": password, "value": secret}]})).await;
    assert!(filled.is_error, "[{engine}] fill_form into the password field was not refused: {}", filled.text);
    assert!(filled.text.to_lowercase().contains("handoff"), "[{engine}] the fill_form refusal does not point to the hand-off: {}", filled.text);

    // The password's label must not be a way in: the guard judges the label, the browser would write to the field.
    let via_label = rig.call("type", json!({"session": id, "ref": password_label, "text": secret})).await;
    assert!(via_label.is_error && via_label.text.contains("label"), "[{engine}] typing into the password label was not refused: {}", via_label.text);
    let fill_label = rig.call("fill_form", json!({"session": id, "fields": [{"ref": password_label, "value": secret}]})).await;
    assert!(fill_label.is_error && fill_label.text.contains("label"), "[{engine}] fill_form into the password label was not refused: {}", fill_label.text);

    let after = rig.snapshot_full(&id).await;
    assert!(!after.contains(secret), "[{engine}] the refused secret reached the page snapshot:\n{after}");

    rig.call_ok("type", json!({"session": id, "ref": user, "text": "ada"})).await;
    rig.close(&id).await;
}

/// Lightpanda holds one browser context per connection: a second session is refused with a clear message, never put
/// in the shared default context, and opens once the first has closed.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn lightpanda_second_session_is_refused_then_allowed_after_close() {
    let rig = Rig::start("lightpanda").await;
    let first = rig.open("read").await;
    let second = rig.call("session_open", json!({"engine": "lightpanda", "purpose": "e2e check", "policy": "read"})).await;
    assert!(second.is_error, "a second session on a one-context engine was opened: {}", second.text);
    assert!(second.text.contains("one session at a time") && second.text.contains("another engine"), "unclear refusal: {}", second.text);
    rig.close(&first).await;
    let again = rig.open("read").await;
    rig.close(&again).await;
}
