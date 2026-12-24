//! The control plane names an exemption it cannot read, once, although it reads the list in several places.
use std::io::{BufRead, BufReader};
use std::process::{Command, Stdio};

fn log_until_listening(hosts: &str) -> String {
    let dir = tempfile::tempdir().unwrap();
    let mut child = Command::new(env!("CARGO_BIN_EXE_periscope"))
        .env_clear()
        .env("PERISCOPE_ALLOW_PRIVATE_HOSTS", hosts)
        .env("PERISCOPE_LISTEN", "127.0.0.1:0")
        .env("PERISCOPE_DATA_DIR", dir.path())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut log = String::new();
    for line in BufReader::new(child.stdout.take().unwrap()).lines() {
        let line = line.unwrap();
        log += &line;
        log.push('\n');
        if line.contains("periscope listening") {
            break;
        }
    }
    child.kill().unwrap();
    child.wait().unwrap();
    assert!(log.contains("periscope listening"), "{log}");
    log
}

#[test]
fn an_unread_exemption_is_named_once() {
    let log = log_until_listening("a.test, nas.local/, ::1");
    assert_eq!(log.matches("PERISCOPE_ALLOW_PRIVATE_HOSTS: cannot read").count(), 1, "{log}");
    assert!(log.contains(r#""nas.local/", "::1""#), "{log}");
    assert!(!log_until_listening("a.test, [::1]").contains("PERISCOPE_ALLOW_PRIVATE_HOSTS"));
}
