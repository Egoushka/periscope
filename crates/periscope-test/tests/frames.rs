mod common;

use std::time::Duration;

use common::{Fixture, Reply, Site};
use periscope_test::{expect, ErrorKind, Locator, RoleOptions, WaitState};
use serde_json::json;

const CHILD: &str = r#"<body style="margin:0;height:3000px">
<h1>Inside</h1>
<input id="name"><input id="agree" type="checkbox">
<select id="size"><option value="s">Small</option><option value="m">Medium</option></select>
<button id="go" onclick="this.textContent = 'Pressed ' + event.isTrusted">Go</button>
<ul><li>one</li><li>two</li></ul>
<iframe id="deep" srcdoc="<button onclick=&quot;this.textContent='deep done'&quot;>Deep</button>"></iframe>
<button id="far" style="position:absolute;top:2500px;left:10px" onclick="this.textContent = 'Far pressed'">Far</button>
</body>"#;

/// `/` holds one iframe of `/child`, from the same origin or from another site (`localhost` against `127.0.0.1`).
async fn framed(cross: bool, style: &'static str) -> Fixture {
    Fixture::with(
        Site::serve(move |r| match r.path.as_str() {
            "/" => Reply::html(&format!(
                "<body style='margin:0'><button id=outer>Outer</button><div style='height:900px'></div><iframe id=f style='{style}'></iframe><div style='height:900px'></div>
                 <script>document.getElementById('f').src = location.origin{} + '/child'</script></body>",
                if cross { ".replace('127.0.0.1', 'localhost')" } else { "" }
            )),
            "/child" => Reply::html(CHILD),
            _ => Reply::not_found(),
        })
        .await,
    )
    .await
}

const PLAIN: &str = "width:600px;height:300px;border:7px solid;padding:5px 9px";

async fn works_inside(cross: bool) {
    let f = framed(cross, PLAIN).await;
    let frame = f.page.frame_locator("#f");
    let go = frame.get_by_role("button", RoleOptions::named("Go"));
    go.click().await.unwrap();
    expect(&frame.locator("#go")).to_have_text("Pressed true").await.unwrap();

    let reachable = f.page.evaluate("() => { try { return !!document.getElementById('f').contentDocument.body } catch (e) { return false } }", None).await.unwrap();
    assert_eq!(reachable, json!(!cross), "the child frame is where this test wants it");

    frame.locator("#name").fill("typed").await.unwrap();
    assert_eq!(frame.locator("#name").input_value().await.unwrap(), "typed");
    frame.locator("#name").press("End").await.unwrap();
    frame.locator("#name").type_text("!a").await.unwrap();
    expect(&frame.locator("#name")).to_have_value("typed!a").await.unwrap();
    frame.locator("#agree").check().await.unwrap();
    expect(&frame.locator("#agree")).to_be_checked().await.unwrap();
    assert_eq!(frame.locator("#size").select_option(&["Medium"]).await.unwrap(), ["m"]);

    assert_eq!(frame.locator("li").count().await.unwrap(), 2);
    expect(&frame.locator("li")).to_have_count(2).await.unwrap();
    assert_eq!(frame.locator("li").last().text_content().await.unwrap().as_deref(), Some("two"));
    assert_eq!(frame.locator("li").evaluate_all("(els) => els.length", None).await.unwrap(), json!(2));
    assert_eq!(frame.locator("h1").evaluate("(el, n) => el.textContent + n", Some(json!(1))).await.unwrap(), json!("Inside1"));
    assert!(frame.locator("h1").is_visible().await.unwrap());
    assert_eq!(f.page.locator("h1").count().await.unwrap(), 0, "the page itself has no heading");

    let e = frame.locator("li").click().await.unwrap_err();
    assert_eq!(e.kind, ErrorKind::Strictness, "{e}");
    assert!(e.message.contains(r##"locator("#f").contentFrame().locator("li")"##), "{e}");

    // The frame ends far above this element, so it is scrolled in the frame and the frame in the window.
    frame.locator("#far").click().await.unwrap();
    expect(&frame.locator("#far")).to_have_text("Far pressed").await.unwrap();

    let deep = frame.frame_locator("#deep").locator("button");
    deep.click().await.unwrap();
    expect(&deep).to_have_text("deep done").await.unwrap();
}

#[tokio::test]
async fn a_same_origin_frame_takes_actions_reads_and_assertions() {
    works_inside(false).await;
}

#[tokio::test]
async fn a_cross_origin_frame_takes_actions_reads_and_assertions() {
    works_inside(true).await;
}

#[tokio::test]
async fn a_frame_taller_than_the_window_is_scrolled_until_the_element_shows() {
    for cross in [false, true] {
        let f = framed(cross, "width:600px;height:3000px;border:0").await;
        let far = f.page.frame_locator("#f").locator("#far");
        far.click().await.unwrap();
        expect(&far).to_have_text("Far pressed").await.unwrap();
    }
}

#[tokio::test]
async fn a_box_and_a_screenshot_are_in_the_window_and_a_scaled_frame_is_counted() {
    let f = framed(false, "width:400px;height:200px;border:10px solid;padding:0;transform:scale(0.5);transform-origin:0 0").await;
    let h1 = f.page.frame_locator("#f").locator("h1");
    let frame = f.page.locator("#f").bounding_box().await.unwrap().unwrap();
    let outer = h1.bounding_box().await.unwrap().unwrap();
    let inner = h1.evaluate("(el) => { const r = el.getBoundingClientRect(); return [r.x, r.y, r.width, r.height] }", None).await.unwrap();
    let n = |v: &serde_json::Value| v.as_f64().unwrap();
    assert!((n(&outer["x"]) - (n(&frame["x"]) + (10.0 + n(&inner[0])) * 0.5)).abs() < 0.6, "{outer} {frame} {inner}");
    assert!((n(&outer["y"]) - (n(&frame["y"]) + (10.0 + n(&inner[1])) * 0.5)).abs() < 0.6, "{outer} {frame} {inner}");
    assert!((n(&outer["width"]) - n(&inner[2]) * 0.5).abs() < 0.6, "{outer} {inner}");
    f.page.frame_locator("#f").locator("#go").click().await.unwrap();
    expect(&f.page.frame_locator("#f").locator("#go")).to_have_text("Pressed true").await.unwrap();
    let png = h1.screenshot().await.unwrap();
    assert_eq!(&png[1..4], b"PNG");
    let width = u32::from_be_bytes(png[16..20].try_into().unwrap()) as f64;
    assert!((width - n(&outer["width"])).abs() <= 1.0, "{width} {outer}");
}

#[tokio::test]
async fn waits_go_on_until_the_frame_appears_and_across_its_navigations() {
    let f = Fixture::open("<body><div id=slot></div></body>").await;
    let button = f.page.frame_locator("iframe").locator("button");
    assert!(!button.is_visible().await.unwrap());
    assert_eq!(button.count().await.unwrap(), 0);
    expect(&button).to_be_hidden().await.unwrap();
    expect(&button).not().to_be_visible().await.unwrap();
    button.wait_for(WaitState::Hidden).await.unwrap();

    f.page
        .evaluate(
            "() => { setTimeout(() => { slot.innerHTML = '<iframe></iframe>'; const f = slot.firstChild;
                setTimeout(() => { f.srcdoc = '<p>almost</p>' }, 300);
                setTimeout(() => { f.srcdoc = '<button onclick=\"this.textContent=1\">now</button>' }, 900); }, 300) }",
            None,
        )
        .await
        .unwrap();
    button.click().await.unwrap();
    expect(&button).to_have_text("1").await.unwrap();

    f.page.evaluate("() => { setTimeout(() => slot.firstChild.remove(), 200) }", None).await.unwrap();
    expect(&button).to_be_hidden().await.unwrap();
}

#[tokio::test]
async fn an_absent_frame_times_out_with_the_reason_and_a_covered_one_is_not_clicked() {
    let f = Fixture::open("<body style='margin:0'><iframe srcdoc='<button>in</button>'></iframe><div id=cover style='position:fixed;inset:0'></div><p>text</p></body>").await;
    let short = |l: Locator| l.with_timeout(Duration::from_millis(1500));
    let e = short(f.page.frame_locator("#none").locator("button")).click().await.unwrap_err();
    assert_eq!(e.kind, ErrorKind::Timeout, "{e}");
    assert!(e.message.contains(r##"waiting for the frame locator("#none"): element not found"##), "{e}");
    let e = short(f.page.frame_locator("iframe").locator("button")).click().await.unwrap_err();
    assert_eq!(e.kind, ErrorKind::Timeout, "{e}");
    assert!(e.message.contains("id=\"cover\"> intercepts pointer events"), "{e}");
    let e = short(f.page.frame_locator("p").locator("button")).click().await.unwrap_err();
    assert_eq!(e.kind, ErrorKind::Invalid, "{e}");
    assert!(e.message.contains("<iframe> was expected"), "{e}");
    let e = expect(&f.page.frame_locator("iframe").locator("button")).timeout(Duration::from_millis(1500)).to_have_text("out").await.unwrap_err();
    assert!(e.message.contains("Received: \"in\""), "{e}");
}

#[tokio::test]
async fn combined_locators_share_a_frame_and_two_frames_are_refused() {
    let f = Fixture::open(r#"<body><iframe id="a" srcdoc="<ul><li class=x>one</li><li>two <b>bold</b></li></ul>"></iframe><iframe id="b" srcdoc="<li>three</li>"></iframe></body>"#).await;
    let a = f.page.frame_locator("iframe").first();
    let b = f.page.frame_locator("iframe").nth(1);
    expect(&a.locator(".x").or(&a.locator("b"))).to_have_count(2).await.unwrap();
    expect(&a.locator("li").and(&a.locator(".x"))).to_have_text("one").await.unwrap();
    expect(&a.locator("li").filter_has(&a.locator("b"))).to_have_text("two bold").await.unwrap();
    expect(&b.locator("li")).to_have_text("three").await.unwrap();
    expect(&b.owner()).to_have_attribute("id", "b").await.unwrap();
    let e = a.locator("li").or(&b.locator("li")).count().await.unwrap_err();
    assert_eq!(e.kind, ErrorKind::Invalid, "{e}");
}
