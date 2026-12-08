//! The page script must fail loudly when typed text does not stick. The crate has no JS engine, so the
//! script runs under `node` against a fake DOM (`walker_value.js`). Without node the test says so and
//! passes; CI images ship node.

use std::process::Command;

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
