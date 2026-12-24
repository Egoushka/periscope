#![cfg(unix)]

//! The TypeScript package against a real browser: each file of `tests/specs` goes through `periscope-test run`.

use std::path::Path;
use std::process::Command;

fn run(spec: &str) {
    let here = Path::new(env!("CARGO_MANIFEST_DIR"));
    let dir = std::env::temp_dir().join(format!("periscope-spec-{spec}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("node_modules/@periscope")).expect("create the project");
    let ts = here.join("../../ts").canonicalize().expect("ts package directory");
    std::os::unix::fs::symlink(ts, dir.join("node_modules/@periscope/test")).expect("link the package");
    std::fs::write(dir.join("package.json"), r#"{"name":"specs","type":"module","private":true}"#).expect("write package.json");
    std::fs::write(dir.join("periscope.config.ts"), "export default { testDir: '.', timeout: 30000, workers: 1 };\n").expect("write config");
    for file in [format!("{spec}.spec.ts"), "site.ts".to_string(), "echo.ts".to_string()] {
        std::fs::copy(here.join("tests/specs").join(&file), dir.join(&file)).expect("copy the spec");
    }
    let out = Command::new(env!("CARGO_BIN_EXE_periscope-test"))
        .args(["run", "--config", "periscope.config.ts", "--workers", "1"])
        .current_dir(&dir)
        .output()
        .expect("run the spec");
    let text = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    assert!(out.status.success(), "{spec}.spec.ts failed:\n{text}");
    assert!(text.contains(" passed"), "{spec}.spec.ts ran nothing:\n{text}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn frames() {
    run("frames");
}

#[test]
fn files_and_popups() {
    run("files_and_popups");
}

#[test]
fn dragging() {
    run("dragging");
}

#[test]
fn sockets() {
    run("sockets");
}

#[test]
fn clock() {
    run("clock");
}

#[test]
fn routing() {
    run("routing");
}

#[test]
fn dialogs() {
    run("dialogs");
}

#[test]
fn content() {
    run("content");
}

#[test]
fn service_workers() {
    run("service_workers");
}
