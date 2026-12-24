mod common;

use std::time::Duration;

use common::Fixture;
use periscope_test::expect;
use serde_json::{json, Value};

const NOON: i64 = 1_700_000_000_000;

const PAGE: &str = r#"<body><button onclick="this.textContent = 'done'">go</button><script>
  window.atLoad = Date.now();
  window.log = [];
  setTimeout(() => log.push('second'), 1000);
  setInterval(() => log.push('tick'), 10000);
  setTimeout(() => Promise.resolve().then(() => setTimeout(() => log.push('nested'), 500)), 2000);
</script></body>"#;

async fn eval(f: &Fixture, function: &str) -> Value {
    f.page.evaluate(function, None).await.unwrap()
}

#[tokio::test]
async fn a_paused_clock_moves_only_when_told() {
    let f = Fixture::open(PAGE).await;
    let clock = f.page.clock();
    clock.install(Some(NOON)).await.unwrap();
    f.page.reload().await.unwrap();
    let at_load = eval(&f, "() => atLoad").await.as_i64().unwrap();
    assert!((NOON..NOON + 60_000).contains(&at_load), "{at_load}");

    clock.pause_at(NOON + 3_600_000).await.unwrap();
    assert_eq!(eval(&f, "() => [Date.now(), new Date().getTime(), log.filter((l) => l === 'tick').length]").await, json!([NOON + 3_600_000, NOON + 3_600_000, 1]));
    eval(&f, "() => { log.length = 0; clearTimeout(0); }").await;
    clock.run_for(Duration::from_secs(30)).await.unwrap();
    assert_eq!(eval(&f, "() => [Date.now(), log.filter((l) => l === 'tick').length]").await, json!([NOON + 3_630_000, 3]));

    // Our own waits go on while the page's time stands still.
    let button = f.page.locator("button");
    button.click().await.unwrap();
    expect(&button).to_have_text("done").await.unwrap();
    assert_eq!(eval(&f, "() => Date.now()").await, json!(NOON + 3_630_000));

    let back = clock.pause_at(NOON).await.unwrap_err();
    assert!(back.message.contains("Cannot fast-forward to the past"), "{back}");
    clock.resume().await.unwrap();
    let went_on = f.page.evaluate("() => new Promise((done) => setTimeout(() => done(Date.now()), 30))", None).await.unwrap();
    assert!(went_on.as_i64().unwrap() >= NOON + 3_630_030, "{went_on}");
}

#[tokio::test]
async fn a_fixed_time_leaves_timers_running_and_outlives_a_reload() {
    let f = Fixture::open(PAGE).await;
    f.page.clock().set_fixed_time(NOON).await.unwrap();
    let later = "() => new Promise((done) => setTimeout(() => done([Date.now(), new Date(0).getTime(), new Date() instanceof Date, performance.now() > 0]), 20))";
    assert_eq!(eval(&f, later).await, json!([NOON, 0, true, true]));
    f.page.reload().await.unwrap();
    assert_eq!(eval(&f, "() => atLoad").await, json!(NOON));
    assert_eq!(eval(&f, later).await, json!([NOON, 0, true, true]));
}

#[tokio::test]
async fn an_error_in_a_callback_is_the_error_of_the_move() {
    let f = Fixture::open(PAGE).await;
    let clock = f.page.clock();
    clock.install(None).await.unwrap();
    // The clock runs with real time between the calls, so the timers are far off: nothing but the move reaches them.
    eval(&f, "() => { setTimeout(() => { throw new Error('broken callback') }, 60000); setTimeout(() => log.push('after'), 60001); }").await;
    let failed = clock.run_for(Duration::from_secs(120)).await.unwrap_err();
    assert!(failed.message.contains("broken callback"), "{failed}");
    assert_eq!(eval(&f, "() => log.includes('after')").await, json!(true));
    // A callback that takes the page away ends the move, not the test.
    eval(&f, "() => { setTimeout(() => location.reload(), 50); }").await;
    clock.run_for(Duration::from_secs(5)).await.unwrap();
}
