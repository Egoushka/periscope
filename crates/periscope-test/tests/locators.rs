mod common;

use common::Fixture;
use periscope_test::{expect, ErrorKind, RoleOptions, TextMatch};

const FORM: &str = r#"<body>
<h1>Account</h1>
<h2>Details</h2>
<label for="email">Email address</label><input id="email" placeholder="you@example.com" data-testid="email-field">
<label>Nickname <input id="nick" aria-label="Public nickname"></label>
<button type="button">Save</button>
<button type="button" disabled>Delete</button>
<a href="/x">Save for later</a>
<ul id="list"><li>Alpha</li><li>Beta</li><li>Gamma</li></ul>
<div hidden><button>Ghost</button></div>
<div id="shadow"></div>
<script>
const root = document.getElementById('shadow').attachShadow({mode: 'open'});
root.innerHTML = '<button id="inner">Inside shadow</button>';
</script>
</body>"#;

#[tokio::test]
async fn css_role_text_label_placeholder_and_test_id_find_the_same_field() {
    let f = Fixture::open(FORM).await;
    let p = &f.page;
    for l in [
        p.locator("#email"),
        p.get_by_label("email address"),
        p.get_by_placeholder("you@example"),
        p.get_by_test_id("email-field"),
        p.get_by_role("textbox", RoleOptions::named("email address")),
    ] {
        assert_eq!(l.count().await.unwrap(), 1, "{}", l.describe());
        assert_eq!(l.get_attribute("id").await.unwrap().as_deref(), Some("email"), "{}", l.describe());
    }
}

#[tokio::test]
async fn a_label_that_wraps_the_field_and_an_aria_label_both_name_it() {
    let f = Fixture::open(FORM).await;
    assert_eq!(f.page.get_by_label("nickname").count().await.unwrap(), 1);
    assert_eq!(f.page.get_by_label("public nick").get_attribute("id").await.unwrap().as_deref(), Some("nick"));
}

#[tokio::test]
async fn get_by_role_filters_by_name_level_and_state_and_leaves_hidden_elements_out() {
    let f = Fixture::open(FORM).await;
    let p = &f.page;
    assert_eq!(p.get_by_role("button", RoleOptions::default()).count().await.unwrap(), 3);
    assert_eq!(p.get_by_role("button", RoleOptions { include_hidden: true, ..RoleOptions::default() }).count().await.unwrap(), 4);
    assert_eq!(p.get_by_role("heading", RoleOptions { level: Some(2), ..RoleOptions::default() }).text_content().await.unwrap().as_deref(), Some("Details"));
    assert_eq!(p.get_by_role("button", RoleOptions { disabled: Some(true), ..RoleOptions::default() }).text_content().await.unwrap().as_deref(), Some("Delete"));
    assert_eq!(p.get_by_role("link", RoleOptions::named("save")).count().await.unwrap(), 1);
}

#[tokio::test]
async fn a_name_matches_by_part_unless_the_match_asks_for_the_whole_text() {
    let f = Fixture::open(FORM).await;
    let p = &f.page;
    assert_eq!(p.get_by_role("link", RoleOptions::named("save")).count().await.unwrap(), 1);
    assert_eq!(p.get_by_role("button", RoleOptions::named("save")).count().await.unwrap(), 1);
    assert_eq!(p.get_by_text("save").count().await.unwrap(), 2);
    assert_eq!(p.get_by_text_matching(TextMatch::exact("Save")).count().await.unwrap(), 1);
    assert_eq!(p.get_by_text_matching(TextMatch::regex("^save", "i")).count().await.unwrap(), 2);
}

#[tokio::test]
async fn chaining_narrows_to_a_part_of_the_page() {
    let f = Fixture::open(FORM).await;
    let items = f.page.locator("#list").locator("li");
    assert_eq!(items.count().await.unwrap(), 3);
    assert_eq!(items.first().text_content().await.unwrap().as_deref(), Some("Alpha"));
    assert_eq!(items.last().text_content().await.unwrap().as_deref(), Some("Gamma"));
    assert_eq!(items.nth(1).text_content().await.unwrap().as_deref(), Some("Beta"));
    assert_eq!(items.nth(-2).text_content().await.unwrap().as_deref(), Some("Beta"));
    assert_eq!(items.nth(7).count().await.unwrap(), 0);
}

#[tokio::test]
async fn filter_has_text_keeps_and_drops_by_content() {
    let f = Fixture::open(FORM).await;
    let items = f.page.locator("li");
    assert_eq!(items.filter_has_text("ta").count().await.unwrap(), 1);
    assert_eq!(items.filter_has_text("a").count().await.unwrap(), 3);
    assert_eq!(items.filter_has_not_text("alpha").count().await.unwrap(), 2);
    assert_eq!(items.filter_has_text_matching(TextMatch::regex("^(Alpha|Gamma)$", "")).count().await.unwrap(), 2);
}

#[tokio::test]
async fn a_locator_looks_again_each_time_so_it_never_goes_stale() {
    let f = Fixture::open(r#"<ul id=l><li>one</li></ul><button onclick="document.getElementById('l').innerHTML='<li>two</li><li>three</li>'">swap</button>"#).await;
    let items = f.page.locator("#l li");
    assert_eq!(items.count().await.unwrap(), 1);
    f.page.get_by_role("button", RoleOptions::named("swap")).click().await.unwrap();
    assert_eq!(items.count().await.unwrap(), 2);
    expect(&items.first()).to_have_text("two").await.unwrap();
}

#[tokio::test]
async fn open_shadow_roots_are_searched() {
    let f = Fixture::open(FORM).await;
    f.page.locator("#inner").wait_for(periscope_test::WaitState::Visible).await.unwrap();
    assert_eq!(f.page.get_by_role("button", RoleOptions::named("inside shadow")).count().await.unwrap(), 1);
    assert_eq!(f.page.get_by_text("inside shadow").count().await.unwrap(), 1);
}

#[tokio::test]
async fn a_bad_selector_is_an_invalid_error_and_not_a_wait() {
    let f = Fixture::open(FORM).await;
    let started = std::time::Instant::now();
    let e = f.page.locator("div[").click().await.unwrap_err();
    assert_eq!(e.kind, ErrorKind::Invalid, "{e}");
    assert!(e.message.contains("invalid selector"), "{e}");
    assert!(started.elapsed() < common::timeouts().action);
}

#[tokio::test]
async fn the_test_id_attribute_can_be_changed() {
    let site = common::Site::page(r#"<button data-qa="save">S</button>"#).await;
    let mut o = periscope_test::LaunchOptions::new(common::timeouts());
    o.test_id_attribute = Some("data-qa".into());
    let browser = common::launch_or_fail(o).await;
    let page = browser.new_context().await.unwrap().new_page().await.unwrap();
    page.goto(&site.url("/")).await.unwrap();
    assert_eq!(page.get_by_test_id("save").count().await.unwrap(), 1);
}

#[tokio::test]
async fn describe_spells_the_chain_the_way_failures_show_it() {
    let f = Fixture::open(FORM).await;
    let l = f.page.locator("#list").get_by_role("listitem", RoleOptions::named("a")).filter_has_text("x").last();
    assert_eq!(l.describe(), r##"locator("#list").getByRole("listitem", { name: "a" }).filter({ hasText: "x" }).last()"##);
}

#[tokio::test]
async fn visible_in_a_selector_keeps_what_shows() {
    let f = Fixture::open(
        r#"<body><style>.off{display:none}</style>
        <a id="a1" class="off">x</a><a id="a2" title="a:visible, b">x</a>
        <div id="d1" class="off"><b id="b1">x</b></div><div id="d2"><i></i> <b id="b2">x</b><b id="b3" class="off">x</b><u id="u1">x</u></div>
        </body>"#,
    )
    .await;
    for (css, want) in [
        ("a:visible", "a2"),
        ("a:not(:visible)", "a1"),
        ("div:visible > b", "b2 b3"),
        ("div:visible b:visible, a:visible", "a2 b2"),
        ("b:visible ~ u", "u1"),
        ("b:visible + u", ""),
        (":is(a, u):visible", "a2 u1"),
        (":is(b:visible, u)", "b2 u1"),
        ("a[title=\"a:visible, b\"]:visible", "a2"),
        ("a[title=\"a:visible, b\"]", "a2"),
    ] {
        let mut ids = Vec::new();
        for i in 0..f.page.locator(css).count().await.unwrap() {
            ids.push(f.page.locator(css).nth(i as i64).get_attribute("id").await.unwrap().unwrap_or_default());
        }
        assert_eq!(ids.join(" "), want, "{css}");
    }
    assert_eq!(f.page.locator("#d2").locator(":scope > b:visible").count().await.unwrap(), 1);
    for (css, why) in [("div:has(:visible)", ":has()"), ("a:visible >", "a part is empty"), ("a:nope:visible", "invalid selector")] {
        let e = f.page.locator(css).count().await.unwrap_err();
        assert!(e.kind == ErrorKind::Invalid && e.message.contains(why), "{css}: {e}");
    }
}
