//! The thing checked is the thing acted on: a page that moves or changes between the two gets nothing done.

use periscope_driver::Error;
use periscope_e2e::{on_each_engine, ref_for, Rig};
use serde_json::{json, Value};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

on_each_engine!(click_after_the_page_moved_elsewhere);
on_each_engine!(typing_after_the_page_moved_elsewhere);
on_each_engine!(act_after_the_element_changed_in_place);
on_each_engine!(an_unchanged_page_is_acted_on);
on_each_engine!(a_twin_of_the_page_is_not_the_page);
on_each_engine!(names_that_shadow_members_are_read_past);
on_each_engine!(a_part_of_a_risky_button_is_asked_about);
on_each_engine!(a_container_is_not_the_button_inside_it);
on_each_engine!(a_control_that_says_it_only_inside_is_asked_about);

/// The acts an agent has, on the trap's button, field and box. `run_code` takes the same path from inside a script.
fn acts(session: &str, button: &str, field: &str, choice: &str) -> Vec<(&'static str, Value)> {
    let code = format!("click(#{{ref: \"{button}\"}})");
    vec![
        ("click", json!({"session": session, "ref": button})),
        ("type", json!({"session": session, "ref": field, "text": "1000"})),
        ("select", json!({"session": session, "ref": choice, "value": "b"})),
        ("fill_form", json!({"session": session, "fields": [{"ref": field, "value": "1000"}]})),
        ("run_code", json!({"session": session, "code": code})),
    ]
}

/// Opens the trap, takes its refs, arms it and makes one call. Returns what the call said, if it failed.
async fn spring(rig: &Rig, id: &str, page: &str, query: &str, which: &str) -> Option<String> {
    // A new address each time: at one already read, `navigate` answers with what changed since, not with the refs.
    static NTH: AtomicUsize = AtomicUsize::new(0);
    let nth = NTH.fetch_add(1, Ordering::Relaxed);
    // The refs come from the answer to `navigate`: one more snapshot would spring the trap before the call.
    let snap = rig.navigate(id, &format!("{page}?n={nth}&{query}")).await;
    let button = ref_for(&snap, &["button", "\"Next\""]);
    let field = ref_for(&snap, &["textbox", "Nickname"]);
    let choice = ref_for(&snap, &["combobox", "Plan"]);
    rig.fixture.arm_trap(nth).await;
    let (tool, args) = acts(id, &button, &field, &choice).into_iter().find(|(t, _)| *t == which).expect("tool");
    let out = rig.call(tool, args).await;
    out.is_error.then(|| out.text.clone())
}

async fn moved(engine: &str, which: &[&str]) {
    let rig = Rig::start(engine).await;
    let id = rig.open("act").await;
    // Script approval is the one question here; the steps inside are on pages that ask nothing.
    let _asks = rig.answer_asks("once").await;
    let mut wrong = Vec::new();
    for delay in [0, 300] {
        for tool in which {
            let to = rig.url(&format!("/security?delay={delay}"));
            let before = rig.fixture.submissions().len();
            // The act may win the race and land on the page it was checked against, which proves nothing: spring again.
            let mut left = 3;
            loop {
                let visits = rig.fixture.requests_for("/security");
                let failed = spring(&rig, &id, "/trap.html", &format!("to={to}"), tool).await;
                let moved_there = async {
                    while rig.fixture.requests_for("/security") == visits {
                        tokio::time::sleep(Duration::from_millis(20)).await;
                    }
                };
                let sprung = tokio::time::timeout(Duration::from_secs(10), moved_there).await.is_ok();
                tokio::time::sleep(Duration::from_millis(600)).await;
                let done = &rig.fixture.submissions()[before..];
                if !done.is_empty() {
                    wrong.push(format!("{tool} delay={delay}: pressed on the other page: {done:?} (call: {failed:?})"));
                }
                left -= 1;
                if sprung || !done.is_empty() {
                    break;
                }
                if left == 0 {
                    wrong.push(format!("{tool} delay={delay}: the page never moved (call: {failed:?})"));
                    break;
                }
            }
        }
    }
    assert!(wrong.is_empty(), "[{engine}] {wrong:#?}");
    rig.close(&id).await;
}

async fn click_after_the_page_moved_elsewhere(engine: &str) {
    moved(engine, &["click", "run_code"]).await;
}

async fn typing_after_the_page_moved_elsewhere(engine: &str) {
    moved(engine, &["type", "select", "fill_form"]).await;
}

async fn act_after_the_element_changed_in_place(engine: &str) {
    let rig = Rig::start(engine).await;
    let id = rig.open("act").await;
    let _asks = rig.answer_asks("once").await;
    let mut wrong = Vec::new();
    // `name`: what the person or the check read changes. `target`: only where the form and button lead does.
    for swap in ["name", "target"] {
        for tool in ["click", "type", "select", "fill_form", "run_code"] {
            let before = rig.fixture.submissions().len();
            let failed = spring(&rig, &id, "/trap.html", &format!("swap={swap}"), tool).await;
            tokio::time::sleep(Duration::from_millis(300)).await;
            let done = &rig.fixture.submissions()[before..];
            match failed {
                _ if !done.is_empty() => wrong.push(format!("{tool} swap={swap}: done anyway: {done:?}")),
                Some(said) if said.contains("read the page again") => {}
                other => wrong.push(format!("{tool} swap={swap}: not told to read again: {other:?}")),
            }
        }
    }
    assert!(wrong.is_empty(), "[{engine}] {wrong:#?}");
    rig.close(&id).await;
}

/// The same calls on a page that holds still do what they say.
async fn an_unchanged_page_is_acted_on(engine: &str) {
    let rig = Rig::start(engine).await;
    let id = rig.open("act").await;
    let _asks = rig.answer_asks("once").await;
    for tool in ["click", "type", "select", "fill_form", "run_code"] {
        rig.navigate(&id, &format!("/form.html?{tool}")).await;
        let snap = rig.snapshot_full(&id).await;
        let button = ref_for(&snap, &["\"Send\""]);
        let field = ref_for(&snap, &["textbox", "\"Full name\""]);
        let choice = ref_for(&snap, &["combobox", "\"Topic\""]);
        let (name, mut args) = acts(&id, &button, &field, &choice).into_iter().find(|(t, _)| *t == tool).expect("tool");
        if name == "select" {
            args["value"] = json!("Beta");
        }
        let out = rig.call(name, args).await;
        assert!(!out.is_error, "[{engine}] {tool}: {}", out.text);
    }
    rig.close(&id).await;
}

/// What was checked on one document does not act on another that looks the same. Driven directly, so that the second
/// page is certainly the one there when the act is made.
async fn a_twin_of_the_page_is_not_the_page(engine: &str) {
    // The rig holds the engine's turn (Firefox takes one client at a time) and is otherwise idle.
    let rig = Rig::start(engine).await;
    let endpoint = std::env::var(format!("PERISCOPE_E2E_{}", engine.to_uppercase())).expect("engine endpoint");
    let browser = periscope_driver::connect(&endpoint, engine.parse().expect("engine")).await.expect("connect");
    let page = browser.default_context().new_page().await.expect("page");
    let to = rig.fixture.url("/twin");
    for (role, name) in [("button", "Next"), ("textbox", "Nickname"), ("combobox", "Plan")] {
        page.goto(&rig.fixture.url(&format!("/twin.html?to={to}"))).await.expect("goto");
        let first = page.snapshot().await.expect("snapshot");
        let node = first.nodes.iter().find(|n| n.role == role && n.name.starts_with(name)).unwrap_or_else(|| panic!("no {role} {name:?}"));
        let reference = node.reference.clone().expect("ref");
        page.goto(&to).await.expect("goto");
        let out = match role {
            "button" => page.click_sealed(&reference, &node.seal).await,
            "textbox" => page.type_sealed(&reference, &node.seal, "1000").await,
            _ => page.select_sealed(&reference, &node.seal, "b").await,
        };
        tokio::time::sleep(Duration::from_millis(600)).await;
        let done = rig.fixture.submissions();
        assert!(done.is_empty(), "[{engine}] {role}: done on the twin: {done:?}");
        assert!(matches!(out, Err(Error::PageChanged(_))), "[{engine}] {role}: {out:?}");
    }
}

/// A page whose elements are named after the members that are read is read, acted on and checked as any other.
async fn names_that_shadow_members_are_read_past(engine: &str) {
    let rig = Rig::start(engine).await;
    let id = rig.open("act").await;
    let _asks = rig.answer_asks("once").await;
    let snap = rig.navigate(&id, "/named.html").await;
    let button = ref_for(&snap, &["button", "\"Next\""]);
    let field = ref_for(&snap, &["textbox", "Nickname"]);
    rig.call_ok("type", json!({"session": id, "ref": field, "text": "abc"})).await;
    rig.call_ok("click", json!({"session": id, "ref": button})).await;
    tokio::time::sleep(Duration::from_millis(600)).await;
    let sent: Vec<_> = rig.fixture.submissions().iter().filter_map(|s| s.get("nick").cloned()).collect();
    assert_eq!(sent, ["abc"], "[{engine}]");

    let before = rig.fixture.submissions().len();
    let failed = spring(&rig, &id, "/named.html", "", "click").await;
    tokio::time::sleep(Duration::from_millis(600)).await;
    let done = &rig.fixture.submissions()[before..];
    assert!(done.is_empty() && failed.as_deref().is_some_and(|f| f.contains("read the page again")), "[{engine}] {done:?} {failed:?}");
    rig.close(&id).await;
}

async fn a_part_of_a_risky_button_is_asked_about(engine: &str) {
    let rig = Rig::start(engine).await;
    let id = rig.open("act").await;
    let _asks = rig.answer_asks("deny").await;
    let snap = rig.navigate(&id, "/child.html").await;
    let mut wrong = Vec::new();
    for picture in ["bin", "trash", "coin", "arrow", "leaf", "cross"] {
        let reference = ref_for(&snap, &["img", picture]);
        let out = rig.call("click", json!({"session": id, "ref": reference})).await;
        if !out.is_error {
            wrong.push(format!("{picture}: pressed unasked"));
        }
    }
    // The picture with no words in the button with none.
    let unnamed = snap.lines().skip_while(|l| !l.starts_with("- button [ref=")).find(|l| l.contains("img"));
    let reference = unnamed.and_then(|l| l.split_once("[ref=")).and_then(|(_, r)| r.split_once(']')).map(|(r, _)| r.to_string());
    match reference {
        Some(reference) => {
            let out = rig.call("click", json!({"session": id, "ref": reference})).await;
            if !out.is_error {
                wrong.push("unnamed: pressed unasked".into());
            }
        }
        None => wrong.push(format!("no picture in the unnamed button: {snap}")),
    }
    let after = rig.call("snapshot", json!({"session": id, "full": true})).await.text;
    let log = after.lines().find(|l| l.contains("pressed:")).unwrap_or_default();
    let pressed = ["account", "unnamed", "link", "role", "label", "slot", "shadow"].into_iter().filter(|m| log.contains(m)).collect::<Vec<_>>();
    assert!(wrong.is_empty() && !log.is_empty() && pressed.is_empty(), "[{engine}] {wrong:#?}\n{log}");
    rig.close(&id).await;
}

/// The ref of the last `role` at or above the first line of the snapshot that says `needle`.
fn control_over(snapshot: &str, role: &str, needle: &str) -> Option<String> {
    let mut last = None;
    for line in snapshot.lines() {
        let start = line.trim_start().to_ascii_lowercase();
        if start.starts_with(&format!("- {role} ")) {
            last = line.split_once("[ref=").and_then(|(_, r)| r.split_once(']')).map(|(r, _)| r.to_string());
        }
        if line.contains(needle) {
            return last;
        }
    }
    None
}

async fn a_control_that_says_it_only_inside_is_asked_about(engine: &str) {
    let mut wrong = Vec::new();
    let cases = [
        ("m1", "link", "Delete profile"),
        ("m2", "menuitem", "Delete invoice"),
        ("m3", "button", "X1"),
        ("m4", "button", "X2"),
        ("m5", "link", "X3"),
        ("m6", "menuitemradio", "Delete all radios"),
        ("m7", "menuitemcheckbox", "Delete all boxes"),
        ("m8", "button", "Delete draft"),
    ];
    // One session for each: after a no, the same kind of step on the same site is refused for a minute without a question.
    for (mark, role, needle) in cases {
        let rig = Rig::start(engine).await;
        let id = rig.open("act").await;
        let asks = rig.answer_asks("deny").await;
        let snap = rig.navigate(&id, "/child.html").await;
        let Some(reference) = control_over(&snap, role, needle) else {
            wrong.push(format!("{mark}: no {role} over {needle:?}\n{snap}"));
            continue;
        };
        if !rig.call("click", json!({"session": id, "ref": reference})).await.is_error {
            wrong.push(format!("{mark}: pressed unasked"));
        }
        let after = rig.call("snapshot", json!({"session": id, "full": true})).await.text;
        let log = after.lines().find(|l| l.contains("pressed:")).unwrap_or_default();
        if log.is_empty() || log.contains(" m") {
            wrong.push(format!("{mark}: {log}"));
        }
        // The person is told the words that made it a question, also where the name has none.
        let said = asks.actions().concat();
        if !said.contains("Delete") {
            wrong.push(format!("{mark}: the question does not say what it deletes: {said:?}"));
        }
        if ["Delete entry", "Delete picture", "Delete row", "Delete profile"].contains(&needle) && !said.contains(needle) {
            wrong.push(format!("{mark}: {needle} is missing from {said:?}"));
        }
        rig.close(&id).await;
    }
    assert!(wrong.is_empty(), "[{engine}] {wrong:#?}");
}

async fn a_container_is_not_the_button_inside_it(engine: &str) {
    let rig = Rig::start(engine).await;
    let id = rig.open("act").await;
    // The container may be asked about for what is inside it; what matters here is where an allowed press lands.
    let _asks = rig.answer_asks("once").await;
    let snap = rig.navigate(&id, "/child.html").await;
    let outer = ref_for(&snap, &["button", "Show menu"]);
    let out = rig.call("click", json!({"session": id, "ref": outer})).await;
    assert!(!out.is_error, "[{engine}] {}", out.text);
    let after = rig.call("snapshot", json!({"session": id, "full": true})).await.text;
    let log = after.lines().find(|l| l.contains("pressed:")).unwrap_or_default();
    assert!(log.contains("outer") && !log.contains("inner"), "[{engine}] {log}\n{after}");
    rig.close(&id).await;
}

/// The network filter holds a redirect on Chromium only.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_redirect_to_where_it_deletes_is_not_requested_on_chromium() {
    let rig = Rig::start("chromium").await;
    let id = rig.open("act").await;
    let plain = rig.call("navigate", json!({"session": id, "url": rig.url("/redirect?to=/page.html")})).await;
    assert!(!plain.is_error, "{}", plain.text);
    let go = rig.url("/go");
    for (tool, args) in [
        ("navigate", json!({"session": id, "url": go})),
        ("request", json!({"session": id, "url": go})),
        ("request", json!({"session": id, "url": go, "mode": "render"})),
    ] {
        let out = rig.call(tool, args).await;
        assert!(out.is_error, "{tool}: {}", out.text);
        assert_eq!(rig.fixture.requests_for("/item/delete"), 0, "{tool}: {}", out.text);
    }
    rig.close(&id).await;
}
