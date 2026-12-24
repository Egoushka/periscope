//! `Reap::Any` calls waitpid(-1), which takes the exit status of every child in the process. These tests get their own
//! test binary and run one at a time, so they cannot take the children of other tests.

use periscope_engines::supervisor::{run, Reap};
use std::process::Command;
use std::time::Duration;
use tokio::sync::{mpsc, watch, Mutex};

static ALONE: Mutex<()> = Mutex::const_new(());

#[tokio::test]
async fn restarts_then_forwards_sigterm() {
    let _alone = ALONE.lock().await;
    let dir = tempfile::tempdir().unwrap();
    let log = dir.path().join("runs");
    let l = log.clone();
    let (pid_tx, mut pid_rx) = watch::channel(None);
    let (sd_tx, sd_rx) = watch::channel(false);
    let (_keep, restart_rx) = mpsc::unbounded_channel();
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
        restart_rx,
        Duration::from_millis(20),
        Reap::Any,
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

#[tokio::test]
async fn restart_request_kills_only_the_run_it_names() {
    let _alone = ALONE.lock().await;
    let dir = tempfile::tempdir().unwrap();
    let log = dir.path().join("runs");
    let l = log.clone();
    let (pid_tx, mut pid_rx) = watch::channel(None);
    let (sd_tx, sd_rx) = watch::channel(false);
    let (restart_tx, restart_rx) = mpsc::unbounded_channel();
    let task = tokio::spawn(run(
        move || {
            let mut c = Command::new("sh");
            c.arg("-c").arg(format!("echo run >> {}; exec sleep 60", l.display()));
            Ok(c)
        },
        pid_tx,
        sd_rx,
        restart_rx,
        Duration::from_millis(20),
        Reap::Any,
    ));
    let runs = || std::fs::read_to_string(&log).map(|s| s.lines().count()).unwrap_or(0);
    pid_rx.wait_for(|p| p.is_some()).await.unwrap();
    let first = pid_rx.borrow().unwrap();
    // A request naming some other pid (a connection from an earlier run) must not touch this one.
    restart_tx.send(first + 1).unwrap();
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!((runs(), *pid_rx.borrow()), (1, Some(first)));
    restart_tx.send(first).unwrap();
    let second = *pid_rx.wait_for(|p| p.is_some_and(|p| p != first)).await.unwrap();
    assert!(second.is_some());
    for _ in 0..200 {
        if runs() >= 2 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(runs(), 2);
    sd_tx.send(true).unwrap();
    tokio::time::timeout(Duration::from_secs(10), task).await.unwrap().unwrap().unwrap();
}
