#![cfg(unix)]

//! The trace of a failing test, from `periscope-test run` to `periscope-test trace check`. Each file of
//! `tests/traces` is a suite that fails, passes or dies on purpose.

use std::path::{Path, PathBuf};
use std::process::Command;

use serde_json::Value;

struct Suite {
    dir: PathBuf,
}

struct Ran {
    code: Option<i32>,
    report: Value,
    text: String,
}

impl Suite {
    fn new(name: &str, spec: &str, config: &str) -> Suite {
        let here = Path::new(env!("CARGO_MANIFEST_DIR"));
        let dir = std::env::temp_dir().join(format!("periscope-trace-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("node_modules/@periscope")).unwrap();
        std::os::unix::fs::symlink(here.join("../../ts").canonicalize().unwrap(), dir.join("node_modules/@periscope/test")).unwrap();
        std::fs::write(dir.join("package.json"), r#"{"name":"traces","type":"module","private":true}"#).unwrap();
        std::fs::write(dir.join("playwright.config.ts"), format!("export default {{ testDir: '.', timeout: 60000, workers: 1, {config} }};\n")).unwrap();
        std::fs::copy(here.join("tests/specs/site.ts"), dir.join("site.ts")).unwrap();
        std::fs::copy(here.join("tests/traces").join(format!("{spec}.spec.ts")), dir.join(format!("{spec}.spec.ts"))).unwrap();
        Suite { dir }
    }

    fn run(&self) -> Ran {
        let out = Command::new(env!("CARGO_BIN_EXE_periscope-test"))
            .args(["run", "--workers", "1", "--reporter", "json"])
            .current_dir(&self.dir)
            .output()
            .expect("run the suite");
        let stdout = String::from_utf8_lossy(&out.stdout).to_string();
        let text = format!("{stdout}{}", String::from_utf8_lossy(&out.stderr));
        Ran { code: out.status.code(), report: serde_json::from_str(&stdout).unwrap_or(Value::Null), text }
    }

    /// The files under the output directory.
    fn left(&self) -> Vec<String> {
        fn walk(dir: &Path, out: &mut Vec<String>) {
            for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
                out.push(e.path().display().to_string());
                walk(&e.path(), out);
            }
        }
        let mut out = Vec::new();
        walk(&self.dir.join("test-results"), &mut out);
        out
    }
}

impl Drop for Suite {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

impl Ran {
    fn row(&self, title: &str) -> &Value {
        self.report["results"].as_array().into_iter().flatten().find(|r| r["title"] == title).unwrap_or_else(|| panic!("no result for {title:?}:\n{}", self.text))
    }

    fn trace(&self, title: &str) -> PathBuf {
        self.row(title)["traceFile"].as_str().unwrap_or_else(|| panic!("no trace for {title:?}:\n{}", self.text)).into()
    }
}

fn check(file: &Path) -> (Option<i32>, String) {
    let out = Command::new(env!("CARGO_BIN_EXE_periscope-test")).args(["trace", "check"]).arg(file).output().expect("check the trace");
    (out.status.code(), format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr)))
}

fn events(file: &Path) -> Vec<Value> {
    std::fs::read_to_string(file).unwrap().lines().map(|l| serde_json::from_str(l).unwrap()).collect()
}

#[test]
fn a_failing_test_leaves_a_whole_trace_without_its_secrets() {
    let suite = Suite::new("failing", "failing", "use: { trace: 'retain-on-failure', screenshot: 'only-on-failure' }");
    let ran = suite.run();
    assert_eq!(ran.code, Some(1), "{}", ran.text);
    let file = ran.trace("fails on a click");
    let raw = std::fs::read_to_string(&file).unwrap();
    let all = events(&file);
    let find = |what: &str, f: &dyn Fn(&Value) -> bool| all.iter().find(|e| f(e)).unwrap_or_else(|| panic!("no {what} in {:#?}", all.iter().filter(|e| e["type"] != "screenshot").collect::<Vec<_>>()));

    // Every planted value starts the same way. The page logs the typed ones letter by letter.
    let at = raw.find("Planted").map(|i| &raw[i.saturating_sub(200)..(i + 60).min(raw.len())]);
    assert_eq!(at, None, "a secret is in the trace");

    let click = find("failing click", &|e| e["type"] == "begin" && e["method"] == "locator.click" && e["target"] == "locator(\"#late\")");
    let end = find("its end", &|e| e["type"] == "end" && e["action"] == click["action"]);
    assert_eq!(end["ok"], false);
    assert!(end["durationMs"].as_u64().unwrap() >= 700 && end["error"]["message"].as_str().unwrap().contains("#late"), "{end}");
    assert_eq!(all.last().unwrap()["failingAction"], click["action"]);
    for when in ["before", "after"] {
        find(when, &|e| e["type"] == "screenshot" && e["when"] == when && e["action"] == click["action"] && e["jpeg"].is_string());
    }
    let request = |path: &str| find(path, &|e| e["type"] == "request" && e["source"] == "page" && e["url"].as_str().unwrap().ends_with(path)).clone();
    assert_eq!((&request("/routed")["route"], &request("/routed")["status"]), (&"fulfilled".into(), &200.into()));
    assert_eq!(request("/blocked")["route"], "aborted");
    assert!(request("/blocked")["failure"].is_string());
    assert_eq!((&request("/plain")["route"], &request("/plain")["status"]), (&Value::Null, &200.into()));
    find("the API request", &|e| e["type"] == "request" && e["source"] == "api" && e["status"] == 200);
    find("the console line", &|e| e["type"] == "console" && e["text"].as_str().unwrap().starts_with("seen http://127.0.0.1"));
    find("the cookie line", &|e| e["type"] == "console" && e["text"] == "cookies sid=[redacted]");
    find("the page error", &|e| e["type"] == "pageerror" && e["text"] == "the page broke");
    let fill = find("the plain fill", &|e| e["type"] == "begin" && e["method"] == "locator.fill" && e["target"] == "locator(\"#name\")");
    assert_eq!(fill["params"]["textLength"], 16);
    let notes = find("the attachment", &|e| e["type"] == "attachment" && e["name"] == "notes");
    assert_eq!(notes["text"], "typed [redacted] with [redacted] here");
    find("the binary attachment", &|e| e["type"] == "attachment" && e["name"] == "raw" && e["base64"] == "/wAB");

    let (code, said) = check(&file);
    assert_eq!(code, Some(0), "{said}");
    for part in ["Failing action:", "locator(\"#late\")", "Screenshot before", "Screenshot after", "/routed", "the page broke", "The trace is complete."] {
        assert!(said.contains(part), "{part} is not in:\n{said}");
    }

    let mode = |f: &Path| std::os::unix::fs::PermissionsExt::mode(&std::fs::metadata(f).unwrap().permissions()) & 0o777;
    assert_eq!((mode(&file), mode(file.parent().unwrap())), (0o600, 0o700));

    let shots = ran.row("fails on a click")["screenshots"].as_array().cloned().unwrap_or_default();
    assert_eq!(shots.len(), 1, "{}", ran.text);
    assert!(std::fs::read(shots[0].as_str().unwrap()).unwrap().starts_with(b"\x89PNG"));
    assert_eq!(mode(Path::new(shots[0].as_str().unwrap())), 0o600);

    for line in all.iter().filter(|e| e["type"] == "console" && e["text"].as_str().unwrap().contains("so far")) {
        assert!(line["text"].as_str().unwrap().ends_with("so far: [redacted]"), "{line}");
    }

    // A trace that was cut or changed anywhere is refused.
    let broken = suite.dir.join("broken.jsonl");
    let lines: Vec<&str> = raw.lines().collect();
    let without = |n: usize| lines.iter().enumerate().filter(|(i, _)| *i != n).map(|(_, l)| format!("{l}\n")).collect::<String>();
    for (what, text) in [
        ("cut in a line", raw[..raw.len() - 40].to_string()),
        ("without its end", without(lines.len() - 1)),
        ("without an event", without(3)),
        ("with another status", raw.replace("\"status\":\"failed\"", "\"status\":\"passed\"")),
        ("with another address", raw.replacen("/plain", "/other", 1)),
        ("of another version", raw.replacen("\"version\":1", "\"version\":2", 1)),
        ("empty", String::new()),
    ] {
        assert_ne!(text, raw, "{what}");
        std::fs::write(&broken, text).unwrap();
        let (code, said) = check(&broken);
        assert_eq!(code, Some(1), "a trace {what} was accepted:\n{said}");
    }
    assert_eq!(check(&suite.dir.join("absent.jsonl")).0, Some(2));
}

#[test]
fn secrets_that_no_header_or_key_press_showed_are_not_in_the_trace() {
    let suite = Suite::new("planted", "planted", "use: { trace: 'retain-on-failure' }");
    let ran = suite.run();
    for title in ["logs in over the API", "logs in without a page", "reads password fields", "answers dialogs on a page it wrote", "ends after its page changed", "closes a page that changed", "closes a context that changed", "has a cookie for a moment", "has a loud page"] {
        let file = ran.trace(title);
        let raw = std::fs::read_to_string(&file).unwrap();
        let at = raw.find("Planted").map(|i| raw.get(i.saturating_sub(200)..(i + 60).min(raw.len())));
        assert_eq!(at, None, "{title}: a secret is in the trace");
        let (code, said) = check(&file);
        assert_eq!(code, Some(0), "{title}: {}", &said[said.len().saturating_sub(600)..]);
        assert!(said.contains("[redacted]"), "{title}: {said}");
    }
    let burst = ran.trace("says too much at once");
    let last = events(&burst).pop().unwrap();
    let kept = events(&burst).iter().filter(|e| e["type"] == "console").count() as u64;
    assert!(kept + last["dropped"].as_u64().unwrap() + last["lost"].as_u64().unwrap() >= 40_000, "{kept} lines are there: {last}");
    let (code, said) = check(&burst);
    assert!(code == Some(1) && (said.contains("came too fast") || said.contains("over the limit")), "{}", &said[said.len().saturating_sub(600)..]);
    let loud = events(&ran.trace("has a loud page"));
    assert_eq!(loud.iter().filter(|e| e["type"] == "console" && e["text"].as_str().unwrap().starts_with("[redacted] [redacted]")).count(), 2000);
}

/// Width, height and size of a screenshot in a trace.
fn picture(line: &Value) -> (u16, u16, usize) {
    use base64::Engine as _;
    let jpeg = base64::engine::general_purpose::STANDARD.decode(line["jpeg"].as_str().unwrap_or_else(|| panic!("no picture in {line}"))).unwrap();
    // The frame header: marker ff c0..c2, length, precision, height, width.
    let at = jpeg.windows(2).position(|w| w[0] == 0xff && (0xc0..=0xc2).contains(&w[1])).expect("a frame header");
    let number = |i: usize| u16::from_be_bytes([jpeg[at + i], jpeg[at + i + 1]]);
    (number(7), number(5), jpeg.len())
}

/// A screenshot before each call at a phone's own scale costs more than the call. One pixel per CSS pixel says
/// what the page showed; the picture of the failure keeps every pixel.
#[test]
fn on_a_dense_screen_the_pictures_before_calls_are_in_css_pixels() {
    let suite = Suite::new("hidpi", "hidpi", "use: { trace: 'retain-on-failure' }");
    let ran = suite.run();
    assert_eq!(ran.code, Some(1), "{}", ran.text);
    let all = events(&ran.trace("fails after scrolling"));
    let failed = all.iter().find(|e| e["type"] == "begin" && e["method"] == "expect.toHaveText").unwrap_or_else(|| panic!("no expectation:\n{}", ran.text));
    let shot = |when: &str| picture(all.iter().find(|e| e["type"] == "screenshot" && e["when"] == when && e["action"] == failed["action"]).unwrap_or_else(|| panic!("no picture {when} the failure")));
    let (width, height, bytes) = shot("before");
    assert_eq!((width, height), (400, 600));
    // What the viewport showed after the scroll, not the empty top of the document.
    assert!(bytes > 20_000, "{bytes} bytes: the picture is of an empty part of the page");
    let (width, height, _) = shot("after");
    assert_eq!((width, height), (1200, 1800));
}

#[test]
fn a_passing_test_keeps_a_trace_only_when_asked() {
    let suite = Suite::new("passing", "plain", "use: { trace: 'retain-on-failure', screenshot: 'only-on-failure' }");
    let ran = suite.run();
    assert_eq!(ran.code, Some(0), "{}", ran.text);
    assert_eq!(suite.left(), Vec::<String>::new());

    let suite = Suite::new("on", "plain", "use: { trace: { mode: 'on' }, screenshot: 'on' }");
    let ran = suite.run();
    let (code, said) = check(&ran.trace("passes"));
    assert_eq!(code, Some(0), "{said}");
    assert!(said.contains("expect.toHaveText") && said.contains("Status: passed"), "{said}");
    assert_eq!(suite.left().iter().filter(|f| f.ends_with("test-finished-1.png")).count(), 1);
}

#[test]
fn off_records_nothing() {
    let suite = Suite::new("off", "value", "use: { trace: 'off', screenshot: 'off' }");
    let ran = suite.run();
    assert_eq!(ran.code, Some(1), "{}", ran.text);
    assert_eq!(suite.left(), Vec::<String>::new());
}

#[test]
fn a_failure_outside_an_action_and_a_test_out_of_time_have_whole_traces() {
    let suite = Suite::new("value", "value", "use: { trace: 'retain-on-failure' }");
    let ran = suite.run();
    let (code, said) = check(&ran.trace("fails on a value"));
    assert_eq!(code, Some(0), "{said}");
    assert!(said.contains("Failing action: none") && said.contains("Screenshot after"), "{said}");
    let (code, said) = check(&ran.trace("runs out of time in an action"));
    assert_eq!(code, Some(0), "{said}");
    assert!(said.contains("locator.click locator(\"#nowhere\")") && said.contains("still running when the test ended"), "{said}");
}

#[test]
fn the_first_retry_is_traced_and_the_first_attempt_is_not() {
    let suite = Suite::new("retry", "flaky", "retries: 2, use: { trace: 'on-first-retry' }");
    let ran = suite.run();
    assert_eq!(ran.code, Some(0), "{}", ran.text);
    let file = ran.trace("passes the second time");
    assert!(file.to_str().unwrap().contains("-retry1/"), "{file:?}");
    assert_eq!(events(&file)[0]["attempt"], 1);
    assert_eq!(suite.left().iter().filter(|f| f.ends_with(".jsonl")).count(), 1);
}

#[test]
fn a_killed_worker_leaves_a_readable_trace_or_a_statement_that_there_is_none() {
    let suite = Suite::new("killed", "killed", "use: { trace: 'retain-on-failure' }");
    let ran = suite.run();
    let row = ran.row("loses its worker");
    assert!(row["error"].as_str().unwrap().contains("Its trace stops where the worker did"), "{row}");
    let (code, said) = check(&ran.trace("loses its worker"));
    assert_eq!(code, Some(1), "{said}");
    assert!(said.contains("locator.click locator(\"p\")") && said.contains("the run was killed or the file was cut"), "{said}");
    let raw = std::fs::read_to_string(ran.trace("loses its worker")).unwrap();
    assert!(raw.contains("it is [redacted]") && !raw.contains("Planted"), "{raw}");
    let on_disk = std::fs::read_to_string(suite.dir.join("on-disk.txt")).unwrap();
    assert!(on_disk.contains("trace") && !on_disk.contains("Planted"), "{on_disk}");

    let suite = Suite::new("killed-off", "killed", "use: {}");
    let ran = suite.run();
    let row = ran.row("loses its worker");
    assert!(row["error"].as_str().unwrap().contains("There is no trace"), "{row}");
    assert!(row["traceFile"].is_null());
}

#[test]
fn an_unknown_value_is_refused() {
    for config in ["use: { trace: 'sometimes' }", "use: { screenshot: 'retain-on-failure' }", "projects: [{ name: 'a', use: { trace: true } }]"] {
        let suite = Suite::new("wrong", "plain", config);
        let ran = suite.run();
        assert_eq!(ran.code, Some(2), "{config}: {}", ran.text);
        assert!(ran.text.contains("use one of off, on, "), "{}", ran.text);
    }
    let suite = Suite::new("wrong-use", "unknown", "");
    let ran = suite.run();
    assert_eq!(ran.code, Some(1), "{}", ran.text);
    assert!(ran.row("never starts")["error"].as_str().unwrap().contains("unknown trace value \"sometimes\""), "{}", ran.text);
}
