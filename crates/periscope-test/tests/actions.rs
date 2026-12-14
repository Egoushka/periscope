mod common;

use std::time::Duration;

use common::{Fixture, Site};
use periscope_test::{ErrorKind, RoleOptions, WaitState};
use serde_json::json;

const PAGE: &str = r#"<body style="margin:20px">
<input id="name" value="old">
<textarea id="notes"></textarea>
<input id="agree" type="checkbox">
<input id="when" type="date">
<select id="size"><option value="s">Small</option><option value="m">Medium</option><option value="l">Large</option></select>
<select id="many" multiple><option>a</option><option>b</option><option>c</option></select>
<button id="hov" onmouseover="this.dataset.over = 'yes'">Hover me</button>
<p id="para" class="note" data-kind="info">Hello   <b>big</b>
   world</p>
<div id="editable" contenteditable="true">draft</div>
<input id="keys" onkeydown="window.seen = (window.seen || []).concat(event.key + (event.ctrlKey ? '+ctrl' : ''))">
<div id="late" hidden></div>
</body>"#;

#[tokio::test]
async fn fill_replaces_what_the_field_held_and_the_page_sees_input_events() {
    let f = Fixture::open(PAGE).await;
    f.page.evaluate("() => { window.events = []; document.getElementById('name').addEventListener('input', () => window.events.push('input')); }", None).await.unwrap();
    let name = f.page.locator("#name");
    name.fill("new value").await.unwrap();
    assert_eq!(name.input_value().await.unwrap(), "new value");
    name.fill("").await.unwrap();
    assert_eq!(name.input_value().await.unwrap(), "");
    let events = f.page.evaluate("() => window.events.length", None).await.unwrap();
    assert!(events.as_u64().unwrap() >= 2, "{events}");
}

#[tokio::test]
async fn fill_works_on_a_textarea_a_date_input_and_a_contenteditable() {
    let f = Fixture::open(PAGE).await;
    f.page.locator("#notes").fill("line one\nline two").await.unwrap();
    assert_eq!(f.page.locator("#notes").input_value().await.unwrap(), "line one\nline two");
    f.page.locator("#when").fill("2026-12-14").await.unwrap();
    assert_eq!(f.page.locator("#when").input_value().await.unwrap(), "2026-12-14");
    f.page.locator("#editable").fill("rewritten").await.unwrap();
    assert_eq!(f.page.locator("#editable").text_content().await.unwrap().as_deref(), Some("rewritten"));
}

#[tokio::test]
async fn fill_on_a_checkbox_is_an_invalid_error_and_not_a_wait() {
    let f = Fixture::open(PAGE).await;
    let e = f.page.locator("#agree").fill("x").await.unwrap_err();
    assert_eq!(e.kind, ErrorKind::Invalid, "{e}");
    assert!(e.message.contains("cannot be filled"), "{e}");
}

#[tokio::test]
async fn type_text_sends_each_character_as_a_key_and_press_sends_a_chord() {
    let f = Fixture::open(PAGE).await;
    let keys = f.page.locator("#keys");
    keys.type_text("ab 1!").await.unwrap();
    assert_eq!(keys.input_value().await.unwrap(), "ab 1!");
    keys.press("Control+a").await.unwrap();
    keys.press("Enter").await.unwrap();
    let seen = f.page.evaluate("() => window.seen", None).await.unwrap();
    assert_eq!(seen, json!(["a", "b", " ", "1", "Control+ctrl", "a+ctrl", "Enter"]));
}

#[tokio::test]
async fn check_and_uncheck_click_only_when_the_state_differs() {
    let f = Fixture::open(PAGE).await;
    f.page.evaluate("() => { window.clicks = 0; document.getElementById('agree').addEventListener('click', () => window.clicks++); }", None).await.unwrap();
    let box_ = f.page.locator("#agree");
    box_.check().await.unwrap();
    box_.check().await.unwrap();
    assert!(box_.is_checked().await.unwrap());
    box_.uncheck().await.unwrap();
    box_.uncheck().await.unwrap();
    assert!(!box_.is_checked().await.unwrap());
    assert_eq!(f.page.evaluate("() => window.clicks", None).await.unwrap(), json!(2));
}

#[tokio::test]
async fn select_option_picks_by_value_or_label_and_waits_for_the_option() {
    let f = Fixture::open(PAGE).await;
    let size = f.page.locator("#size");
    assert_eq!(size.select_option(&["l"]).await.unwrap(), vec!["l".to_string()]);
    assert_eq!(size.input_value().await.unwrap(), "l");
    assert_eq!(size.select_option(&["Small"]).await.unwrap(), vec!["s".to_string()]);
    let many = f.page.locator("#many");
    assert_eq!(many.select_option(&["a", "c"]).await.unwrap(), vec!["a".to_string(), "c".to_string()]);
    f.page.evaluate("() => setTimeout(() => { const o = document.createElement('option'); o.value = 'xl'; o.textContent = 'XL'; document.getElementById('size').append(o); }, 300)", None).await.unwrap();
    assert_eq!(size.select_option(&["xl"]).await.unwrap(), vec!["xl".to_string()]);
}

#[tokio::test]
async fn hover_moves_the_pointer_onto_the_element() {
    let f = Fixture::open(PAGE).await;
    f.page.locator("#hov").hover().await.unwrap();
    assert_eq!(f.page.locator("#hov").get_attribute("data-over").await.unwrap().as_deref(), Some("yes"));
}

#[tokio::test]
async fn getters_return_what_the_page_holds() {
    let f = Fixture::open(PAGE).await;
    let p = f.page.locator("#para");
    assert_eq!(p.get_attribute("data-kind").await.unwrap().as_deref(), Some("info"));
    assert_eq!(p.get_attribute("missing").await.unwrap(), None);
    assert!(p.text_content().await.unwrap().unwrap().contains("Hello   "));
    assert!(p.inner_text().await.unwrap().starts_with("Hello big"));
    assert!(p.is_visible().await.unwrap());
    assert!(!f.page.locator("#nothing").is_visible().await.unwrap());
    assert_eq!(f.page.locator("#nothing").count().await.unwrap(), 0);
}

#[tokio::test]
async fn a_getter_waits_for_the_element_to_exist() {
    let f = Fixture::open(PAGE).await;
    f.page.evaluate("() => setTimeout(() => { const s = document.createElement('span'); s.id = 'born'; s.textContent = 'here'; document.body.append(s); }, 400)", None).await.unwrap();
    assert_eq!(f.page.locator("#born").inner_text().await.unwrap(), "here");
}

#[tokio::test]
async fn a_getter_on_a_missing_element_times_out_naming_the_locator() {
    let f = Fixture::open(PAGE).await;
    let e = f.page.locator("#nope").with_timeout(Duration::from_millis(300)).text_content().await.unwrap_err();
    assert_eq!(e.kind, ErrorKind::Timeout);
    assert!(e.message.contains("locator.text_content: Timeout 300ms exceeded."), "{e}");
    assert!(e.message.contains("Locator: locator(\"#nope\")"), "{e}");
    assert!(e.message.contains("element not found"), "{e}");
}

#[tokio::test]
async fn evaluate_runs_in_the_page_with_the_element_and_an_argument() {
    let f = Fixture::open(PAGE).await;
    let v = f.page.locator("#para").evaluate("(el, n) => el.className + ':' + n", Some(json!(7))).await.unwrap();
    assert_eq!(v, json!("note:7"));
    let v = f.page.evaluate("async (a) => { await new Promise(r => setTimeout(r, 50)); return {sum: a.x + 1}; }", Some(json!({"x": 41}))).await.unwrap();
    assert_eq!(v, json!({"sum": 42}));
}

#[tokio::test]
async fn evaluate_keeps_the_pages_own_error_message() {
    let f = Fixture::open(PAGE).await;
    let e = f.page.evaluate("() => { throw new Error('boom from the page'); }", None).await.unwrap_err();
    assert_eq!(e.kind, ErrorKind::Script);
    assert!(e.message.contains("boom from the page"), "{e}");
}

#[tokio::test]
async fn wait_for_covers_attached_visible_hidden_and_detached() {
    let f = Fixture::open(PAGE).await;
    let late = f.page.locator("#late");
    late.wait_for(WaitState::Attached).await.unwrap();
    late.wait_for(WaitState::Hidden).await.unwrap();
    f.page.evaluate("() => setTimeout(() => { const l = document.getElementById('late'); l.hidden = false; l.textContent = 'late'; }, 300)", None).await.unwrap();
    late.wait_for(WaitState::Visible).await.unwrap();
    f.page.evaluate("() => setTimeout(() => document.getElementById('late').remove(), 300)", None).await.unwrap();
    late.wait_for(WaitState::Detached).await.unwrap();
    let e = f.page.locator("#ghost").with_timeout(Duration::from_millis(300)).wait_for(WaitState::Visible).await.unwrap_err();
    assert_eq!(e.kind, ErrorKind::Timeout);
    assert!(e.message.contains("locator.wait_for"), "{e}");
}

fn is_png(b: &[u8]) -> bool {
    b.starts_with(&[0x89, b'P', b'N', b'G'])
}

#[tokio::test]
async fn screenshots_of_the_page_and_of_an_element_are_png_and_the_element_one_is_smaller() {
    let f = Fixture::open(PAGE).await;
    let whole = f.page.screenshot().await.unwrap();
    let part = f.page.locator("#para").screenshot().await.unwrap();
    assert!(is_png(&whole) && is_png(&part));
    assert!(part.len() < whole.len(), "{} vs {}", part.len(), whole.len());
}

#[tokio::test]
async fn goto_reports_the_page_it_reached_and_a_refused_connection_as_navigation() {
    let site = Site::page("<title>Landing</title><p>hi</p>").await;
    let f = Fixture::with(site).await;
    assert_eq!(f.page.title().await.unwrap(), "Landing");
    assert_eq!(f.page.url().await.unwrap(), f.site.url("/"));
    let e = f.page.goto("http://127.0.0.1:1/").await.unwrap_err();
    assert_eq!(e.kind, ErrorKind::Navigation, "{e}");
    assert!(e.message.contains("URL: http://127.0.0.1:1/"), "{e}");
}

#[tokio::test]
async fn a_click_that_navigates_is_followed_by_a_locator_that_finds_the_new_page() {
    let site = Site::serve(|r| match r.path.as_str() {
        "/" => common::Reply::html(r#"<a href="/two">next</a>"#),
        "/two" => common::Reply::html("<h1>Second</h1>"),
        _ => common::Reply::not_found(),
    })
    .await;
    let f = Fixture::with(site).await;
    f.page.get_by_role("link", RoleOptions::named("next")).click().await.unwrap();
    periscope_test::expect(&f.page.get_by_role("heading", RoleOptions::default())).to_have_text("Second").await.unwrap();
}
