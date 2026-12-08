use std::io;
use std::process::Command;
use std::time::Duration;
use tokio::signal::unix::{signal, SignalKind};
use tokio::sync::watch;

/// Runs `make()` as a child, restarting it whenever it exits, until `shutdown` turns true.
/// This task is the only caller of waitpid(-1): as PID 1 it must reap orphans too, and
/// a second reaper would steal the engine's exit status.
pub async fn run(
    mut make: impl FnMut() -> io::Result<Command>,
    pid_tx: watch::Sender<Option<u32>>,
    mut shutdown: watch::Receiver<bool>,
    restart_delay: Duration,
) -> io::Result<()> {
    let mut chld = signal(SignalKind::child())?;
    loop {
        if *shutdown.borrow() {
            return Ok(());
        }
        let mut cmd = make()?;
        use std::os::unix::process::CommandExt;
        cmd.process_group(0);
        let spawned = cmd.spawn();
        let pid = match spawned {
            Ok(c) => c.id() as i32,
            Err(e) => {
                eprintln!("engine spawn failed: {e}");
                if wait_or_shutdown(&mut shutdown, restart_delay).await {
                    return Ok(());
                }
                continue;
            }
        };
        eprintln!("engine started pid {pid}");
        pid_tx.send_replace(Some(pid as u32));
        let mut term_sent = false;
        loop {
            // A SIGCHLD that landed before this loop is latched by the signal stream, but the
            // child may also have exited already; reap first so neither is missed.
            if reap(pid) {
                break;
            }
            tokio::select! {
                _ = chld.recv() => {}
                r = shutdown.changed(), if !term_sent => {
                    if r.is_ok() && *shutdown.borrow() {
                        term_sent = true;
                        unsafe { libc::kill(pid, libc::SIGTERM) };
                    }
                }
            }
        }
        pid_tx.send_replace(None);
        // Stragglers of the engine's process group would otherwise hold ports and memory.
        unsafe { libc::kill(-pid, libc::SIGKILL) };
        reap(pid);
        eprintln!("engine pid {pid} exited");
        if *shutdown.borrow() || wait_or_shutdown(&mut shutdown, restart_delay).await {
            return Ok(());
        }
    }
}

/// Reaps every exited child; true when `engine` was among them.
fn reap(engine: i32) -> bool {
    let mut found = false;
    loop {
        let mut status = 0;
        let r = unsafe { libc::waitpid(-1, &mut status, libc::WNOHANG) };
        if r <= 0 {
            // 0: children exist but none exited; -1: no children left (ECHILD)
            if r < 0 {
                found = true;
            }
            return found;
        }
        if r == engine {
            found = true;
        }
    }
}

async fn wait_or_shutdown(shutdown: &mut watch::Receiver<bool>, d: Duration) -> bool {
    tokio::select! {
        _ = tokio::time::sleep(d) => false,
        _ = shutdown.wait_for(|v| *v) => true,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn restarts_then_forwards_sigterm() {
        let dir = tempfile::tempdir().unwrap();
        let log = dir.path().join("runs");
        let l = log.clone();
        let (pid_tx, mut pid_rx) = watch::channel(None);
        let (sd_tx, sd_rx) = watch::channel(false);
        let mut n = 0;
        let task = tokio::spawn(run(
            move || {
                n += 1;
                let mut c = Command::new("sh");
                // first two runs exit by themselves; the third sleeps until TERM
                let body = if n < 3 { "sleep 0.1" } else { "exec sleep 60" };
                c.arg("-c").arg(format!("echo run >> {}; {body}", l.display()));
                Ok(c)
            },
            pid_tx,
            sd_rx,
            Duration::from_millis(20),
        ));
        let runs = || std::fs::read_to_string(&log).map(|s| s.lines().count()).unwrap_or(0);
        for _ in 0..200 {
            if runs() >= 3 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        assert_eq!(runs(), 3);
        pid_rx.wait_for(|p| p.is_some()).await.unwrap();
        let pid = pid_rx.borrow().unwrap();
        sd_tx.send(true).unwrap();
        tokio::time::timeout(Duration::from_secs(10), task).await.unwrap().unwrap().unwrap();
        assert_eq!(runs(), 3);
        assert!(unsafe { libc::kill(pid as i32, 0) } != 0, "child must be gone");
    }
}
