//! The way to a hub that this Mac's proxy settings give: SOCKS5, HTTP CONNECT and direct, with TLS to the hub on each.
//! A file of its own: the test's certificate authority is named in the environment of the whole process.
// The fake hub serves the other test files too.
#[allow(dead_code)]
mod support;

use std::io;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use periscope_mac::device::{DeviceKey, Paired, Pairing};
use periscope_mac::api::HubError;
use periscope_mac::hub::Hub;
use periscope_mac::live::{Health, Link, LiveObserver};
use periscope_mac::route::{Route, SystemRoutes};
use rcgen::{BasicConstraints, CertificateParams, IsCa, Issuer, KeyPair};
use rustls::pki_types::{CertificateDer, PrivatePkcs8KeyDer};
use support::FakeHub;
use support::key::SoftKey;
use tokio::io::{AsyncReadExt, AsyncWriteExt, copy_bidirectional};
use tokio::net::{TcpListener, TcpStream};
use tokio::task::{JoinHandle, JoinSet};
use tokio_rustls::TlsAcceptor;

/// A name no resolver knows: only a proxy that is given the name can reach it.
const NAME: &str = "hub.test";

struct Authority {
    trusted: Issuer<'static, KeyPair>,
    _file: tempfile::NamedTempFile,
}

fn issuer() -> (Issuer<'static, KeyPair>, String) {
    let mut params = CertificateParams::new(Vec::<String>::new()).unwrap();
    params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
    let key = KeyPair::generate().unwrap();
    let pem = params.self_signed(&key).unwrap().pem();
    (Issuer::new(params, key), pem)
}

/// The one authority this process trusts, and environment proxies that would lead nowhere if they were followed.
fn authority() -> &'static Authority {
    static A: OnceLock<Authority> = OnceLock::new();
    A.get_or_init(|| {
        let (trusted, pem) = issuer();
        let file = tempfile::NamedTempFile::new().unwrap();
        std::fs::write(file.path(), pem).unwrap();
        // SAFETY: every test calls this before it starts a runtime, and the others wait here.
        unsafe {
            std::env::set_var("SSL_CERT_FILE", file.path());
            for name in ["HTTPS_PROXY", "https_proxy", "ALL_PROXY", "all_proxy"] {
                std::env::set_var(name, "http://127.0.0.1:1");
            }
        }
        Authority { trusted, _file: file }
    })
}

fn run<F: Future<Output = ()>>(test: impl FnOnce() -> F) {
    authority();
    tokio::runtime::Runtime::new().unwrap().block_on(test());
}

// The provider the app itself uses (src/api.rs).
#[allow(deprecated)]
fn acceptor(name: &str, by: &Issuer<'static, KeyPair>) -> TlsAcceptor {
    let key = KeyPair::generate().unwrap();
    let cert: CertificateDer<'static> = CertificateParams::new(vec![name.to_string()])
        .unwrap()
        .signed_by(&key, by)
        .unwrap()
        .der()
        .clone();
    let config = rustls::ServerConfig::builder_with_provider(Arc::new(rustls::crypto::ring::default_provider()))
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(vec![cert], PrivatePkcs8KeyDer::from(key.serialize_der()).into())
        .unwrap();
    TlsAcceptor::from(Arc::new(config))
}

async fn bind() -> (TcpListener, u16) {
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = l.local_addr().unwrap().port();
    (l, port)
}

/// A server that runs until it is dropped, with every connection it holds.
struct Server {
    port: u16,
    /// What it was asked, one line each.
    asked: Arc<Mutex<Vec<String>>>,
    task: JoinHandle<()>,
}

impl Drop for Server {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl Server {
    fn asked(&self) -> Vec<String> {
        self.asked.lock().unwrap().clone()
    }

    fn serve<F>(
        listener: TcpListener,
        port: u16,
        each: impl Fn(TcpStream, Arc<Mutex<Vec<String>>>) -> F + Send + 'static,
    ) -> Server
    where
        F: Future<Output = io::Result<()>> + Send + 'static,
    {
        let asked: Arc<Mutex<Vec<String>>> = Arc::default();
        let log = asked.clone();
        let task = tokio::spawn(async move {
            let mut held = JoinSet::new();
            while let Ok((s, _)) = listener.accept().await {
                held.spawn(each(s, log.clone()));
            }
        });
        Server { port, asked, task }
    }
}

/// Ends TLS as what stands in front of a real hub does, then hands the bytes on. Logs the request lines it saw begin.
fn front(listener: TcpListener, port: u16, tls: TlsAcceptor, to: SocketAddr) -> Server {
    Server::serve(listener, port, move |s, log| {
        let tls = tls.clone();
        async move {
            let mut s = tls.accept(s).await?;
            let mut up = TcpStream::connect(to).await?;
            let mut first = [0; 4096];
            let n = s.read(&mut first).await?;
            log.lock()
                .unwrap()
                .push(String::from_utf8_lossy(&first[..n]).lines().next().unwrap_or("").into());
            up.write_all(&first[..n]).await?;
            copy_bidirectional(&mut s, &mut up).await?;
            Ok(())
        }
    })
}

/// A SOCKS5 proxy without a password. It takes a name, never an address, and leads every name to `to`.
async fn socks(to: SocketAddr) -> Server {
    let (l, port) = bind().await;
    Server::serve(l, port, move |mut s, log| async move {
        let mut hello = [0; 2];
        s.read_exact(&mut hello).await?;
        s.read_exact(&mut vec![0; hello[1] as usize]).await?;
        s.write_all(&[5, 0]).await?;
        let mut head = [0; 4];
        s.read_exact(&mut head).await?;
        if head[3] != 3 {
            log.lock().unwrap().push("asked by address".into());
            return s.write_all(&[5, 8, 0, 1, 0, 0, 0, 0, 0, 0]).await;
        }
        let mut name = vec![0; s.read_u8().await? as usize];
        s.read_exact(&mut name).await?;
        let port = s.read_u16().await?;
        log.lock()
            .unwrap()
            .push(format!("{}:{port}", String::from_utf8_lossy(&name)));
        let mut up = TcpStream::connect(to).await?;
        s.write_all(&[5, 0, 0, 1, 0, 0, 0, 0, 0, 0]).await?;
        copy_bidirectional(&mut s, &mut up).await?;
        Ok(())
    })
}

/// Reads up to the end of a request's head.
async fn head(s: &mut TcpStream) -> io::Result<String> {
    let mut head = Vec::new();
    while !head.ends_with(b"\r\n\r\n") {
        head.push(s.read_u8().await?);
    }
    Ok(String::from_utf8_lossy(&head).into_owned())
}

/// An HTTP proxy that takes CONNECT.
async fn connect_proxy(to: SocketAddr) -> Server {
    let (l, port) = bind().await;
    Server::serve(l, port, move |mut s, log| async move {
        let line = head(&mut s).await?.lines().next().unwrap_or("").to_string();
        let ok = line.starts_with("CONNECT ");
        log.lock().unwrap().push(line);
        if !ok {
            return s.write_all(b"HTTP/1.1 405 Method Not Allowed\r\n\r\n").await;
        }
        let mut up = TcpStream::connect(to).await?;
        s.write_all(b"HTTP/1.1 200 Connection established\r\n\r\n").await?;
        copy_bidirectional(&mut s, &mut up).await?;
        Ok(())
    })
}

/// A port with nothing behind it.
async fn nobody() -> u16 {
    bind().await.1
}

fn via_socks(port: u16) -> Route {
    Route::Socks {
        host: "127.0.0.1".into(),
        port,
    }
}

/// What the Mac says, and how often it was asked.
struct Mac {
    says: Mutex<Vec<Route>>,
    times: AtomicUsize,
}

impl Mac {
    fn says(says: Vec<Route>) -> Arc<Mac> {
        Arc::new(Mac {
            says: Mutex::new(says),
            times: AtomicUsize::new(0),
        })
    }
}

impl SystemRoutes for Mac {
    fn routes(&self, url: String) -> Vec<Route> {
        // The script of a person's settings sees the hub and nothing of what is asked of it.
        assert!(url.ends_with('/') && url.matches('/').count() == 3, "{url}");
        self.times.fetch_add(1, Ordering::SeqCst);
        self.says.lock().unwrap().clone()
    }
}

/// A real hub behind TLS, known as `origin`.
struct World {
    fake: FakeHub,
    front: Server,
    origin: String,
}

impl World {
    async fn start(name: &str) -> World {
        let (l, port) = bind().await;
        let origin = if name == "localhost" {
            format!("https://localhost:{port}")
        } else {
            format!("https://{name}")
        };
        let fake = FakeHub::published(0, Some(&origin));
        let to = fake.address().trim_start_matches("http://").parse().unwrap();
        let front = front(l, port, acceptor(name, &authority().trusted), to);
        World { fake, front, origin }
    }

    fn at(&self) -> SocketAddr {
        SocketAddr::from(([127, 0, 0, 1], self.front.port))
    }

    async fn paired(&self, mac: &Arc<Mac>) -> Arc<Hub> {
        let key: Arc<dyn DeviceKey> = Arc::new(SoftKey::new());
        let asking = Pairing::start(self.origin.clone(), "Test Mac".into(), key.clone(), mac.clone())
            .await
            .unwrap();
        assert!(self.fake.accept(&asking.code()), "no pairing waits with the shown code");
        let Ok(Paired::Accepted { device }) = asking.check().await else {
            panic!("not accepted")
        };
        Hub::new(self.origin.clone(), device, key, mac.clone()).unwrap()
    }
}

fn ask(address: &str, mac: &Arc<Mac>) -> impl Future<Output = Result<Arc<Pairing>, HubError>> {
    Pairing::start(address.into(), "Test Mac".into(), Arc::new(SoftKey::new()), mac.clone())
}

async fn refusal(address: &str, mac: &Arc<Mac>) -> String {
    match ask(address, mac).await {
        Err(e @ HubError::Unreachable(_)) => e.to_string(),
        Err(e) => panic!("{e:?}"),
        Ok(_) => panic!("the hub was reached"),
    }
}

#[derive(Default)]
struct Watcher(Mutex<(usize, Vec<Link>)>);

impl LiveObserver for Watcher {
    fn frame(&self, _: Vec<u8>) {
        self.0.lock().unwrap().0 += 1;
    }
    fn link(&self, link: Link) {
        self.0.lock().unwrap().1.push(link);
    }
    fn drive(&self, _: periscope_mac::hub::Drive) {}
    fn health(&self, _: Health) {}
    fn refused(&self, _: String) {}
    fn moved(&self, _: periscope_mac::hub::Address) {}
}

async fn pairs_asks_and_watches(world: &World, mac: &Arc<Mac>) {
    let hub = world.paired(mac).await;
    assert_eq!(hub.clone().sign_in().await.as_deref(), Ok("owner"));
    let tab = world.fake.open("read the news", "https://example.com/").await;
    assert_eq!(hub.clone().sessions().await.unwrap().len(), 1);
    assert!(hub.clone().take_over(tab.clone()).await.unwrap().yours);
    let seen = Arc::new(Watcher::default());
    let live = hub.watch(tab, seen.clone());
    for _ in 0..1500 {
        if seen.0.lock().unwrap().0 > 0 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let got = seen.0.lock().unwrap();
    assert!(got.0 > 0 && got.1.contains(&Link::Live), "no picture: {:?}", got.1);
    live.close();
}

#[test]
fn socks_gets_the_name_for_pairing_requests_and_the_live_socket() {
    run(|| async {
        let world = World::start(NAME).await;
        let proxy = socks(world.at()).await;
        let mac = Mac::says(vec![via_socks(proxy.port)]);
        pairs_asks_and_watches(&world, &mac).await;
        let asked = proxy.asked();
        assert!(
            asked.len() >= 2 && asked.iter().all(|a| a == "hub.test:443"),
            "{asked:?}"
        );
        assert!(
            world.front.asked().iter().any(|l| l.contains("/live ")),
            "the live socket went another way"
        );
    });
}

#[test]
fn an_http_proxy_is_asked_with_connect_only() {
    run(|| async {
        let world = World::start(NAME).await;
        let proxy = connect_proxy(world.at()).await;
        let mac = Mac::says(vec![Route::Http {
            host: "127.0.0.1".into(),
            port: proxy.port,
        }]);
        pairs_asks_and_watches(&world, &mac).await;
        let asked = proxy.asked();
        assert!(
            asked.len() >= 2 && asked.iter().all(|a| a == "CONNECT hub.test:443 HTTP/1.1"),
            "{asked:?}"
        );
    });
}

#[test]
fn a_dead_proxy_is_passed_over_for_direct() {
    run(|| async {
        let world = World::start("localhost").await;
        let mac = Mac::says(vec![via_socks(nobody().await), Route::Direct]);
        pairs_asks_and_watches(&world, &mac).await;
    });
}

#[test]
fn settings_that_cannot_be_read_still_try_direct() {
    run(|| async {
        let world = World::start("localhost").await;
        world.paired(&Mac::says(vec![Route::Unread])).await;
        let said = refusal("https://hub.test", &Mac::says(vec![Route::Unread])).await;
        assert!(said.contains("proxy settings could not be read"), "{said}");
    });
}

#[test]
fn a_dead_or_silent_first_route_sends_a_post_once() {
    run(|| async {
        let world = World::start(NAME).await;
        let proxy = socks(world.at()).await;
        // Takes the connection and says nothing.
        let (l, port) = bind().await;
        let silent = Server::serve(l, port, |mut s, _| async move {
            s.read_to_end(&mut Vec::new()).await.map(|_| ())
        });
        let mac = Mac::says(vec![
            via_socks(nobody().await),
            via_socks(silent.port),
            via_socks(proxy.port),
        ]);
        ask(&world.origin, &mac).await.map(|_| ()).unwrap();
        assert_eq!(world.fake.state.auth.devices().waiting().len(), 1);
        assert_eq!(world.front.asked().iter().filter(|l| l.starts_with("POST ")).count(), 1);
    });
}

#[test]
fn a_request_that_was_sent_is_not_sent_again_on_the_next_route() {
    run(|| async {
        let world = World::start(NAME).await;
        // Takes the request and hangs up without an answer.
        let (l, port) = bind().await;
        let tls = acceptor(NAME, &authority().trusted);
        let deaf = Server::serve(l, port, move |s, log| {
            let tls = tls.clone();
            async move {
                let mut s = tls.accept(s).await?;
                let mut first = [0; 4096];
                let n = s.read(&mut first).await?;
                log.lock()
                    .unwrap()
                    .push(String::from_utf8_lossy(&first[..n]).lines().next().unwrap_or("").into());
                Ok(())
            }
        });
        let first = socks(SocketAddr::from(([127, 0, 0, 1], deaf.port))).await;
        let second = socks(world.at()).await;
        let mac = Mac::says(vec![via_socks(first.port), via_socks(second.port)]);
        refusal(&world.origin, &mac).await;
        assert_eq!(deaf.asked(), ["POST /api/devices/pairings HTTP/1.1"]);
        assert_eq!(second.asked(), Vec::<String>::new());
    });
}

#[test]
fn a_certificate_that_is_not_the_hubs_is_refused_through_a_proxy() {
    run(|| async {
        let stranger = issuer().0;
        let good = World::start(NAME).await;
        // Another name from the trusted authority, and the right name from an authority nobody trusts.
        for tls in [acceptor("other.test", &authority().trusted), acceptor(NAME, &stranger)] {
            let (l, port) = bind().await;
            let wrong = front(l, port, tls, good.at());
            let to = SocketAddr::from(([127, 0, 0, 1], wrong.port));
            let (first, connect) = (socks(to).await, connect_proxy(to).await);
            let next = socks(good.at()).await;
            for route in [
                via_socks(first.port),
                Route::Http {
                    host: "127.0.0.1".into(),
                    port: connect.port,
                },
            ] {
                let said = refusal(&good.origin, &Mac::says(vec![route, via_socks(next.port)])).await;
                assert!(said.contains("certificate"), "{said}");
            }
            assert_eq!(
                wrong.asked(),
                Vec::<String>::new(),
                "a request went to a server that is not the hub"
            );
            assert_eq!(
                next.asked(),
                Vec::<String>::new(),
                "a wrong certificate is not walked around"
            );
        }
    });
}

#[test]
fn a_hub_on_this_mac_is_not_looked_up_or_proxied() {
    run(|| async {
        let fake = FakeHub::start(0);
        let proxy = socks(SocketAddr::from(([127, 0, 0, 1], nobody().await))).await;
        let mac = Mac::says(vec![via_socks(proxy.port)]);
        ask(&fake.address(), &mac).await.map(|_| ()).unwrap();
        assert_eq!(mac.times.load(Ordering::SeqCst), 0);
        assert_eq!(proxy.asked(), Vec::<String>::new());
    });
}

#[test]
fn what_was_tried_is_said_and_no_proxy_is_named() {
    run(|| async {
        let port = nobody().await;
        let said = refusal("https://hub.test", &Mac::says(vec![via_socks(port), Route::Direct])).await;
        for part in [
            "The hub can't be reached.",
            "Through this Mac's proxy: the proxy did not answer.",
            "Directly: its name was not found.",
            "VPN or Tailscale",
        ] {
            assert!(said.contains(part), "{part:?} is not in {said:?}");
        }
        assert!(
            !said.contains("127.0.0.1") && !said.contains(&port.to_string()),
            "{said}"
        );
    });
}

#[test]
fn a_proxy_that_wants_a_password_is_said_to() {
    run(|| async {
        let (l, port) = bind().await;
        let five = Server::serve(l, port, |mut s, _| async move {
            s.read_exact(&mut [0; 3]).await?;
            s.write_all(&[5, 0xff]).await
        });
        let (l, port) = bind().await;
        let http = Server::serve(l, port, |mut s, _| async move {
            head(&mut s).await?;
            s.write_all(b"HTTP/1.1 407 Proxy Authentication Required\r\nContent-Length: 0\r\n\r\n")
                .await
        });
        for route in [
            via_socks(five.port),
            Route::Http {
                host: "127.0.0.1".into(),
                port: http.port,
            },
        ] {
            let said = refusal("https://hub.test", &Mac::says(vec![route])).await;
            assert!(said.contains("the proxy asks for a password"), "{said}");
        }
    });
}

#[test]
fn settings_that_change_count_for_the_next_connection() {
    run(|| async {
        let world = World::start(NAME).await;
        let before = socks(world.at()).await;
        let mac = Mac::says(vec![via_socks(before.port)]);
        let hub = world.paired(&mac).await;
        hub.clone().sign_in().await.unwrap();
        let after = socks(world.at()).await;
        *mac.says.lock().unwrap() = vec![via_socks(after.port)];
        // The old way is gone, with what it held.
        drop(before);
        let mut last = hub.clone().sessions().await;
        for _ in 0..3 {
            if last.is_ok() {
                break;
            }
            last = hub.clone().sessions().await;
        }
        last.unwrap();
        assert!(!after.asked().is_empty());
    });
}
