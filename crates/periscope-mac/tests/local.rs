//! The control plane inside the app: reachable on its socket by this user's processes, and nowhere else.
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::Path;

use periscope_mac::local::{LocalControl, LocalError};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::UnixStream;

async fn get(socket: &str, path: &str, token: Option<&str>) -> String {
    let mut s = UnixStream::connect(socket).await.unwrap();
    let auth = token.map(|t| format!("Authorization: Bearer {t}\r\n")).unwrap_or_default();
    let req = format!("GET {path} HTTP/1.1\r\nHost: localhost\r\n{auth}Connection: close\r\n\r\n");
    s.write_all(req.as_bytes()).await.unwrap();
    let mut out = String::new();
    s.read_to_string(&mut out).await.unwrap();
    out
}

fn mode(p: impl AsRef<Path>) -> u32 {
    std::fs::metadata(p).unwrap().mode() & 0o777
}

#[tokio::test(flavor = "multi_thread")]
async fn answers_on_a_socket_only_this_user_can_open() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("Periscope");
    let control = LocalControl::start(dir.display().to_string()).await.unwrap();
    let socket = control.socket_path();
    assert_eq!((mode(&dir), mode(&socket)), (0o700, 0o600));
    assert!(get(&socket, "/healthz", None).await.ends_with("ok"));
    assert!(get(&socket, "/api/sessions", None).await.starts_with("HTTP/1.1 401"));
    assert!(get(&socket, "/mcp", None).await.starts_with("HTTP/1.1 401"));
    let own = get(&socket, "/api/me", Some(control.owner_token())).await;
    assert!(own.contains(r#""tier":"owner""#), "{own}");

    let token = control.owner_token().to_string();
    control.stop().await;
    assert!(!Path::new(&socket).exists());
    for f in std::fs::read_dir(&dir).unwrap() {
        let f = f.unwrap().path();
        if f.is_file() {
            assert!(!std::fs::read_to_string(&f).unwrap_or_default().contains(&token), "{f:?}");
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_second_copy_is_refused_and_a_crash_leaves_nothing_in_the_way() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().display().to_string();
    let first = LocalControl::start(dir.clone()).await.unwrap();
    assert!(matches!(LocalControl::start(dir.clone()).await, Err(LocalError::AlreadyRunning)));
    assert!(get(&first.socket_path(), "/healthz", None).await.ends_with("ok"));
    first.stop().await;

    // A socket file with no listener is what a crash leaves.
    drop(std::os::unix::net::UnixListener::bind(tmp.path().join("control.sock")).unwrap());
    let again = LocalControl::start(dir).await.unwrap();
    assert!(get(&again.socket_path(), "/healthz", None).await.ends_with("ok"));
}

#[tokio::test(flavor = "multi_thread")]
async fn an_open_folder_is_closed_and_a_link_or_a_file_is_refused() {
    let tmp = tempfile::tempdir().unwrap();
    let open = tmp.path().join("open");
    std::fs::create_dir(&open).unwrap();
    std::fs::set_permissions(&open, std::fs::Permissions::from_mode(0o755)).unwrap();
    let c = LocalControl::start(open.display().to_string()).await.unwrap();
    assert_eq!(mode(&open), 0o700);
    c.stop().await;

    let link = tmp.path().join("link");
    std::os::unix::fs::symlink(&open, &link).unwrap();
    for end in ["", "/", "//", "/."] {
        assert!(
            matches!(
                LocalControl::start(format!("{}{end}", link.display())).await,
                Err(LocalError::NotPrivate(_))
            ),
            "{end:?}"
        );
    }

    std::fs::write(open.join("control.sock"), "keep me").unwrap();
    assert!(LocalControl::start(open.display().to_string()).await.is_err());
    assert_eq!(std::fs::read_to_string(open.join("control.sock")).unwrap(), "keep me");

    let long = tmp.path().join("x".repeat(120));
    assert!(matches!(
        LocalControl::start(long.display().to_string()).await,
        Err(LocalError::PathTooLong(_))
    ));
}
