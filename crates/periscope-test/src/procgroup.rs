//! Process groups for the test runner: every worker, globalSetup and webServer runs in its own group so
//! one call can stop it together with the processes it started.

use std::collections::HashSet;
use std::io;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use tokio::process::{Child, Command};

/// How long a process group gets to exit after TERM before it is KILLed.
pub const TERM_GRACE: Duration = Duration::from_secs(5);
/// How long to wait after KILL for group processes to disappear.
pub const KILL_WAIT: Duration = Duration::from_secs(2);
/// A bench child is itself a runner with its own TERM grace, so the bench waits past that cleanup
/// before force-killing it; otherwise nested workers and browsers could be orphaned.
pub const NESTED_TERM_GRACE: Duration = Duration::from_secs(10);

static GROUPS: OnceLock<Mutex<HashSet<u32>>> = OnceLock::new();

fn groups() -> &'static Mutex<HashSet<u32>> {
    GROUPS.get_or_init(|| Mutex::new(HashSet::new()))
}

/// The whole process group led by `pid` receives `signal`.
pub fn signal_group(pid: u32, signal: i32) {
    #[cfg(unix)]
    if pid > 0 {
        unsafe { libc::kill(-(pid as i32), signal) };
    }
    #[cfg(not(unix))]
    {
        let _ = (pid, signal);
    }
}

/// True while at least one live (non-zombie) process remains in the group.
pub fn group_alive(pid: u32) -> bool {
    #[cfg(unix)]
    {
        pid > 0 && periscope_engines::process::group_members(pid) > 0
    }
    #[cfg(not(unix))]
    {
        let _ = pid;
        false
    }
}

fn register_group(pid: u32) {
    if pid > 0 {
        groups().lock().unwrap_or_else(|e| e.into_inner()).insert(pid);
    }
}

fn unregister_group(pid: u32) {
    if pid > 0 {
        groups().lock().unwrap_or_else(|e| e.into_inner()).remove(&pid);
    }
}

/// A child started as the leader of its own process group. Dropping it kills the group; `terminate` waits
/// for the group to be gone (TERM, then KILL after `grace`).
pub struct GroupChild {
    pub child: Child,
    pid: u32,
    reaped: bool,
}

impl GroupChild {
    pub fn spawn(cmd: &mut Command) -> io::Result<GroupChild> {
        cmd.process_group(0).kill_on_drop(true);
        let child = cmd.spawn()?;
        let pid = child.id().unwrap_or(0);
        register_group(pid);
        Ok(GroupChild { child, pid, reaped: false })
    }

    pub fn pid(&self) -> u32 {
        self.pid
    }

    /// Non-blocking reap of the group leader; returns its status once.
    pub fn try_wait(&mut self) -> Option<std::process::ExitStatus> {
        if self.reaped {
            return None;
        }
        match self.child.try_wait() {
            Ok(Some(status)) => {
                self.reaped = true;
                Some(status)
            }
            _ => None,
        }
    }

    /// Waits for the group leader to exit and reaps it.
    pub async fn wait(&mut self) -> io::Result<std::process::ExitStatus> {
        let status = self.child.wait().await?;
        self.reaped = true;
        Ok(status)
    }

    /// Waits up to `limit` for the group leader to exit.
    pub async fn wait_child(&mut self, limit: Duration) -> bool {
        if self.reaped {
            return true;
        }
        match tokio::time::timeout(limit, self.child.wait()).await {
            Ok(Ok(_)) | Ok(Err(_)) => {
                self.reaped = true;
                true
            }
            Err(_) => false,
        }
    }

    /// Sends TERM to the whole group, waits up to `grace` for every member to exit, then KILLs survivors
    /// and reaps the leader. Safe to call after the leader has already exited (sweeps descendants).
    pub async fn terminate(&mut self, grace: Duration) {
        let pid = self.pid;
        if pid == 0 {
            if !self.reaped {
                let _ = self.child.start_kill();
                let _ = self.child.wait().await;
                self.reaped = true;
            }
            return;
        }
        if group_alive(pid) {
            signal_group(pid, libc::SIGTERM);
        }
        let deadline = Instant::now() + grace;
        loop {
            if !self.reaped {
                if let Ok(Some(_)) = self.child.try_wait() {
                    self.reaped = true;
                }
            }
            if !group_alive(pid) {
                break;
            }
            if Instant::now() >= deadline {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        if group_alive(pid) {
            signal_group(pid, libc::SIGKILL);
        }
        if !self.reaped {
            let _ = self.child.start_kill();
            let _ = self.child.wait().await;
            self.reaped = true;
        }
        let deadline = Instant::now() + KILL_WAIT;
        while group_alive(pid) && Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        if group_alive(pid) {
            eprintln!("periscope-test: warning: process group {pid} still has live processes after SIGKILL");
        }
        unregister_group(pid);
        self.pid = 0;
    }
}

impl Drop for GroupChild {
    fn drop(&mut self) {
        if self.pid > 0 {
            // A future may be dropped before its async cleanup runs (cancellation, panic, early return).
            signal_group(self.pid, libc::SIGKILL);
            unregister_group(self.pid);
            self.pid = 0;
        }
        if !self.reaped {
            let _ = self.child.start_kill();
        }
    }
}

/// Terminal stops every group this process registered: TERM first with `grace` so RPC servers can close
/// their browsers, then KILL for anything still alive.
pub async fn terminate_all_registered(grace: Duration, hard: Duration) {
    let pids: Vec<u32> = {
        let g = groups().lock().unwrap_or_else(|e| e.into_inner());
        g.iter().copied().collect()
    };
    for pid in &pids {
        if group_alive(*pid) {
            signal_group(*pid, libc::SIGTERM);
        }
    }
    let deadline = Instant::now() + grace;
    while Instant::now() < deadline && pids.iter().any(|p| group_alive(*p)) {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    for pid in &pids {
        if group_alive(*pid) {
            signal_group(*pid, libc::SIGKILL);
        }
    }
    let deadline = Instant::now() + hard;
    while Instant::now() < deadline && pids.iter().any(|p| group_alive(*p)) {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

/// Waits for SIGINT or SIGTERM and returns the shell-style exit code (130 or 143).
pub async fn wait_for_termination() -> i32 {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{signal, SignalKind};
        let mut term = match signal(SignalKind::terminate()) {
            Ok(s) => s,
            Err(_) => {
                let _ = tokio::signal::ctrl_c().await;
                return 130;
            }
        };
        let mut interrupt = match signal(SignalKind::interrupt()) {
            Ok(s) => s,
            Err(_) => {
                let _ = tokio::signal::ctrl_c().await;
                return 130;
            }
        };
        tokio::select! {
            _ = term.recv() => 143,
            _ = interrupt.recv() => 130,
        }
    }
    #[cfg(not(unix))]
    {
        let _ = tokio::signal::ctrl_c().await;
        130
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Stdio;
    use tokio::io::{AsyncBufReadExt, BufReader};

    #[cfg(unix)]
    #[tokio::test]
    async fn terminate_kills_the_whole_group_including_term_ignoring_children() {
        let mut cmd = Command::new("sh");
        // The child ignores TERM, so cleanup must escalate to KILL for the group.
        cmd.arg("-c").arg("trap '' TERM; sleep 60 & echo $!; wait");
        cmd.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null());
        let mut group = GroupChild::spawn(&mut cmd).expect("spawn group leader");
        let pid = group.pid();
        assert!(pid > 0);

        let mut lines = BufReader::new(group.child.stdout.take().expect("piped stdout")).lines();
        let line = tokio::time::timeout(Duration::from_secs(5), lines.next_line())
            .await
            .expect("line arrives")
            .expect("read line")
            .expect("grandchild pid line");
        let grandchild: i32 = line.trim().parse().expect("pid");
        assert_eq!(unsafe { libc::kill(grandchild, 0) }, 0, "grandchild is running");
        assert!(group_alive(pid));

        group.terminate(Duration::from_millis(100)).await;

        assert!(!group_alive(pid));
        let deadline = Instant::now() + Duration::from_secs(2);
        while unsafe { libc::kill(grandchild, 0) } == 0 && Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert_ne!(unsafe { libc::kill(grandchild, 0) }, 0, "grandchild is gone");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn terminal_cleanup_kills_every_registered_group() {
        let mut cmd = Command::new("sh");
        cmd.arg("-c").arg("sleep 60 & echo $!; wait");
        cmd.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null());
        let mut group = GroupChild::spawn(&mut cmd).expect("spawn group leader");
        let pid = group.pid();
        let mut lines = BufReader::new(group.child.stdout.take().expect("piped stdout")).lines();
        let line = tokio::time::timeout(Duration::from_secs(5), lines.next_line())
            .await
            .expect("line arrives")
            .expect("read line")
            .expect("grandchild pid line");
        let grandchild: i32 = line.trim().parse().expect("pid");

        terminate_all_registered(Duration::from_millis(100), Duration::from_secs(2)).await;

        assert!(!group_alive(pid));
        assert_ne!(unsafe { libc::kill(grandchild, 0) }, 0);
        // Keep the guard from doing anything after we already verified the kill.
        group.terminate(Duration::from_millis(10)).await;
    }
}
