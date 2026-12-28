//! Starts one Chromium on this machine and stops it without leaving a process or a profile directory behind.

use std::collections::VecDeque;
use std::fmt;
use std::io;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::{Child, Command};
use tokio::sync::oneshot;

use crate::find::{find_chromium, is_headless_shell, Lookup, NotFound};

#[derive(Debug, Clone)]
pub struct StartOptions {
    /// Used instead of searching, when set.
    pub bin: Option<PathBuf>,
    pub lookup: Lookup,
    /// How long the browser may take to print its DevTools endpoint. Comes from the caller's config.
    pub timeout: Duration,
    pub extra_args: Vec<String>,
    /// Where the fresh profile directory is made; the system temp directory when unset.
    pub scratch_root: Option<PathBuf>,
}

impl StartOptions {
    pub fn new(timeout: Duration) -> StartOptions {
        StartOptions { bin: None, lookup: Lookup::from_env(), timeout, extra_args: Vec::new(), scratch_root: None }
    }
}

#[derive(Debug)]
pub enum StartError {
    NotFound(NotFound),
    Spawn(io::Error),
    Exited { status: String, stderr: String },
    Timeout { after: Duration, stderr: String },
}

impl fmt::Display for StartError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            StartError::NotFound(n) => n.fmt(f),
            StartError::Spawn(e) => write!(f, "could not start the browser: {e}"),
            StartError::Exited { status, stderr } => write!(f, "the browser exited ({status}) before it was ready:\n{stderr}"),
            StartError::Timeout { after, stderr } => write!(f, "the browser did not print its DevTools endpoint within {after:?}:\n{stderr}"),
        }
    }
}

impl std::error::Error for StartError {}

/// A browser this process started. Dropping it kills the whole process group and removes the profile.
pub struct Running {
    child: Option<Child>,
    pid: u32,
    ws_url: String,
    scratch: Option<tempfile::TempDir>,
    bin: PathBuf,
}

impl Running {
    /// `ws://127.0.0.1:<port>/devtools/browser/<id>`, accepted by the driver's `connect`.
    pub fn ws_url(&self) -> &str {
        &self.ws_url
    }

    pub fn port(&self) -> u16 {
        port_of(&self.ws_url).unwrap_or(0)
    }

    pub fn pid(&self) -> u32 {
        self.pid
    }

    pub fn bin(&self) -> &Path {
        &self.bin
    }

    /// The directory holding the profile; gone after `stop`.
    pub fn scratch_dir(&self) -> &Path {
        self.scratch.as_ref().expect("scratch lives until stop").path()
    }

    /// Kills the browser and everything it started, waits for it, and removes the profile.
    pub async fn stop(mut self) -> io::Result<()> {
        self.kill_group();
        if let Some(mut c) = self.child.take() {
            c.wait().await?;
        }
        // The helper processes got the same signal but can outlive the main one for an instant.
        let deadline = Instant::now() + Duration::from_secs(5);
        while self.pid != 0 && group_members(self.pid) > 0 && Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
        let scratch = self.scratch.take().map(tempfile::TempDir::keep);
        let Some(dir) = scratch else { return Ok(()) };
        // A killed process can still be finishing a write for an instant; the group is dead soon, so this ends.
        loop {
            match std::fs::remove_dir_all(&dir) {
                Ok(()) => return Ok(()),
                Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
                Err(e) if group_members(self.pid) == 0 => return std::fs::remove_dir_all(&dir).or(Err(e)),
                Err(_) => tokio::task::yield_now().await,
            }
        }
    }

    fn kill_group(&self) {
        if self.pid != 0 {
            unsafe { libc::kill(-(self.pid as i32), libc::SIGKILL) };
        }
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        if self.child.is_some() {
            self.kill_group();
            if let Some(mut c) = self.child.take() {
                let _ = c.start_kill();
                let deadline = Instant::now() + Duration::from_secs(5);
                loop {
                    match c.try_wait() {
                        Ok(Some(_)) | Err(_) => break,
                        Ok(None) if Instant::now() >= deadline => break,
                        Ok(None) => std::thread::sleep(Duration::from_millis(2)),
                    }
                }
            }
            // The profile directory is removed when this value's fields drop; wait for the whole group so no
            // dying browser can recreate a file in the directory while it is being removed.
            let deadline = Instant::now() + Duration::from_secs(5);
            while self.pid != 0 && group_members(self.pid) > 0 && Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(2));
            }
        }
    }
}

fn port_of(ws: &str) -> Option<u16> {
    let rest = ws.strip_prefix("ws://")?;
    rest.split('/').next()?.rsplit(':').next()?.parse().ok()
}

/// Live (not zombie) processes whose process group is `pgid`.
pub fn group_members(pgid: u32) -> usize {
    let Ok(rd) = std::fs::read_dir("/proc") else {
        return usize::from(unsafe { libc::kill(-(pgid as i32), 0) } == 0);
    };
    rd.flatten()
        .filter(|e| e.file_name().to_str().is_some_and(|n| n.bytes().all(|b| b.is_ascii_digit())))
        .filter_map(|e| std::fs::read_to_string(e.path().join("stat")).ok())
        .filter(|stat| is_live_member(stat, pgid))
        .count()
}

/// Whether one `/proc/<pid>/stat` line is a process of group `pgid` that still runs. A dead one passes through two states: `Z` until
/// it is waited for, then `X` for the moment its entry is taken away. Counting `X` made a group that was gone look alive again.
fn is_live_member(stat: &str, pgid: u32) -> bool {
    // "pid (comm) S ppid pgrp ...": comm may hold spaces and parentheses, so split after the last ')'.
    let Some((_, after)) = stat.rsplit_once(')') else { return false };
    let mut f = after.split_whitespace();
    let state = f.next();
    let pgrp = f.nth(1).and_then(|v| v.parse::<u32>().ok());
    !matches!(state, Some("Z" | "X" | "x")) && pgrp == Some(pgid)
}

/// Starts Chromium on a port the system picks, with a fresh profile directory, and reads its DevTools endpoint.
pub async fn start_chromium(opts: &StartOptions) -> Result<Running, StartError> {
    let bin = match &opts.bin {
        Some(b) => b.clone(),
        None => find_chromium(&opts.lookup).map_err(StartError::NotFound)?,
    };
    let mut builder = tempfile::Builder::new();
    builder.prefix("periscope-chromium-");
    let scratch = match &opts.scratch_root {
        Some(root) => builder.tempdir_in(root),
        None => builder.tempdir(),
    }
    .map_err(StartError::Spawn)?;
    let launch = crate::launch::launch("chromium", bin.to_str(), scratch.path(), None, 0).map_err(|e| StartError::Spawn(io::Error::other(e)))?;
    if let Some(p) = &launch.profile_dir {
        std::fs::create_dir_all(p).map_err(StartError::Spawn)?;
    }
    let mut cmd = Command::new(&launch.program);
    cmd.args(&launch.args)
        .args(["--no-first-run", "--no-default-browser-check", "--disable-background-timer-throttling", "--disable-backgrounding-occluded-windows", "--disable-renderer-backgrounding"])
        .args(if is_headless_shell(&bin) { None } else { Some("--headless=new") })
        .args(&opts.extra_args)
        .envs(launch.env.iter().map(|(k, v)| (k, v)))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .process_group(0);
    let mut child = cmd.spawn().map_err(StartError::Spawn)?;
    let pid = child.id().unwrap_or(0);
    let stderr = child.stderr.take().expect("stderr is piped");
    let mut running = Running { child: Some(child), pid, ws_url: String::new(), scratch: Some(scratch), bin };

    let tail = Arc::new(Mutex::new(VecDeque::<String>::new()));
    let (tx, rx) = oneshot::channel::<String>();
    let seen = tail.clone();
    tokio::spawn(async move {
        let mut tx = Some(tx);
        let mut lines = BufReader::new(stderr).lines();
        // Keeps draining after the endpoint appears, so the browser never blocks on a full pipe.
        while let Ok(Some(line)) = lines.next_line().await {
            if let Some(url) = line.strip_prefix("DevTools listening on ") {
                if let Some(tx) = tx.take() {
                    let _ = tx.send(url.trim().to_string());
                }
            } else {
                let mut t = seen.lock().unwrap();
                if t.len() == 20 {
                    t.pop_front();
                }
                t.push_back(line);
            }
        }
    });
    let stderr_tail = || tail.lock().unwrap().iter().cloned().collect::<Vec<_>>().join("\n");
    match tokio::time::timeout(opts.timeout, rx).await {
        Ok(Ok(url)) => {
            running.ws_url = url;
            Ok(running)
        }
        Ok(Err(_)) => {
            let status = match running.child.as_mut() {
                Some(c) => c.wait().await.map(|s| s.to_string()).unwrap_or_else(|e| e.to_string()),
                None => String::new(),
            };
            let stderr = stderr_tail();
            let _ = running.stop().await;
            Err(StartError::Exited { status, stderr })
        }
        Err(_) => {
            let stderr = stderr_tail();
            let _ = running.stop().await;
            Err(StartError::Timeout { after: opts.timeout, stderr })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn opts() -> StartOptions {
        StartOptions::new(Duration::from_secs(30))
    }

    async fn must_start() -> Running {
        start_chromium(&opts()).await.unwrap_or_else(|e| panic!("this test needs a Chromium and cannot start one: {e}"))
    }

    /// Another process writes the script: a test forking at that moment would inherit our open file, and running the
    /// script would then fail with "Text file busy".
    fn write_script(path: &Path, body: &str) {
        let done = std::process::Command::new("sh")
            .args(["-c", "printf %s \"$2\" > \"$1\" && chmod 755 \"$1\"", "sh"])
            .arg(path)
            .arg(body)
            .status()
            .unwrap();
        assert!(done.success());
    }

    #[test]
    fn the_port_comes_out_of_the_endpoint() {
        assert_eq!(port_of("ws://127.0.0.1:37023/devtools/browser/abc"), Some(37023));
        assert_eq!(port_of("http://127.0.0.1:1/"), None);
        assert_eq!(port_of("ws://127.0.0.1/devtools"), None);
    }

    #[tokio::test]
    async fn no_browser_found_is_an_error_that_says_so() {
        let mut o = opts();
        o.lookup = Lookup { override_bin: Some("/nonexistent/chrome".into()), ..Lookup::default() };
        let e = start_chromium(&o).await.err().expect("must fail");
        assert!(matches!(e, StartError::NotFound(_)), "{e}");
        assert!(e.to_string().contains("no Chromium found"), "{e}");
    }

    #[tokio::test]
    async fn a_binary_that_exits_at_once_reports_its_status_and_output() {
        let t = tempfile::tempdir().unwrap();
        let fake = t.path().join("headless_shell");
        write_script(&fake, "#!/bin/sh\necho 'boom: no display' >&2\nexit 3\n");
        let mut o = opts();
        o.bin = Some(fake);
        let e = start_chromium(&o).await.err().expect("must fail");
        match &e {
            StartError::Exited { status, stderr } => assert!(status.contains('3') && stderr.contains("boom: no display"), "{e}"),
            other => panic!("{other}"),
        }
    }

    #[tokio::test]
    async fn a_browser_that_never_reports_an_endpoint_times_out_and_is_cleaned_up() {
        let t = tempfile::tempdir().unwrap();
        let fake = t.path().join("chrome-headless-shell");
        write_script(&fake, "#!/bin/sh\necho started >&2\nexec sleep 600\n");
        let mut o = opts();
        o.bin = Some(fake);
        o.timeout = Duration::from_millis(300);
        let root = tempfile::tempdir().unwrap();
        o.scratch_root = Some(root.path().to_path_buf());
        let e = start_chromium(&o).await.err().expect("must fail");
        assert!(matches!(&e, StartError::Timeout { stderr, .. } if stderr.contains("started")), "{e}");
        assert_eq!(std::fs::read_dir(root.path()).unwrap().count(), 0, "the failed start left a profile directory");
    }

    #[test]
    fn a_dead_process_is_not_a_live_member_in_either_of_its_last_states() {
        for (state, live) in [("S", true), ("R", true), ("D", true), ("Z", false), ("X", false), ("x", false)] {
            assert_eq!(is_live_member(&format!("7 (a) b) {state} 1 42 42 0"), 42), live, "{state}");
        }
        assert!(!is_live_member("7 (sh) S 1 43 43 0", 42), "another group");
    }

    #[tokio::test]
    async fn stop_returns_only_when_every_helper_process_is_gone() {
        let t = tempfile::tempdir().unwrap();
        let fake = t.path().join("chrome-headless-shell");
        write_script(
            &fake,
            "#!/bin/sh\ni=0\nwhile [ $i -lt 150 ]; do sleep 600 & i=$((i+1)); done\n\
             echo 'DevTools listening on ws://127.0.0.1:1/devtools/browser/x' >&2\nexec sleep 600\n",
        );
        // One early return shows only when a helper is slow to die, so stop many times.
        for round in 0..15 {
            let mut o = opts();
            o.bin = Some(fake.clone());
            let r = start_chromium(&o).await.unwrap_or_else(|e| panic!("{e}"));
            let pid = r.pid();
            assert!(group_members(pid) > 100, "the helpers must be running");
            r.stop().await.unwrap();
            assert_eq!(group_members(pid), 0, "round {round}: stop returned while helpers were still alive");
        }
    }

    // The driver's page script runs only in a browser, so a fake endpoint cannot catch a fault in it.
    #[tokio::test]
    async fn the_drivers_page_script_reads_buttons_and_links_in_a_real_browser() {
        let r = must_start().await;
        let b = periscope_driver::connect(r.ws_url(), periscope_driver::Engine::Chromium).await.unwrap();
        let p = b.default_context().new_page().await.unwrap();
        p.goto("data:text/html,<form><label>Nickname<input></label><button>Next</button></form><a href=/x>go</a><div role=button>press</div><label><button type=button>in</button> label</label>").await.unwrap();
        let snap = p.snapshot().await.unwrap();
        for name in ["Next", "go", "press", "in"] {
            assert!(snap.nodes.iter().any(|n| n.name == name), "no node named {name}");
        }
    }

    #[tokio::test]
    async fn chromium_starts_on_a_free_port_with_a_fresh_profile_and_stop_leaves_nothing() {
        let a = must_start().await;
        let b = must_start().await;
        assert!(a.port() > 0 && b.port() > 0 && a.port() != b.port(), "{} {}", a.port(), b.port());
        assert!(a.ws_url().starts_with(&format!("ws://127.0.0.1:{}/devtools/browser/", a.port())));
        assert_ne!(a.scratch_dir(), b.scratch_dir());
        for r in [&a, &b] {
            let profile = r.scratch_dir().join("chromium-profile");
            assert!(profile.join("Default").exists() || profile.exists(), "{}", profile.display());
            assert!(group_members(r.pid()) > 0, "the browser must be running");
        }
        let (pid, dir) = (a.pid(), a.scratch_dir().to_path_buf());
        let (other_pid, other_dir) = (b.pid(), b.scratch_dir().to_path_buf());
        a.stop().await.unwrap();
        assert_eq!(group_members(pid), 0, "a process of the stopped browser is still alive");
        assert!(!dir.exists(), "the profile directory is still there: {}", dir.display());
        assert!(other_dir.exists() && group_members(other_pid) > 0, "stopping one browser must not touch another");
        b.stop().await.unwrap();
        assert_eq!(group_members(other_pid), 0);
        assert!(!other_dir.exists());
    }

    #[tokio::test]
    async fn dropping_a_running_browser_kills_it_and_removes_its_profile() {
        let r = must_start().await;
        let (pid, dir) = (r.pid(), r.scratch_dir().to_path_buf());
        drop(r);
        // Drop cannot wait; the kill is already delivered, and the group is gone once the kernel has run it.
        while group_members(pid) > 0 {
            tokio::task::yield_now().await;
        }
        assert!(!dir.exists(), "{}", dir.display());
    }
}
