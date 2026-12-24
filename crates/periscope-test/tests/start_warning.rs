//! `periscope-test serve` points at an exemption it cannot read, once and without its text: a CI job keeps this output.
use std::process::{Command, Stdio};

fn stderr(hosts: &str) -> String {
    let out = Command::new(env!("CARGO_BIN_EXE_periscope-test"))
        .arg("serve")
        .env("PERISCOPE_ALLOW_PRIVATE_HOSTS", hosts)
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert!(out.status.success());
    String::from_utf8(out.stderr).unwrap()
}

#[test]
fn an_unread_exemption_is_reported_once_without_its_text() {
    let e = stderr("a.test, http://admin:S3CRET@nas.local");
    assert_eq!(e.matches("PERISCOPE_ALLOW_PRIVATE_HOSTS: cannot read entry #2 ").count(), 1, "{e}");
    assert!(!e.contains("S3CRET"), "{e}");
    assert!(!stderr("a.test, [::1]").contains("PERISCOPE_ALLOW_PRIVATE_HOSTS"));
}
