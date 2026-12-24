//! `.only`, `forbidOnly`, `test.fail` and `testInfo.retry`, checked through `periscope-test run`.

use std::path::Path;
use std::process::{Command, Stdio};

/// Runs the specs in a directory of their own; returns the exit code and everything the runner printed.
fn run(name: &str, config: &str, specs: &[(&str, &str)], args: &[&str]) -> (i32, String) {
    let dir = std::env::temp_dir().join(format!("periscope-runner-modifiers-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create temp dir");
    let path = dir.join("playwright.config.mjs");
    std::fs::write(&path, format!("export default {{ testDir: '.', workers: 1, {config} }};")).expect("write config");
    for (file, text) in specs {
        std::fs::write(dir.join(file), format!("import {{ expect, test }} from '@playwright/test';\n{text}")).expect("write spec");
    }
    let out = Command::new(env!("CARGO_BIN_EXE_periscope-test"))
        .args(["run", "--config", path.to_str().unwrap()])
        .args(args)
        .current_dir(&dir)
        .env("PERISCOPE_TEST_PACKAGE", Path::new(env!("CARGO_MANIFEST_DIR")).join("../../ts").canonicalize().unwrap())
        .stdin(Stdio::null())
        .output()
        .expect("run the runner");
    let _ = std::fs::remove_dir_all(&dir);
    let text = format!("{}\n{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    (out.status.code().unwrap_or(-1), text)
}

const FOCUSED: &[(&str, &str)] = &[
    ("a.spec.ts", "test('plain a', () => { throw new Error('must not run'); });\ntest.only('focused a', () => {});\n"),
    (
        "b.spec.ts",
        "test.describe.only('group', () => { test('in group 1', () => {}); test('in group 2', () => {}); });
test.describe.only('narrowed', () => {
  test('beside', () => { throw new Error('must not run'); });
  test.describe('inner', () => { test.only('deep', () => {}); });
});
",
    ),
    ("c.spec.ts", "test('plain c', () => { throw new Error('must not run'); });\n"),
];

#[test]
fn only_runs_the_marked_tests_of_every_file() {
    let (code, text) = run("only", "", FOCUSED, &[]);
    assert!(code == 0 && text.contains("4 passed"), "{text}");
    for title in ["focused a", "in group 1", "in group 2", "deep"] {
        assert!(text.contains(title), "{title} did not run:\n{text}");
    }
    for title in ["plain a", "beside", "plain c"] {
        assert!(!text.contains(title), "{title} ran:\n{text}");
    }
}

#[test]
fn forbid_only_refuses_a_run_with_marked_tests() {
    let (code, text) = run("forbid", "forbidOnly: true", FOCUSED, &[]);
    assert!(code == 1 && !text.contains("passed"), "{text}");
    assert!(
        text.contains("item focused with '.only' is not allowed due to the 'forbidOnly' option in 'playwright.config.mjs': \"a.spec.ts focused a\""),
        "{text}"
    );
    assert!(text.contains("\"b.spec.ts narrowed inner deep\""), "{text}");

    let (code, text) = run("forbid-flag", "", FOCUSED, &["--forbid-only"]);
    assert!(code == 1 && text.contains("due to the '--forbid-only' CLI flag"), "{text}");

    let (code, text) = run("forbid-none", "forbidOnly: true", &[("a.spec.ts", "test('one', () => {});")], &[]);
    assert!(code == 0 && text.contains("1 passed"), "{text}");
}

#[test]
fn a_test_marked_fail_passes_when_it_fails() {
    let spec = "const broken = () => { throw new Error('known bug'); };
test('in the body', () => { test.fail(true, 'bug 1'); broken(); });
test('through testInfo', ({}, testInfo) => { testInfo.fail(); expect(testInfo.expectedStatus).toBe('failed'); broken(); });
test('a false condition changes nothing', ({}, testInfo) => { test.fail(false, 'no'); expect(testInfo.annotations).toEqual([]); });
test.fail('declared', broken);
test.describe('group', () => { test.fail(); test('grouped', broken); });
test.describe('callback', () => { test.fail(({ browserName }) => browserName === 'chromium', 'here'); test('called', broken); });
test.describe('callback false', () => { test.fail(({ browserName }) => browserName === 'webkit'); test('not called', () => {}); });
";
    let (code, text) = run("fail", "retries: 1", &[("a.spec.ts", spec)], &[]);
    assert!(code == 0 && text.contains("7 passed"), "{text}");
}

#[test]
fn a_test_marked_fail_fails_when_it_passes_or_times_out() {
    let (code, text) = run("fail-passes", "", &[("a.spec.ts", "test.fail('fixed by now', () => {});")], &[]);
    assert!(code == 1 && text.contains("Expected to fail, but passed."), "{text}");

    let spec = "test('stuck', async () => { test.fail(); test.setTimeout(300); await new Promise(() => {}); });";
    let (code, text) = run("fail-timeout", "", &[("a.spec.ts", spec)], &[]);
    assert!(code == 1 && text.contains("Test timeout of"), "{text}");
}

#[test]
fn retry_is_the_number_of_the_attempt() {
    let spec = "test('third time', ({}, testInfo) => { expect(testInfo.retry).toBe(2); expect(test.info().retry).toBe(2); });
test('first time', ({}, testInfo) => { expect(testInfo.retry).toBe(0); });
";
    let (code, text) = run("retry", "retries: 2", &[("a.spec.ts", spec)], &[]);
    assert!(code == 0 && text.contains("2 passed"), "{text}");
}

#[test]
fn set_timeout_moves_the_limit_of_the_running_test() {
    let spec = "const wait = (ms) => new Promise((done) => setTimeout(done, ms));
test('longer', async ({}, testInfo) => { test.setTimeout(60000); expect(testInfo.timeout).toBe(60000); await wait(2500); });
test('none', async () => { test.setTimeout(0); await wait(2500); });
test.describe('group', () => { test.setTimeout(60000); test('grouped', () => wait(2500)); });
test.describe('configured', () => { test.describe.configure({ timeout: 60000 }); test('set up', () => wait(2500)); });
test('slow', async ({}, testInfo) => { test.setTimeout(20000); test.slow(); expect(testInfo.timeout).toBe(60000); await wait(2500); });
";
    let (code, text) = run("longer", "timeout: 2000", &[("a.spec.ts", spec)], &[]);
    assert!(code == 0 && text.contains("5 passed"), "{text}");

    let spec = "test('shorter', async () => { test.setTimeout(300); await new Promise(() => {}); });";
    let (code, text) = run("shorter", "timeout: 600000", &[("a.spec.ts", spec)], &[]);
    assert!(code == 1 && text.contains("Test timeout of 300ms exceeded."), "{text}");
}
