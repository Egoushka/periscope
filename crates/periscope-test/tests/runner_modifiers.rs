//! `.only`, `forbidOnly`, `test.fail`, `testInfo.retry` and the command line flags, checked through `periscope-test run`.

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

const TWO_PROJECTS: &str = "projects: [{ name: 'desktop' }, { name: 'phone' }]";
const NAMED: &[(&str, &str)] = &[
    ("a.spec.ts", "test.describe('Sign in', () => { test('with a password', () => {}); });\ntest('sign out', () => {});\n"),
    ("phone.spec.ts", "test('menu', () => {});\n"),
];

#[test]
fn an_unknown_flag_stops_the_run_and_is_named() {
    let specs = &[("a.spec.ts", "test('one', () => {});")];
    for (args, named) in [
        (&["--headed"][..], "--headed"),
        (&["--shard=1/2"][..], "--shard=1/2"),
        (&["-x"][..], "-x"),
        (&["--forbid-only=yes"][..], "--forbid-only=yes"),
        (&["--workers", "half"][..], "--workers"),
        (&["--retries", "-1"][..], "--retries"),
        (&["--timeout"][..], "--timeout"),
        (&["--reporter"][..], "--reporter"),
        (&["--grep", "("][..], "--grep"),
    ] {
        let (code, text) = run("unknown", "", specs, args);
        assert!(code == 2 && text.contains(named), "{args:?}: {code}\n{text}");
        assert!(!text.contains("passed"), "{args:?} ran tests:\n{text}");
    }
}

#[test]
fn project_runs_the_named_projects_only() {
    // "phone" is also part of a file name: as a file filter it would run that file in both projects.
    for args in [&["--project", "phone"][..], &["--project=PHONE"], &["--project", "ph*"]] {
        let (code, text) = run("project", TWO_PROJECTS, NAMED, args);
        assert!(code == 0 && text.contains("3 passed") && !text.contains("[desktop]"), "{args:?}\n{text}");
    }
    let (code, text) = run("projects", TWO_PROJECTS, NAMED, &["--project", "phone", "desktop"]);
    assert!(code == 0 && text.contains("6 passed"), "{text}");
    let (code, text) = run("project-none", TWO_PROJECTS, NAMED, &["--project", "tablet"]);
    assert!(code == 1 && text.contains("tablet") && text.contains("desktop, phone"), "{code}\n{text}");
}

#[test]
fn grep_picks_tests_by_project_file_and_title() {
    for (args, passed) in [
        (&["--grep", "SIGN IN"][..], "2 passed"),
        (&["-g", "password|menu"], "4 passed"),
        (&["--grep=^phone a.spec.ts sign"], "2 passed"),
        (&["--grep", "/Sign/"], "2 passed"),
        (&["--grep", "sign", "--project", "phone"], "2 passed"),
    ] {
        let (code, text) = run("grep", TWO_PROJECTS, NAMED, args);
        assert!(code == 0 && text.contains(passed), "{args:?}\n{text}");
    }
    let (code, text) = run("grep-none", TWO_PROJECTS, NAMED, &["--grep", "no such test"]);
    assert!(code == 1 && text.contains("No tests found"), "{code}\n{text}");
}

#[test]
fn retries_and_timeout_on_the_command_line_override_the_config() {
    let flaky = &[("a.spec.ts", "test('second time', ({}, testInfo) => { expect(testInfo.retry).toBe(1); });")];
    let (code, text) = run("retries", "", flaky, &["--retries", "1"]);
    assert!(code == 0 && text.contains("1 passed"), "{text}");
    let (code, text) = run("retries-off", "retries: 2", flaky, &["--retries=0"]);
    assert!(code == 1 && text.contains("1 failed"), "{text}");

    let slow = &[("a.spec.ts", "test('slow', async () => { await new Promise((done) => setTimeout(done, 1500)); });")];
    let (code, text) = run("timeout", "", slow, &["--timeout", "200"]);
    assert!(code == 1 && text.contains("Test timeout of 200ms exceeded"), "{text}");
    let (code, text) = run("timeout-raised", "timeout: 100", slow, &["--timeout=20000"]);
    assert!(code == 0 && text.contains("1 passed"), "{text}");
}

const ONE: &[(&str, &str)] = &[("a.spec.ts", "test('one', () => {});")];

#[test]
fn a_run_that_finds_no_tests_fails_and_names_what_matched_nothing() {
    for (args, named) in [
        (&["nope"][..], "file filter \"nope\" matched no test"),
        (&["nope", "gone"], "file filters \"nope\", \"gone\" matched no test"),
        (&["--grep", "absent"], "--grep \"absent\" matched no test"),
        (&["a.spec", "-g", "absent"], "--grep \"absent\" matched no test"),
        (&["--grep", "one", "nope"], "file filter \"nope\" matched no test"),
    ] {
        let (code, text) = run("empty", "", ONE, args);
        assert!(code == 1 && text.contains("No tests found") && text.contains(named), "{args:?}: {code}\n{text}");
        assert!(!text.contains("passed") && !text.contains("skipped"), "{args:?}\n{text}");
    }
    for (name, specs) in [("no-files", &[][..]), ("no-tests", &[("a.spec.ts", "")][..])] {
        let (code, text) = run(name, "", specs, &[]);
        assert!(code == 1 && text.contains("No tests found"), "{name}: {code}\n{text}");
    }
}

#[test]
fn a_run_with_some_tests_or_only_skipped_ones_is_not_empty() {
    // As in Playwright, only the whole run counts: one filter of two may match nothing.
    let (code, text) = run("one-of-two", "", ONE, &["a.spec", "nope"]);
    assert!(code == 0 && text.contains("1 passed"), "{code}\n{text}");
    let (code, text) = run("skipped-only", "", &[("a.spec.ts", "test.skip('later', () => {});")], &["a.spec"]);
    assert!(code == 0 && text.contains("1 skipped"), "{code}\n{text}");
}

#[test]
fn pass_with_no_tests_lets_an_empty_run_pass() {
    for (name, specs, args) in [
        ("filter", ONE, &["--pass-with-no-tests", "nope"][..]),
        ("grep", ONE, &["--grep", "absent", "--pass-with-no-tests"]),
        ("files", &[], &["--pass-with-no-tests"]),
    ] {
        let (code, text) = run(&format!("pass-{name}"), "", specs, args);
        assert!(code == 0 && text.contains("0 passed"), "{name}: {code}\n{text}");
    }
    for specs in [ONE, &[]] {
        let (code, text) = run("pass-json", "", specs, &["--pass-with-no-tests", "--reporter", "json", "nope"]);
        assert!(code == 0 && text.trim_start().starts_with('{') && text.contains("\"passed\": 0"), "{code}\n{text}");
    }
    // Playwright refuses a project it does not have before it looks for tests.
    let (code, text) = run("pass-project", TWO_PROJECTS, NAMED, &["--pass-with-no-tests", "--project", "tablet"]);
    assert!(code == 1 && text.contains("tablet"), "{code}\n{text}");
}

#[test]
fn an_unknown_reporter_is_refused_with_the_valid_ones() {
    for args in [&["--reporter", "dot"][..], &["--reporter=html"], &["--reporter=list,json"]] {
        let (code, text) = run("reporter", "", ONE, args);
        let value = args.last().unwrap().trim_start_matches("--reporter=");
        assert!(code == 2 && text.contains(value) && text.contains("list, json"), "{args:?}: {code}\n{text}");
        assert!(!text.contains("passed"), "{args:?} ran tests:\n{text}");
    }
    let (code, text) = run("reporter-list", "", ONE, &["--reporter", "list"]);
    assert!(code == 0 && text.contains("1 passed"), "{text}");
    // A config written for Playwright may name a reporter of Playwright's; it still runs, as `list`.
    let (code, text) = run("reporter-config", "reporter: 'html'", ONE, &[]);
    assert!(code == 0 && text.contains("1 passed"), "{text}");
}
