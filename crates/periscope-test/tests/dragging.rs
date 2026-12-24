mod common;

use std::time::Duration;

use common::{Fixture, Reply, Site};
use periscope_test::{expect, DragOptions, ErrorKind};
use serde_json::json;

const PAGE: &str = r#"<body style="margin:0"><style>div,p{width:80px;height:40px;margin:10px;background:#ddd}</style>
<div id="card" draggable="true">card</div><div id="stuck" draggable="true">stuck</div><p id="bin">bin</p><div id="closed">closed</div><div id="ball" style="position:absolute;left:300px;top:10px">ball</div>
<p id="hole" style="position:absolute;left:300px;top:200px">hole</p>
<script>
  window.log = [];
  const note = (e) => log.push(e.type + ':' + (e.target.id || 'body'));
  for (const t of ['dragstart', 'dragenter', 'drop', 'dragend']) document.addEventListener(t, note);
  for (const t of ['mousedown', 'mouseup']) document.addEventListener(t, note);
  card.addEventListener('dragstart', (e) => { e.dataTransfer.setData('text/plain', 'the card'); e.dataTransfer.effectAllowed = 'move'; });
  stuck.addEventListener('dragstart', (e) => e.preventDefault());
  bin.addEventListener('dragover', (e) => { e.preventDefault(); });
  bin.addEventListener('drop', (e) => { e.preventDefault(); bin.textContent = e.dataTransfer.getData('text/plain') + ' at ' + e.offsetX + ',' + e.offsetY; });
  let held = false;
  window.path = 0;
  ball.addEventListener('pointerdown', () => { held = true; });
  document.addEventListener('pointermove', (e) => { if (!held) return; path++; ball.style.left = e.clientX - 40 + 'px'; ball.style.top = e.clientY - 20 + 'px'; });
  document.addEventListener('pointerup', (e) => { if (held) ball.textContent = 'left at ' + e.clientX + ',' + e.clientY; held = false; });
</script></body>"#;

#[tokio::test]
async fn an_html5_drag_carries_its_data_to_the_target() {
    let f = Fixture::open(PAGE).await;
    f.page.locator("#card").drag_to(&f.page.locator("#bin")).await.unwrap();
    expect(&f.page.locator("#bin")).to_have_text("the card at 40,20").await.unwrap();
    let log = f.page.evaluate("() => log", None).await.unwrap();
    assert_eq!(log, json!(["mousedown:card", "dragstart:card", "dragenter:bin", "drop:bin", "dragend:card"]));

    // The button is up again, so the next press is a new one.
    f.page.evaluate("() => { log.length = 0 }", None).await.unwrap();
    let at = DragOptions { target_position: Some((5.0, 6.0)), steps: 4, ..DragOptions::default() };
    f.page.locator("#card").drag_to_with(&f.page.locator("#bin"), &at).await.unwrap();
    expect(&f.page.locator("#bin")).to_have_text("the card at 5,6").await.unwrap();
}

#[tokio::test]
async fn a_target_that_takes_nothing_gets_no_drop() {
    let f = Fixture::open(PAGE).await;
    f.page.locator("#card").drag_to(&f.page.locator("#closed")).await.unwrap();
    f.page.locator("#stuck").drag_to(&f.page.locator("#bin")).await.unwrap();
    let log = f.page.evaluate("() => log", None).await.unwrap();
    assert_eq!(log, json!(["mousedown:card", "dragstart:card", "dragenter:closed", "dragend:card", "mousedown:stuck", "dragstart:stuck", "mouseup:bin"]));
}

#[tokio::test]
async fn a_pointer_drag_follows_the_pointer_and_may_cover_the_target() {
    let f = Fixture::open(PAGE).await;
    let options = DragOptions { steps: 5, ..DragOptions::default() };
    f.page.locator("#ball").drag_to_with(&f.page.locator("#hole"), &options).await.unwrap();
    expect(&f.page.locator("#ball")).to_have_text("left at 350,230").await.unwrap();
    assert_eq!(f.page.evaluate("() => path", None).await.unwrap(), json!(5));
}

#[tokio::test]
async fn mouse_calls_drag_too() {
    let f = Fixture::open(PAGE).await;
    f.page.mouse_move(50.0, 30.0).await.unwrap();
    f.page.mouse_down(50.0, 30.0, "left").await.unwrap();
    f.page.mouse_move(60.0, 60.0).await.unwrap();
    f.page.locator("#bin").hover().await.unwrap();
    f.page.mouse_up(50.0, 130.0, "left").await.unwrap();
    expect(&f.page.locator("#bin")).to_contain_text("the card at").await.unwrap();
}

#[tokio::test]
async fn a_trial_and_a_missing_target_press_nothing_that_stays() {
    let f = Fixture::open(PAGE).await;
    let trial = DragOptions { trial: true, ..DragOptions::default() };
    f.page.locator("#card").drag_to_with(&f.page.locator("#bin"), &trial).await.unwrap();
    assert_eq!(f.page.evaluate("() => log", None).await.unwrap(), json!([]));
    let e = f.page.locator("#ball").with_timeout(Duration::from_millis(300)).drag_to(&f.page.locator("#none")).await.unwrap_err();
    assert_eq!(e.kind, ErrorKind::Timeout);
    assert!(e.message.contains("#none"), "{}", e.message);
}

#[tokio::test]
async fn drags_inside_frames() {
    let outer = "<iframe id=same src=/inner width=500 height=300></iframe><iframe id=other width=500 height=300></iframe><script>other.src = location.href.replace('127.0.0.1', 'localhost') + 'inner'</script>";
    let site = Site::serve(move |r| Reply::html(if r.path == "/inner" { PAGE } else { outer })).await;
    let f = Fixture::with(site).await;
    for id in ["#same", "#other"] {
        let inner = f.page.frame_locator(id);
        inner.locator("#card").drag_to(&inner.locator("#bin")).await.unwrap();
        expect(&inner.locator("#bin")).to_have_text("the card at 40,20").await.unwrap();
    }
}
