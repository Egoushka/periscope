//! The program points at an exit-proxy exemption it cannot read, once and without its text, before the engine starts.
use std::process::Command;

fn stderr(allow: &str) -> String {
    // An unknown engine ends the program right after the lists are read.
    let out = Command::new(env!("CARGO_BIN_EXE_periscope-engined"))
        .env_clear()
        .envs([("PERISCOPE_ENGINE_TOKEN", "t"), ("ENGINE", "none"), ("PERISCOPE_EGRESS_ALLOW", allow)])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2));
    String::from_utf8(out.stderr).unwrap()
}

#[test]
fn an_unread_exemption_is_reported_once_without_its_text() {
    let e = stderr("a.test, http://admin:S3CRET@nas.local, 127.1");
    assert_eq!(e.matches("PERISCOPE_EGRESS_ALLOW: cannot read entry #2, #3 ").count(), 1, "{e}");
    assert!(!e.contains("S3CRET"), "{e}");
    assert!(!stderr("a.test, ::1").contains("PERISCOPE_EGRESS_ALLOW"));
}
