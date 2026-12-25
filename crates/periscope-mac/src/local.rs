use std::collections::HashMap;
use std::io;
use std::os::unix::fs::{DirBuilderExt, FileTypeExt, MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use axum::serve::Listener;
use periscope::adapter::{Connector, DriverConnector};
use periscope::auth::Auth;
use periscope::manager::Manager;
use periscope::profiles::ProfileStore;
use periscope::registry::{CostBook, Registry};
use periscope::routes::{AppState, router};
use rand::TryRng;
use tokio::net::{UnixListener, UnixStream};
use tokio::sync::watch;

use crate::{on_runtime, runtime};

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
}

/// The control plane inside the app, on `<dir>/control.sock` and no TCP port.
#[derive(uniffi::Object)]
pub struct LocalControl {
    socket: PathBuf,
    /// The app's own token for the socket: made at each start, never written down.
    owner: String,
    stop: watch::Sender<bool>,
    manager: Arc<Manager>,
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

    pub fn socket_path(&self) -> String {
        self.socket.display().to_string()
    }

    /// Closes every session and removes the socket.
    pub async fn stop(self: Arc<Self>) {
        on_runtime(async move {
            let _ = self.stop.send(true);
            self.manager.shutdown().await;
            let _ = std::fs::remove_file(&self.socket);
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
        let manager = Arc::new(Manager::new(
            registry,
            connector,
            ProfileStore::new(dir, None),
            CostBook::load(dir),
            dir.to_path_buf(),
        ));
        manager.spawn_sweeper();
        let mut token = [0u8; 32];
        rand::rngs::SysRng.try_fill_bytes(&mut token).expect("the system has randomness");
        let owner: String = token.iter().map(|b| format!("{b:02x}")).collect();
        let state = AppState {
            manager: manager.clone(),
            auth: Arc::new(Auth::new(Some(owner.clone()), None).with_data_dir(dir)),
            // The app is the window; the web UI is not served here.
            wwwroot: dir.join("no-web-ui"),
        };
        let (stop, mut stopped) = watch::channel(false);
        runtime().spawn(async move {
            let _ = axum::serve(listener, router(state))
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
