#![cfg(unix)]

//! Process-tree cleanup at the CLI boundary: `serve` shuts its browser side down on SIGTERM, and a
//! terminated `run` sweeps every process in each worker's group, including children that ignore TERM.

use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

fn process_alive(pid: u32) -> bool {
    let Ok(stat) = std::fs::read_to_string(format!("/proc/{pid}/stat")) else {
        return false;
    };
    let Some((_, rest)) = stat.rsplit_once(')') else {
        return true;
    };
    !rest.trim_start().starts_with('Z')
}

fn wait_until(limit: Duration, mut ok: impl FnMut() -> bool) -> bool {
    let deadline = Instant::now() + limit;
    while Instant::now() < deadline {
        if ok() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    ok()
}

fn wait_child(child: &mut Child, limit: Duration) -> Option<std::process::ExitStatus> {
    let deadline = Instant::now() + limit;
    while Instant::now() < deadline {
        if let Ok(Some(status)) = child.try_wait() {
            return Some(status);
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    None
}

fn send_signal(pid: u32, signal: i32) {
    let rc = unsafe { libc::kill(pid as i32, signal) };
    assert_eq!(rc, 0, "signal {signal} to pid {pid}: {}", std::io::Error::last_os_error());
}

fn temp_dir(name: &str) -> PathBuf {
    let base = if Path::new("/tmp/opencode").is_dir() {
        PathBuf::from("/tmp/opencode")
    } else {
        std::env::temp_dir()
    };
    let dir = base.join(format!("periscope-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create temp dir");
    dir
}

fn ts_package() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../ts")
        .canonicalize()
        .expect("ts package directory")
}

#[test]
fn serve_exits_on_sigterm_after_answering_a_request() {
    let bin = env!("CARGO_BIN_EXE_periscope-test");
    let mut child = Command::new(bin)
        .arg("serve")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn serve");
    let mut stdin = child.stdin.take().expect("serve stdin");
    stdin
        .write_all(b"{\"id\":1,\"method\":\"no.such.method\",\"params\":{}}\n")
        .expect("write request");
    stdin.flush().expect("flush request");

    let mut stdout = BufReader::new(child.stdout.take().expect("serve stdout"));
    let mut line = String::new();
    stdout.read_line(&mut line).expect("read reply");
    assert!(line.contains("\"id\":1"), "reply: {line}");

    send_signal(child.id(), libc::SIGTERM);
    let status = wait_child(&mut child, Duration::from_secs(5)).expect("serve exits after SIGTERM");
    assert_eq!(status.code(), Some(143), "serve exit status: {status:?}");
}

#[test]
fn sigterm_to_run_kills_workers_and_descendants_that_ignore_term() {
    let dir = temp_dir("process-tree");
    let pid_file = dir.join("pids");
    let config = dir.join("playwright.config.mjs");
    std::fs::write(
        &config,
        r#"export default {
  testDir: ".",
  timeout: 60000,
  workers: 1,
  use: {},
  projects: [{ name: "p", use: {} }],
};
"#,
    )
    .expect("write config");
    std::fs::write(
        dir.join("tree.spec.ts"),
        r#"import { test } from "@playwright/test";
import { spawn } from "node:child_process";

test("holds a TERM-ignoring child and grandchild until the runner cancels", async () => {
  spawn("sh", ["-c", 'trap "" TERM; sleep 60 & echo $$ $! > "$PID_FILE"; wait'], {
    env: { ...process.env, PID_FILE: process.env.PID_FILE! },
    stdio: "ignore",
  });
  await new Promise(() => {});
});
"#,
    )
    .expect("write spec");

    let mut runner = Command::new(env!("CARGO_BIN_EXE_periscope-test"))
        .args(["run", "--config", config.to_str().unwrap(), "--workers", "1", "--reporter", "json"])
        .current_dir(&dir)
        .env("PERISCOPE_TEST_PACKAGE", ts_package())
        .env("PID_FILE", &pid_file)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn runner");

    let mut pids: Vec<u32> = Vec::new();
    let ready = wait_until(Duration::from_secs(20), || {
        let Ok(text) = std::fs::read_to_string(&pid_file) else {
            return false;
        };
        let parsed: Vec<u32> = text.split_whitespace().filter_map(|s| s.parse().ok()).collect();
        if parsed.len() == 2 {
            pids = parsed;
            return true;
        }
        false
    });
    if !ready {
        let _ = send_signal(runner.id(), libc::SIGTERM);
        let _ = wait_child(&mut runner, Duration::from_secs(8));
        panic!("test process did not write its pids");
    }
    assert!(pids.iter().all(|pid| process_alive(*pid)), "pids running before cancel: {pids:?}");

    send_signal(runner.id(), libc::SIGTERM);
    let status = wait_child(&mut runner, Duration::from_secs(20)).unwrap_or_else(|| {
        let _ = runner.kill();
        panic!("runner did not exit after SIGTERM");
    });
    assert_eq!(status.code(), Some(143), "runner exit status: {status:?}");

    let gone = wait_until(Duration::from_secs(3), || pids.iter().all(|pid| !process_alive(*pid)));
    assert!(gone, "descendants survived runner cancellation: {pids:?}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn sigterm_to_bench_kills_nested_runner_process_tree() {
    let dir = temp_dir("bench-cancel");
    let pid_file = dir.join("pids");
    let config = dir.join("playwright.config.mjs");
    std::fs::write(
        &config,
        r#"export default {
  testDir: ".",
  timeout: 60000,
  workers: 1,
  use: {},
  projects: [{ name: "p", use: {} }],
};
"#,
    )
    .expect("write config");
    std::fs::write(
        dir.join("bench.spec.ts"),
        r#"import { test } from "@playwright/test";
import { spawn } from "node:child_process";

test("holds a TERM-ignoring child and grandchild while the bench measures", async () => {
  spawn("sh", ["-c", 'trap "" TERM; sleep 60 & echo $$ $! > "$PID_FILE"; wait'], {
    env: { ...process.env, PID_FILE: process.env.PID_FILE! },
    stdio: "ignore",
  });
  await new Promise(() => {});
});
"#,
    )
    .expect("write spec");

    let out = dir.join("report.md");
    let mut bench = Command::new(env!("CARGO_BIN_EXE_periscope-test"))
        .args([
            "bench",
            "--against",
            "playwright",
            "--runs",
            "1",
            "--config",
            config.to_str().unwrap(),
            "--out",
            out.to_str().unwrap(),
            dir.to_str().unwrap(),
        ])
        .current_dir(&dir)
        .env("PERISCOPE_TEST_PACKAGE", ts_package())
        .env("PID_FILE", &pid_file)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn bench");

    let mut pids: Vec<u32> = Vec::new();
    let ready = wait_until(Duration::from_secs(20), || {
        let Ok(text) = std::fs::read_to_string(&pid_file) else {
            return false;
        };
        let parsed: Vec<u32> = text.split_whitespace().filter_map(|s| s.parse().ok()).collect();
        if parsed.len() == 2 {
            pids = parsed;
            return true;
        }
        false
    });
    if !ready {
        let _ = send_signal(bench.id(), libc::SIGTERM);
        let _ = wait_child(&mut bench, Duration::from_secs(12));
        panic!("bench's nested test did not write its pids");
    }
    assert!(pids.iter().all(|pid| process_alive(*pid)), "pids running before cancel: {pids:?}");

    send_signal(bench.id(), libc::SIGTERM);
    let status = wait_child(&mut bench, Duration::from_secs(20)).unwrap_or_else(|| {
        let _ = bench.kill();
        panic!("bench did not exit after SIGTERM");
    });
    assert_eq!(status.code(), Some(143), "bench exit status: {status:?}");

    let gone = wait_until(Duration::from_secs(3), || pids.iter().all(|pid| !process_alive(*pid)));
    if !gone {
        for pid in &pids {
            let _ = send_signal(*pid, libc::SIGKILL);
        }
    }
    let _ = std::fs::remove_dir_all(&dir);
    assert!(gone, "nested runner descendants survived bench cancellation: {pids:?}");
}

