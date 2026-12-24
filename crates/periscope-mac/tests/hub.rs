//! The app's hub client against the real hub code: what the window shows and sends, asserted on the hub's side.
mod support;

use std::sync::{Arc, Mutex};
use std::time::Duration;

use periscope_mac::hub::{Address, Drive, Hub, HubError};
use periscope_mac::live::{Health, Link, LiveInput, LiveObserver};
use support::{AGENT, BUTTON, FIELD, FakeHub, OWNER};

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

fn hub(fake: &FakeHub, token: &str) -> Arc<Hub> {
    Hub::new(fake.address(), token.into()).unwrap()
}

fn address(scheme: &str, site: &str, path: &str) -> Address {
    Address {
        scheme: scheme.into(),
        sub: String::new(),
        site: site.into(),
        path: path.into(),
    }
}

/// Answers every connection with `answer` and gives back what was asked.
async fn answers(answer: Vec<u8>) -> (String, Arc<Mutex<Vec<String>>>) {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let at = format!("http://{}", l.local_addr().unwrap());
    let asked = Arc::new(Mutex::new(Vec::new()));
    let log = asked.clone();
    tokio::spawn(async move {
        while let Ok((mut s, _)) = l.accept().await {
            let mut buf = [0; 4096];
            let n = s.read(&mut buf).await.unwrap_or(0);
            log.lock().unwrap().push(String::from_utf8_lossy(&buf[..n]).to_lowercase());
            let _ = s.write_all(&answer).await;
        }
    });
    (at, asked)
}

fn middle([x, y, w, h]: [f64; 4]) -> LiveInput {
    LiveInput::Click {
        x: x + w / 2.0,
        y: y + h / 2.0,
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn signs_in_with_the_owner_token_only() {
    let fake = FakeHub::start(0);
    assert_eq!(hub(&fake, OWNER).sign_in().await, Ok(()));
    assert_eq!(hub(&fake, AGENT).sign_in().await, Err(HubError::AgentToken));
    assert_eq!(hub(&fake, "wrong").sign_in().await, Err(HubError::Refused));
    fake.down();
    assert_eq!(hub(&fake, OWNER).sign_in().await, Err(HubError::Unreachable));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_redirect_is_not_followed_with_the_token() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let other = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let front = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let (to, at) = (other.local_addr().unwrap(), front.local_addr().unwrap());
    tokio::spawn(async move {
        let (mut s, _) = front.accept().await.unwrap();
        let mut buf = [0; 2048];
        let _ = s.read(&mut buf).await;
        let _ = s
            .write_all(format!("HTTP/1.1 302 Found\r\nLocation: http://{to}/login\r\nContent-Length: 0\r\n\r\n").as_bytes())
            .await;
    });
    let hub = Hub::new(format!("http://{at}"), OWNER.into()).unwrap();
    assert_eq!(hub.sign_in().await, Err(HubError::NotAHub));
    let followed = tokio::time::timeout(Duration::from_millis(300), other.accept()).await;
    assert!(followed.is_err(), "the redirect was followed");
}

#[tokio::test(flavor = "multi_thread")]
async fn an_answer_larger_than_a_hub_gives_is_dropped() {
    let answer = |pad: usize| {
        let body = format!(r#"{{"tier":"owner","pad":"{}"}}"#, "x".repeat(pad));
        format!("HTTP/1.1 200 OK\r\nConnection: close\r\n\r\n{body}").into_bytes()
    };
    let (small, _) = answers(answer(1000)).await;
    assert_eq!(Hub::new(small, OWNER.into()).unwrap().sign_in().await, Ok(()));
    let (big, _) = answers(answer(5 << 20)).await;
    assert_eq!(Hub::new(big, OWNER.into()).unwrap().sign_in().await, Err(HubError::NotAHub));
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
    let (at, asked) = answers(answer).await;
    assert_eq!(Hub::new(at, OWNER.into()).unwrap().sign_in().await, Err(HubError::NotAHub));
    let asked = asked.lock().unwrap().join("");
    assert!(asked.starts_with("get /api/me") && !asked.contains("accept-encoding"), "{asked}");
}

/// Moves come all the time, so a delay counted from one says nothing about a click.
#[tokio::test(flavor = "multi_thread")]
async fn the_delay_is_not_counted_from_mouse_moves() {
    let fake = FakeHub::start(0);
    let id = fake.open("Order coffee beans", "https://shop.test/").await;
    let hub = hub(&fake, OWNER);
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
    let _tab = hub(&fake, OWNER).watch(id, seen.clone());
    let last = || seen.0.lock().unwrap().moved.last().cloned();
    until("the first address", || last() == Some(address("", "shop.test", ""))).await;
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
    let list = hub(&fake, OWNER).sessions().await.unwrap();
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
    let hub = hub(&fake, OWNER);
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
    let hub = hub(&fake, OWNER);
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
    let _tab = hub(&fake, OWNER).watch("nope".into(), seen.clone());
    until("ended", || {
        matches!(seen.0.lock().unwrap().links.last(), Some(Link::Ended { .. }))
    })
    .await;
    assert_eq!(seen.0.lock().unwrap().links.len(), 2);
}
