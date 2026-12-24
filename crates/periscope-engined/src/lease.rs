//! One lease per browsing session: its own exit proxy address that knows the session's allowed sites, and its own
//! download folder. The control plane asks for one on the control port and holds the answer open; when that
//! connection ends, for any reason, the address stops answering and the folder is deleted.

use crate::egress::{Egress, FrameRx, Refused};
use bytes::Bytes;
use periscope_net::rules::HostLists;
use hyper::body::{Body, Frame, SizeHint};
use std::io::Read;
use std::net::Ipv4Addr;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::Arc;
use std::task::{Context, Poll};
use std::time::Duration;
use tokio::net::TcpListener;
use tokio::sync::{mpsc, watch};

/// Leases answer on 127.0.0.1, the one address the browser's resolver rules leave usable, each on its own port from
/// here up. A port is used once in the life of this process: were one reused, a context left over from an ended
/// session would reach the next session's sites. When they run out no lease is given until the container restarts.
static NEXT_PORT: AtomicU32 = AtomicU32::new(10240);
/// The most the downloads of all sessions together may take, however large the disk is.
const MAX_QUARANTINE_BYTES: u64 = 1 << 30;
/// A peer that vanished without closing the connection is noticed when one of these cannot be written.
const HEARTBEAT: Duration = Duration::from_secs(10);

/// What a session's exit proxy knows beyond the shared one.
pub struct SessionRules {
    sites: HostLists,
    /// A name only the control plane knows. A request for it proves that the session's traffic arrives here.
    probe: String,
    proved: AtomicBool,
    out: mpsc::Sender<Bytes>,
    ended: watch::Receiver<()>,
}

impl SessionRules {
    pub fn permits(&self, host: &str) -> bool {
        self.sites.permits(host)
    }

    pub fn is_probe(&self, host: &str) -> bool {
        if host != self.probe {
            return false;
        }
        if !self.proved.swap(true, Ordering::SeqCst) {
            let _ = self.out.try_send(Bytes::from_static(b"proved\n"));
        }
        true
    }

    /// Resolves when the lease is over, so that open tunnels end with it.
    pub fn ended(&self) -> impl std::future::Future<Output = ()> + Send + 'static {
        let mut rx = self.ended.clone();
        async move { while rx.changed().await.is_ok() {} }
    }
}

pub struct Leases {
    egress: Option<Arc<Egress>>,
    quarantine: PathBuf,
}

struct Held {
    dir: PathBuf,
    accepting: tokio::task::JoinHandle<()>,
    _ended: watch::Sender<()>,
}

impl Drop for Held {
    fn drop(&mut self) {
        self.accepting.abort();
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

/// Half of a disk: the browser's own profile is on it too.
fn quarantine_share(disk: u64) -> u64 {
    (disk / 2).min(MAX_QUARANTINE_BYTES)
}

/// What the disk `dir` is on allows. An unreadable size allows nothing.
fn quarantine_limit(dir: &Path) -> u64 {
    use std::os::unix::ffi::OsStrExt;
    let Ok(path) = std::ffi::CString::new(dir.as_os_str().as_bytes()) else { return 0 };
    // SAFETY: `statvfs` is plain data, `path` is a C string, and both live through the call.
    let mut s: libc::statvfs = unsafe { std::mem::zeroed() };
    if unsafe { libc::statvfs(path.as_ptr(), &mut s) } != 0 {
        return 0;
    }
    quarantine_share((s.f_blocks as u64).saturating_mul(s.f_frsize as u64))
}

async fn listen_on_a_new_port(next: &AtomicU32) -> std::io::Result<TcpListener> {
    loop {
        let port = u16::try_from(next.fetch_add(1, Ordering::SeqCst)).map_err(std::io::Error::other)?;
        match TcpListener::bind((Ipv4Addr::LOCALHOST, port)).await {
            Err(e) if e.kind() == std::io::ErrorKind::AddrInUse => tokio::task::yield_now().await,
            made => return made,
        }
    }
}

/// The open answer. Dropping it (the client went away) ends the lease.
pub struct LeaseBody {
    rx: FrameRx,
    _held: Option<Held>,
}

impl Body for LeaseBody {
    type Data = Bytes;
    type Error = hyper::Error;
    fn poll_frame(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Result<Frame<Bytes>, hyper::Error>>> {
        self.rx.poll_recv(cx).map(|b| b.map(|b| Ok(Frame::data(b))))
    }
    fn size_hint(&self) -> SizeHint {
        SizeHint::default()
    }
}

fn random_name() -> std::io::Result<String> {
    let mut b = [0u8; 16];
    std::fs::File::open("/dev/urandom")?.read_exact(&mut b)?;
    Ok(b.iter().map(|x| format!("{x:02x}")).collect())
}

impl Leases {
    /// Anything left in `quarantine` belongs to a process that is gone.
    pub fn new(egress: Option<Arc<Egress>>, quarantine: PathBuf) -> Leases {
        let _ = std::fs::remove_dir_all(&quarantine);
        Leases { egress, quarantine }
    }

    pub async fn open(&self, rules: &str) -> Result<LeaseBody, Refused> {
        let sites = HostLists::parse_lines(rules).map_err(Refused::Request)?;
        let Some(shared) = &self.egress else { return Err(Refused::Request("the exit proxy is off, so nothing can be enforced")) };
        let failed = |_| Refused::Failed;
        let listener = listen_on_a_new_port(&NEXT_PORT).await.map_err(failed)?;
        let proxy = listener.local_addr().map_err(failed)?;
        let name = random_name().map_err(failed)?;
        let dir = self.quarantine.join(&name);
        std::fs::DirBuilder::new().recursive(true).mode(0o700).create(&dir).map_err(failed)?;

        let (out, rx) = mpsc::channel(4);
        let (ended_tx, ended) = watch::channel(());
        let probe = format!("{name}.probe.invalid");
        let limit = quarantine_limit(&dir);
        let first = format!(
            "{{\"proxy\":\"http://{proxy}\",\"probe\":\"http://{probe}/\",\"quarantine\":\"{}\",\"quarantineLimit\":{limit},\"key\":\"{name}\"}}\n",
            dir.display()
        );
        let _ = out.try_send(Bytes::from(first));
        let egress = Arc::new(shared.for_session(SessionRules { sites, probe, proved: AtomicBool::new(false), out: out.clone(), ended }));
        let accepting = tokio::spawn(async move {
            let _ = egress.serve(listener).await;
        });
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(HEARTBEAT).await;
                if out.send(Bytes::from_static(b"\n")).await.is_err() {
                    break;
                }
            }
        });
        Ok(LeaseBody { rx, _held: Some(Held { dir, accepting, _ended: ended_tx }) })
    }

    /// A finished download, by lease key and the browser's id for it. Nothing else in the folder has such a name.
    pub fn file(&self, key: &str, guid: &str) -> Option<(u64, LeaseBody)> {
        let plain = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_hexdigit() || b == b'-');
        if !plain(key) || !plain(guid) {
            return None;
        }
        open_file(&self.quarantine.join(key).join(guid))
    }
}

fn open_file(path: &Path) -> Option<(u64, LeaseBody)> {
    let mut f = std::fs::OpenOptions::new().read(true).custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK).open(path).ok()?;
    let meta = f.metadata().ok().filter(|m| m.is_file())?;
    let (tx, rx) = mpsc::channel(4);
    tokio::task::spawn_blocking(move || {
        let mut buf = vec![0u8; 64 * 1024];
        while let Ok(n) = f.read(&mut buf) {
            if n == 0 || tx.blocking_send(Bytes::copy_from_slice(&buf[..n])).is_err() {
                break;
            }
        }
    });
    Some((meta.len(), LeaseBody { rx, _held: None }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use http_body_util::BodyExt;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpStream;

    fn field(line: &str, name: &str) -> String {
        line.split(&format!("\"{name}\":\"")).nth(1).unwrap().split('"').next().unwrap().to_string()
    }

    async fn ask(proxy: &str, request: String) -> String {
        let mut s = TcpStream::connect(proxy.trim_start_matches("http://")).await.unwrap();
        s.write_all(request.as_bytes()).await.unwrap();
        let mut b = vec![0u8; 1024];
        let n = tokio::time::timeout(Duration::from_secs(5), s.read(&mut b)).await.unwrap().unwrap();
        String::from_utf8_lossy(&b[..n]).into_owned()
    }

    async fn connect(proxy: &str, host: &str, port: u16) -> String {
        ask(proxy, format!("CONNECT {host}:{port} HTTP/1.1\r\nHost: {host}\r\n\r\n")).await
    }

    async fn line(b: &mut LeaseBody) -> String {
        let f = tokio::time::timeout(Duration::from_secs(5), b.frame()).await.unwrap().unwrap().unwrap();
        String::from_utf8(f.into_data().unwrap().to_vec()).unwrap()
    }

    /// Every name resolves to a listener on this machine, and all of them are exempt from the internal-address
    /// rule, so the only thing that can refuse a host here is the session's own list.
    async fn rig() -> (Leases, u16, tempfile::TempDir) {
        let site = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let site_port = site.local_addr().unwrap().port();
        tokio::spawn(async move {
            let mut held = Vec::new();
            while let Ok((s, _)) = site.accept().await {
                held.push(s);
            }
        });
        let all = "bank.test,cdn.bank.test,evil.test,evilbank.test,ads.bank.test";
        let e = Egress::new(all, Box::new(|_, _| Box::pin(async { Ok(vec!["127.0.0.1".parse().unwrap()]) })));
        let dir = tempfile::tempdir().unwrap();
        (Leases::new(Some(Arc::new(e)), dir.path().join("q")), site_port, dir)
    }

    #[tokio::test]
    async fn each_session_reaches_only_its_own_sites() {
        let (l, port, _d) = rig().await;
        let mut a = l.open("allow bank.test\nallow *.bank.test\ndeny ads.bank.test\n").await.unwrap();
        let mut b = l.open("allow evil.test\n").await.unwrap();
        let (a, b) = (field(&line(&mut a).await, "proxy"), field(&line(&mut b).await, "proxy"));
        assert_ne!(a, b);
        for (proxy, host, want) in [
            (&a, "bank.test", "200"),
            (&a, "BANK.test.", "200"),
            (&a, "cdn.bank.test", "200"),
            (&a, "ads.bank.test", "403"),
            (&a, "evil.test", "403"),
            (&a, "evilbank.test", "403"),
            (&b, "evil.test", "200"),
            (&b, "bank.test", "403"),
        ] {
            let got = connect(proxy, host, port).await;
            assert!(got.starts_with(&format!("HTTP/1.1 {want}")), "{proxy} {host}: {got}");
        }
        let plain = ask(&a, format!("GET http://evil.test:{port}/ HTTP/1.1\r\nHost: evil.test\r\n\r\n")).await;
        assert!(plain.starts_with("HTTP/1.1 403"), "{plain}");
    }

    /// One session's page cannot use another session's proxy, or the shared one, as a way out.
    #[tokio::test]
    async fn a_session_proxy_is_no_door_to_another_proxy() {
        let (l, _port, _d) = rig().await;
        let mut a = l.open("allow 127.0.0.1\n").await.unwrap();
        let mut b = l.open("").await.unwrap();
        let (a, b) = (field(&line(&mut a).await, "proxy"), field(&line(&mut b).await, "proxy"));
        let port = b.strip_prefix("http://127.0.0.1:").expect("the address the browser may still dial").parse().unwrap();
        assert!(connect(&a, "127.0.0.1", port).await.starts_with("HTTP/1.1 403"));
    }

    #[tokio::test]
    async fn the_probe_is_reported_once_and_other_names_are_not_proof() {
        let (l, port, _d) = rig().await;
        let mut a = l.open("allow bank.test\n").await.unwrap();
        let first = line(&mut a).await;
        let (proxy, probe) = (field(&first, "proxy"), field(&first, "probe"));
        connect(&proxy, "bank.test", port).await;
        connect(&proxy, "0000.probe.invalid", 80).await;
        assert!(tokio::time::timeout(Duration::from_millis(200), a.frame()).await.is_err());
        let got = ask(&proxy, format!("GET {probe} HTTP/1.1\r\nHost: x\r\n\r\n")).await;
        assert!(got.starts_with("HTTP/1.1 200"), "{got}");
        assert_eq!(line(&mut a).await, "proved\n");
    }

    #[tokio::test]
    async fn an_ended_lease_stops_answering_cuts_tunnels_and_is_never_reused() {
        let (l, port, _d) = rig().await;
        let mut a = l.open("allow bank.test\n").await.unwrap();
        let first = line(&mut a).await;
        let (proxy, dir) = (field(&first, "proxy"), PathBuf::from(field(&first, "quarantine")));
        std::fs::write(dir.join("ab-12"), b"file").unwrap();
        let mut tunnel = TcpStream::connect(proxy.trim_start_matches("http://")).await.unwrap();
        tunnel.write_all(format!("CONNECT bank.test:{port} HTTP/1.1\r\nHost: x\r\n\r\n").as_bytes()).await.unwrap();
        let mut b = [0u8; 256];
        assert!(tunnel.read(&mut b).await.unwrap() > 0);

        drop(a);
        let end = tokio::time::timeout(Duration::from_secs(5), tunnel.read(&mut b)).await.expect("the tunnel ends with the lease");
        assert!(matches!(end, Ok(0) | Err(_)));
        assert!(!dir.exists());
        let mut gone = false;
        for _ in 0..50 {
            gone = TcpStream::connect(proxy.trim_start_matches("http://")).await.is_err();
            if gone {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert!(gone, "the address still answers");
        let mut next = l.open("").await.unwrap();
        assert_ne!(field(&line(&mut next).await, "proxy"), proxy);
    }

    /// The connection an engine keeps open between two requests is worth nothing once the session is over.
    #[tokio::test]
    async fn a_kept_connection_ends_with_its_lease() {
        let site = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = site.local_addr().unwrap().port();
        tokio::spawn(async move {
            while let Ok((mut s, _)) = site.accept().await {
                tokio::spawn(async move {
                    let mut b = [0u8; 1024];
                    while s.read(&mut b).await.is_ok_and(|n| n > 0) {
                        let _ = s.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok").await;
                    }
                });
            }
        });
        let (l, _p, _d) = rig().await;
        let mut a = l.open("allow bank.test\n").await.unwrap();
        let proxy = field(&line(&mut a).await, "proxy");
        let mut kept = TcpStream::connect(proxy.trim_start_matches("http://")).await.unwrap();
        let get = format!("GET http://bank.test:{port}/ HTTP/1.1\r\nHost: bank.test\r\n\r\n");
        let mut b = [0u8; 1024];
        for _ in 0..2 {
            kept.write_all(get.as_bytes()).await.unwrap();
            let n = kept.read(&mut b).await.unwrap();
            assert!(b[..n].starts_with(b"HTTP/1.1 200"), "{}", String::from_utf8_lossy(&b[..n]));
        }
        drop(a);
        let end = tokio::time::timeout(Duration::from_secs(5), kept.read(&mut b)).await.expect("the connection outlives its lease");
        assert!(matches!(end, Ok(0) | Err(_)));
    }

    #[tokio::test]
    async fn no_port_is_given_twice_and_none_is_left_after_the_last() {
        let check = async {
            let last = AtomicU32::new(u16::MAX as u32);
            let first = listen_on_a_new_port(&last).await;
            drop(first);
            assert!(listen_on_a_new_port(&last).await.is_err());
            let taken = TcpListener::bind("127.0.0.1:0").await.unwrap().local_addr().unwrap().port();
            let _busy = TcpListener::bind(("127.0.0.1", taken)).await.unwrap();
            let got = listen_on_a_new_port(&AtomicU32::new(taken as u32)).await.unwrap();
            assert!(got.local_addr().unwrap().port() > taken);
        };
        tokio::time::timeout(Duration::from_secs(10), check).await.expect("a port is tried again and again");
    }

    #[tokio::test]
    async fn the_folder_is_private_and_its_limit_comes_from_the_disk() {
        use std::os::unix::fs::PermissionsExt;
        let (l, _p, d) = rig().await;
        let mut a = l.open("").await.unwrap();
        let first = line(&mut a).await;
        let dir = PathBuf::from(field(&first, "quarantine"));
        assert_eq!(std::fs::metadata(&dir).unwrap().permissions().mode() & 0o777, 0o700);
        let limit: u64 = first.split("\"quarantineLimit\":").nth(1).unwrap().split(',').next().unwrap().parse().unwrap();
        assert!(limit > 0 && limit <= MAX_QUARANTINE_BYTES, "{limit}");
        assert_eq!(quarantine_limit(&d.path().join("none")), 0);
        assert_eq!(quarantine_share(1 << 30), 1 << 29);
        assert_eq!(quarantine_share(1 << 40), MAX_QUARANTINE_BYTES);
    }

    #[tokio::test]
    async fn unreadable_rules_and_a_missing_proxy_refuse_the_lease() {
        let (l, _p, d) = rig().await;
        for bad in ["bank.test", "allow ", "allow a b", "allow *", "allow a/b", "allow BANK.test", "deny bücher.test", "permit bank.test"] {
            assert!(l.open(bad).await.is_err(), "{bad}");
        }
        assert!(Leases::new(None, d.path().join("none")).open("allow bank.test\n").await.is_err());
    }

    #[tokio::test]
    async fn a_download_is_read_by_its_id_and_nothing_else_is() {
        let (l, _p, d) = rig().await;
        let mut a = l.open("").await.unwrap();
        let first = line(&mut a).await;
        let (key, dir) = (field(&first, "key"), PathBuf::from(field(&first, "quarantine")));
        std::fs::write(d.path().join("secret"), b"s").unwrap();
        std::fs::write(dir.join("ab-12"), b"file").unwrap();
        std::os::unix::fs::symlink(d.path().join("secret"), dir.join("cd-34")).unwrap();
        let (len, body) = l.file(&key, "ab-12").unwrap();
        assert_eq!((len, body.collect().await.unwrap().to_bytes().as_ref()), (4, b"file".as_ref()));
        for (k, g) in [(key.as_str(), "cd-34"), (key.as_str(), "../../secret"), ("..", "secret"), (key.as_str(), ""), ("", "ab-12")] {
            assert!(l.file(k, g).is_none(), "{k}/{g}");
        }
    }
}
