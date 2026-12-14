mod common;

use common::{launch_or_fail, Reply, Site};
use periscope_test::{expect, ErrorKind, LaunchOptions, Lookup};

fn cookie_site() -> impl std::future::Future<Output = Site> {
    Site::serve(|r| match r.path.as_str() {
        "/set" => Reply::html("<p>set</p>").header("Set-Cookie", "sid=one; Path=/"),
        "/who" => Reply::html(&format!("<p id=c>{}</p>", r.cookie.clone().unwrap_or_else(|| "none".into()))),
        _ => Reply::not_found(),
    })
}

#[tokio::test]
async fn two_contexts_do_not_share_cookies_but_two_pages_of_one_context_do() {
    let site = cookie_site().await;
    let browser = launch_or_fail(LaunchOptions::new(common::timeouts())).await;
    let a = browser.new_context().await.unwrap();
    let b = browser.new_context().await.unwrap();

    let a1 = a.new_page().await.unwrap();
    a1.goto(&site.url("/set")).await.unwrap();
    a1.goto(&site.url("/who")).await.unwrap();
    expect(&a1.locator("#c")).to_have_text("sid=one").await.unwrap();

    let a2 = a.new_page().await.unwrap();
    a2.goto(&site.url("/who")).await.unwrap();
    expect(&a2.locator("#c")).to_have_text("sid=one").await.unwrap();

    let b1 = b.new_page().await.unwrap();
    b1.goto(&site.url("/who")).await.unwrap();
    expect(&b1.locator("#c")).to_have_text("none").await.unwrap();

    assert_eq!(a.cookies().await.unwrap().len(), 1);
    assert!(b.cookies().await.unwrap().is_empty());
    browser.close().await.unwrap();
}

#[tokio::test]
async fn a_launch_that_finds_no_browser_is_an_error_with_the_places_it_looked() {
    let mut o = LaunchOptions::new(common::timeouts());
    o.lookup = Some(Lookup { override_bin: None, cache_roots: vec!["/nonexistent/cache".into()], path: vec!["/nonexistent/bin".into()] });
    let e = periscope_test::Browser::launch(o).await.err().expect("no browser to find");
    assert_eq!(e.kind, ErrorKind::Browser);
    assert!(e.message.contains("no Chromium found") && e.message.contains("/nonexistent/cache"), "{e}");
    assert!(e.message.contains("CHROMIUM_BIN"), "{e}");
}

#[tokio::test]
#[should_panic(expected = "this test needs a Chromium and could not get one: no Chromium found")]
async fn a_test_that_needs_a_browser_and_finds_none_fails_instead_of_skipping() {
    let mut o = LaunchOptions::new(common::timeouts());
    o.lookup = Some(Lookup::default());
    launch_or_fail(o).await;
}

#[tokio::test]
async fn closing_the_browser_leaves_no_process_or_profile_behind() {
    let scratch = std::env::temp_dir().join(format!("periscope-test-scratch-{}", std::process::id()));
    std::fs::create_dir_all(&scratch).unwrap();
    let mut o = LaunchOptions::new(common::timeouts());
    o.scratch_root = Some(scratch.clone());
    let browser = launch_or_fail(o).await;
    assert_eq!(std::fs::read_dir(&scratch).unwrap().count(), 1, "one profile directory while it runs");
    browser.close().await.unwrap();
    assert_eq!(std::fs::read_dir(&scratch).unwrap().count(), 0, "the profile directory is gone");
    std::fs::remove_dir(&scratch).unwrap();
}
