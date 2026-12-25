//! The sandbox behind `run_code`: a Rhai interpreter with no file, network, environment, clock or module, bounded in
//! operations, time and size. The one way out of it is the caller's `call`, which gets the name of a tool from `TOOLS`
//! and its arguments; what such a call may do is decided there, not here.
//!
//! Rhai is the smallest fit: an interpreter in safe Rust that has no way to the host but the functions registered
//! below. A JavaScript engine brings a C parser (QuickJS) or far more code (Boa, V8) into the process that holds the
//! tokens, and WebAssembly would have the agent compile before it can call.

use std::cell::Cell;
use std::collections::HashMap;
use std::future::Future;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use rhai::{Array, Dynamic, Engine, EvalAltResult, ImmutableString, Map, Position};
use serde_json::Value;
use tokio::sync::{mpsc, oneshot};

use crate::meter;

/// The tools a script may call. Opening, closing and handing off a session, pictures and another script stay outside.
pub const TOOLS: [&str; 12] = [
    "navigate",
    "snapshot",
    "click",
    "type",
    "select",
    "fill_form",
    "wait_for",
    "tabs",
    "back",
    "downloads",
    "request",
    "search",
];

/// derive: the whole script is shown in the question the person answers, so it has to be short enough to read.
pub const MAX_CODE: usize = 4096;
/// derive: room for a flow over a form or a list; each call may put a question to the person.
const MAX_CALLS: usize = 32;
/// derive: a flow of MAX_CALLS calls needs hundreds of operations; a loop that does nothing ends here in under a second.
const MAX_OPERATIONS: u64 = 200_000;
/// derive: the interpreter's own time, calls not counted; a script only moves strings between tool calls.
const OWN_TIME: Duration = Duration::from_secs(5);
/// derive: three questions that each wait their full minute.
pub const WHOLE_RUN: Duration = Duration::from_secs(180);
/// derive: the largest full snapshot the token budget lets through fits several times.
const MAX_STRING: usize = 512 * 1024;
/// derive: a flow keeps a few page snapshots of at most MAX_STRING each; this is over a hundred of them. Checked
/// between the interpreter's operations, so one operation's allocation can come on top.
const MAX_HELD: isize = 64 * 1024 * 1024;
/// derive: more items than a page snapshot has lines that matter; also bounds how deep values nest.
const MAX_ARRAY: usize = 5_000;
const MAX_MAP: usize = 1_000;
const MAX_VARIABLES: usize = 64;
/// derive: a call's arguments are a flat object, or a list of flat objects (`fill_form`).
const MAX_ARG_DEPTH: usize = 4;
/// derive: a value nested MAX_ARRAY + MAX_MAP deep is walked and dropped by recursion, under 1 KiB a level.
const STACK: usize = 16 * 1024 * 1024;

/// derive: room for one person's agents working side by side; each run holds a 16 MiB stack and up to MAX_HELD.
pub const PER_PERSON: usize = 4;
/// derive: four people at PER_PERSON each; at 80 MiB a run this keeps every script together under 1.3 GiB.
const EVERYONE: usize = 16;

/// Which person runs how many scripts.
#[derive(Default)]
pub struct Slots(Mutex<HashMap<String, usize>>);

/// One run's place, given back when dropped.
pub struct Slot<'a> {
    slots: &'a Slots,
    person: String,
}

impl Slots {
    fn running(&self) -> MutexGuard<'_, HashMap<String, usize>> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// None when the person, or the server, already runs as many as it may.
    pub fn take(&self, person: &str) -> Option<Slot<'_>> {
        let mut running = self.running();
        if running.values().sum::<usize>() >= EVERYONE || running.get(person).is_some_and(|n| *n >= PER_PERSON) {
            return None;
        }
        *running.entry(person.into()).or_default() += 1;
        Some(Slot { slots: self, person: person.into() })
    }
}

impl Drop for Slot<'_> {
    fn drop(&mut self) {
        let mut running = self.slots.running();
        if let Some(n) = running.get_mut(&self.person) {
            *n -= 1;
            if *n == 0 {
                running.remove(&self.person);
            }
        }
    }
}

pub type Args = serde_json::Map<String, Value>;

pub struct Outcome {
    /// Each call made, in order, and whether it succeeded.
    pub calls: Vec<(&'static str, bool)>,
    /// The script's value as JSON, or why it did not finish.
    pub result: Result<String, String>,
}

struct Request {
    tool: &'static str,
    args: Args,
    reply: oneshot::Sender<Result<String, String>>,
}

/// Tells the interpreter's thread to end when the run it serves is dropped.
struct Abandon(Arc<AtomicBool>);

impl Drop for Abandon {
    fn drop(&mut self) {
        self.0.store(true, Ordering::SeqCst);
    }
}

/// Runs `code`. `call` answers each tool call; its first error ends the script, which cannot catch it.
pub async fn run<F, Fut>(code: String, within: Duration, mut call: F) -> Outcome
where
    F: FnMut(&'static str, Args) -> Fut,
    Fut: Future<Output = Result<String, String>>,
{
    let mut calls = Vec::new();
    let abandoned = Arc::new(AtomicBool::new(false));
    let guard = Abandon(abandoned.clone());
    let (tx, mut rx) = mpsc::channel::<Request>(1);
    let (done_tx, done_rx) = oneshot::channel();
    let spawned = std::thread::Builder::new()
        .name("run_code".into())
        .stack_size(STACK)
        .spawn(move || {
            let _ = done_tx.send(evaluate(&code, tx, abandoned));
        });
    if let Err(e) = spawned {
        return Outcome { calls, result: Err(format!("the script could not be started: {e}")) };
    }
    let drive = async {
        while let Some(r) = rx.recv().await {
            let out = call(r.tool, r.args).await;
            calls.push((r.tool, out.is_ok()));
            let _ = r.reply.send(out);
        }
        done_rx.await.unwrap_or_else(|_| Err("the script could not be run".into()))
    };
    let result = tokio::time::timeout(within, drive)
        .await
        .unwrap_or_else(|_| Err(format!("the script took longer than {} seconds", within.as_secs())));
    drop(guard);
    Outcome { calls, result }
}

fn end(why: impl Into<String>) -> Box<EvalAltResult> {
    // A terminated script is the one error `try` cannot catch.
    Box::new(EvalAltResult::ErrorTerminated(Dynamic::from(why.into()), Position::NONE))
}

fn depth_over(v: &Value, left: usize) -> bool {
    match v {
        Value::Array(a) => left == 0 || a.iter().any(|v| depth_over(v, left - 1)),
        Value::Object(o) => left == 0 || o.values().any(|v| depth_over(v, left - 1)),
        _ => false,
    }
}

/// The ref of the first element with this role and name in a snapshot.
fn ref_of(page: &str, role: &str, name: &str) -> Option<String> {
    let wanted = format!("- {role} {}", serde_json::to_string(name).ok()?);
    let line = page.lines().find(|l| l.trim_start().starts_with(&wanted))?;
    let rest = &line.trim_start()[wanted.len()..];
    let (_, rest) = rest.split_once("[ref=")?;
    Some(rest.split_once(']')?.0.to_string())
}

fn replaced(s: &mut ImmutableString, find: &str, with: &str) -> Result<(), Box<EvalAltResult>> {
    let found = s.matches(find).count();
    let len = (s.len() - found * find.len()).saturating_add(found.saturating_mul(with.len()));
    if len > MAX_STRING {
        return Err(end("replace would make too long a string"));
    }
    *s = s.replace(find, with).into();
    Ok(())
}

/// The library's `replace` builds its whole result before any limit looks at it: half a megabyte put into each place
/// of another is more memory than the server has, and running out ends the process.
fn bounded_replace(engine: &mut Engine) {
    engine.register_fn("replace", |s: &mut ImmutableString, find: &str, with: &str| replaced(s, find, with));
    engine.register_fn("replace", |s: &mut ImmutableString, find: &str, with: char| {
        replaced(s, find, with.encode_utf8(&mut [0; 4]))
    });
    engine.register_fn("replace", |s: &mut ImmutableString, find: char, with: &str| {
        replaced(s, find.encode_utf8(&mut [0; 4]), with)
    });
    engine.register_fn("replace", |s: &mut ImmutableString, find: char, with: char| {
        replaced(s, find.encode_utf8(&mut [0; 4]), with.encode_utf8(&mut [0; 4]))
    });
}

/// The library pads with an empty text forever, inside one operation.
fn bounded_pad(s: &mut ImmutableString, len: i64, padding: &str) -> Result<(), Box<EvalAltResult>> {
    let len = usize::try_from(len).unwrap_or(0);
    if len > MAX_STRING {
        return Err(end("pad would make too long a string"));
    }
    let more = len.saturating_sub(s.chars().count());
    if more > 0 && !padding.is_empty() {
        let padded = s.chars().chain(padding.chars().cycle().take(more)).collect::<String>();
        if padded.len() > MAX_STRING {
            return Err(end("pad would make too long a string"));
        }
        *s = padded.into();
    }
    Ok(())
}

/// The library compares numbers that are not numbers (NaN) as equal to everything, and its sort panics on such an
/// order; a release build ends the process on a panic.
fn sort(list: &mut Array) -> Result<(), Box<EvalAltResult>> {
    if list.iter().all(Dynamic::is_int) {
        list.sort_by_key(|v| v.as_int().unwrap_or_default());
    } else if list.iter().all(Dynamic::is_float) {
        list.sort_by(|a, b| a.as_float().unwrap_or_default().total_cmp(&b.as_float().unwrap_or_default()));
    } else if list.iter().all(Dynamic::is_string) {
        list.sort_by_cached_key(|v| v.clone().into_immutable_string().unwrap_or_default());
    } else {
        return Err(end("only a list of whole numbers, of decimal numbers or of text can be sorted"));
    }
    Ok(())
}

fn safe_sorting(engine: &mut Engine) {
    engine.register_fn("sort", sort);
    engine.register_fn("sort_desc", |list: &mut Array| sort(list).map(|()| list.reverse()));
    engine.register_fn("order", |list: &mut Array| {
        let mut list = list.clone();
        sort(&mut list).map(|()| list)
    });
    engine.register_fn("order_desc", |list: &mut Array| {
        let mut list = list.clone();
        sort(&mut list).map(|()| {
            list.reverse();
            list
        })
    });
}

fn evaluate(code: &str, tx: mpsc::Sender<Request>, abandoned: Arc<AtomicBool>) -> Result<String, String> {
    let mut engine = Engine::new();
    engine
        .set_max_operations(MAX_OPERATIONS)
        .set_max_string_size(MAX_STRING)
        .set_max_array_size(MAX_ARRAY)
        .set_max_map_size(MAX_MAP)
        .set_max_variables(MAX_VARIABLES)
        .set_max_expr_depths(32);
    // A function value can hold itself and grows past every size limit above; `eval` is not needed.
    for symbol in ["eval", "Fn", "call", "curry"] {
        engine.disable_symbol(symbol);
    }
    bounded_replace(&mut engine);
    engine.register_fn("pad", bounded_pad);
    // The library's `sleep` blocks the thread where neither the operation limit nor a deadline looks.
    engine.register_fn("sleep", |_: i64| Err::<(), _>(end("a script cannot sleep; use wait_for")));
    engine.register_fn("sleep", |_: f64| Err::<(), _>(end("a script cannot sleep; use wait_for")));
    safe_sorting(&mut engine);
    // Nothing goes to the server's own output.
    engine.on_print(|_| {});
    engine.on_debug(|_, _, _| {});

    let started = Instant::now();
    let in_calls = Rc::new(Cell::new(Duration::ZERO));
    let waited = in_calls.clone();
    let before = meter::held();
    engine.on_progress(move |_| {
        let why = if meter::held() - before > MAX_HELD {
            "the script used too much memory"
        } else if abandoned.load(Ordering::SeqCst) {
            "the run was ended"
        } else if started.elapsed().saturating_sub(waited.get()) > OWN_TIME {
            "the script ran too long"
        } else {
            return None;
        };
        Some(Dynamic::from(why.to_string()))
    });

    let made = Rc::new(Cell::new(0usize));
    for tool in TOOLS {
        let (tx, made, in_calls) = (tx.clone(), made.clone(), in_calls.clone());
        let call = Rc::new(move |args: Map| -> Result<ImmutableString, Box<EvalAltResult>> {
            made.set(made.get() + 1);
            if made.get() > MAX_CALLS {
                return Err(end(format!("a script makes at most {MAX_CALLS} calls")));
            }
            let args = match rhai::serde::from_dynamic::<Value>(&Dynamic::from_map(args)) {
                Ok(v) if !depth_over(&v, MAX_ARG_DEPTH) => v,
                _ => return Err(end(format!("{tool} failed: its arguments are not plain values"))),
            };
            let Value::Object(args) = args else {
                return Err(end(format!("{tool} failed: its argument is not an object")));
            };
            let asked = Instant::now();
            let (reply, answer) = oneshot::channel();
            tx.blocking_send(Request { tool, args, reply }).map_err(|_| end("the run was ended"))?;
            let answer = answer.blocking_recv().map_err(|_| end("the run was ended"))?;
            in_calls.set(in_calls.get() + asked.elapsed());
            // The answer was allocated by the caller and is freed here: counting it keeps the sum of this thread true.
            meter::adopt(answer.as_ref().map_or(0, |text| text.capacity() as isize));
            answer.map(Into::into).map_err(|e| end(format!("{tool} failed: {e}")))
        });
        let bare = call.clone();
        engine.register_fn(tool, move |args: Map| call(args));
        engine.register_fn(tool, move || bare(Map::new()));
    }
    engine.register_fn(
        "ref_of",
        |page: &str, role: &str, name: &str| -> Result<ImmutableString, Box<EvalAltResult>> {
            ref_of(page, role, name)
                .map(Into::into)
                .ok_or_else(|| format!("no {role} named {name:?} in that snapshot").into())
        },
    );
    drop(tx);

    let value = engine.eval::<Dynamic>(code).map_err(|e| match *e {
        EvalAltResult::ErrorTerminated(why, _) => why.to_string(),
        other => other.to_string(),
    })?;
    if value.is_unit() {
        return Ok(String::new());
    }
    serde_json::to_string(&value).map_err(|_| "the script's value cannot be written as JSON".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Runs with calls that answer `ok <tool> <args>`, or fail when the arguments carry `"no": true`.
    async fn ran(code: &str) -> Outcome {
        run(code.into(), Duration::from_secs(20), |tool, args| async move {
            if args.get("no") == Some(&Value::Bool(true)) {
                return Err("not done: no".into());
            }
            Ok(format!("ok {tool} {}", Value::Object(args)))
        })
        .await
    }

    async fn stopped(code: &str) -> String {
        let started = Instant::now();
        let out = ran(code).await;
        assert!(started.elapsed() < Duration::from_secs(15), "{code}");
        out.result.expect_err(code)
    }

    #[test]
    fn a_person_has_four_places_and_gets_one_back_when_a_run_ends() {
        let slots = Slots::default();
        let mut held: Vec<_> = (0..PER_PERSON).map(|_| slots.take("ann").unwrap()).collect();
        assert!(slots.take("ann").is_none());
        let other = slots.take("bob");
        assert!(other.is_some(), "another person has places of their own");
        held.pop();
        assert!(slots.take("ann").is_some());
        let rest: Vec<_> = (0..EVERYONE).filter_map(|n| slots.take(&format!("p{n}"))).collect();
        assert_eq!(held.len() + 1 + rest.len(), EVERYONE);
    }

    #[tokio::test]
    async fn every_tool_is_a_function_and_the_last_value_comes_back() {
        for tool in TOOLS {
            let out = ran(&format!("{tool}(#{{a: 1}}); {tool}()")).await;
            assert_eq!(out.calls, [(tool, true), (tool, true)], "{tool}: {:?}", out.result);
        }
        assert_eq!(ran("let a = [1, 2]; #{n: a.len()}").await.result.unwrap(), r#"{"n":2}"#);
        assert_eq!(ran("click(#{ref: \"e1\"}); let done = 1;").await.result.unwrap(), "");
    }

    #[tokio::test]
    async fn the_first_failed_call_ends_the_script_and_cannot_be_caught() {
        let out = ran("click(#{}); try { click(#{no: true}); } catch { } click(#{}); 1").await;
        assert_eq!(out.calls, [("click", true), ("click", false)]);
        assert_eq!(out.result.unwrap_err(), "click failed: not done: no");
    }

    #[tokio::test]
    async fn nothing_but_the_listed_tools_leads_out() {
        for code in [
            "session_open(#{})",
            "session_close(#{})",
            "handoff(#{})",
            "screenshot(#{})",
            "run_code(#{code: \"1\"})",
            "eval(\"1\")",
            "import \"std\" as s; 1",
            "timestamp()",
            "Fn(\"click\")",
            "let f = 1; f.call()",
            "open(\"/etc/passwd\")",
            "env(\"HOME\")",
            "fn f() { } f()",
            "let x = 1; let f = |y| x + y; 1",
        ] {
            let out = ran(code).await;
            assert!(out.calls.is_empty(), "{code}");
            assert!(out.result.is_err(), "{code}: {:?}", out.result);
        }
    }

    #[tokio::test]
    async fn a_runaway_script_is_stopped() {
        assert!(stopped("loop { }").await.contains("operations"));
        stopped("let n = 0; while true { n += 1; } n").await;
        stopped("let n = 0; for i in 0..1000000000 { n = i; } n").await;
        // An empty body the interpreter drops whole is no run at all.
        assert_eq!(ran("for i in 0..1000000000 { } 1").await.result.unwrap(), "1");
        let calls = ran("loop { snapshot(); }").await;
        assert_eq!(calls.calls.len(), MAX_CALLS);
        assert!(calls.result.unwrap_err().contains("at most"));
    }

    #[tokio::test]
    async fn nothing_native_runs_on_past_the_operation_limit_or_crashes() {
        // Each of these sleeps, loops or panics inside one operation of the interpreter, where no limit looks. A panic
        // ends the process in a release build.
        // derive: ten minutes, far past the test's own limit, so a sleep that ran would fail it.
        for code in ["sleep(600)", "sleep(600.0)", "let s = 600; s.sleep()"] {
            stopped(code).await;
        }
        // Lists of many lengths, a quarter of each not a number: an order that is not one is noticed on some of them.
        for sort in ["a.sort()", "sort(a)", "a.sort_desc()", "a.order()", "order(a)", "a.order_desc()"] {
            let code = format!(
                "let x = 1; for round in 0..30 {{ let a = []; for i in 0..(30 + round * 8) {{ \
                 x = (x * 48271) % 2147483647; \
                 a.push(if (x / 1024) % 4 == 0 {{ sqrt(-1.0) }} else {{ (x % 1000).to_float() }}); }} {sort}; }} 1"
            );
            assert_eq!(ran(&code).await.result, Ok("1".into()), "{sort}");
        }
        // Padding with nothing leaves the text as it is; padding with something still works.
        for code in ["let s = \"x\"; s.pad(5, \"\"); s", "let s = \"x\"; pad(s, 5, \"\"); s"] {
            assert_eq!(ran(code).await.result.unwrap(), "\"x\"");
        }
        assert_eq!(ran("let s = \"x\"; s.pad(4, \"ab\"); s").await.result.unwrap(), "\"xaba\"");
        assert_eq!(ran("let a = [3, 1, 2]; a.sort(); a.order_desc()").await.result.unwrap(), "[3,2,1]");
        assert_eq!(ran("let a = [\"b\", \"a\"]; a.order()").await.result.unwrap(), "[\"a\",\"b\"]");
        // The words stay free for a script's own names.
        assert_eq!(ran("let order = 2; let sort = order; sort").await.result.unwrap(), "2");
    }

    #[tokio::test]
    async fn a_script_that_eats_memory_or_stack_is_stopped() {
        stopped("let s = \"x\"; loop { s += s; }").await;
        stopped("let s = \"x\"; loop { s = `${s}${s}`; }").await;
        stopped("let a = [1]; loop { a += a; }").await;
        stopped("let a = [1]; loop { a = [a, a]; }").await;
        stopped("let a = []; for i in 0..100000 { a = [a]; } a").await;
        stopped("let m = #{}; for i in 0..100000 { m = #{m: m}; } m").await;
        stopped("let s = \"\"; s.pad(1000000000, 'x'); s").await;
        stopped("blob(1000000000)").await;
        // A parser that walks nesting by recursion would end the process, not the script.
        for open in ["[", "#{\\\"a\\\":", "{\\\"a\\\":", "-", "(", "!"] {
            let code = format!("let s = \"{open}\"; for i in 0..15 {{ s += s; }} parse_json(s)");
            stopped(&code).await;
        }
        // Each of these would ask for hundreds of gigabytes in one step.
        for (find, with) in [("\"a\"", "s"), ("'a'", "s"), ("\"\"", "s")] {
            let code = format!("let s = \"\"; s.pad(500000, 'a'); let t = s; t.replace({find}, {with}); 1");
            assert!(stopped(&code).await.contains("replace"), "{code}");
        }
        assert_eq!(ran("let s = \"aXa\"; s.replace('a', \"bb\"); s.replace(\"X\", 'y'); s").await.result.unwrap(), "\"bbybb\"");
        let many = vec!["s"; 1000].join(",");
        stopped(&format!("let s = \"\"; s.pad(500000, 'a'); [{many}].to_json()")).await;
        let grown: Vec<String> = (0..300).map(|n| format!("s+\"{n}\"")).collect();
        stopped(&format!("let s = \"\"; s.pad(500000, 'a'); let a = [{}]; 1", grown.join(","))).await;
        // The deepest value that fits is returned or refused, not a crash.
        let _ = ran("let a = []; for i in 0..4900 { a = [a]; } a").await;
        stopped("let a = []; for i in 0..4900 { a = [a]; } click(#{x: a})").await;
    }

    #[tokio::test]
    async fn memory_no_size_limit_sees_is_bounded_too() {
        // Arguments wait in a list until the call starts: not one value, so no size limit sees their sum and each of
        // these would hold hundreds of MiB.
        let args = |n: usize, one: &str| vec![one; n].join(",");
        for code in [
            format!("let s=\"\"; s.pad(500000,'a'); f({})", args(600, "s+\"x\"")),
            format!("let s=\"\"; s.pad(500000,'a'); s.f({})", args(600, "s+\"x\"")),
            format!("let s=\"\"; s.pad(500000,'a'); ref_of({})", args(600, "s+\"x\"")),
            // A list passed by name is copied for each place it is named.
            format!("let a=[]; a.pad(5000,0); f({})", args(1900, "a")),
        ] {
            assert!(code.len() <= MAX_CODE, "{}", code.len());
            assert_eq!(stopped(&code).await, "the script used too much memory", "{code}");
        }
    }

    #[tokio::test]
    async fn pages_read_one_after_another_do_not_count_against_the_limit_once_dropped() {
        let code = format!("let page; for i in 0..{MAX_CALLS} {{ page = snapshot(); }} page.len()");
        let out = run(code, WHOLE_RUN, |_, _| async { Ok("a".repeat(MAX_STRING - 1)) }).await;
        assert_eq!(out.result.unwrap(), (MAX_STRING - 1).to_string());
    }

    #[tokio::test]
    async fn a_run_has_one_deadline_and_a_dropped_run_ends_its_thread() {
        let out = run("navigate(); 1".into(), Duration::from_millis(50), |_, _| std::future::pending()).await;
        assert!(out.result.unwrap_err().contains("longer than"));
    }

    #[test]
    fn an_element_is_found_by_role_and_name() {
        let page = "- link \"Pay\" [ref=e1] href=\"/x\"\n  - button \"Pay\" [ref=e2]\n- button \"Say \\\"hi\\\"\" [ref=e3]";
        assert_eq!(ref_of(page, "button", "Pay").as_deref(), Some("e2"));
        assert_eq!(ref_of(page, "button", "Say \"hi\"").as_deref(), Some("e3"));
        assert_eq!(ref_of(page, "button", "Gone"), None);
    }
}
