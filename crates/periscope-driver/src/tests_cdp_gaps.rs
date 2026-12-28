//! CDP behaviour not covered elsewhere: screencast ack, storage round trip, snapshot diff, network idle.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::{json, Value};

use crate::testutil::{cdp_handler, start, Reply};
use crate::{connect, snapshot_diff, Cookie, Engine, Error, FrameLookup, OriginStorage, Screencast, Snapshot, StorageState};

#[tokio::test]
async fn screencast_frames_are_acked_and_dropped_when_slow() {
    let fake = start(cdp_handler(|_| Ok(Value::Null))).await;
    let b = connect(&fake.http, Engine::Chromium).await.unwrap();
    let p = b.default_context().new_page().await.unwrap();
    let mut cast = p.screencast().unwrap();
    called(&fake, "Page.startScreencast", 1).await;
    for n in 1..=6u64 {
        let data = if n < 6 { "AAEC" } else { "AgIC" };
        fake.event("S1", "Page.screencastFrame", json!({"data": data, "sessionId": n, "metadata": {"deviceWidth": 800.0, "deviceHeight": 600.0}}));
    }
    // Events for another session are ignored.
    fake.event("OTHER", "Page.screencastFrame", json!({"data": "AAEC", "sessionId": 99}));
    called(&fake, "Page.screencastFrameAck", 6).await;
    let acks: Vec<u64> = fake.calls_of("Page.screencastFrameAck").iter().map(|c| c.params["sessionId"].as_u64().unwrap()).collect();
    assert_eq!(acks, vec![1, 2, 3, 4, 5, 6], "every frame is acked even when the reader lags");
    let f = frame(&mut cast).await;
    assert_eq!((f.jpeg, f.width, f.height), (vec![2, 2, 2], Some(800), Some(600)), "a slow viewer gets the newest frame");
    assert!(fake.calls_of("Page.stopScreencast").is_empty());
    drop(cast);
    called(&fake, "Page.stopScreencast", 1).await;
}

async fn frame(cast: &mut Screencast) -> crate::Frame {
    tokio::time::timeout(Duration::from_secs(5), cast.next()).await.expect("no frame in time").expect("the screencast ended")
}

/// Waits until the browser got `method` `n` times.
async fn called(fake: &crate::testutil::Fake, method: &str, n: usize) {
    let done = async {
        while fake.calls_of(method).len() < n {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    };
    tokio::time::timeout(Duration::from_secs(5), done).await.unwrap_or_else(|_| panic!("{method} came fewer than {n} times"));
    assert_eq!(fake.calls_of(method).len(), n, "{method}");
}

/// A browser with a still page: it sends one frame when a screencast starts from standstill, and none when it is told
/// to start while one runs. The frame is `picture`.
async fn still_page(picture: Arc<Mutex<&'static str>>) -> crate::testutil::Fake {
    still_page_that_stops_in(Duration::ZERO, picture).await
}

async fn still_page_that_stops_in(stop: Duration, picture: Arc<Mutex<&'static str>>) -> crate::testutil::Fake {
    let inner = cdp_handler(|_| Ok(Value::Null));
    let on = Mutex::new(false);
    start(move |c| {
        let was = match c.method.as_str() {
            "Page.startScreencast" => std::mem::replace(&mut *on.lock().unwrap(), true),
            "Page.stopScreencast" => {
                std::thread::sleep(stop);
                *on.lock().unwrap() = false;
                true
            }
            _ => true,
        };
        let (reply, mut events) = inner(c);
        if !was {
            events.push(json!({"method": "Page.screencastFrame", "sessionId": "S1", "params": {"data": *picture.lock().unwrap(), "sessionId": 1}}));
        }
        (reply, events)
    })
    .await
}

#[tokio::test]
async fn a_wait_given_up_during_the_start_loses_no_frame() {
    let fake = still_page(Arc::new(Mutex::new("AAEC"))).await;
    let b = connect(&fake.http, Engine::Chromium).await.unwrap();
    let p = b.default_context().new_page().await.unwrap();
    let mut cast = p.screencast().unwrap();
    // Dropped at its first pause, as the live socket does on any other event.
    tokio::select! { biased; _ = cast.next() => panic!("no frame can be here yet"), _ = std::future::ready(()) => {} }
    called(&fake, "Page.screencastFrameAck", 1).await;
    assert_eq!(frame(&mut cast).await.jpeg, [0, 1, 2]);
    assert_eq!(fake.calls_of("Page.startScreencast").len(), 1);
}

#[tokio::test]
async fn every_viewer_of_a_still_page_gets_the_current_frame() {
    let fake = still_page(Arc::new(Mutex::new("AAEC"))).await;
    let b = connect(&fake.http, Engine::Chromium).await.unwrap();
    let p = b.default_context().new_page().await.unwrap();
    let (mut one, mut two) = (p.screencast().unwrap(), p.screencast().unwrap());
    assert_eq!((frame(&mut one).await.jpeg, frame(&mut two).await.jpeg), (vec![0, 1, 2], vec![0, 1, 2]));
    // The page changed twice while the second did not look; whoever joins now sees the newest only.
    for (n, data) in [(2, "AAAA"), (3, "AgIC")] {
        fake.event("S1", "Page.screencastFrame", json!({"data": data, "sessionId": n}));
    }
    called(&fake, "Page.screencastFrameAck", 3).await;
    let mut late = p.screencast().unwrap();
    assert_eq!((frame(&mut two).await.jpeg, frame(&mut late).await.jpeg), (vec![2, 2, 2], vec![2, 2, 2]));
    assert_eq!(fake.calls_of("Page.startScreencast").len(), 1, "viewers share one screencast");
    drop(one);
    drop(two);
    fake.event("S1", "Page.screencastFrame", json!({"data": "AAEC", "sessionId": 4}));
    assert_eq!(frame(&mut late).await.jpeg, [0, 1, 2], "it runs on for the last viewer");
    assert!(fake.calls_of("Page.stopScreencast").is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_viewer_who_comes_during_the_stop_sees_no_old_frame() {
    let picture = Arc::new(Mutex::new("AAEC"));
    let fake = still_page_that_stops_in(Duration::from_millis(500), picture.clone()).await;
    let b = connect(&fake.http, Engine::Chromium).await.unwrap();
    let p = b.default_context().new_page().await.unwrap();
    assert_eq!(frame(&mut p.screencast().unwrap()).await.jpeg, [0, 1, 2]);
    called(&fake, "Page.stopScreencast", 1).await;
    *picture.lock().unwrap() = "AgIC";
    assert_eq!(frame(&mut p.screencast().unwrap()).await.jpeg, [2, 2, 2]);
}

/// Viewers come and go faster than the browser answers: each new one gets the page as it is now, and starts and stops
/// reach the browser in turn, so none is left running unwatched or stopped under a viewer.
#[tokio::test]
async fn reopening_gives_the_page_as_it_is_now() {
    let picture = Arc::new(Mutex::new("AAEC"));
    let fake = still_page(picture.clone()).await;
    let b = connect(&fake.http, Engine::Chromium).await.unwrap();
    let p = b.default_context().new_page().await.unwrap();
    assert_eq!(frame(&mut p.screencast().unwrap()).await.jpeg, [0, 1, 2]);
    called(&fake, "Page.stopScreencast", 1).await;
    *picture.lock().unwrap() = "AgIC";
    assert_eq!(frame(&mut p.screencast().unwrap()).await.jpeg, [2, 2, 2], "a picture from before");
    for wait in 0..30u64 {
        tokio::time::sleep(Duration::from_micros(wait * 50)).await;
        assert_eq!(frame(&mut p.screencast().unwrap()).await.jpeg, [2, 2, 2]);
    }
    tokio::time::sleep(Duration::from_millis(200)).await;
    let calls = fake.methods();
    let turns: Vec<&str> = calls.iter().filter(|m| m.ends_with("Screencast")).map(|m| m.as_str()).collect();
    assert!(turns.chunks(2).all(|t| t == ["Page.startScreencast", "Page.stopScreencast"]), "{turns:?}");
}

#[tokio::test]
async fn storage_export_import_round_trip() {
    let dump = json!({"origin": "http://x.test", "localStorage": [["k", "v"], ["a", "b"]], "indexedDb": null});
    let cookie = json!({"name": "sid", "value": "1", "domain": "x.test", "path": "/", "httpOnly": true, "secure": false, "expires": 123.0, "sameSite": "Lax"});
    let restored: Arc<Mutex<Vec<String>>> = Arc::default();
    let (d2, r2, c2) = (dump.clone(), restored.clone(), cookie.clone());
    let base = cdp_handler(move |e| {
        if e == "location.href" {
            Ok(json!("http://x.test/page"))
        } else if e.contains(".dump()") {
            Ok(d2.clone())
        } else if e.contains(".restore(") {
            r2.lock().unwrap().push(e.to_string());
            Ok(Value::Null)
        } else {
            Ok(Value::Null)
        }
    });
    let fake = start(move |c| match c.method.as_str() {
        "Storage.getCookies" => (Reply::ok(json!({"cookies": [c2.clone()]})), vec![]),
        _ => base(c),
    })
    .await;
    let b = connect(&fake.http, Engine::Chromium).await.unwrap();
    let ctx = b.new_context().await.unwrap();
    let page = ctx.new_page().await.unwrap();
    page.goto("http://x.test/page").await.unwrap();
    let state = ctx.storage_export().await.unwrap();
    assert_eq!(state.cookies.len(), 1);
    assert_eq!(state.cookies[0], Cookie { name: "sid".into(), value: "1".into(), domain: "x.test".into(), path: "/".into(), expires: Some(123.0), http_only: true, secure: false, same_site: Some("Lax".into()) });
    assert_eq!(state.origins.len(), 1);
    assert_eq!(state.origins[0].origin, "http://x.test");
    assert_eq!(state.origins[0].local_storage, vec![("k".to_string(), "v".to_string()), ("a".to_string(), "b".to_string())]);

    // JSON survives a round trip, then import replays it into a fresh context.
    let text = serde_json::to_string(&state).unwrap();
    let state2: StorageState = serde_json::from_str(&text).unwrap();
    let ctx2 = b.new_context().await.unwrap();
    ctx2.storage_import(&state2).await.unwrap();
    let set = &fake.calls_of("Storage.setCookies")[0].params;
    assert_eq!(set["cookies"][0]["name"], "sid");
    assert_eq!(set["cookies"][0]["sameSite"], "Lax");
    assert!(fake.calls_of("Page.navigate").iter().any(|c| c.params["url"] == "http://x.test/robots.txt"));
    let r = restored.lock().unwrap();
    assert_eq!(r.len(), 1);
    assert!(r[0].contains("\"k\"") && r[0].contains("\"v\""), "{}", r[0]);
}

#[tokio::test]
async fn import_skips_non_http_origins() {
    let fake = start(cdp_handler(|_| Ok(Value::Null))).await;
    let b = connect(&fake.http, Engine::Chromium).await.unwrap();
    let ctx = b.new_context().await.unwrap();
    let st = StorageState { cookies: vec![], origins: vec![OriginStorage { origin: "file://".into(), ..Default::default() }] };
    ctx.storage_import(&st).await.unwrap();
    assert!(fake.calls_of("Page.navigate").is_empty());
}

#[tokio::test]
async fn restore_skips_an_origin_that_redirected_elsewhere() {
    let restored: Arc<Mutex<Vec<String>>> = Arc::default();
    let r2 = restored.clone();
    let fake = start(cdp_handler(move |e| {
        if e == "location.href" {
            // The page redirected to a different origin than the one we imported.
            Ok(json!("http://other.test/"))
        } else if e.contains(".restore(") {
            r2.lock().unwrap().push(e.to_string());
            Ok(Value::Null)
        } else {
            Ok(Value::Null)
        }
    }))
    .await;
    let b = connect(&fake.http, Engine::Chromium).await.unwrap();
    let ctx = b.new_context().await.unwrap();
    let st = StorageState {
        cookies: vec![],
        origins: vec![OriginStorage {
            origin: "http://a.test".into(),
            local_storage: vec![("k".into(), "v".into())],
            indexed_db: Value::Null,
        }],
    };
    let result = ctx.storage_import(&st).await.unwrap();
    assert!(restored.lock().unwrap().is_empty(), "restore must not run on a redirected page");
    assert_eq!(result.skipped, vec!["http://a.test".to_string()]);
    assert!(fake.calls_of("Page.navigate").iter().any(|c| c.params["url"] == "http://a.test/robots.txt"));
}

fn snap(nodes: Value) -> Snapshot {
    serde_json::from_value(json!({"url": "http://x.test/", "title": "T", "nodes": nodes})).unwrap()
}

#[test]
fn snapshot_diff_reports_added_removed_changed() {
    let a = snap(json!([{"ref": "e1", "role": "button", "name": "Go", "tag": "button"}, {"ref": "e2", "role": "link", "name": "Old", "tag": "a"}]));
    let b = snap(json!([{"ref": "e1", "role": "button", "name": "Stop", "tag": "button"}, {"ref": "e3", "role": "link", "name": "New", "tag": "a"}]));
    let d = snapshot_diff(&a, &b);
    assert!(d.contains("~") && d.contains("Go") && d.contains("Stop"), "{d}");
    assert!(d.contains("- ") && d.contains("Old"), "{d}");
    assert!(d.contains("+ ") && d.contains("New"), "{d}");
    assert_eq!(snapshot_diff(&a, &a).trim(), "no changes");
    assert_eq!(b.diff_from(&a), d);
}

#[tokio::test]
async fn snapshot_diff_between_two_page_snapshots() {
    let n = Arc::new(Mutex::new(0));
    let n2 = n.clone();
    let fake = start(cdp_handler(move |_| {
        let mut k = n2.lock().unwrap();
        *k += 1;
        let name = if *k == 1 { "Go" } else { "Stop" };
        Ok(json!({"url": "http://x.test/", "title": "T", "nodes": [{"ref": "e1", "role": "button", "name": name, "tag": "button"}]}))
    }))
    .await;
    let b = connect(&fake.http, Engine::Chromium).await.unwrap();
    let p = b.default_context().new_page().await.unwrap();
    let s1 = p.snapshot().await.unwrap();
    let s2 = p.snapshot().await.unwrap();
    let d = snapshot_diff(&s1, &s2);
    assert!(d.contains("Go") && d.contains("Stop"), "{d}");
}

#[tokio::test]
async fn network_idle_waits_for_inflight_requests_then_a_quiet_period() {
    let fake = start(cdp_handler(|_| Ok(Value::Null))).await;
    let b = connect(&fake.http, Engine::Chromium).await.unwrap();
    let p = b.default_context().new_page().await.unwrap();
    p.wait_network_idle(Duration::from_secs(2)).await.unwrap();
    fake.event("S1", "Network.requestWillBeSent", json!({"requestId": "r1", "type": "XHR"}));
    fake.event("S1", "Network.requestWillBeSent", json!({"requestId": "ws", "type": "WebSocket"}));
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(matches!(p.wait_network_idle(Duration::from_millis(200)).await, Err(Error::Timeout(_))));
    // Another page's traffic does not count.
    fake.event("OTHER", "Network.loadingFinished", json!({"requestId": "r1"}));
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert!(p.wait_network_idle(Duration::from_millis(100)).await.is_err());
    fake.event("S1", "Network.loadingFinished", json!({"requestId": "r1"}));
    let t = std::time::Instant::now();
    p.wait_network_idle(Duration::from_secs(5)).await.unwrap();
    assert!(t.elapsed() >= Duration::from_millis(50), "a quiet period follows the last request");
}

#[tokio::test]
async fn a_new_document_drops_requests_aborted_by_navigation() {
    let fake = start(cdp_handler(|_| Ok(Value::Null))).await;
    let b = connect(&fake.http, Engine::Chromium).await.unwrap();
    let p = b.default_context().new_page().await.unwrap();
    // A preload started by the old document and aborted by navigation never reports loadingFinished.
    fake.event("S1", "Network.requestWillBeSent", json!({"requestId": "preload", "type": "Script"}));
    tokio::time::sleep(Duration::from_millis(120)).await;
    assert!(matches!(p.wait_network_idle(Duration::from_millis(100)).await, Err(Error::Timeout(_))));
    fake.event("S1", "Page.frameNavigated", json!({"frame": {"id": "main", "url": "http://x.test/next"}}));
    p.wait_network_idle(Duration::from_secs(2)).await.unwrap();
    // A subframe navigating must not clear the main document's requests.
    fake.event("S1", "Network.requestWillBeSent", json!({"requestId": "sub", "type": "XHR"}));
    tokio::time::sleep(Duration::from_millis(120)).await;
    fake.event("S1", "Page.frameNavigated", json!({"frame": {"id": "sub", "parentId": "main", "url": "http://x.test/frame"}}));
    assert!(matches!(p.wait_network_idle(Duration::from_millis(100)).await, Err(Error::Timeout(_))));
}

#[tokio::test]
async fn worker_network_events_count_for_idle_and_auto_attach_resumes() {
    let fake = start(cdp_handler(|_| Ok(Value::Null))).await;
    let b = connect(&fake.http, Engine::Chromium).await.unwrap();
    let p = b.default_context().new_page().await.unwrap();
    let auto = fake.calls_of("Target.setAutoAttach");
    assert_eq!(auto.len(), 1);
    assert_eq!(auto[0].params["autoAttach"], true);
    assert_eq!(auto[0].params["waitForDebuggerOnStart"], true);
    assert_eq!(auto[0].params["flatten"], true);
    // The worker attaches paused; the driver enables Network and resumes it.
    fake.event("S1", "Target.attachedToTarget", json!({"sessionId": "W1", "targetInfo": {"type": "worker"}, "waitingForDebugger": true}));
    for _ in 0..100 {
        let enabled = fake.calls_of("Network.enable").iter().any(|c| c.session.as_deref() == Some("W1"));
        let resumed = fake.calls_of("Runtime.runIfWaitingForDebugger").iter().any(|c| c.session.as_deref() == Some("W1"));
        if enabled && resumed {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(fake.calls_of("Network.enable").iter().any(|c| c.session.as_deref() == Some("W1")));
    assert!(fake.calls_of("Runtime.runIfWaitingForDebugger").iter().any(|c| c.session.as_deref() == Some("W1")));
    // A dotless worker-script request starts on the page session and finishes on the worker session.
    fake.event("S1", "Network.requestWillBeSent", json!({"requestId": "worker-script", "type": "Script"}));
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert!(matches!(p.wait_network_idle(Duration::from_millis(150)).await, Err(Error::Timeout(_))));
    fake.event("W1", "Network.loadingFinished", json!({"requestId": "worker-script"}));
    p.wait_network_idle(Duration::from_secs(2)).await.unwrap();
    // A fetch inside the worker is tracked as page activity too.
    fake.event("W1", "Network.requestWillBeSent", json!({"requestId": "worker-fetch", "type": "Fetch"}));
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert!(matches!(p.wait_network_idle(Duration::from_millis(150)).await, Err(Error::Timeout(_))));
    fake.event("W1", "Network.loadingFinished", json!({"requestId": "worker-fetch"}));
    p.wait_network_idle(Duration::from_secs(2)).await.unwrap();
}

#[tokio::test]
async fn network_idle_on_closed_page_errors() {
    let fake = start(cdp_handler(|_| Ok(Value::Null))).await;
    let b = connect(&fake.http, Engine::Chromium).await.unwrap();
    let p = b.default_context().new_page().await.unwrap();
    fake.event("S1", "Target.detachedFromTarget", json!({"sessionId": "S1"}));
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(matches!(p.wait_network_idle(Duration::from_secs(1)).await, Err(Error::Closed)));
}

#[tokio::test]
async fn request_filter_fails_refused_requests_and_continues_the_rest() {
    let fake = start(cdp_handler(|_| Ok(Value::Null))).await;
    let b = connect(&fake.http, Engine::Chromium).await.unwrap();
    let p = b.default_context().new_page().await.unwrap();
    p.set_request_filter(Arc::new(|u: &str| !u.contains("evil.test"))).await.unwrap();
    assert_eq!(fake.calls_of("Fetch.enable").len(), 1);
    fake.event("S1", "Fetch.requestPaused", json!({"requestId": "r1", "request": {"url": "https://ok.test/a"}}));
    fake.event("S1", "Fetch.requestPaused", json!({"requestId": "r2", "request": {"url": "https://evil.test/steal?x=1"}}));
    // Another page's request is not ours to decide.
    fake.event("OTHER", "Fetch.requestPaused", json!({"requestId": "r3", "request": {"url": "https://evil.test/z"}}));
    tokio::time::sleep(Duration::from_millis(300)).await;
    let ids = |m: &str| fake.calls_of(m).iter().map(|c| c.params["requestId"].as_str().unwrap().to_string()).collect::<Vec<_>>();
    assert_eq!(ids("Fetch.continueRequest"), vec!["r1"]);
    assert_eq!(ids("Fetch.failRequest"), vec!["r2"]);
    assert_eq!(p.take_blocked(), vec!["https://evil.test/steal?x=1"]);
    assert!(p.take_blocked().is_empty());
}

#[tokio::test]
async fn new_context_denies_permissions_and_downloads() {
    let fake = start(cdp_handler(|_| Ok(Value::Null))).await;
    let b = connect(&fake.http, Engine::Chromium).await.unwrap();
    b.new_context().await.unwrap();
    let perms = fake.calls_of("Browser.setPermission");
    let names: Vec<&str> = perms.iter().map(|c| c.params["permission"]["name"].as_str().unwrap()).collect();
    for n in ["geolocation", "videoCapture", "audioCapture", "notifications", "clipboardReadWrite", "clipboardSanitizedWrite"] {
        assert!(names.contains(&n), "{n} not denied");
    }
    assert!(perms.iter().all(|c| c.params["setting"] == "denied" && c.params["browserContextId"] == "CTX1"));
    assert_eq!(fake.calls_of("Browser.setDownloadBehavior")[0].params["behavior"], "deny");
}

#[tokio::test]
async fn a_window_a_page_opens_is_closed_and_a_page_we_create_is_not() {
    let fake = start(cdp_handler(|_| Ok(Value::Null))).await;
    let b = connect(&fake.http, Engine::Chromium).await.unwrap();
    b.new_context().await.unwrap();
    let info = |id: &str, opener: Option<&str>, ctx: &str| json!({"targetInfo": {"targetId": id, "type": "page", "openerId": opener, "browserContextId": ctx}});
    fake.push(json!({"method": "Target.targetCreated", "params": info("OWN", None, "CTX1")}));
    fake.push(json!({"method": "Target.targetCreated", "params": info("POP", Some("OWN"), "CTX1")}));
    fake.push(json!({"method": "Target.targetCreated", "params": info("OTHER", Some("X"), "CTX2")}));
    tokio::time::sleep(Duration::from_millis(300)).await;
    let closed: Vec<String> = fake.calls_of("Target.closeTarget").iter().map(|c| c.params["targetId"].as_str().unwrap().to_string()).collect();
    assert_eq!(closed, vec!["POP"]);
}

#[tokio::test]
async fn an_isolated_context_never_falls_back_to_context_less_cookie_calls() {
    let h = cdp_handler(|_| Ok(Value::Null));
    let fake = start(move |c| match c.method.as_str() {
        "Storage.getCookies" | "Storage.setCookies" => (Reply::Err(-32601, "not found"), vec![]),
        _ => h(c),
    })
    .await;
    let b = connect(&fake.http, Engine::Chromium).await.unwrap();
    let ctx = b.new_context().await.unwrap();
    ctx.new_page().await.unwrap();
    let c = Cookie { name: "sid".into(), value: "1".into(), domain: "x.test".into(), path: "/".into(), expires: None, http_only: true, secure: false, same_site: None };
    assert!(matches!(ctx.cookies().await, Err(Error::Protocol { .. })));
    assert!(matches!(ctx.set_cookies(&[c]).await, Err(Error::Protocol { .. })));
    assert!(fake.calls_of("Network.getAllCookies").is_empty());
    assert!(fake.calls_of("Network.setCookies").is_empty());
}

/// Chromium swaps a frame's first empty document for the one it loads whenever that arrives, also between our two calls.
#[tokio::test]
async fn a_frame_whose_document_changes_while_it_is_entered_is_not_ready_yet() {
    let base = cdp_handler(|_| Ok(Value::Null));
    let resolved = Arc::new(Mutex::new(0));
    let fake = start(move |c| match c.method.as_str() {
        "Runtime.evaluate" if c.params["expression"] == "theFrame" => (Reply::ok(json!({"result": {"type": "object", "objectId": "E1"}})), vec![]),
        "DOM.describeNode" => (Reply::ok(json!({"node": {"nodeName": "IFRAME", "frameId": "F1", "contentDocument": {"backendNodeId": 7}}})), vec![]),
        "DOM.resolveNode" => {
            let mut n = resolved.lock().unwrap();
            *n += 1;
            match *n {
                1 => (Reply::Err(-32000, "Node with given id does not belong to the document"), vec![]),
                _ => (Reply::ok(json!({"object": {"objectId": "D2"}})), vec![]),
            }
        }
        _ => base(c),
    })
    .await;
    let b = connect(&fake.http, Engine::Chromium).await.unwrap();
    let p = b.default_context().new_page().await.unwrap();
    let limit = Duration::from_secs(20);
    assert!(matches!(p.enter_frame(None, "theFrame", limit).await, Ok(FrameLookup::NotReady)));
    assert!(matches!(p.enter_frame(None, "theFrame", limit).await, Ok(FrameLookup::Entered(_))));
}
