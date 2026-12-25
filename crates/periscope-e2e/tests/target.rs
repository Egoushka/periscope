//! The question tells the person's screen where the element it is about lies in the picture of the page.

use periscope_e2e::{call_on, on_each_engine, ref_for, Rig};
use serde_json::{json, Value};
use std::time::Duration;

on_each_engine!(the_question_says_where_the_element_is);

/// Makes the call, reads its question until `enough` is true of the `target` it carries, then says yes to it, once.
async fn asked(rig: &Rig, cookie: &str, tool: &str, args: Value, mut enough: impl FnMut(&Value) -> bool) -> Value {
    let (client, tool) = (rig.client(), tool.to_string());
    let (name, call) = (tool.clone(), tokio::spawn(async move { call_on(&client, &tool, args).await }));
    let mut seen = Value::Null;
    for _ in 0..100 {
        if let Some(q) = rig.questions(cookie).await.first() {
            assert!(q.as_object().is_some_and(|o| o.contains_key("target")), "[{}] no `target` in {q}", rig.engine);
            seen = q.clone();
            if enough(&q["target"]) {
                break;
            }
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert!(!seen.is_null(), "[{}] {name} raised no question", rig.engine);
    rig.answer(cookie, seen["id"].as_str().expect("an id"), "once").await;
    let _ = call.await;
    seen["target"].clone()
}

fn boxed(target: &Value) -> [i64; 4] {
    ["x", "y", "width", "height"].map(|k| target[k].as_i64().unwrap_or(i64::MIN))
}

async fn the_question_says_where_the_element_is(engine: &str) {
    // Lightpanda draws nothing, so there is no picture and no place in one.
    let drawn = engine != "lightpanda";
    // One rig for all of it: Firefox serves one control plane at a time. Each question is answered yes, since a no
    // would refuse the next one unasked.
    let rig = Rig::start(engine).await;
    let id = rig.open("act").await;
    let cookie = rig.sign_in().await;
    let cases: [(&str, [i64; 4]); 3] = [
        ("Pay now", [40, 60, 120, 30]),
        // The frame's place, its border and its padding, then the button's place in it.
        ("Inside", [200 + 10 + 5 + 20, 200 + 10 + 5 + 10, 100, 20]),
        ("Far down", [0; 4]),
    ];
    // A new address each time: at one already read, `navigate` answers with what changed, not with the refs.
    for (nth, (name, at)) in cases.into_iter().enumerate() {
        // Lightpanda reads nothing inside a `srcdoc` frame, so there is no element there to ask about.
        if !drawn && name == "Inside" {
            continue;
        }
        rig.navigate(&id, &format!("/target.html?n={nth}")).await;
        let button = ref_for(&rig.snapshot_full(&id).await, &[&format!("\"{name}\"")]);
        let shows = drawn && name != "Far down";
        // Where no box is due, it is still looked for longer than the first reading takes.
        let mut looks = 0;
        let target = asked(&rig, &cookie, "click", json!({"session": id, "ref": button}), |t| {
            looks += 1;
            if shows { !t.is_null() } else { looks > 15 }
        })
        .await;
        if !shows {
            assert!(target.is_null(), "[{engine}] {name}: {target}");
            continue;
        }
        assert_eq!(boxed(&target), at, "[{engine}] {name}: {target}");
        let (status, png) = rig.download(&format!("/api/sessions/{id}/screenshot"), Some(&cookie)).await;
        assert_eq!(status, 200, "[{engine}] screenshot");
        let side = |at: usize| f64::from(u32::from_be_bytes(png[at..at + 4].try_into().expect("a PNG header")));
        let view = |k: &str| target[k].as_f64().expect("the visible area");
        // One scale both ways: the screen takes it from these.
        let (across, down) = (side(16) / view("viewWidth"), side(20) / view("viewHeight"));
        assert!((across - down).abs() < 0.02, "[{engine}] picture {}x{} of {target}", side(16), side(20));
    }
    // A step with no element of its own.
    let target = asked(&rig, &cookie, "run_code", json!({"session": id, "code": "1"}), |_| true).await;
    assert!(target.is_null(), "[{engine}] a script: {target}");
    // An element that moves while the question waits is followed.
    // moli keeps the box of its first layout when a style moves the element, so there is nothing to follow there.
    if drawn && engine != "moli" {
        rig.navigate(&id, "/target.html?on=move").await;
        let button = ref_for(&rig.snapshot_full(&id).await, &["\"Pay now\""]);
        let mut tops = std::collections::BTreeSet::new();
        asked(&rig, &cookie, "click", json!({"session": id, "ref": button}), |t| {
            tops.extend(t["y"].as_i64());
            tops.len() > 1
        })
        .await;
        assert_eq!(tops.into_iter().collect::<Vec<_>>(), [60, 120], "[{engine}] the box did not follow the element");
    }
    rig.close(&id).await;
}
