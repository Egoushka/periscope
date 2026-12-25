use std::collections::HashMap;
use std::io::{self, Write};
use std::os::unix::fs::{DirBuilderExt, FileTypeExt, MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use axum::extract::{Request, State};
use axum::http::{StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::serve::Listener;
use periscope::adapter::{Connector, DriverConnector};
use periscope::auth::Auth;
use periscope::manager::Manager;
use periscope::profiles::ProfileStore;
use periscope::registry::{CostBook, Engine, Registry};
use periscope::routes::{AppState, router};
use rand::TryRng;
use tokio::net::{UnixListener, UnixStream};
use tokio::sync::watch;

use crate::webkit::{WebHost, WebKit};
use crate::{on_runtime, runtime};

/// Where an agent on this Mac reads the token it shows on the socket, beside the socket.
const AGENT_TOKEN: &str = "agent.token";

/// `sun_path` on macOS, with its closing zero.
const SOCKET_PATH_MAX: usize = 103;

#[derive(Debug, thiserror::Error, uniffi::Error)]
#[uniffi(flat_error)]
pub enum LocalError {
    #[error("Periscope is already running.")]
    AlreadyRunning,
    #[error("{0} is not a folder that only you can open.")]
    NotPrivate(String),
    #[error("The path {0} is too long for a socket.")]
    PathTooLong(String),
    #[error("The control plane could not start: {0}")]
    Io(#[from] io::Error),
    #[error("{0}")]
    Refused(String),
}

/// The control plane inside the app, on `<dir>/control.sock` and no TCP port.
#[derive(uniffi::Object)]
pub struct LocalControl {
    socket: PathBuf,
    /// The app's own token for the socket: made at each start, never written down.
    owner: String,
    stop: watch::Sender<bool>,
    pub(crate) manager: Arc<Manager>,
}

#[uniffi::export]
impl LocalControl {
    #[uniffi::constructor]
    pub async fn start(dir: String) -> Result<Arc<Self>, LocalError> {
        on_runtime(async move {
            // No engine is set up on the Mac yet, so only plain fetches run here.
            let registry = Arc::new(Registry::from_vars(&HashMap::new()));
            let connector = Arc::new(DriverConnector::new(registry.clone()));
            Self::with_connector(Path::new(&dir), registry, connector).await
        })
        .await
    }

    /// The control plane with the app's own web views as its one engine, `webkit`.
    #[uniffi::constructor]
    pub async fn start_with_tabs(dir: String, host: Arc<dyn WebHost>) -> Result<Arc<Self>, LocalError> {
        on_runtime(async move {
            let registry = Arc::new(Registry::hosted(Engine::Webkit));
            Self::with_connector(Path::new(&dir), registry, Arc::new(WebKit(host))).await
        })
        .await
    }

    pub fn socket_path(&self) -> String {
        self.socket.display().to_string()
    }

    /// Closes every session and removes the socket.
    pub async fn stop(self: Arc<Self>) {
        on_runtime(async move {
            let _ = self.stop.send(true);
            self.manager.shutdown().await;
            let _ = std::fs::remove_file(&self.socket);
            let _ = std::fs::remove_file(self.socket.with_file_name(AGENT_TOKEN));
        })
        .await
    }
}

impl LocalControl {
    /// The seam for the Mac's own tabs: a `Connector` whose pages implement `PageDriver` over WebKit goes here.
    pub async fn with_connector(
        dir: &Path,
        registry: Arc<Registry>,
        connector: Arc<dyn Connector>,
    ) -> Result<Arc<Self>, LocalError> {
        let socket = dir.join("control.sock");
        if socket.as_os_str().len() > SOCKET_PATH_MAX {
            return Err(LocalError::PathTooLong(socket.display().to_string()));
        }
        private_dir(dir)?;
        let listener = bind(&socket).await?;
        // The person's tabs stay until they close them; only a server ends what sits idle.
        let hosted = registry.configured(Engine::Webkit);
        let manager = Arc::new(Manager::new(
            registry,
            connector,
            ProfileStore::new(dir, None),
            CostBook::load(dir),
            dir.to_path_buf(),
        ));
        if !hosted {
            manager.spawn_sweeper();
        }
        let (owner, agent) = (token(), token());
        write_private(&dir.join(AGENT_TOKEN), &agent)?;
        let state = AppState {
            manager: manager.clone(),
            // An agent's token may open sessions that act and is for /mcp only.
            auth: Arc::new(Auth::new(Some(owner.clone()), None).with_act(Some(agent)).with_data_dir(dir)),
            // The app is the window; the web UI is not served here.
            wwwroot: dir.join("no-web-ui"),
        };
        let (stop, mut stopped) = watch::channel(false);
        let app = router(state).layer(middleware::from_fn_with_state(Arc::<str>::from(owner.as_str()), mcp_or_owner));
        runtime().spawn(async move {
            let _ = axum::serve(listener, app)
                .with_graceful_shutdown(async move {
                    let _ = stopped.wait_for(|s| *s).await;
                })
                .await;
        });
        Ok(Arc::new(LocalControl {
            socket,
            owner,
            stop,
            manager,
        }))
    }

    pub fn owner_token(&self) -> &str {
        &self.owner
    }
}

fn token() -> String {
    let mut bytes = [0u8; 32];
    rand::rngs::SysRng.try_fill_bytes(&mut bytes).expect("the system has randomness");
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn write_private(path: &Path, text: &str) -> io::Result<()> {
    match std::fs::remove_file(path) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
        _ => {}
    }
    std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(path)?.write_all(text.as_bytes())
}

/// The socket serves agents at `/mcp` and nothing else to anyone but the app: no other route of a server, the ones
/// that need no token included, is reachable without the app's own.
async fn mcp_or_owner(State(owner): State<Arc<str>>, req: Request, next: Next) -> Response {
    let path = req.uri().path();
    let open = path == "/healthz" || path == "/mcp" || path.starts_with("/mcp/");
    let shown = req.headers().get(header::AUTHORIZATION).and_then(|h| h.to_str().ok()).and_then(|h| h.strip_prefix("Bearer "));
    if open || shown.is_some_and(|t| same(t, &owner)) {
        next.run(req).await
    } else {
        (StatusCode::UNAUTHORIZED, "this socket serves /mcp").into_response()
    }
}

/// Compared without stopping at the first difference.
fn same(a: &str, b: &str) -> bool {
    a.len() == b.len() && a.bytes().zip(b.bytes()).fold(0, |d, (x, y)| d | (x ^ y)) == 0
}

fn uid() -> io::Result<u32> {
    // The owner of a file this process just made is this process's user; the standard library has no geteuid.
    use std::sync::OnceLock;
    static UID: OnceLock<u32> = OnceLock::new();
    if let Some(u) = UID.get() {
        return Ok(*u);
    }
    let (a, _b) = std::os::unix::net::UnixStream::pair()?;
    let a = {
        a.set_nonblocking(true)?;
        UnixStream::from_std(a)?
    };
    let u = a.peer_cred()?.uid();
    Ok(*UID.get_or_init(|| u))
}

/// Makes `dir`, or checks it: a real folder, this user's, closed to everyone else.
fn private_dir(dir: &Path) -> Result<(), LocalError> {
    // With a slash at the end the system follows a link and reports the folder behind it.
    let dir = &dir.components().collect::<PathBuf>();
    match std::fs::DirBuilder::new().mode(0o700).recursive(true).create(dir) {
        Err(e) if e.kind() != io::ErrorKind::AlreadyExists => return Err(e.into()),
        _ => {}
    }
    let meta = std::fs::symlink_metadata(dir)?;
    if !meta.is_dir() || meta.uid() != uid()? {
        return Err(LocalError::NotPrivate(dir.display().to_string()));
    }
    if meta.mode() & 0o077 != 0 {
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))?;
    }
    Ok(())
}

async fn bind(socket: &Path) -> Result<PrivateListener, LocalError> {
    if let Ok(meta) = std::fs::symlink_metadata(socket) {
        if !meta.file_type().is_socket() {
            return Err(LocalError::NotPrivate(socket.display().to_string()));
        }
        if UnixStream::connect(socket).await.is_ok() {
            return Err(LocalError::AlreadyRunning);
        }
        // Left behind by a crash: nobody listens on it.
        std::fs::remove_file(socket)?;
    }
    let inner = UnixListener::bind(socket)?;
    std::fs::set_permissions(socket, std::fs::Permissions::from_mode(0o600))?;
    Ok(PrivateListener { inner, uid: uid()? })
}

/// Accepts this user's processes only. The folder and socket modes already say so; this holds when they were changed.
struct PrivateListener {
    inner: UnixListener,
    uid: u32,
}

fn admitted(peer: io::Result<u32>, own: u32) -> bool {
    peer.is_ok_and(|p| p == own)
}

impl Listener for PrivateListener {
    type Io = UnixStream;
    type Addr = ();

    async fn accept(&mut self) -> (UnixStream, ()) {
        loop {
            match self.inner.accept().await {
                Ok((s, _)) if admitted(s.peer_cred().map(|c| c.uid()), self.uid) => return (s, ()),
                Ok(_) => {}
                // Out of descriptors: accept would fail at once again.
                Err(_) => tokio::time::sleep(std::time::Duration::from_millis(100)).await,
            }
        }
    }

    fn local_addr(&self) -> io::Result<()> {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_this_user_is_admitted() {
        assert!(admitted(Ok(501), 501));
        assert!(!admitted(Ok(0), 501));
        assert!(!admitted(Err(io::Error::other("no credentials")), 501));
    }

    #[tokio::test]
    async fn own_uid_is_the_file_owner() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(uid().unwrap(), std::fs::metadata(dir.path()).unwrap().uid());
    }
}
