mod common;

use std::time::Duration;

use common::Fixture;
use periscope_test::{expect, ErrorKind};

const DELAYED: &str = r#"<body><div id="host"></div><script>
window.log = [];
setTimeout(() => {
  const b = document.createElement('button');
  b.textContent = 'Late';
  b.onclick = () => window.log.push('click');
  document.getElementById('host').append(b);
  window.log.push('shown');
}, 400);
</script></body>"#;

#[tokio::test]
async fn an_element_that_appears_late_is_waited_for_and_then_clicked() {
    let f = Fixture::open(DELAYED).await;
    f.page.locator("button").click().await.unwrap();
    let log = f.page.evaluate("() => window.log", None).await.unwrap();
    assert_eq!(log, serde_json::json!(["shown", "click"]));
}

const COVERED: &str = r#"<body style="margin:0">
<button id="go" style="margin:40px">Go</button>
<div id="veil" style="position:fixed;inset:0;background:#fff"></div>
<script>
window.log = [];
document.getElementById('go').onclick = () => window.log.push('click');
setTimeout(() => { document.getElementById('veil').remove(); window.log.push('free'); }, 500);
</script></body>"#;

#[tokio::test]
async fn a_covered_element_is_not_clicked_until_nothing_covers_it() {
    let f = Fixture::open(COVERED).await;
    f.page.locator("#go").click().await.unwrap();
    let log = f.page.evaluate("() => window.log", None).await.unwrap();
    assert_eq!(log, serde_json::json!(["free", "click"]));
}

#[tokio::test]
async fn a_covered_element_that_stays_covered_times_out_and_names_what_covers_it() {
    let f = Fixture::open(r#"<body style="margin:0"><button id="go">Go</button><div id="veil" style="position:fixed;inset:0"></div></body>"#).await;
    let e = f.page.locator("#go").with_timeout(Duration::from_millis(500)).click().await.unwrap_err();
    assert_eq!(e.kind, ErrorKind::Timeout, "{e}");
    assert!(e.message.contains("Timeout 500ms exceeded"), "{e}");
    assert!(e.message.contains("Locator: locator(\"#go\")"), "{e}");
    assert!(e.message.contains("intercepts pointer events"), "{e}");
    assert!(e.message.contains("id=\"veil\""), "{e}");
}

const DISABLED: &str = r#"<body><button id="go" disabled>Go</button><script>
window.log = [];
document.getElementById('go').onclick = () => window.log.push('click');
setTimeout(() => { document.getElementById('go').disabled = false; window.log.push('enabled'); }, 500);
</script></body>"#;

#[tokio::test]
async fn a_disabled_button_is_not_clicked_until_it_is_enabled() {
    let f = Fixture::open(DISABLED).await;
    f.page.locator("#go").click().await.unwrap();
    let log = f.page.evaluate("() => window.log", None).await.unwrap();
    assert_eq!(log, serde_json::json!(["enabled", "click"]));
}

#[tokio::test]
async fn a_disabled_button_that_stays_disabled_times_out_saying_so() {
    let f = Fixture::open(r#"<button id="go" disabled>Go</button>"#).await;
    let e = f.page.locator("#go").with_timeout(Duration::from_millis(400)).click().await.unwrap_err();
    assert_eq!(e.kind, ErrorKind::Timeout);
    assert!(e.message.contains("element is not enabled"), "{e}");
}

const MOVING: &str = r#"<body style="margin:0">
<style>#go { position:absolute; left:0; top:60px; transition: left 1200ms linear; }</style>
<button id="go">Go</button>
<script>
window.log = [];
const go = document.getElementById('go');
let done = false;
go.addEventListener('transitionend', () => { done = true; });
go.onclick = () => window.log.push(done ? 'click-after-stop' : 'click-while-moving');
window.start = () => { go.style.left = '400px'; };
</script></body>"#;

#[tokio::test]
async fn a_moving_element_is_clicked_only_once_it_has_stopped() {
    let f = Fixture::open(MOVING).await;
    f.page.evaluate("() => window.start()", None).await.unwrap();
    f.page.locator("#go").click().await.unwrap();
    let log = f.page.evaluate("() => window.log", None).await.unwrap();
    assert_eq!(log, serde_json::json!(["click-after-stop"]));
}

const STEPPING: &str = r#"<body style="margin:0">
<button id="go" style="position:absolute;left:20px;top:60px">Go</button>
<script>
window.stopped = false;
window.clickedWhileMoving = null;
const go = document.getElementById('go');
let frames = 0;
function step() {
  frames++;
  if (frames <= 8) {
    go.style.left = (20 + frames * 80) + 'px';
    requestAnimationFrame(step);
  } else {
    window.stopped = true;
  }
}
go.onclick = () => { window.clickedWhileMoving = !window.stopped; };
requestAnimationFrame(step);
</script></body>"#;

#[tokio::test]
async fn an_element_moving_on_each_frame_is_not_clicked_until_it_stops() {
    let f = Fixture::open(STEPPING).await;
    f.page.locator("#go").click().await.unwrap();
    let moving = f.page.evaluate("() => window.clickedWhileMoving", None).await.unwrap();
    assert_eq!(moving, serde_json::json!(false));
}

/// Holds the transition of `MOVING` at its first moment for a while, frame after frame. A new transition can sit like
/// this for its first frames on a loaded machine: running, no time passed, so every sample shows where it starts.
const HELD_AT_ITS_START: &str = r#"() => {
  window.start();
  go.getBoundingClientRect();
  const [transition] = document.getAnimations();
  const until = performance.now() + 300;
  const hold = () => {
    if (performance.now() > until) return;
    transition.startTime = document.timeline.currentTime;
    requestAnimationFrame(hold);
  };
  hold();
}"#;

#[tokio::test]
async fn a_transition_that_has_not_advanced_is_not_taken_for_a_still_element() {
    let f = Fixture::open(MOVING).await;
    f.page.evaluate(HELD_AT_ITS_START, None).await.unwrap();
    f.page.locator("#go").click().await.unwrap();
    let log = f.page.evaluate("() => window.log", None).await.unwrap();
    assert_eq!(log, serde_json::json!(["click-after-stop"]));
}

/// The button jumps right after the point was checked and before the press: on every second look that finds it, while
/// `window.jumps` lasts.
const JUMPING: &str = r#"<body style="margin:0">
<button id="go" style="position:absolute;left:0;top:60px">Go</button>
<script>
window.log = [];
window.jumps = 0;
for (const type of ['pointerdown', 'touchstart', 'mousedown', 'click'])
  document.addEventListener(type, (e) => window.log.push(type + ' ' + e.target.tagName), true);
const go = document.getElementById('go');
const look = document.elementFromPoint.bind(document);
let looks = 0;
document.elementFromPoint = (x, y) => {
  const hit = look(x, y);
  if (hit === go && ++looks % 2 === 0 && window.jumps > 0) {
    window.jumps--;
    go.style.left = go.style.left === '300px' ? '0px' : '300px';
  }
  return hit;
};
</script></body>"#;

async fn jumping(jumps: u32) -> Fixture {
    let f = Fixture::open(JUMPING).await;
    f.page.evaluate(&format!("() => {{ window.jumps = {jumps}; }}"), None).await.unwrap();
    f
}

#[tokio::test]
async fn a_press_that_would_miss_reaches_nothing_and_is_made_again() {
    let f = jumping(1).await;
    f.page.locator("#go").click().await.unwrap();
    let log = f.page.evaluate("() => window.log", None).await.unwrap();
    assert_eq!(log, serde_json::json!(["pointerdown BUTTON", "mousedown BUTTON", "click BUTTON"]));
}

#[tokio::test]
async fn a_tap_that_would_miss_reaches_nothing_and_is_made_again() {
    let f = jumping(1).await;
    f.page.set_touch(true).await.unwrap();
    f.page.locator("#go").tap().await.unwrap();
    let log = f.page.evaluate("() => window.log", None).await.unwrap();
    assert_eq!(log, serde_json::json!(["pointerdown BUTTON", "touchstart BUTTON", "mousedown BUTTON", "click BUTTON"]));
}

#[tokio::test]
async fn a_click_that_never_lands_is_not_reported_as_done() {
    let f = jumping(1_000_000).await;
    let e = f.page.locator("#go").with_timeout(Duration::from_millis(1500)).click().await.unwrap_err();
    assert_eq!(e.kind, ErrorKind::Timeout);
    assert!(e.message.contains("intercepts pointer events"), "{e}");
    let log = f.page.evaluate("() => window.log", None).await.unwrap();
    assert_eq!(log, serde_json::json!([]));
}

#[tokio::test]
async fn an_element_below_the_fold_is_scrolled_into_view_before_the_click() {
    let f = Fixture::open(r#"<body style="margin:0"><div style="height:4000px"></div><button id="far" onclick="window.hit = scrollY">Far</button></body>"#).await;
    f.page.locator("#far").click().await.unwrap();
    let y = f.page.evaluate("() => window.hit", None).await.unwrap();
    assert!(y.as_f64().unwrap() > 0.0, "the page did not scroll: {y}");
}

#[tokio::test]
async fn a_locator_matching_two_elements_fails_an_action_at_once_naming_the_count() {
    let f = Fixture::open("<button>Go</button><button>Go</button><a href=\"#\">Go</a>").await;
    let started = std::time::Instant::now();
    let e = f.page.get_by_text("go").click().await.unwrap_err();
    assert_eq!(e.kind, ErrorKind::Strictness, "{e}");
    assert!(e.message.contains("resolved to 3 elements"), "{e}");
    assert!(e.message.contains("2 <button>") && e.message.contains("1 <a>"), "{e}");
    assert!(started.elapsed() < common::timeouts().action, "a strictness failure must not wait out the action timeout");
}

#[tokio::test]
async fn fill_waits_until_the_field_is_editable() {
    let f = Fixture::open(
        r#"<input id="q" readonly><script>setTimeout(() => document.getElementById('q').readOnly = false, 400);</script>"#,
    )
    .await;
    f.page.locator("#q").fill("hello").await.unwrap();
    assert_eq!(f.page.locator("#q").input_value().await.unwrap(), "hello");
}

#[tokio::test]
async fn an_assertion_does_not_wait_longer_than_it_is_given() {
    let f = Fixture::open("<p id=s>never</p>").await;
    let started = std::time::Instant::now();
    let e = expect(&f.page.locator("#s")).timeout(Duration::from_millis(300)).to_have_text("other").await.unwrap_err();
    assert_eq!(e.kind, ErrorKind::Assertion);
    assert!(started.elapsed() < Duration::from_secs(5), "took {:?}", started.elapsed());
}
