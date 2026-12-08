//! The page script must fail loudly when typed text does not stick. The crate has no JS engine, so the
//! script runs under `node` against a fake DOM (`walker_value.js`). Without node the test says so and
//! passes; CI images ship node.

use std::process::Command;

fn run_node(script: &str) {
    let dir = env!("CARGO_MANIFEST_DIR");
    let out = match Command::new("node").arg(format!("{dir}/tests/{script}")).arg(format!("{dir}/js/walker.js")).output() {
        Ok(o) => o,
        Err(e) => {
            eprintln!("SKIPPED: node is not available ({e}); {script} did not run");
            return;
        }
    };
    assert!(out.status.success(), "{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
}

#[test]
fn refs_are_stable_and_a_page_supplied_script_object_is_ignored() {
    run_node("walker_refs.js");
}

#[test]
fn typing_only_reaches_the_named_element() {
    run_node("walker_focus.js");
}

#[test]
fn typed_text_that_does_not_stick_is_an_error() {
    let dir = env!("CARGO_MANIFEST_DIR");
    let out = match Command::new("node").arg(format!("{dir}/tests/walker_value.js")).arg(format!("{dir}/js/walker.js")).output() {
        Ok(o) => o,
        Err(e) => {
            eprintln!("SKIPPED: node is not available ({e}); the walker value check did not run");
            return;
        }
    };
    assert!(out.status.success(), "{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
}
