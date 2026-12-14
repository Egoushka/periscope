mod common;

use std::time::Duration;

use common::{Fixture, Site};
use periscope_test::{expect, expect_page, ErrorKind, TextMatch};

async fn open_changing() -> Fixture {
    let f = Fixture::open(PAGE).await;
    f.page.evaluate("() => window.start()", None).await.unwrap();
    f
}

const PAGE: &str = r#"<head><title>Dashboard</title></head><body>
<p id="status">loading</p>
<p id="stay">steady</p>
<button id="on">On</button>
<button id="off" disabled>Off</button>
<input id="tick" type="checkbox" checked>
<input id="field" value="abc" data-state="idle">
<ul><li>x</li><li>y</li></ul>
<script>
window.start = () => {
setTimeout(() => { document.getElementById('status').textContent = 'ready'; }, 400);
setTimeout(() => { document.getElementById('field').dataset.state = 'busy'; document.getElementById('field').value = 'abcdef'; }, 400);
setTimeout(() => { document.getElementById('off').disabled = false; }, 400);
setTimeout(() => { document.querySelector('ul').append(document.createElement('li')); }, 400);
};
</script></body>"#;

#[tokio::test]
async fn to_have_text_passes_once_text_that_changes_late_reaches_the_expected_value() {
    let f = open_changing().await;
    expect(&f.page.locator("#status")).to_have_text("ready").await.unwrap();
}

#[tokio::test]
async fn to_have_text_that_never_holds_fails_showing_expected_and_received() {
    let f = open_changing().await;
    let e = expect(&f.page.locator("#stay")).timeout(Duration::from_millis(400)).to_have_text("changing").await.unwrap_err();
    assert_eq!(e.kind, ErrorKind::Assertion);
    assert_eq!(
        e.message,
        "expect(locator(\"#stay\")).to_have_text: Timeout 400ms exceeded.\nLocator: locator(\"#stay\")\nExpected: \"changing\"\nReceived: \"steady\""
    );
}

#[tokio::test]
async fn a_negated_assertion_waits_for_the_thing_to_stop_being_so() {
    let f = open_changing().await;
    expect(&f.page.locator("#status")).not().to_have_text("loading").await.unwrap();
    let e = expect(&f.page.locator("#stay")).not().timeout(Duration::from_millis(300)).to_have_text("steady").await.unwrap_err();
    assert!(e.message.contains("expect(locator(\"#stay\")).not.to_have_text: Timeout 300ms exceeded."), "{e}");
    assert!(e.message.contains("Expected: not \"steady\"\nReceived: \"steady\""), "{e}");
}

#[tokio::test]
async fn text_is_compared_with_whitespace_collapsed_and_contain_text_takes_a_part() {
    let f = Fixture::open("<p id=p>  one \n   two   <b>three</b></p>").await;
    let p = f.page.locator("#p");
    expect(&p).to_have_text("one two three").await.unwrap();
    expect(&p).to_contain_text("two th").await.unwrap();
    expect(&p).to_have_text(TextMatch::regex("^one.*three$", "")).await.unwrap();
    expect(&p).to_have_text(TextMatch::exact("ONE TWO THREE").ignoring_case()).await.unwrap();
    expect(&p).not().timeout(Duration::from_millis(200)).to_contain_text("TWO").await.unwrap();
}

#[tokio::test]
async fn to_be_visible_and_to_be_hidden_follow_the_page() {
    let f = Fixture::open(r#"<div id="later" style="display:none">appears</div><div id="gone">leaves</div>"#).await;
    let later = f.page.locator("#later");
    expect(&later).to_be_hidden().await.unwrap();
    f.page.evaluate("() => setTimeout(() => { document.getElementById('later').style.display = 'block'; }, 300)", None).await.unwrap();
    expect(&later).to_be_visible().await.unwrap();
    expect(&later).not().to_be_hidden().await.unwrap();
    let gone = f.page.locator("#gone");
    expect(&gone).to_be_visible().await.unwrap();
    f.page.evaluate("() => setTimeout(() => document.getElementById('gone').remove(), 300)", None).await.unwrap();
    expect(&gone).to_be_hidden().await.unwrap();
    expect(&f.page.locator("#never")).not().to_be_visible().await.unwrap();
}

#[tokio::test]
async fn a_missing_element_fails_a_positive_assertion_naming_it() {
    let f = open_changing().await;
    let e = expect(&f.page.locator("#never")).timeout(Duration::from_millis(200)).to_be_visible().await.unwrap_err();
    assert!(e.message.contains("Expected: visible\nReceived: hidden"), "{e}");
    let e = expect(&f.page.locator("#never")).timeout(Duration::from_millis(200)).to_have_text("x").await.unwrap_err();
    assert!(e.message.contains("Received: <element not found>"), "{e}");
}

#[tokio::test]
async fn to_be_enabled_and_to_be_disabled_follow_the_page() {
    let f = open_changing().await;
    expect(&f.page.locator("#on")).to_be_enabled().await.unwrap();
    expect(&f.page.locator("#off")).to_be_disabled().await.unwrap();
    expect(&f.page.locator("#off")).to_be_enabled().await.unwrap();
    let e = expect(&f.page.locator("#on")).timeout(Duration::from_millis(200)).to_be_disabled().await.unwrap_err();
    assert!(e.message.contains("Expected: disabled\nReceived: enabled"), "{e}");
}

#[tokio::test]
async fn to_be_checked_and_its_negation() {
    let f = open_changing().await;
    let tick = f.page.locator("#tick");
    expect(&tick).to_be_checked().await.unwrap();
    tick.uncheck().await.unwrap();
    expect(&tick).not().to_be_checked().await.unwrap();
    let e = expect(&tick).timeout(Duration::from_millis(200)).to_be_checked().await.unwrap_err();
    assert!(e.message.contains("Expected: checked\nReceived: unchecked"), "{e}");
}

#[tokio::test]
async fn to_have_value_and_to_have_attribute_retry() {
    let f = open_changing().await;
    let field = f.page.locator("#field");
    expect(&field).to_have_value("abcdef").await.unwrap();
    expect(&field).to_have_attribute("data-state", "busy").await.unwrap();
    expect(&field).to_have_attribute("data-state", TextMatch::regex("^bu", "")).await.unwrap();
    let e = expect(&field).timeout(Duration::from_millis(200)).to_have_attribute("data-absent", "x").await.unwrap_err();
    assert!(e.message.contains("to_have_attribute(\"data-absent\")") && e.message.contains("Received: <not set>"), "{e}");
}

#[tokio::test]
async fn to_have_count_waits_for_the_number() {
    let f = open_changing().await;
    expect(&f.page.locator("li")).to_have_count(3).await.unwrap();
    let e = expect(&f.page.locator("li")).timeout(Duration::from_millis(200)).to_have_count(9).await.unwrap_err();
    assert!(e.message.contains("Expected: 9\nReceived: 3"), "{e}");
    expect(&f.page.locator("li")).not().to_have_count(9).await.unwrap();
}

#[tokio::test]
async fn to_have_url_and_to_have_title_follow_navigation() {
    let site = Site::serve(|r| match r.path.as_str() {
        "/" => common::Reply::html(r#"<title>One</title><script>setTimeout(() => { location.href = '/two'; }, 400)</script>"#),
        "/two" => common::Reply::html("<title>Two</title>"),
        _ => common::Reply::not_found(),
    })
    .await;
    let f = Fixture::with(site).await;
    expect_page(&f.page).to_have_url(f.site.url("/two")).await.unwrap();
    expect_page(&f.page).to_have_title("Two").await.unwrap();
    expect_page(&f.page).not().to_have_title("One").await.unwrap();
    expect_page(&f.page).to_have_url(TextMatch::regex("/two$", "")).await.unwrap();
    let e = expect_page(&f.page).timeout(Duration::from_millis(200)).to_have_title("Three").await.unwrap_err();
    assert_eq!(e.message, "expect(page).to_have_title: Timeout 200ms exceeded.\nExpected: \"Three\"\nReceived: \"Two\"");
}

#[tokio::test]
async fn an_assertion_on_a_locator_with_two_matches_fails_strictly_and_at_once() {
    let f = open_changing().await;
    let e = expect(&f.page.locator("li")).to_have_text("x").await.unwrap_err();
    assert_eq!(e.kind, ErrorKind::Strictness, "{e}");
    assert!(e.message.contains("resolved to 2 elements") || e.message.contains("resolved to 3 elements"), "{e}");
}
