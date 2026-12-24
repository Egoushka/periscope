//! The program names an exit-proxy exemption it cannot read, once, before the engine starts.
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
fn an_unread_exemption_is_named_once() {
    let e = stderr("a.test, nas.local/, 127.1");
    assert_eq!(e.matches("PERISCOPE_EGRESS_ALLOW: cannot read \"nas.local/\", \"127.1\"").count(), 1, "{e}");
    assert!(!stderr("a.test, ::1").contains("PERISCOPE_EGRESS_ALLOW"));
}
