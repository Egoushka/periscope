//! The app's hub client against the real hub code: what the window shows and sends, asserted on the hub's side.
mod support;

use std::sync::{Arc, Mutex};
use std::time::Duration;

use periscope::devices::pairing_code;
use periscope_mac::device::{DeviceKey, Paired, Pairing};
use periscope_mac::api::HubError;
use periscope_mac::hub::{Address, Drive, Hub};
use periscope_mac::live::{Health, Link, LiveInput, LiveObserver};
use support::key::SoftKey;
use support::Plain;
use support::{BUTTON, FIELD, FakeHub};

#[derive(Default)]
struct Log {
    frames: Vec<Vec<u8>>,
    links: Vec<Link>,
    drives: Vec<Drive>,
    health: Vec<Health>,
    refused: Vec<String>,
    moved: Vec<Address>,
}

#[derive(Default)]
struct Watcher(Mutex<Log>);

impl LiveObserver for Watcher {
    fn frame(&self, jpeg: Vec<u8>) {
        self.0.lock().unwrap().frames.push(jpeg);
    }
    fn link(&self, link: Link) {
        self.0.lock().unwrap().links.push(link);
    }
    fn drive(&self, state: Drive) {
        self.0.lock().unwrap().drives.push(state);
    }
    fn health(&self, health: Health) {
        self.0.lock().unwrap().health.push(health);
    }
    fn refused(&self, reason: String) {
        self.0.lock().unwrap().refused.push(reason);
    }
    fn moved(&self, address: Address) {
        self.0.lock().unwrap().moved.push(address);
    }
}

async fn until(what: &str, mut ok: impl FnMut() -> bool) {
    for _ in 0..1500 {
        if ok() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("never happened: {what}");
}

/// Pairs `key` with the fake hub and returns the device id.
async fn pair(fake: &FakeHub, key: Arc<dyn DeviceKey>) -> String {
    let asking = Pairing::start(fake.address(), "Test Mac".into(), key, Arc::new(Plain)).await.unwrap();
    assert!(fake.accept(&asking.code()), "no pairing waits with the shown code");
    match asking.check().await {
        Ok(Paired::Accepted { device }) => device,
        other => panic!("{other:?}"),
    }
}

/// A paired app.
async fn paired(fake: &FakeHub) -> Arc<Hub> {
    let key: Arc<dyn DeviceKey> = Arc::new(SoftKey::new());
    let device = pair(fake, key.clone()).await;
    Hub::new(fake.address(), device, key, Arc::new(Plain)).unwrap()
}

/// A hub for one address with a key that was never paired there.
fn unpaired(at: String) -> Arc<Hub> {
    Hub::new(at, "dev1".into(), Arc::new(SoftKey::new()), Arc::new(Plain)).unwrap()
}

fn address(scheme: &str, site: &str, path: &str) -> Address {
    Address {
        scheme: scheme.into(),
        sub: String::new(),
        site: site.into(),
        path: path.into(),
    }
}

type Asked = Arc<Mutex<Vec<String>>>;

/// A stand-in that answers by the first line of each request and keeps what was asked, in small letters.
async fn scripted(answer: impl Fn(&str) -> Vec<u8> + Send + 'static) -> (String, Asked) {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let at = format!("http://{}", l.local_addr().unwrap());
    let asked = Asked::default();
    let log = asked.clone();
    tokio::spawn(async move {
        while let Ok((mut s, _)) = l.accept().await {
            let mut buf = [0; 4096];
            let n = s.read(&mut buf).await.unwrap_or(0);
            let request = String::from_utf8_lossy(&buf[..n]).to_lowercase();
            let reply = answer(request.lines().next().unwrap_or_default());
            log.lock().unwrap().push(request);
            let _ = s.write_all(&reply).await;
        }
    });
    (at, asked)
}

fn ok(body: &str) -> Vec<u8> {
    format!("HTTP/1.1 200 OK\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{body}", body.len()).into_bytes()
}

/// The sign-in half of a hub; `None` for any other request.
fn signin_answer(line: &str, expires_in: u64) -> Option<Vec<u8>> {
    if line.starts_with("post /api/devices/dev1/challenge") {
        Some(ok(r#"{"challenge":"c1"}"#))
    } else if line.starts_with("post /api/devices/dev1/signin") {
        Some(ok(&format!(r#"{{"token":"psd_abc","expiresIn":{expires_in}}}"#)))
    } else {
        None
    }
}

fn middle([x, y, w, h]: [f64; 4]) -> LiveInput {
    LiveInput::Click {
        x: x + w / 2.0,
        y: y + h / 2.0,
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn pairs_once_and_signs_in_again_with_no_question() {
    let fake = FakeHub::start(0);
    let key: Arc<dyn DeviceKey> = Arc::new(SoftKey::new());
    let asking = Pairing::start(fake.address(), "Test Mac".into(), key.clone(), Arc::new(Plain)).await.unwrap();
    let code = asking.code();
    assert!(code.len() == 14 && code.bytes().all(|b| b"BCDFGHJKLMNPQRSTVWXZ".contains(&b)), "{code}");
    assert_eq!(asking.page(), format!("{}/devices", fake.address()));
    assert_eq!(asking.clone().check().await, Ok(Paired::Waiting));
    assert!(fake.accept(&code));
    let Ok(Paired::Accepted { device }) = asking.check().await else {
        panic!("not accepted");
    };
    for start in 1..=2 {
        let hub = Hub::new(fake.address(), device.clone(), key.clone(), Arc::new(Plain)).unwrap();
        assert_eq!(hub.sign_in().await, Ok("owner".into()), "start {start}");
    }
    let hub = Hub::new(fake.address(), device, key, Arc::new(Plain)).unwrap();
    fake.down();
    assert!(matches!(hub.sign_in().await, Err(HubError::Unreachable(_))));
}

/// A name the Mac gives itself cannot break the hub's page, and never stops a pairing.
#[tokio::test(flavor = "multi_thread")]
async fn any_name_the_mac_has_is_accepted() {
    let fake = FakeHub::start(0);
    for name in ["", "  ", "Mac\nSafe\u{202e}", &"ї".repeat(200)] {
        Pairing::start(fake.address(), name.into(), Arc::new(SoftKey::new()), Arc::new(Plain))
            .await
            .unwrap_or_else(|e| panic!("{name:?}: {e}"));
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_key_the_hub_does_not_know_is_refused() {
    let fake = FakeHub::start(0);
    let device = pair(&fake, Arc::new(SoftKey::new())).await;
    let other = Hub::new(fake.address(), device, Arc::new(SoftKey::new()), Arc::new(Plain)).unwrap();
    assert_eq!(other.sign_in().await, Err(HubError::Refused));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_mac_removed_on_the_hub_is_told_so() {
    let fake = FakeHub::start(0);
    let id = fake.open("Order coffee beans", "https://shop.test/").await;
    let hub = paired(&fake).await;
    assert_eq!(hub.clone().sign_in().await, Ok("owner".into()));
    let seen = Arc::new(Watcher::default());
    let _tab = hub.clone().watch(id, seen.clone());
    until("a first frame", || !seen.0.lock().unwrap().frames.is_empty()).await;
    fake.remove_devices();
    let words = HubError::Removed.to_string();
    until("the socket says why it ended", || {
        seen.0.lock().unwrap().links.last() == Some(&Link::Ended { why: words.clone() })
    })
    .await;
    assert_eq!(hub.clone().sessions().await, Err(HubError::Removed));
    assert!(words.contains("removed on the hub"), "{words}");
}

/// The code is the Mac's own, made from its key: whatever answers cannot choose it, and a second start shows it again.
#[tokio::test(flavor = "multi_thread")]
async fn the_code_is_made_from_this_macs_key() {
    let fake = FakeHub::start(0);
    let key: Arc<dyn DeviceKey> = Arc::new(SoftKey::new());
    let start = || Pairing::start(fake.address(), "Test Mac".into(), key.clone(), Arc::new(Plain));
    let first = start().await.unwrap();
    assert_eq!(first.code(), pairing_code(&key.public_key()));
    assert_eq!(start().await.unwrap().code(), first.code());

    // A hub that answers for another code changes nothing on this screen.
    let at = Arc::new(Mutex::new(String::new()));
    let named = at.clone();
    let (relay, asked) = scripted(move |_| {
        ok(&format!(r#"{{"id":"p1","origin":"{}","code":"BBBBBBBBBB"}}"#, named.lock().unwrap()))
    })
    .await;
    *at.lock().unwrap() = relay.clone();
    let through = Pairing::start(relay, "Test Mac".into(), key.clone(), Arc::new(Plain)).await.unwrap();
    assert_eq!(through.code(), pairing_code(&key.public_key()));
    assert!(!asked.lock().unwrap()[0].contains("\"code\""), "the app sends no code");
}

/// Whose account this Mac joined, so the person can see that it is theirs.
#[tokio::test(flavor = "multi_thread")]
async fn a_sign_in_says_whose_account_it_is() {
    for (answer, want) in [
        (r#"{"tier":"device","person":"anna@home.example"}"#, Ok("anna@home.example".to_string())),
        (r#"{"tier":"device","person":"anna\nThe hub's owner"}"#, Err(HubError::NotAHub)),
        (r#"{"tier":"device"}"#, Err(HubError::NotAHub)),
    ] {
        let (at, _) = scripted(move |line| signin_answer(line, 900).unwrap_or_else(|| ok(answer))).await;
        assert_eq!(unpaired(at).sign_in().await, want, "{answer}");
    }
}

/// A challenge can be spent before the Mac answers it (the hub restarted, or someone else used up its place), so one
/// refusal is answered with a fresh challenge; a second one is believed.
#[tokio::test(flavor = "multi_thread")]
async fn a_refused_challenge_is_tried_once_more() {
    for (refusals, want, tries) in [(1, Ok("owner".to_string()), 2), (5, Err(HubError::Refused), 2)] {
        let calls = std::sync::atomic::AtomicUsize::new(0);
        let (at, asked) = scripted(move |line| {
            if line.starts_with("post /api/devices/dev1/signin")
                && calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst) < refusals
            {
                return b"HTTP/1.1 401 Unauthorized\r\nConnection: close\r\nContent-Length: 0\r\n\r\n".to_vec();
            }
            signin_answer(line, 900).unwrap_or_else(|| ok(r#"{"tier":"device","person":"owner"}"#))
        })
        .await;
        assert_eq!(unpaired(at).sign_in().await, want);
        let challenges = asked.lock().unwrap().iter().filter(|r| r.contains("/challenge ")).count();
        assert_eq!(challenges, tries, "after {refusals} refusals");
    }
}

/// The app is a device or nothing: a route that signs requests in as someone else is refused.
#[tokio::test(flavor = "multi_thread")]
async fn only_a_device_sign_in_is_accepted() {
    for tier in ["owner", "agent"] {
        let (at, _) = scripted(move |line| {
            signin_answer(line, 900).unwrap_or_else(|| ok(&format!(r#"{{"tier":"{tier}"}}"#)))
        })
        .await;
        assert_eq!(unpaired(at).sign_in().await, Err(HubError::NotDevice), "{tier}");
    }
}

/// A hub that restarted has forgotten every sign-in; the key makes another without a word to the person.
#[tokio::test(flavor = "multi_thread")]
async fn a_forgotten_sign_in_is_made_again() {
    let calls = std::sync::atomic::AtomicUsize::new(0);
    let (at, asked) = scripted(move |line| {
        signin_answer(line, 900).unwrap_or_else(|| match calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst) {
            0 => b"HTTP/1.1 401 Unauthorized\r\nConnection: close\r\nContent-Length: 0\r\n\r\n".to_vec(),
            _ => ok("[]"),
        })
    })
    .await;
    assert_eq!(unpaired(at).sessions().await, Ok(vec![]));
    let signins = asked.lock().unwrap().iter().filter(|r| r.contains("/signin ")).count();
    assert_eq!(signins, 2);
}

/// The hub closes a live socket when its sign-in ends. The app makes a new one without calling the link lost.
#[tokio::test(flavor = "multi_thread")]
async fn a_sign_in_that_ran_out_is_renewed_quietly() {
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let at = format!("http://{}", l.local_addr().unwrap());
    tokio::spawn(async move {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        while let Ok((mut s, _)) = l.accept().await {
            tokio::spawn(async move {
                let mut head = [0; 4096];
                let n = s.peek(&mut head).await.unwrap_or(0);
                let request = String::from_utf8_lossy(&head[..n]).to_lowercase();
                if let Some(reply) = signin_answer(request.lines().next().unwrap_or_default(), 1) {
                    let _ = s.read(&mut head).await;
                    let _ = s.write_all(&reply).await;
                } else {
                    let mut ws = tokio_tungstenite::accept_async(s).await.unwrap();
                    tokio::time::sleep(Duration::from_secs(1)).await;
                    let _ = ws.close(None).await;
                }
            });
        }
    });
    let seen = Arc::new(Watcher::default());
    let _tab = unpaired(at).watch("tab".into(), seen.clone());
    let count = |l: Link| seen.0.lock().unwrap().links.iter().filter(|x| **x == l).count();
    until("live a second time", || count(Link::Live) >= 2).await;
    assert_eq!((count(Link::Lost), count(Link::Connecting)), (0, 1));
}

/// A renewal that takes long leaves an old picture on the screen, so the window must not go on saying live.
#[tokio::test(flavor = "multi_thread")]
async fn a_slow_renewal_is_not_called_live() {
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let at = format!("http://{}", l.local_addr().unwrap());
    tokio::spawn(async move {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let challenges = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        while let Ok((mut s, _)) = l.accept().await {
            let challenges = challenges.clone();
            tokio::spawn(async move {
                let mut head = [0; 4096];
                let n = s.peek(&mut head).await.unwrap_or(0);
                let request = String::from_utf8_lossy(&head[..n]).to_lowercase();
                let line = request.lines().next().unwrap_or_default();
                if let Some(reply) = signin_answer(line, 1) {
                    let _ = s.read(&mut head).await;
                    // Every sign-in after the first is slow to come.
                    if line.contains("/challenge")
                        && challenges.fetch_add(1, std::sync::atomic::Ordering::SeqCst) > 0
                    {
                        tokio::time::sleep(Duration::from_secs(3)).await;
                    }
                    let _ = s.write_all(&reply).await;
                } else {
                    let mut ws = tokio_tungstenite::accept_async(s).await.unwrap();
                    tokio::time::sleep(Duration::from_secs(1)).await;
                    let _ = ws.close(None).await;
                }
            });
        }
    });
    let seen = Arc::new(Watcher::default());
    let _tab = unpaired(at).watch("tab".into(), seen.clone());
    let links = || seen.0.lock().unwrap().links.clone();
    until("live a second time", || links().iter().filter(|x| **x == Link::Live).count() >= 2).await;
    assert_eq!(links(), [Link::Connecting, Link::Live, Link::Connecting, Link::Live]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_redirect_is_not_followed() {
    let other = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let to = other.local_addr().unwrap();
    let (at, _) = scripted(move |_| {
        format!("HTTP/1.1 302 Found\r\nLocation: http://{to}/login\r\nContent-Length: 0\r\n\r\n").into_bytes()
    })
    .await;
    assert_eq!(unpaired(at).sign_in().await, Err(HubError::NotAHub));
    let followed = tokio::time::timeout(Duration::from_millis(300), other.accept()).await;
    assert!(followed.is_err(), "the redirect was followed");
}

#[tokio::test(flavor = "multi_thread")]
async fn an_answer_larger_than_a_hub_gives_is_dropped() {
    let hub = |pad: usize| async move {
        let body = format!(r#"{{"tier":"device","person":"owner","pad":"{}"}}"#, "x".repeat(pad));
        let (at, _) = scripted(move |line| signin_answer(line, 900).unwrap_or_else(|| ok(&body))).await;
        unpaired(at)
    };
    assert_eq!(hub(1000).await.sign_in().await, Ok("owner".into()));
    assert_eq!(hub(5 << 20).await.sign_in().await, Err(HubError::NotAHub));
}

/// A few kilobytes of gzip can hold gigabytes, so none is asked for and none is opened.
#[tokio::test(flavor = "multi_thread")]
async fn a_compressed_answer_is_not_opened() {
    // gzip of {"tier":"owner"}
    let zipped: &[u8] = &[31, 139, 8, 0, 0, 0, 0, 0, 2, 255, 171, 86, 42, 201, 76, 45, 82, 178, 82, 202, 47, 207, 3, 210, 181, 0, 65, 132, 235, 241, 16, 0, 0, 0];
    let mut answer =
        format!("HTTP/1.1 200 OK\r\nContent-Encoding: gzip\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", zipped.len())
            .into_bytes();
    answer.extend_from_slice(zipped);
    let (at, asked) = scripted(move |_| answer.clone()).await;
    assert_eq!(unpaired(at).sign_in().await, Err(HubError::NotAHub));
    let asked = asked.lock().unwrap().join("");
    assert!(asked.starts_with("post /api/devices/dev1/challenge") && !asked.contains("accept-encoding"), "{asked}");
}

/// Moves come all the time, so a delay counted from one says nothing about a click.
#[tokio::test(flavor = "multi_thread")]
async fn the_delay_is_not_counted_from_mouse_moves() {
    let fake = FakeHub::start(0);
    let id = fake.open("Order coffee beans", "https://shop.test/").await;
    let hub = paired(&fake).await;
    hub.clone().take_over(id.clone()).await.unwrap();
    let seen = Arc::new(Watcher::default());
    let tab = hub.watch(id, seen.clone());
    until("a first frame", || !seen.0.lock().unwrap().frames.is_empty()).await;
    assert!(tab.pointer(LiveInput::Move { x: 5.0, y: 5.0 }));
    until("a frame after the move and the next measurement", || {
        let s = seen.0.lock().unwrap();
        s.frames.len() > 2 && s.health.len() > 1
    })
    .await;
    assert!(seen.0.lock().unwrap().health.iter().all(|h| h.input_to_frame_ms.is_none()));
}

/// The page goes somewhere else without a new picture, and the window is told.
#[tokio::test(flavor = "multi_thread")]
async fn a_new_address_is_told_at_once_and_an_unknown_one_is_blank() {
    let fake = FakeHub::start(0);
    let id = fake.open("Order coffee beans", "https://shop.test/").await;
    let seen = Arc::new(Watcher::default());
    let _tab = paired(&fake).await.watch(id, seen.clone());
    let last = || seen.0.lock().unwrap().moved.last().cloned();
    until("the first address", || last() == Some(address("", "shop.test", ""))).await;
    // The first frame is drawn inside the hub's live socket and holds the next address back; the clock starts after it.
    until("the first picture", || !seen.0.lock().unwrap().frames.is_empty()).await;
    fake.go(0, "http://other.test/pay?token=s3cret");
    let since = std::time::Instant::now();
    until("the next address", || last() == Some(address("http://", "other.test", "/pay"))).await;
    assert!(since.elapsed() < Duration::from_millis(1500), "{:?}", since.elapsed());
    fake.go(0, "");
    until("no address", || last() == Some(Address::default())).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn the_list_has_no_query() {
    let fake = FakeHub::start(0);
    fake.open("Order coffee beans", "https://shop.test/checkout?token=s3cret#s3cret").await;
    let list = paired(&fake).await.sessions().await.unwrap();
    assert_eq!(list.len(), 1);
    assert_eq!(list[0].purpose, "Order coffee beans");
    assert_eq!(list[0].address, address("", "shop.test", "/checkout"));
    assert_eq!((list[0].state, list[0].yours, list[0].has_picture), (Drive::Agent, false, true));
    assert!(!format!("{list:?}").contains("s3cret"));
}

/// B1: a click and a typed word in the app change the page, and only while the person drives.
#[tokio::test(flavor = "multi_thread")]
async fn a_click_and_a_typed_word_change_the_page() {
    let fake = FakeHub::start(0);
    let id = fake.open("Order coffee beans", "https://shop.test/").await;
    let hub = paired(&fake).await;
    let seen = Arc::new(Watcher::default());
    let tab = hub.clone().watch(id.clone(), seen.clone());
    until("a first frame", || !seen.0.lock().unwrap().frames.is_empty()).await;
    let first = seen.0.lock().unwrap().frames[0].clone();
    assert_eq!(&first[..3], [0xff, 0xd8, 0xff], "a frame is a JPEG");

    assert!(tab.pointer(middle(BUTTON)));
    until("a refusal while the agent drives", || !seen.0.lock().unwrap().refused.is_empty()).await;
    assert!(!fake.seen(0).saved);

    let row = hub.clone().take_over(id.clone()).await.unwrap();
    assert!(row.yours);
    until("the socket says who drives", || {
        seen.0.lock().unwrap().drives.last() == Some(&Drive::You)
    })
    .await;
    assert!(tab.pointer(middle(FIELD)));
    assert!(tab.text("Lviv, вул. 5x".into()));
    assert!(tab.key("Backspace".into()));
    assert!(tab.pointer(LiveInput::Scroll { x: 9.0, y: 9.0, dx: 0.0, dy: 40.0 }));
    assert!(tab.pointer(middle(BUTTON)));
    until("the page is saved", || fake.seen(0).saved).await;
    let page = fake.seen(0);
    assert_eq!(page.typed, "Lviv, вул. 5");
    assert_eq!(page.clicks, [[436.0, 296.0], [148.0, 456.0]]);
    assert_eq!(page.scrolled, 40.0);
    until("the picture changed", || {
        seen.0.lock().unwrap().frames.last() != Some(&first)
    })
    .await;
    until("a second with frames in it", || {
        seen.0.lock().unwrap().health.iter().any(|h| h.frames_per_second > 0)
    })
    .await;
    until("a measured delay", || {
        seen.0.lock().unwrap().health.iter().any(|h| h.input_to_frame_ms.is_some())
    })
    .await;

    assert!(!hub.hand_back(id).await.unwrap().yours);
    tab.close();
    assert!(!tab.key("Enter".into()));
}

#[tokio::test(flavor = "multi_thread")]
async fn reconnects_and_delivers_nothing_typed_while_the_link_was_down() {
    let fake = FakeHub::start(0);
    let id = fake.open("Order coffee beans", "https://shop.test/").await;
    let hub = paired(&fake).await;
    hub.clone().take_over(id.clone()).await.unwrap();
    let seen = Arc::new(Watcher::default());
    let tab = hub.watch(id, seen.clone());
    let count = |l: Link| seen.0.lock().unwrap().links.iter().filter(|x| **x == l).count();
    until("live", || count(Link::Live) == 1).await;
    fake.down();
    until("lost", || count(Link::Lost) >= 1).await;
    assert!(!tab.pointer(middle(BUTTON)), "a click on a broken link is refused");
    fake.up();
    until("live again", || count(Link::Live) == 2).await;
    assert!(tab.pointer(middle(FIELD)));
    until("the later click", || fake.seen(0).focused).await;
    assert!(!fake.seen(0).saved);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_tab_that_is_gone_ends_and_is_not_retried() {
    let fake = FakeHub::start(0);
    let seen = Arc::new(Watcher::default());
    let _tab = paired(&fake).await.watch("nope".into(), seen.clone());
    until("ended", || {
        matches!(seen.0.lock().unwrap().links.last(), Some(Link::Ended { .. }))
    })
    .await;
    assert_eq!(seen.0.lock().unwrap().links.len(), 2);
}
