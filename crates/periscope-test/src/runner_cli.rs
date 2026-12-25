//! The test runner: config loading, spec discovery, web server, worker pool, retries and reporters.

use std::collections::{BTreeMap, VecDeque};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use regex::{Regex, RegexBuilder};
use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader, Lines};
use tokio::process::{ChildStdin, ChildStdout, Command};
use tokio::sync::Mutex as AsyncMutex;

use periscope_test::procgroup::{self, GroupChild};
use periscope_test::resources;
use periscope_test::trace;

#[derive(Default)]
struct Options {
    config: Option<PathBuf>,
    reporter: Option<String>,
    workers: Option<usize>,
    retries: Option<usize>,
    timeout: Option<u64>,
    projects: Vec<String>,
    /// As typed, to name it when it matches nothing, and compiled.
    grep: Option<(String, Regex)>,
    forbid_only: bool,
    pass_with_no_tests: bool,
    filters: Vec<String>,
}

const RUN_FLAGS: &str = "--config/-c, --project, --grep/-g, --retries, --timeout, --workers/-j, --reporter, --forbid-only, --pass-with-no-tests";

const REPORTERS: [&str; 2] = ["list", "json"];

/// Refuses what it does not know: a flag ignored here would hand its value to the file filters.
fn parse_run_args(args: &[String]) -> Result<Options, String> {
    let mut o = Options::default();
    let mut rest = args.iter().peekable();
    while let Some(arg) = rest.next() {
        // pnpm passes its own `--` on to the script.
        if arg == "--" {
            continue;
        }
        if !arg.starts_with('-') {
            o.filters.push(arg.clone());
            continue;
        }
        let (flag, inline) = match arg.split_once('=') {
            Some((flag, value)) if flag.starts_with("--") => (flag, Some(value)),
            _ => (arg.as_str(), None),
        };
        if flag == "--forbid-only" && inline.is_none() {
            o.forbid_only = true;
            continue;
        }
        if flag == "--pass-with-no-tests" && inline.is_none() {
            o.pass_with_no_tests = true;
            continue;
        }
        if !["--config", "-c", "--reporter", "--workers", "-j", "--retries", "--timeout", "--grep", "-g", "--project"].contains(&flag) {
            return Err(format!("unknown flag {arg} (known: {RUN_FLAGS})"));
        }
        let value = inline.or_else(|| rest.next().map(String::as_str)).ok_or_else(|| format!("{flag} needs a value"))?;
        let bad = |why: &dyn std::fmt::Display| format!("bad {flag} {value}: {why}");
        match flag {
            "--config" | "-c" => o.config = Some(PathBuf::from(value)),
            "--reporter" => {
                if !REPORTERS.contains(&value) {
                    return Err(bad(&format!("valid reporters are {}", REPORTERS.join(", "))));
                }
                o.reporter = Some(value.to_string());
            }
            "--workers" | "-j" => o.workers = Some(value.parse().map_err(|e| bad(&e))?),
            "--retries" => o.retries = Some(value.parse().map_err(|e| bad(&e))?),
            "--timeout" => o.timeout = Some(value.parse().map_err(|e| bad(&e))?),
            "--grep" | "-g" => o.grep = Some((value.to_string(), title_pattern(value).map_err(|e| bad(&e))?)),
            _ => {
                o.projects.push(value.to_string());
                // As in Playwright, `--project a b` names two projects.
                if inline.is_none() {
                    while let Some(more) = rest.next_if(|a| !a.starts_with('-')) {
                        o.projects.push(more.clone());
                    }
                }
            }
        }
    }
    Ok(o)
}

/// `--grep` as Playwright reads it: `/source/flags`, or else a source that ignores case.
fn title_pattern(text: &str) -> Result<Regex, regex::Error> {
    let literal = text
        .strip_prefix('/')
        .and_then(|t| t.rsplit_once('/'))
        .filter(|(_, flags)| flags.chars().all(|c| c == 'g' || c == 'i'));
    let (source, ignore_case) = literal.map_or((text, true), |(source, flags)| (source, flags.contains('i')));
    RegexBuilder::new(source).case_insensitive(ignore_case).build()
}

/// The config's projects that `--project` names, or all of them. A name ignores case and may hold `*`.
fn chosen_projects(cfg: &Value, wanted: &[String]) -> Result<Vec<Value>, String> {
    let all: Vec<Value> = match cfg.get("projects").and_then(Value::as_array) {
        Some(projects) if !projects.is_empty() => projects.clone(),
        _ => vec![json!({"name": "", "use": {}})],
    };
    let name = |p: &Value| p["name"].as_str().unwrap_or("").to_string();
    let mut chosen = vec![false; all.len()];
    for pattern in wanted {
        let source = format!("^{}$", regex::escape(pattern).replace(r"\*", ".*"));
        let re = RegexBuilder::new(&source).case_insensitive(true).build().map_err(|e| format!("bad --project {pattern}: {e}"))?;
        let mut found = false;
        for (project, chosen) in all.iter().zip(&mut chosen) {
            if re.is_match(&name(project)) {
                (*chosen, found) = (true, true);
            }
        }
        if !found {
            let known: Vec<String> = all.iter().map(name).filter(|n| !n.is_empty()).collect();
            let known = if known.is_empty() { "none".to_string() } else { known.join(", ") };
            return Err(format!("project \"{pattern}\" not found (projects: {known})"));
        }
    }
    Ok(all.into_iter().zip(chosen).filter(|(_, chosen)| wanted.is_empty() || *chosen).map(|(p, _)| p).collect())
}

/// Playwright's rule: a run that finds no test at all fails, unless `--pass-with-no-tests`.
fn no_tests(pass: bool, reporter: &str, why: &str) -> i32 {
    if !pass {
        eprintln!("Error: No tests found: {why}");
        return 1;
    }
    if reporter == "json" {
        let out = json!({"results": [], "passed": 0, "failed": 0, "skipped": 0, "durationMs": 0});
        println!("{out:#}");
    } else {
        println!("\n0 passed");
    }
    0
}

/// The TypeScript package a suite in `base` runs with: `PERISCOPE_TEST_PACKAGE`, then the nearest installed
/// `node_modules/@periscope/test`, then the checkout this binary was built from.
fn package_dir(base: &Path) -> Result<PathBuf, String> {
    let pkg = match std::env::var("PERISCOPE_TEST_PACKAGE") {
        Ok(p) => PathBuf::from(p),
        Err(_) => installed_package(base).unwrap_or_else(|| {
            let built = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../ts");
            built.canonicalize().unwrap_or(built)
        }),
    };
    if worker_script(&pkg).exists() {
        return Ok(pkg);
    }
    Err(format!("TS package not found at {} (install @periscope/test or set PERISCOPE_TEST_PACKAGE)", pkg.display()))
}

fn installed_package(base: &Path) -> Option<PathBuf> {
    base.ancestors().map(|d| d.join("node_modules/@periscope/test")).find(|p| worker_script(p).exists())
}

/// A checkout runs its sources, so an old build next to them is never used. A published package has only the build:
/// Node does not strip types under `node_modules`.
fn worker_script(pkg: &Path) -> PathBuf {
    let source = pkg.join("src/worker.ts");
    if source.exists() { source } else { pkg.join("dist/worker.js") }
}

fn node_bin() -> String {
    std::env::var("NODE").unwrap_or_else(|_| "node".to_string())
}

fn find_config(base: &Path, explicit: Option<&PathBuf>) -> Result<PathBuf, String> {
    if let Some(p) = explicit {
        let p = if p.is_absolute() { p.clone() } else { base.join(p) };
        if p.exists() {
            return Ok(p);
        }
        return Err(format!("config not found: {}", p.display()));
    }
    for name in ["playwright.config.ts", "playwright.config.mjs", "playwright.config.js", "playwright.config.mts", "playwright.config.cjs"] {
        let p = base.join(name);
        if p.exists() {
            return Ok(p);
        }
    }
    Err(format!("no playwright.config.* in {}", base.display()))
}

static CONFIG_ENV: OnceLock<Vec<(String, String)>> = OnceLock::new();

fn config_env() -> &'static [(String, String)] {
    CONFIG_ENV.get().map(Vec::as_slice).unwrap_or(&[])
}

fn with_config_env(cmd: &mut Command) {
    cmd.envs(config_env().iter().map(|(k, v)| (k.as_str(), v.as_str())));
}

fn load_config(pkg: &Path, config_path: &Path, base: &Path) -> Result<Value, String> {
    let worker = worker_script(pkg);
    let out = std::process::Command::new(node_bin())
        .arg(&worker)
        .arg("config")
        .arg(config_path)
        .current_dir(base)
        .output()
        .map_err(|e| format!("cannot run node: {e}"))?;
    if !out.status.success() {
        return Err(format!("config load failed:\n{}", String::from_utf8_lossy(&out.stderr)));
    }
    let text = String::from_utf8_lossy(&out.stdout);
    let line = text.lines().rev().find(|l| !l.trim().is_empty()).unwrap_or("");
    let mut value: Value = serde_json::from_str(line).map_err(|e| format!("bad config JSON: {e}\n{text}"))?;
    if let Some(obj) = value.as_object_mut() {
        if let Some(env) = obj.remove("__periscopeEnv") {
            let pairs: Vec<(String, String)> = env
                .as_object()
                .map(|m| {
                    m.iter()
                        .filter_map(|(k, v)| v.as_str().map(|s| (k.clone(), s.to_string())))
                        .collect()
                })
                .unwrap_or_default();
            let _ = CONFIG_ENV.set(pairs);
        }
    }
    Ok(value)
}

/// Compiles `testIgnore` entries from the config JSON: glob strings and `{__periscopeRegex, flags}` markers
/// (the worker serializes RegExp values that way).
fn compile_spec_patterns(cfg: &Value, key: &str) -> Vec<Regex> {
    let Some(v) = cfg.get(key).filter(|v| !v.is_null()) else { return Vec::new() };
    let entries: Vec<&Value> = match v {
        Value::Array(a) => a.iter().collect(),
        other => vec![other],
    };
    let mut out = Vec::new();
    for entry in entries {
        let (source, flags) = match entry {
            Value::String(s) => (glob_to_regex(s), ""),
            Value::Object(o) => match o.get("__periscopeRegex").and_then(Value::as_str) {
                Some(src) => (src.to_string(), o.get("flags").and_then(Value::as_str).unwrap_or("")),
                None => (glob_to_regex(o.get("source").and_then(Value::as_str).unwrap_or("")), ""),
            },
            _ => continue,
        };
        let prefix = if flags.contains('i') { "(?i)" } else { "" };
        if let Ok(re) = Regex::new(&format!("{prefix}{source}")) {
            out.push(re);
        }
    }
    out
}

fn glob_to_regex(glob: &str) -> String {
    let mut re = String::from("^");
    let mut chars = glob.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '*' => {
                if chars.peek() == Some(&'*') {
                    chars.next();
                    re.push_str(".*");
                } else {
                    re.push_str("[^/]*");
                }
            }
            '?' => re.push_str("[^/]"),
            other => re.push_str(&regex::escape(&other.to_string())),
        }
    }
    re.push('$');
    re
}

fn discover_specs(dir: &Path, out: &mut Vec<PathBuf>) -> Result<(), String> {
    let entries = std::fs::read_dir(dir).map_err(|e| format!("cannot read {}: {e}", dir.display()))?;
    let mut items: Vec<_> = entries.filter_map(Result::ok).collect();
    items.sort_by_key(|e| e.path());
    for entry in items {
        let p = entry.path();
        let name = entry.file_name().to_string_lossy().to_string();
        if p.is_dir() {
            if matches!(name.as_str(), "node_modules" | ".git" | "dist" | "build" | ".vite") {
                continue;
            }
            discover_specs(&p, out)?;
        } else if let Some(n) = p.file_name().and_then(|x| x.to_str()) {
            let is_spec = n.ends_with(".spec.ts")
                || n.ends_with(".spec.tsx")
                || n.ends_with(".spec.js")
                || n.ends_with(".spec.mjs")
                || n.ends_with(".test.ts")
                || n.ends_with(".test.tsx")
                || n.ends_with(".test.js")
                || n.ends_with(".test.mjs");
            if is_spec {
                out.push(p);
            }
        }
    }
    Ok(())
}

struct Worker {
    id: String,
    group: GroupChild,
    stdin: ChildStdin,
    lines: Lines<BufReader<ChildStdout>>,
}

impl Worker {
    async fn spawn(
        id: usize,
        pkg: &Path,
        base: &Path,
        config: &Value,
        specs: &[PathBuf],
        bin: &Path,
    ) -> Result<Worker, String> {
        let worker_script = worker_script(pkg);
        let config_text = serde_json::to_string(config).unwrap_or_else(|_| "{}".into());
        let specs_text = serde_json::to_string(&specs.iter().map(|p| p.to_string_lossy().to_string()).collect::<Vec<_>>()).unwrap_or_else(|_| "[]".into());
        let mut cmd = Command::new(node_bin());
        cmd.arg(&worker_script)
            .current_dir(base)
            .env("PERISCOPE_CONFIG", config_text)
            .env("PERISCOPE_SPECS", specs_text)
            .env("PERISCOPE_TEST_BIN", bin)
            .env("PERISCOPE_WORKER_ID", id.to_string())
            .envs(config_env().iter().map(|(k, v)| (k.as_str(), v.as_str())))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit());
        let mut group = GroupChild::spawn(&mut cmd).map_err(|e| format!("cannot start node worker: {e}"))?;
        let stdin = match group.child.stdin.take() {
            Some(s) => s,
            None => {
                group.terminate(Duration::from_millis(500)).await;
                return Err("worker has no stdin".to_string());
            }
        };
        let stdout = match group.child.stdout.take() {
            Some(s) => s,
            None => {
                group.terminate(Duration::from_millis(500)).await;
                return Err("worker has no stdout".to_string());
            }
        };
        let mut w = Worker {
            id: id.to_string(),
            group,
            stdin,
            lines: BufReader::new(stdout).lines(),
        };
        // Wait for ready, keeping any fatal message.
        loop {
            match w.read().await {
                Some(msg) => match msg.get("type").and_then(Value::as_str) {
                    Some("ready") => return Ok(w),
                    Some("fatal") => {
                        let error = format!("worker {id} failed: {}", msg.get("error").and_then(Value::as_str).unwrap_or("unknown"));
                        w.shutdown().await;
                        return Err(error);
                    }
                    _ => {}
                },
                None => {
                    w.shutdown().await;
                    return Err(format!("worker {id} exited before ready"));
                }
            }
        }
    }

    async fn send(&mut self, msg: Value) -> Result<(), String> {
        let mut line = msg.to_string();
        line.push('\n');
        self.stdin.write_all(line.as_bytes()).await.map_err(|e| format!("worker {} write: {e}", self.id))?;
        self.stdin.flush().await.map_err(|e| format!("worker {} flush: {e}", self.id))
    }

    async fn read(&mut self) -> Option<Value> {
        loop {
            match self.lines.next_line().await {
                Ok(Some(line)) => {
                    let t = line.trim();
                    if t.is_empty() {
                        continue;
                    }
                    match serde_json::from_str::<Value>(t) {
                        Ok(v) => return Some(v),
                        Err(_) => {
                            // Not protocol noise we expect, but do not kill the worker over it.
                            if std::env::var("PERISCOPE_DEBUG_RPC").is_ok() {
                                eprintln!("[worker {}] {t}", self.id);
                            }
                        }
                    }
                }
                _ => return None,
            }
        }
    }

    /// Waits for what a dead worker started to end by itself. Its `serve` still writes the trace.
    async fn settle(&self) {
        let deadline = Instant::now() + Duration::from_secs(12);
        while procgroup::group_alive(self.group.pid()) && Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    async fn shutdown(mut self) {
        let _ = self.send(json!({"cmd": "exit"})).await;
        let exited = self.group.wait_child(Duration::from_secs(4)).await;
        // Even after the worker exits, its `serve` child or browser may still be in the group.
        self.group.terminate(if exited { Duration::from_millis(500) } else { Duration::from_millis(2000) }).await;
    }
}

struct WebServer {
    group: Option<GroupChild>,
}

impl WebServer {
    async fn stop(&mut self) {
        if let Some(mut group) = self.group.take() {
            group.terminate(Duration::from_secs(2)).await;
        }
    }
}

/// The config's `globalSetup`, kept alive until the run ends so its returned teardown runs.
struct GlobalSetup {
    group: GroupChild,
    stdin: Option<ChildStdin>,
    lines: Lines<BufReader<ChildStdout>>,
}

impl GlobalSetup {
    async fn start(pkg: &Path, base: &Path, config_path: &Path, workers: usize, bin: &Path) -> Result<Option<GlobalSetup>, String> {
        let worker_script = worker_script(pkg);
        let mut cmd = Command::new(node_bin());
        cmd.arg(&worker_script)
            .arg("global-setup")
            .arg(config_path)
            .arg(workers.to_string())
            .current_dir(base)
            .env("PERISCOPE_TEST_BIN", bin)
            .envs(config_env().iter().map(|(k, v)| (k.as_str(), v.as_str())))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit());
        let mut group = GroupChild::spawn(&mut cmd).map_err(|e| format!("cannot start node for globalSetup: {e}"))?;
        let stdin = match group.child.stdin.take() {
            Some(s) => s,
            None => {
                group.terminate(Duration::from_secs(1)).await;
                return Err("globalSetup has no stdin".to_string());
            }
        };
        let stdout = match group.child.stdout.take() {
            Some(s) => s,
            None => {
                group.terminate(Duration::from_secs(1)).await;
                return Err("globalSetup has no stdout".to_string());
            }
        };
        let mut gs = GlobalSetup { group, stdin: Some(stdin), lines: BufReader::new(stdout).lines() };
        let line = tokio::time::timeout(Duration::from_secs(120), gs.lines.next_line()).await;
        match line {
            Ok(Ok(Some(text))) => {
                if text.contains("\"fatal\"") {
                    gs.abort().await;
                    return Err(format!("globalSetup failed: {text}"));
                }
                Ok(Some(gs))
            }
            Ok(Ok(None)) => {
                gs.abort().await;
                Err("globalSetup exited before it was ready".to_string())
            }
            Ok(Err(e)) => {
                gs.abort().await;
                Err(format!("globalSetup read failed: {e}"))
            }
            Err(_) => {
                gs.abort().await;
                Err("globalSetup timed out".to_string())
            }
        }
    }

    /// Stops globalSetup without asking it to run its teardown (startup failed).
    async fn abort(mut self) {
        self.stdin.take();
        self.group.terminate(Duration::from_secs(1)).await;
    }

    async fn stop(mut self) {
        if let Some(mut stdin) = self.stdin.take() {
            let _ = stdin.write_all(b"teardown\n").await;
            let _ = stdin.flush().await;
            drop(stdin);
            let exited = self.group.wait_child(Duration::from_secs(15)).await;
            self.group.terminate(if exited { Duration::from_millis(500) } else { Duration::from_secs(2) }).await;
        } else {
            self.group.terminate(Duration::from_secs(1)).await;
        }
    }
}

fn parse_http_url(url: &str) -> Option<(String, u16, String)> {
    let rest = url.strip_prefix("http://")?;
    let (hostport, path) = match rest.find('/') {
        Some(i) => (&rest[..i], &rest[i..]),
        None => (rest, "/"),
    };
    let (host, port) = match hostport.rsplit_once(':') {
        Some((h, p)) => (h.to_string(), p.parse().ok()?),
        None => (hostport.to_string(), 80),
    };
    Some((host, port, path.to_string()))
}

async fn http_reachable(url: &str) -> bool {
    let Some((host, port, path)) = parse_http_url(url) else { return false };
    let connect = tokio::time::timeout(Duration::from_millis(600), tokio::net::TcpStream::connect((host.as_str(), port))).await;
    let Ok(Ok(mut stream)) = connect else { return false };
    let req = format!("GET {path} HTTP/1.1\r\nHost: {host}:{port}\r\nConnection: close\r\n\r\n");
    if tokio::time::timeout(Duration::from_millis(600), stream.write_all(req.as_bytes())).await.is_err() {
        return false;
    }
    let mut buf = [0u8; 32];
    matches!(tokio::time::timeout(Duration::from_millis(800), tokio::io::AsyncReadExt::read(&mut stream, &mut buf)).await, Ok(Ok(n)) if n > 0 && buf.starts_with(b"HTTP/"))
}

/// How often a starting webServer is asked whether it answers yet.
const WEB_SERVER_POLL: Duration = Duration::from_millis(25);

async fn start_web_server(cfg: &Value, base: &Path) -> Result<Option<WebServer>, String> {
    let Some(ws) = cfg.get("webServer").filter(|v| !v.is_null()) else { return Ok(None) };
    let servers: Vec<&Value> = if let Some(arr) = ws.as_array() { arr.iter().collect() } else { vec![ws] };
    let mut started: Option<WebServer> = None;
    for server in servers {
        let command = server.get("command").and_then(Value::as_str).unwrap_or("").to_string();
        let url = server.get("url").and_then(Value::as_str).unwrap_or("").to_string();
        let reuse = server.get("reuseExistingServer").and_then(Value::as_bool).unwrap_or(false);
        let timeout_ms = server.get("timeout").and_then(Value::as_u64).unwrap_or(60000);
        if url.is_empty() {
            continue;
        }
        if http_reachable(&url).await {
            if reuse {
                continue;
            }
            return Err(format!("webServer url {url} is already in use and reuseExistingServer is false"));
        }
        if command.is_empty() {
            return Err(format!("webServer url {url} is not reachable and no command is set"));
        }
        let mut cmd = Command::new("sh");
        cmd.arg("-c").arg(&command);
        cmd.current_dir(base)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        with_config_env(&mut cmd);
        let group = GroupChild::spawn(&mut cmd).map_err(|e| format!("cannot start webServer: {e}"))?;
        let mut ws = WebServer { group: Some(group) };
        let deadline = Instant::now() + Duration::from_millis(timeout_ms);
        loop {
            if http_reachable(&url).await {
                break;
            }
            let exited = ws.group.as_mut().and_then(|g| g.try_wait());
            if let Some(status) = exited {
                let _ = ws.stop().await;
                return Err(format!("webServer `{command}` exited early ({status}) before {url} was ready"));
            }
            if Instant::now() >= deadline {
                let _ = ws.stop().await;
                return Err(format!("webServer `{command}` did not answer at {url} within {timeout_ms}ms"));
            }
            tokio::time::sleep(WEB_SERVER_POLL).await;
        }
        started = Some(ws);
    }
    Ok(started)
}

#[derive(Clone)]
struct Task {
    key: String,
    test: Value,
    project_name: String,
    project_use: Value,
    attempt: usize,
}

fn only_marks(test: &Value) -> &[Value] {
    test.get("only").and_then(Value::as_array).map(Vec::as_slice).unwrap_or(&[])
}

/// With a `.only` anywhere, keeps the marked tests and the tests of marked groups. A mark inside a marked group
/// narrows that group, as in Playwright.
fn keep_only(tests: &mut Vec<Value>) {
    let mut focused = false;
    let mut narrowed: Vec<Value> = Vec::new();
    for t in tests.iter() {
        if let Some((_, outer)) = only_marks(t).split_last() {
            focused = true;
            narrowed.extend(outer.iter().map(|m| m["id"].clone()));
        }
    }
    if focused {
        tests.retain(|t| only_marks(t).last().is_some_and(|m| !narrowed.contains(&m["id"])));
    }
}

/// Refuses a `trace` or `screenshot` value nobody knows before any test runs.
fn check_modes(cfg: &Value) -> Result<(), String> {
    let projects = cfg["projects"].as_array().into_iter().flatten().map(|p| &p["use"]);
    for from in [cfg, &cfg["use"]].into_iter().chain(projects) {
        trace::TraceMode::parse(&from["trace"]).map_err(|e| e.message)?;
        trace::ScreenshotMode::parse(&from["screenshot"]).map_err(|e| e.message)?;
    }
    Ok(())
}

/// What a worker that died in the middle of a test left behind: `(the note for the error, the file)`.
fn left_trace(started: Option<String>) -> (String, Option<String>) {
    match started.filter(|f| Path::new(f).is_file()) {
        Some(f) => (format!("Its trace stops where the worker did: {f}"), Some(f)),
        None => ("There is no trace: none had started for this test.".into(), None),
    }
}

/// The number of batches the queue holds when a file's tests stay together.
fn file_batches(queue: &VecDeque<Task>) -> usize {
    let same = |a: &Task, b: &Task| a.project_name == b.project_name && a.test.get("file") == b.test.get("file");
    queue.iter().zip(queue.iter().skip(1)).filter(|(a, b)| !same(a, b)).count() + usize::from(!queue.is_empty())
}

async fn run_suite(opts: Options) -> Result<i32, String> {
    let cwd = std::env::current_dir().map_err(|e| format!("cwd: {e}"))?;
    let config_path = find_config(&cwd, opts.config.as_ref())?;
    let base = config_path.parent().unwrap_or(&cwd).to_path_buf();
    let pkg = package_dir(&base)?;
    let mut cfg = load_config(&pkg, &config_path, &base)?;
    // JSON drops a function, so the package says whether there is a globalSetup. One that does not say may have one.
    let has_global_setup = cfg.as_object_mut().and_then(|c| c.remove("__periscopeGlobalSetup")) != Some(Value::Bool(false));
    check_modes(&cfg)?;
    // As in Playwright, exit code 1, and `--pass-with-no-tests` does not excuse a project that does not exist.
    let projects = match chosen_projects(&cfg, &opts.projects) {
        Ok(projects) => projects,
        Err(e) => {
            eprintln!("Error: {e}");
            return Ok(1);
        }
    };
    // Written into the config, so that the workers and `testInfo` see what the run does.
    if let Some(retries) = opts.retries {
        cfg["retries"] = json!(retries);
    }
    if let Some(timeout) = opts.timeout {
        cfg["timeout"] = json!(timeout);
    }
    let exe = std::env::current_exe().map_err(|e| format!("current exe: {e}"))?;

    let reporter = opts.reporter.clone()
        .or_else(|| match cfg.get("reporter") {
            Some(Value::String(s)) => Some(s.clone()),
            Some(Value::Array(a)) => a.first().and_then(|v| match v {
                Value::String(s) => Some(s.clone()),
                Value::Array(pair) => pair.first().and_then(Value::as_str).map(str::to_string),
                _ => None,
            }),
            _ => None,
        })
        .unwrap_or_else(|| "list".to_string());

    let mut webserver = start_web_server(&cfg, &base).await?;

    let test_dir = cfg.get("testDir").and_then(Value::as_str).map(|d| base.join(d)).unwrap_or_else(|| base.clone());
    let mut specs = Vec::new();
    if let Err(e) = discover_specs(&test_dir, &mut specs) {
        if let Some(mut ws) = webserver.take() { ws.stop().await; }
        return Err(e);
    }
    let ignore = compile_spec_patterns(&cfg, "testIgnore");
    if !ignore.is_empty() {
        specs.retain(|p| {
            let rel = p.strip_prefix(&test_dir).unwrap_or(p).to_string_lossy().replace('\\', "/");
            let abs = p.to_string_lossy().replace('\\', "/");
            !ignore.iter().any(|re| re.is_match(&rel) || re.is_match(&abs))
        });
    }
    if specs.is_empty() {
        if let Some(mut ws) = webserver.take() { ws.stop().await; }
        let why = format!("no spec files under {}", test_dir.display());
        return Ok(no_tests(opts.pass_with_no_tests, &reporter, &why));
    }

    let retries = cfg.get("retries").and_then(Value::as_u64).unwrap_or(0) as usize;
    let requested_workers = opts.workers
        .or_else(|| cfg.get("workers").and_then(Value::as_u64).map(|n| n as usize))
        .or_else(|| std::env::var("PERISCOPE_WORKERS").ok().and_then(|s| s.parse().ok()))
        .unwrap_or_else(|| {
            let cores = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(4);
            resources::default_worker_count(cores, resources::available_memory_bytes(), resources::load_average())
        });
    let worker_count = requested_workers.max(1);

    let global_setup = if has_global_setup {
        match GlobalSetup::start(&pkg, &base, &config_path, worker_count, &exe).await {
            Ok(gs) => gs,
            Err(e) => {
                if let Some(mut ws) = webserver.take() { ws.stop().await; }
                return Err(e);
            }
        }
    } else {
        None
    };

    // One worker lists the tests; it becomes worker 1 of the pool.
    let mut first = match Worker::spawn(1, &pkg, &base, &cfg, &specs, &exe).await {
        Ok(w) => w,
        Err(e) => {
            if let Some(gs) = global_setup { gs.stop().await; }
            if let Some(mut ws) = webserver.take() { ws.stop().await; }
            return Err(e);
        }
    };
    if let Err(e) = first.send(json!({"cmd": "list"})).await {
        first.shutdown().await;
        if let Some(gs) = global_setup { gs.stop().await; }
        if let Some(mut ws) = webserver.take() { ws.stop().await; }
        return Err(e);
    }
    let tests_msg = loop {
        match first.read().await {
            Some(m) if m.get("type").and_then(Value::as_str) == Some("tests") => break m,
            Some(m) if m.get("type").and_then(Value::as_str) == Some("fatal") => {
                first.shutdown().await;
                if let Some(gs) = global_setup { gs.stop().await; }
                if let Some(mut ws) = webserver.take() { ws.stop().await; }
                return Err(format!("list failed: {}", m.get("error").and_then(Value::as_str).unwrap_or("unknown")));
            }
            Some(_) => continue,
            None => {
                first.shutdown().await;
                if let Some(gs) = global_setup { gs.stop().await; }
                if let Some(mut ws) = webserver.take() { ws.stop().await; }
                return Err("worker exited while listing tests".to_string());
            }
        }
    };
    let mut tests: Vec<Value> = tests_msg.get("tests").and_then(Value::as_array).cloned().unwrap_or_default();
    let listed = tests.len();
    if !opts.filters.is_empty() {
        tests.retain(|t| {
            let file = t.get("file").and_then(Value::as_str).unwrap_or("");
            let title = t.get("titlePath").and_then(Value::as_array).map(|a| a.iter().filter_map(Value::as_str).collect::<Vec<_>>().join(" ")).unwrap_or_default();
            opts.filters.iter().any(|f| file.contains(f.as_str()) || title.contains(f.as_str()))
        });
    }

    let unfiltered = tests.len();
    let forbidden = if opts.forbid_only {
        Some("'--forbid-only' CLI flag".to_string())
    } else if cfg.get("forbidOnly").and_then(Value::as_bool).unwrap_or(false) {
        let name = config_path.file_name().unwrap_or_default().to_string_lossy();
        Some(format!("'forbidOnly' option in '{name}'"))
    } else {
        None
    };
    if let Some(by) = forbidden {
        let mut focused: Vec<&Value> = Vec::new();
        for mark in tests.iter().flat_map(only_marks) {
            if !focused.contains(&mark) {
                focused.push(mark);
            }
        }
        if !focused.is_empty() {
            first.shutdown().await;
            if let Some(gs) = global_setup { gs.stop().await; }
            if let Some(mut ws) = webserver.take() { ws.stop().await; }
            for mark in focused {
                let title = mark["title"].as_str().unwrap_or("");
                eprintln!("Error: item focused with '.only' is not allowed due to the {by}: \"{title}\"");
            }
            return Ok(1);
        }
    }
    keep_only(&mut tests);

    let mut queue: VecDeque<Task> = VecDeque::new();
    let mut skipped: Vec<(String, String)> = Vec::new();
    for project in &projects {
        let pname = project.get("name").and_then(Value::as_str).unwrap_or("").to_string();
        let puse = project.get("use").cloned().unwrap_or_else(|| json!({}));
        for t in &tests {
            let file = t.get("file").and_then(Value::as_str).unwrap_or("");
            let title = t.get("title").and_then(Value::as_str).unwrap_or("");
            if let Some((_, grep)) = &opts.grep {
                // The worker names a file from the config's directory; Playwright's title has it from `testDir`.
                let abs = base.join(file);
                let rel = abs.strip_prefix(&test_dir).unwrap_or(Path::new(file)).to_string_lossy();
                let path = t["titlePath"].as_array().into_iter().flatten().filter_map(Value::as_str);
                let full: Vec<&str> = [pname.as_str(), &rel].into_iter().chain(path).filter(|s| !s.is_empty()).collect();
                if !grep.is_match(&full.join(" ")) {
                    continue;
                }
            }
            if t.get("skipped").and_then(Value::as_bool).unwrap_or(false) {
                skipped.push((format!("{file} > {title}"), "skipped".to_string()));
                continue;
            }
            let id = t.get("id").and_then(Value::as_str).unwrap_or("");
            queue.push_back(Task {
                key: format!("{}:{}", pname, id),
                test: t.clone(),
                project_name: pname.clone(),
                project_use: puse.clone(),
                attempt: 0,
            });
        }
    }

    let total = queue.len();
    if total == 0 {
        first.shutdown().await;
        if let Some(gs) = global_setup { gs.stop().await; }
        if let Some(mut ws) = webserver.take() { ws.stop().await; }
        if skipped.is_empty() {
            let why = match &opts.grep {
                _ if listed == 0 => format!("the spec files under {} define none", test_dir.display()),
                _ if unfiltered == 0 => {
                    let plural = if opts.filters.len() > 1 { "s" } else { "" };
                    let named: Vec<String> = opts.filters.iter().map(|f| format!("\"{f}\"")).collect();
                    format!("file filter{plural} {} matched no test", named.join(", "))
                }
                Some((text, _)) => format!("--grep \"{text}\" matched no test"),
                None => "nothing to run".to_string(),
            };
            return Ok(no_tests(opts.pass_with_no_tests, &reporter, &why));
        }
        for (name, _) in &skipped {
            println!("-  {name}");
        }
        println!("\n{} skipped", skipped.len());
        return Ok(0);
    }

    let fully_parallel = cfg.get("fullyParallel").and_then(Value::as_bool).unwrap_or(false);
    // A worker beyond the number of batches would start only to find the queue empty.
    let batches = if fully_parallel { total } else { file_batches(&queue) };
    let worker_count = worker_count.min(batches);
    let start = Arc::new((pkg, base, cfg, specs, exe));
    let queue = Arc::new(AsyncMutex::new(queue));
    let started = Instant::now();
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<Value>();

    // Worker 1 is ready and takes tests at once; the others start side by side and join as they become ready.
    let mut handles = Vec::new();
    let mut first = Some(first);
    for id in 1..=worker_count {
        let ready = first.take();
        let start = start.clone();
        let queue = queue.clone();
        let tx = tx.clone();
        let max_retries = retries;
        handles.push(tokio::spawn(async move {
            let mut worker = match ready {
                Some(w) => w,
                None => {
                    let (pkg, base, cfg, specs, exe) = &*start;
                    match Worker::spawn(id, pkg, base, cfg, specs, exe).await {
                        Ok(w) => w,
                        // The workers that did start run the whole queue.
                        Err(e) => {
                            eprintln!("periscope-test: warning: {e}");
                            return;
                        }
                    }
                }
            };
            'worker: loop {
                // With fullyParallel off, a file's tests stay together on one worker so serial suites and
                // per-file beforeAll/afterAll keep their order and run once.
                let batch: Vec<Task> = {
                    let mut q = queue.lock().await;
                    let Some(first) = q.pop_front() else { break };
                    let mut batch = vec![first];
                    if !fully_parallel {
                        let project = batch[0].project_name.clone();
                        let file = batch[0].test.get("file").cloned();
                        loop {
                            let same = q.front()
                                .map(|n| n.project_name == project && n.test.get("file") == file.as_ref())
                                .unwrap_or(false);
                            if !same {
                                break;
                            }
                            batch.push(q.pop_front().unwrap());
                        }
                    }
                    batch
                };
                for mut task in batch {
                    loop {
                        if let Err(e) = worker.send(json!({"cmd": "run", "test": task.test.get("id"), "use": task.project_use, "project": task.project_name, "attempt": task.attempt})).await {
                            let _ = tx.send(json!({"type": "result", "worker": worker.id, "key": task.key, "task": task.test, "project": task.project_name, "status": "failed", "error": e, "durationMs": 0, "attempt": task.attempt}));
                            break 'worker;
                        }
                        let mut tracing = None;
                        let msg = loop {
                            match worker.read().await {
                                Some(m) if m.get("type").and_then(Value::as_str) == Some("trace") => tracing = m["file"].as_str().map(str::to_string),
                                Some(m) if m.get("type").and_then(Value::as_str) == Some("result") => break Some(m),
                                Some(m) if m.get("type").and_then(Value::as_str) == Some("fatal") => break Some(m),
                                Some(_) => continue,
                                None => break None,
                            }
                        };
                        match msg {
                            Some(m) => {
                                let mut out = m;
                                out["key"] = json!(task.key);
                                out["task"] = task.test.clone();
                                out["project"] = json!(task.project_name);
                                out["worker"] = json!(worker.id);
                                out["attempt"] = json!(task.attempt);
                                let failed = out.get("status").and_then(Value::as_str) == Some("failed");
                                if failed && task.attempt < max_retries {
                                    task.attempt += 1;
                                    let _ = tx.send(json!({"type": "retry", "key": task.key}));
                                    continue;
                                }
                                let _ = tx.send(out);
                            }
                            None => {
                                if tracing.is_some() {
                                    worker.settle().await;
                                }
                                let (note, file) = left_trace(tracing);
                                let mut out = json!({"type": "result", "worker": worker.id, "key": task.key, "task": task.test, "project": task.project_name, "status": "failed", "error": format!("worker exited before the test finished\n{note}"), "durationMs": 0, "attempt": task.attempt});
                                if let Some(file) = file {
                                    out["traceFile"] = json!(file);
                                }
                                let _ = tx.send(out);
                                break 'worker;
                            }
                        }
                        break;
                    }
                }
            }
            worker.shutdown().await;
        }));
    }
    drop(tx);

    let mut passed = 0usize;
    let mut failed = 0usize;
    let mut skipped_count = skipped.len();
    let mut failures: Vec<(String, String)> = Vec::new();
    let mut results_json: Vec<Value> = Vec::new();
    let use_json = reporter == "json";
    let mut done = 0usize;
    while let Some(msg) = rx.recv().await {
        if msg.get("type").and_then(Value::as_str) == Some("retry") {
            continue;
        }
        done += 1;
        let t = &msg["task"];
        let file = t.get("file").and_then(Value::as_str).unwrap_or("");
        let title_path = t.get("titlePath").and_then(Value::as_array).map(|a| a.iter().filter_map(Value::as_str).collect::<Vec<_>>().join(" › ")).unwrap_or_default();
        let title = t.get("title").and_then(Value::as_str).unwrap_or("");
        let project = msg.get("project").and_then(Value::as_str).unwrap_or("");
        let status = msg.get("status").and_then(Value::as_str).unwrap_or("failed");
        let duration = msg.get("durationMs").and_then(Value::as_u64).unwrap_or(0);
        let full = format!("{file}: {}", if title_path.is_empty() { title.to_string() } else { title_path.clone() });
        let label = if project.is_empty() { full.clone() } else { format!("[{project}] › {full}") };
        match status {
            "passed" => {
                passed += 1;
                if !use_json {
                    println!("✓  {done}/{total} {label} ({}ms)", duration);
                }
            }
            "skipped" => {
                skipped_count += 1;
                if !use_json {
                    let why = msg.get("skipMessage").and_then(Value::as_str).unwrap_or("");
                    println!("-  {done}/{total} {label} ({})", if why.is_empty() { "skipped" } else { why });
                }
            }
            _ => {
                failed += 1;
                let err = msg.get("error").and_then(Value::as_str).unwrap_or("failed").to_string();
                if !use_json {
                    println!("✗  {done}/{total} {label} ({}ms)", duration);
                    println!("   {}", err.lines().next().unwrap_or(""));
                    if let Some(file) = msg.get("traceFile").and_then(Value::as_str) {
                        println!("   trace: {file}");
                    }
                }
                failures.push((label, err));
            }
        }
        let mut row = json!({
            "file": file,
            "title": title,
            "titlePath": title_path,
            "project": project,
            "status": status,
            "durationMs": duration,
            "error": msg.get("error"),
        });
        if let Some(trace) = msg.get("trace") {
            row["trace"] = trace.clone();
        }
        if let Some(file) = msg.get("traceFile") {
            row["traceFile"] = file.clone();
        }
        if let Some(files) = msg.get("screenshots") {
            row["screenshots"] = files.clone();
        }
        results_json.push(row);
    }
    for h in handles {
        let _ = h.await;
    }
    if let Some(gs) = global_setup { gs.stop().await; }
    if let Some(mut ws) = webserver.take() { ws.stop().await; }
    let elapsed = started.elapsed();

    if use_json {
        let out = json!({
            "results": results_json,
            "passed": passed,
            "failed": failed,
            "skipped": skipped_count,
            "durationMs": elapsed.as_millis() as u64,
        });
        println!("{}", serde_json::to_string_pretty(&out).unwrap_or_else(|_| "{}".into()));
    } else {
        if !failures.is_empty() {
            println!("\nFailures:");
            for (i, (label, err)) in failures.iter().enumerate() {
                println!("\n{}. {label}\n{}", i + 1, err);
            }
        }
        println!("\n{} passed ({}ms)", passed, elapsed.as_millis());
        if failed > 0 {
            println!("{} failed", failed);
        }
        if skipped_count > 0 {
            println!("{} skipped", skipped_count);
        }
    }
    Ok(if failed > 0 { 1 } else { 0 })
}


// ---- bench (T3) ----------------------------------------------------------------------------------------------------

struct BenchOptions {
    against: String,
    suite: PathBuf,
    name: Option<String>,
    runs: usize,
    workers: Option<usize>,
    config: Option<PathBuf>,
    out: Option<PathBuf>,
}

fn parse_bench_args(args: &[String]) -> Result<BenchOptions, String> {
    let mut o = BenchOptions {
        against: "playwright".to_string(),
        suite: PathBuf::from("."),
        name: None,
        runs: 3,
        workers: None,
        config: None,
        out: None,
    };
    let mut suite_set = false;
    let mut i = 0;
    while i < args.len() {
        let a = args[i].as_str();
        match a {
            "--against" | "--runs" | "--workers" | "-j" | "--config" | "-c" | "--out" | "--name" => {
                if i + 1 >= args.len() {
                    return Err(format!("{a} needs a value"));
                }
                i += 1;
                let v = args[i].as_str();
                match a {
                    "--against" => o.against = v.to_string(),
                    "--runs" => o.runs = v.parse().map_err(|_| format!("bad --runs: {v}"))?,
                    "--workers" | "-j" => o.workers = Some(v.parse().map_err(|_| format!("bad --workers: {v}"))?),
                    "--config" | "-c" => o.config = Some(PathBuf::from(v)),
                    "--out" => o.out = Some(PathBuf::from(v)),
                    "--name" => o.name = Some(v.to_string()),
                    _ => {}
                }
            }
            _ if a.starts_with("--against=") => o.against = a[10..].to_string(),
            _ if a.starts_with("--runs=") => o.runs = a[7..].parse().map_err(|_| format!("bad --runs: {}", &a[7..]))?,
            _ if a.starts_with("--workers=") => o.workers = Some(a[10..].parse().map_err(|_| format!("bad --workers: {}", &a[10..]))?),
            _ if a.starts_with("--config=") => o.config = Some(PathBuf::from(&a[9..])),
            _ if a.starts_with("--out=") => o.out = Some(PathBuf::from(&a[6..])),
            _ if a.starts_with("--name=") => o.name = Some(a[7..].to_string()),
            _ if a.starts_with('-') => return Err(format!("unknown bench option: {a}")),
            _ => {
                if suite_set {
                    return Err(format!("unexpected argument: {a}"));
                }
                o.suite = PathBuf::from(a);
                suite_set = true;
            }
        }
        i += 1;
    }
    if o.runs == 0 {
        return Err("--runs must be at least 1".to_string());
    }
    if o.against != "playwright" {
        return Err(format!("unsupported --against {} (only playwright)", o.against));
    }
    Ok(o)
}

#[derive(Clone)]
struct CaseResult {
    file: String,
    project: String,
    title_path: String,
    status: String,
}

impl CaseResult {
    fn key(&self) -> String {
        format!("{} :: {} :: {}", self.file, self.project, self.title_path)
    }
}

struct RunResult {
    round: usize,
    slot: usize,
    tool: String,
    wall_ms: u64,
    peak_rss_kb: u64,
    exit: String,
    success: bool,
    load_before: String,
    load_after: String,
    passed: usize,
    failed: usize,
    skipped: usize,
    cases: BTreeMap<String, CaseResult>,
    parse_error: Option<String>,
    stderr_tail: String,
}

struct Measured {
    wall_ms: u64,
    peak_rss_kb: u64,
    exit: String,
    success: bool,
    stdout: Vec<u8>,
    stderr: Vec<u8>,
}

fn date_utc() -> String {
    std::process::Command::new("date")
        .args(["-u", "+%F"])
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "unknown-date".to_string())
}

fn host_name() -> String {
    std::fs::read_to_string("/etc/hostname")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .or_else(|| std::env::var("HOSTNAME").ok())
        .unwrap_or_else(|| "unknown-host".to_string())
}

fn read_loadavg() -> String {
    std::fs::read_to_string("/proc/loadavg")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "unknown".to_string())
}

fn load1(loadavg: &str) -> &str {
    loadavg.split_whitespace().next().unwrap_or("?")
}

fn tree_rss_kb(root: u32) -> u64 {
    let mut total = 0u64;
    let mut stack = vec![root];
    let mut seen = std::collections::BTreeSet::new();
    while let Some(pid) = stack.pop() {
        if !seen.insert(pid) {
            continue;
        }
        if let Ok(status) = std::fs::read_to_string(format!("/proc/{pid}/status")) {
            for line in status.lines() {
                if let Some(rest) = line.strip_prefix("VmRSS:") {
                    if let Some(n) = rest.split_whitespace().next().and_then(|x| x.parse::<u64>().ok()) {
                        total += n;
                    }
                    break;
                }
            }
        }
        if let Ok(children) = std::fs::read_to_string(format!("/proc/{pid}/task/{pid}/children")) {
            for child in children.split_whitespace().filter_map(|x| x.parse::<u32>().ok()) {
                stack.push(child);
            }
        }
    }
    total
}

async fn measure_command(mut cmd: Command) -> Result<Measured, String> {
    cmd.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    let started = Instant::now();
    let mut group = GroupChild::spawn(&mut cmd).map_err(|e| format!("spawn: {e}"))?;
    let pid = group.pid();
    let mut stdout = group.child.stdout.take().ok_or_else(|| "child has no stdout".to_string())?;
    let mut stderr = group.child.stderr.take().ok_or_else(|| "child has no stderr".to_string())?;
    let out_task = tokio::spawn(async move {
        let mut buf = Vec::new();
        let _ = stdout.read_to_end(&mut buf).await;
        buf
    });
    let err_task = tokio::spawn(async move {
        let mut buf = Vec::new();
        let _ = stderr.read_to_end(&mut buf).await;
        buf
    });
    let mut peak = if pid > 0 { tree_rss_kb(pid) } else { 0 };
    let status = loop {
        tokio::select! {
            s = group.wait() => break s.map_err(|e| format!("wait: {e}"))?,
            _ = tokio::time::sleep(Duration::from_millis(100)) => {
                if pid > 0 {
                    peak = peak.max(tree_rss_kb(pid));
                }
            }
        }
    };
    let wall_ms = started.elapsed().as_millis().min(u64::MAX as u128) as u64;
    // The measured tool is the group leader; if it exited with anything still in its group, stop it so
    // the output readers see EOF.
    group.terminate(Duration::from_millis(100)).await;
    let stdout = out_task.await.unwrap_or_default();
    let stderr = err_task.await.unwrap_or_default();
    let exit = status.code().map(|c| format!("exit {c}")).unwrap_or_else(|| "signal".to_string());
    Ok(Measured { wall_ms, peak_rss_kb: peak, exit, success: status.success(), stdout, stderr })
}

fn normalize_file(raw: &str, test_dir: Option<&str>) -> String {
    let mut s = raw.trim().trim_start_matches("./").replace('\\', "/");
    if let Some(td) = test_dir {
        let td = td.trim().trim_matches('/').trim_start_matches("./");
        if !td.is_empty() && td != "." {
            let prefix = format!("{td}/");
            if let Some(rest) = s.strip_prefix(&prefix) {
                s = rest.to_string();
            }
        }
    }
    s
}

fn parse_json_loose(buf: &[u8]) -> Result<Value, String> {
    let text = String::from_utf8_lossy(buf);
    let trimmed = text.trim();
    if let Ok(v) = serde_json::from_str::<Value>(trimmed) {
        return Ok(v);
    }
    if let (Some(start), Some(end)) = (text.find('{'), text.rfind('}')) {
        if start < end {
            if let Ok(v) = serde_json::from_str::<Value>(&text[start..=end]) {
                return Ok(v);
            }
        }
    }
    Err(format!("result is not JSON (starts with {:?})", trimmed.chars().take(160).collect::<String>()))
}

fn parse_periscope_results(buf: &[u8], test_dir: Option<&str>) -> Result<BTreeMap<String, CaseResult>, String> {
    let v = parse_json_loose(buf)?;
    let mut out = BTreeMap::new();
    let results = v.get("results").and_then(Value::as_array).ok_or_else(|| "runner JSON has no results array".to_string())?;
    for r in results {
        let file = normalize_file(r.get("file").and_then(Value::as_str).unwrap_or(""), test_dir);
        let project = r.get("project").and_then(Value::as_str).unwrap_or("").to_string();
        let title_path = r.get("titlePath").and_then(Value::as_str)
            .or_else(|| r.get("title").and_then(Value::as_str))
            .unwrap_or("").to_string();
        let status = match r.get("status").and_then(Value::as_str).unwrap_or("failed") {
            "passed" => "passed",
            "skipped" => "skipped",
            _ => "failed",
        }.to_string();
        let c = CaseResult { file, project, title_path, status };
        out.insert(c.key(), c);
    }
    Ok(out)
}

fn walk_playwright_suite(
    suite: &Value,
    root: bool,
    ancestors: &mut Vec<String>,
    test_dir: Option<&str>,
    out: &mut BTreeMap<String, CaseResult>,
) {
    if !root {
        if let Some(title) = suite.get("title").and_then(Value::as_str) {
            if !title.is_empty() {
                ancestors.push(title.to_string());
            }
        }
    }
    let suite_file = suite.get("file").and_then(Value::as_str).unwrap_or("");
    if let Some(specs) = suite.get("specs").and_then(Value::as_array) {
        for spec in specs {
            let spec_file = spec.get("file").and_then(Value::as_str).unwrap_or(suite_file);
            let file = normalize_file(spec_file, test_dir);
            let spec_title = spec.get("title").and_then(Value::as_str).unwrap_or("");
            let mut titles = ancestors.clone();
            if !spec_title.is_empty() {
                titles.push(spec_title.to_string());
            }
            let title_path = titles.join(" › ");
            let ok = spec.get("ok").and_then(Value::as_bool).unwrap_or(false);
            if let Some(tests) = spec.get("tests").and_then(Value::as_array) {
                for test in tests {
                    let project = test.get("projectName").and_then(Value::as_str).unwrap_or("").to_string();
                    let status = match test.get("status").and_then(Value::as_str) {
                        Some("expected") | Some("flaky") => "passed",
                        Some("skipped") => "skipped",
                        Some("unexpected") => "failed",
                        _ => if ok { "passed" } else { "failed" },
                    }.to_string();
                    let c = CaseResult { file: file.clone(), project, title_path: title_path.clone(), status };
                    out.insert(c.key(), c);
                }
            }
        }
    }
    if let Some(children) = suite.get("suites").and_then(Value::as_array) {
        for child in children {
            walk_playwright_suite(child, false, ancestors, test_dir, out);
        }
    }
    if !root {
        if suite.get("title").and_then(Value::as_str).map(|s| !s.is_empty()).unwrap_or(false) {
            ancestors.pop();
        }
    }
}

fn parse_playwright_results(buf: &[u8], test_dir: Option<&str>) -> Result<BTreeMap<String, CaseResult>, String> {
    let v = parse_json_loose(buf)?;
    let mut out = BTreeMap::new();
    let suites = v.get("suites").and_then(Value::as_array).ok_or_else(|| "playwright JSON has no suites array".to_string())?;
    let mut ancestors = Vec::new();
    for suite in suites {
        walk_playwright_suite(suite, true, &mut ancestors, test_dir, &mut out);
    }
    Ok(out)
}

fn find_playwright_bin(suite: &Path) -> Option<PathBuf> {
    let mut dir = Some(suite);
    while let Some(d) = dir {
        let bin = d.join("node_modules/.bin/playwright");
        if bin.exists() {
            return Some(bin);
        }
        dir = d.parent();
    }
    None
}

fn build_tool_command(
    tool: &str,
    opts: &BenchOptions,
    suite: &Path,
    config_path: &Path,
    exe: &Path,
    pw_bin: Option<&Path>,
) -> Result<Command, String> {
    let mut cmd = if tool == "periscope" {
        let mut c = Command::new(exe);
        c.arg("run").arg("--config").arg(config_path).arg("--reporter").arg("json");
        c
    } else {
        let bin = pw_bin.ok_or_else(|| "playwright binary not found (looked for node_modules/.bin/playwright)".to_string())?;
        let mut c = Command::new(bin);
        c.arg("test").arg("--reporter=json");
        if opts.config.is_some() {
            c.arg("--config").arg(config_path);
        }
        c
    };
    if let Some(w) = opts.workers {
        cmd.arg("--workers").arg(w.to_string());
    }
    cmd.current_dir(suite);
    with_config_env(&mut cmd);
    Ok(cmd)
}

fn summarize(values: &[f64]) -> Option<(f64, f64, f64, f64)> {
    if values.is_empty() {
        return None;
    }
    let mut sorted = values.to_vec();
    sorted.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let n = sorted.len();
    let median = if n % 2 == 1 {
        sorted[n / 2]
    } else {
        (sorted[n / 2 - 1] + sorted[n / 2]) / 2.0
    };
    let mean = sorted.iter().sum::<f64>() / n as f64;
    Some((median, sorted[0], sorted[n - 1], mean))
}

struct FlakeInfo {
    denominator: usize,
    flaky: Vec<(String, usize, usize)>,
    stable_failures: Vec<(String, usize)>,
    skipped_cases: usize,
}

fn flake_info(runs: &[RunResult]) -> FlakeInfo {
    let mut keys = std::collections::BTreeSet::new();
    for r in runs {
        for k in r.cases.keys() {
            keys.insert(k.clone());
        }
    }
    let mut flaky = Vec::new();
    let mut stable_failures = Vec::new();
    let mut denominator = 0usize;
    let mut skipped_cases = 0usize;
    for key in keys {
        let mut passed = 0usize;
        let mut failed = 0usize;
        let mut skipped = 0usize;
        for r in runs {
            match r.cases.get(&key).map(|c| c.status.as_str()) {
                Some("passed") => passed += 1,
                Some("failed") => failed += 1,
                Some("skipped") => skipped += 1,
                _ => {}
            }
        }
        if passed + failed == 0 {
            if skipped > 0 {
                skipped_cases += 1;
            }
            continue;
        }
        denominator += 1;
        if passed > 0 && failed > 0 {
            flaky.push((key, passed, failed));
        } else if failed == runs.len() {
            stable_failures.push((key, failed));
        }
    }
    FlakeInfo { denominator, flaky, stable_failures, skipped_cases }
}

fn run_tool_rows(rows: &mut Vec<String>, run: &RunResult) {
    let parsed = if run.parse_error.is_some() { "parse error".to_string() } else { format!("{}/{}/{}", run.passed, run.failed, run.skipped) };
    rows.push(format!(
        "| {} | {} | {} | {} | {:.1} | {} | {} | {} | {} |",
        run.round,
        run.slot,
        run.tool,
        run.wall_ms,
        run.peak_rss_kb as f64 / 1024.0,
        load1(&run.load_before),
        load1(&run.load_after),
        format_args!("{} ({})", parsed, run.exit),
        if run.success { "ok" } else { "tests failed" },
    ));
}

fn render_bench_report(
    suite_name: &str,
    date: &str,
    host: &str,
    cores: usize,
    suite: &Path,
    config_path: &Path,
    opts: &BenchOptions,
    periscope_runs: &[RunResult],
    playwright_runs: &[RunResult],
) -> String {
    let mut lines: Vec<String> = Vec::new();
    lines.push(format!("# Periscope Test bench: {suite_name}"));
    lines.push(String::new());
    lines.push(format!("Date: {date}  "));
    lines.push(format!("Box: `{host}`, {cores} CPU cores  "));
    lines.push(format!("Suite: `{}`  ", suite.display()));
    lines.push(format!("Config: `{}`  ", config_path.display()));
    let worker_note = opts.workers.map(|w| format!(" --workers {w}")).unwrap_or_default();
    lines.push(format!("Command: `periscope-test bench --against {} {} --runs {}{}`", opts.against, suite.display(), opts.runs, worker_note));
    lines.push(String::new());
    lines.push("## Method".to_string());
    lines.push(String::new());
    lines.push("- Runs alternate tool order each round (`periscope` then `playwright`, then reversed) on the same box and suite, the same number of times each.".to_string());
    lines.push("- `periscope` runs this binary with `run --config ... --reporter json`; `playwright` runs `node_modules/.bin/playwright test --reporter=json`. Both start and stop the suite's configured `webServer`. If `--workers` is omitted each tool uses its own default.".to_string());
    lines.push("- Wall time is from process spawn to exit, and includes the suite's server start and browser launch. Peak RSS is the maximum sum of `VmRSS` across the process tree sampled every 100 ms (approximate; includes Node, browser and any server the tool started).".to_string());
    lines.push("- `load1` is the first field of `/proc/loadavg` read immediately before and after each run; the full reading is kept in the JSON runner data if needed.".to_string());
    lines.push("- Cases are paired by file, project and full title path (`file :: project :: title path`). Flake rate is the share of cases (with any pass/fail in the tool's runs) that passed in at least one run and failed in at least one run. Skipped cases are excluded from the denominator. No pass mark is set: the numbers are the result.".to_string());
    lines.push(String::new());
    lines.push("## Runs".to_string());
    lines.push(String::new());
    lines.push("| Round | Slot | Tool | Wall (ms) | Peak RSS (MiB) | load1 before | load1 after | Result (pass/fail/skip, exit) | Process |".to_string());
    lines.push("| ---: | ---: | --- | ---: | ---: | ---: | ---: | --- | --- |".to_string());
    let mut all_runs: Vec<&RunResult> = periscope_runs.iter().chain(playwright_runs.iter()).collect();
    all_runs.sort_by_key(|r| (r.round, r.slot));
    for r in &all_runs {
        run_tool_rows(&mut lines, r);
    }
    lines.push(String::new());
    lines.push("## Summary".to_string());
    lines.push(String::new());
    lines.push("| Tool | Runs | Wall median (ms) | Wall min–max (ms) | Peak RSS median (MiB) | Peak RSS max (MiB) | Flake rate |".to_string());
    lines.push("| --- | ---: | ---: | ---: | ---: | ---: | ---: |".to_string());
    for (tool, runs) in [("periscope", periscope_runs), ("playwright", playwright_runs)] {
        let wall: Vec<f64> = runs.iter().map(|r| r.wall_ms as f64).collect();
        let rss: Vec<f64> = runs.iter().map(|r| r.peak_rss_kb as f64 / 1024.0).collect();
        let wall_s = summarize(&wall);
        let rss_s = summarize(&rss);
        let fi = flake_info(runs);
        let rate = if fi.denominator == 0 { 0.0 } else { fi.flaky.len() as f64 * 100.0 / fi.denominator as f64 };
        let wall_text = wall_s.map(|(m, lo, hi, _)| (format!("{m:.0}"), format!("{lo:.0}–{hi:.0}"))).unwrap_or_else(|| ("–".into(), "–".into()));
        let rss_text = rss_s.map(|(m, _, hi, _)| (format!("{m:.1}"), format!("{hi:.1}"))).unwrap_or_else(|| ("–".into(), "–".into()));
        lines.push(format!(
            "| {tool} | {} | {} | {} | {} | {} | {:.1}% |",
            runs.len(),
            wall_text.0,
            wall_text.1,
            rss_text.0,
            rss_text.1,
            rate,
        ));
    }
    lines.push(String::new());
    lines.push("## Cases that passed and failed across runs".to_string());
    lines.push(String::new());
    for (tool, runs) in [("periscope", periscope_runs), ("playwright", playwright_runs)] {
        let fi = flake_info(runs);
        let rate = if fi.denominator == 0 { 0.0 } else { fi.flaky.len() as f64 * 100.0 / fi.denominator as f64 };
        lines.push(format!("### {tool}"));
        lines.push(String::new());
        lines.push(format!("- Runs: {}; cases with a pass/fail outcome: {}; skipped cases: {}", runs.len(), fi.denominator, fi.skipped_cases));
        lines.push(format!("- Flake rate: {:.1}% ({} of {} cases passed in at least one run and failed in at least one run)", rate, fi.flaky.len(), fi.denominator));
        if fi.flaky.is_empty() {
            lines.push("- No case both passed and failed across identical runs.".to_string());
        } else {
            for (key, passed, failed) in &fi.flaky {
                lines.push(format!("- `{key}` — passed {passed}/{}, failed {failed}/{}", runs.len(), runs.len()));
            }
        }
        if !fi.stable_failures.is_empty() {
            lines.push(format!("- Stable failures (failed all {} runs): {}", runs.len(), fi.stable_failures.len()));
            for (key, failed) in &fi.stable_failures {
                lines.push(format!("  - `{key}` — failed {failed}/{}", runs.len()));
            }
        }
        lines.push(String::new());
    }
    let parse_errors: Vec<&RunResult> = all_runs.iter().copied().filter(|r| r.parse_error.is_some() || !r.stderr_tail.is_empty()).collect();
    if !parse_errors.is_empty() {
        lines.push("## Notes from runs".to_string());
        lines.push(String::new());
        for r in parse_errors {
            lines.push(format!("- round {} slot {} {}:", r.round, r.slot, r.tool));
            if let Some(e) = &r.parse_error {
                lines.push(format!("  - result parsing: {e}"));
            }
            if !r.stderr_tail.is_empty() {
                lines.push(format!("  - stderr tail: {}", r.stderr_tail));
            }
        }
        lines.push(String::new());
    }
    lines.join("\n")
}

async fn run_bench(raw: &[String]) -> Result<i32, String> {
    let mut opts = parse_bench_args(raw)?;
    let mut suite_path = opts.suite.clone();
    if suite_path.is_file() {
        if opts.config.is_none() {
            opts.config = Some(suite_path.clone());
        }
        suite_path = suite_path.parent().unwrap_or(Path::new(".")).to_path_buf();
    }
    let suite = suite_path.canonicalize().map_err(|e| format!("suite {}: {e}", suite_path.display()))?;
    if !suite.is_dir() {
        return Err(format!("suite is not a directory: {}", suite.display()));
    }
    let config_path = find_config(&suite, opts.config.as_ref())?;
    let base = config_path.parent().unwrap_or(&suite).to_path_buf();
    let pkg = package_dir(&base)?;
    let cfg = load_config(&pkg, &config_path, &base)?;
    let test_dir = cfg
        .get("testDir")
        .and_then(Value::as_str)
        .map(|s| {
            let t = s.trim().trim_end_matches('/');
            if t.is_empty() || t == "." {
                None
            } else {
                Some(t.trim_start_matches("./").to_string())
            }
        })
        .flatten();
    let suite_name = opts
        .name
        .clone()
        .unwrap_or_else(|| suite.file_name().and_then(|s| s.to_str()).unwrap_or("suite").to_string())
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c } else { '-' })
        .collect::<String>();
    let date = date_utc();
    let cwd = std::env::current_dir().map_err(|e| format!("cwd: {e}"))?;
    let out_path = match &opts.out {
        Some(p) => if p.is_absolute() { p.clone() } else { cwd.join(p) },
        None => cwd.join("docs/measurements").join(format!("{date}-{suite_name}.md")),
    };
    let exe = std::env::current_exe().map_err(|e| format!("current exe: {e}"))?;
    let pw_bin = find_playwright_bin(&suite);
    let host = host_name();
    let cores = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(0);
    let mut periscope_runs: Vec<RunResult> = Vec::new();
    let mut playwright_runs: Vec<RunResult> = Vec::new();
    for round in 0..opts.runs {
        let order = if round % 2 == 0 { ["periscope", "playwright"] } else { ["playwright", "periscope"] };
        for (slot, tool) in order.iter().enumerate() {
            eprintln!("bench: run {}/{} slot {} {}", round + 1, opts.runs, slot + 1, tool);
            let load_before = read_loadavg();
            let cmd = build_tool_command(tool, &opts, &suite, &config_path, &exe, pw_bin.as_deref())?;
            let m = measure_command(cmd).await?;
            let load_after = read_loadavg();
            let parsed = if *tool == "periscope" {
                parse_periscope_results(&m.stdout, test_dir.as_deref())
            } else {
                parse_playwright_results(&m.stdout, test_dir.as_deref())
            };
            let (cases, parse_error) = match parsed {
                Ok(c) => (c, None),
                Err(e) => (BTreeMap::new(), Some(e)),
            };
            let passed = cases.values().filter(|c| c.status == "passed").count();
            let failed = cases.values().filter(|c| c.status == "failed").count();
            let skipped = cases.values().filter(|c| c.status == "skipped").count();
            let stderr_text = String::from_utf8_lossy(&m.stderr);
            let stderr_tail = stderr_text.lines().filter(|l| !l.trim().is_empty()).rev().take(3).collect::<Vec<_>>().into_iter().rev().collect::<Vec<_>>().join(" | ");
            let rr = RunResult {
                round: round + 1,
                slot: slot + 1,
                tool: tool.to_string(),
                wall_ms: m.wall_ms,
                peak_rss_kb: m.peak_rss_kb,
                exit: m.exit,
                success: m.success,
                load_before,
                load_after,
                passed,
                failed,
                skipped,
                cases,
                parse_error,
                stderr_tail,
            };
            if *tool == "periscope" {
                periscope_runs.push(rr);
            } else {
                playwright_runs.push(rr);
            }
        }
    }
    let report = render_bench_report(&suite_name, &date, &host, cores, &suite, &config_path, &opts, &periscope_runs, &playwright_runs);
    if let Some(parent) = out_path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("cannot create {}: {e}", parent.display()))?;
    }
    std::fs::write(&out_path, report + "\n").map_err(|e| format!("cannot write {}: {e}", out_path.display()))?;
    println!("bench: wrote {}", out_path.display());
    for (tool, runs) in [("periscope", &periscope_runs), ("playwright", &playwright_runs)] {
        let wall: Vec<f64> = runs.iter().map(|r| r.wall_ms as f64).collect();
        let fi = flake_info(runs);
        let rate = if fi.denominator == 0 { 0.0 } else { fi.flaky.len() as f64 * 100.0 / fi.denominator as f64 };
        let median = summarize(&wall).map(|x| x.0).unwrap_or(0.0);
        println!("bench: {tool}: median wall {:.0} ms, flake rate {:.1}% ({} of {})", median, rate, fi.flaky.len(), fi.denominator);
    }
    Ok(0)
}

async fn with_termination<F>(future: F, grace: Duration) -> Result<i32, String>
where
    F: std::future::Future<Output = Result<i32, String>>,
{
    tokio::pin!(future);
    tokio::select! {
        result = &mut future => result,
        code = procgroup::wait_for_termination() => {
            // TERM first so workers/RPC servers/webservers can close browsers and clean up, then KILL
            // anything still alive after the grace period.
            procgroup::terminate_all_registered(grace, procgroup::KILL_WAIT).await;
            Ok(code)
        }
    }
}

/// `trace check FILE`: 0 for a whole trace, 1 for one that is not, 2 when there is nothing to read.
fn check_trace(args: &[String]) -> i32 {
    let [cmd, file] = args else {
        eprintln!("usage: periscope-test trace check <file>");
        return 2;
    };
    if cmd != "check" {
        eprintln!("periscope-test trace: unknown command \"{cmd}\"");
        return 2;
    }
    let bytes = match std::fs::read(file) {
        Ok(b) => b,
        Err(e) => {
            eprintln!("periscope-test trace: cannot read {file}: {e}");
            return 2;
        }
    };
    let found = trace::check(&bytes);
    if !found.summary.is_empty() {
        println!("{}\n", found.summary);
    }
    if found.problems.is_empty() {
        println!("The trace is complete.");
        return 0;
    }
    println!("The trace is NOT complete:");
    for why in &found.problems {
        println!("  {why}");
    }
    1
}

pub async fn main(args: Vec<String>) -> i32 {
    let Some(cmd) = args.first().map(String::as_str) else {
        eprintln!("usage: periscope-test <serve|run|bench|trace> ...");
        return 2;
    };
    match cmd {
        "run" => {
            let run = async { run_suite(parse_run_args(&args[1..])?).await };
            match with_termination(run, procgroup::TERM_GRACE).await {
                Ok(code) => code,
                Err(e) => {
                    eprintln!("periscope-test run: {e}");
                    2
                }
            }
        }
        "bench" => match with_termination(run_bench(&args[1..]), procgroup::NESTED_TERM_GRACE).await {
            Ok(code) => code,
            Err(e) => {
                eprintln!("periscope-test bench: {e}");
                2
            }
        },
        "trace" => check_trace(&args[1..]),
        other => {
            eprintln!("periscope-test: unknown command \"{other}\"");
            2
        }
    }
}
