//! The page's clock: dates, timers and frames of the page and the frames it can reach run on a stand-in
//! (`js/clock.js`) that a test sets, stops and moves. The library's own waits keep the browser's timers.

use std::sync::atomic::Ordering;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::Deserialize;
use serde_json::{json, Value};

use crate::error::{Error, ErrorKind, Result};
use crate::page::Page;
use crate::script::context_lost;

const CLOCK_JS: &str = include_str!("../js/clock.js");

/// Bounds one move of the clock, which runs the page's own callbacks: hours of an animation take a while.
const LONGEST_MOVE: Duration = Duration::from_secs(600);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum StepType {
    Install,
    SetFixedTime,
    SetSystemTime,
    RunFor,
    FastForward,
    PauseAt,
    Resume,
}

impl StepType {
    fn name(self) -> &'static str {
        match self {
            StepType::Install => "install",
            StepType::SetFixedTime => "setFixedTime",
            StepType::SetSystemTime => "setSystemTime",
            StepType::RunFor => "runFor",
            StepType::FastForward => "fastForward",
            StepType::PauseAt => "pauseAt",
            StepType::Resume => "resume",
        }
    }
}

/// One thing done to a clock at the real time `at`. `value` is a time or a length, in milliseconds.
#[derive(Debug, Clone, Copy, Deserialize)]
pub(crate) struct ClockStep {
    #[serde(rename = "type")]
    pub kind: StepType,
    pub at: f64,
    #[serde(default)]
    pub value: f64,
}

/// Times are milliseconds since the Unix epoch. What is done to the clock also holds for the documents the page
/// loads later.
pub struct Clock<'a> {
    page: &'a Page,
}

impl Page {
    pub fn clock(&self) -> Clock<'_> {
        Clock { page: self }
    }

    fn numbered(&self, step: &ClockStep) -> (u64, Value) {
        let number = self.inner.clock_steps.fetch_add(1, Ordering::SeqCst) + 1;
        (number, json!([[number, step.kind.name(), step.at, step.value]]))
    }

    /// Does one step in the current document, and has every later document start from it.
    pub(crate) async fn step_clock(&self, step: ClockStep) -> Result<()> {
        let page = &self.inner.page;
        let (number, noted) = self.numbered(&step);
        page.add_init_script_for_new_documents(&note(number, &noted)).await?;
        let act = format!("({}).step({number}, {}, {})", CLOCK_JS.trim(), json!(step.kind.name()), step.value);
        match page.evaluate_trusted(&act, LONGEST_MOVE).await {
            // A callback took the page elsewhere; the document there has the step already.
            Err(e) if context_lost(&e) => Ok(()),
            r => Ok(r.map(|_| ())?),
        }
    }

    /// Gives a new page a clock that went through `steps`.
    pub(crate) async fn catch_up_clock(&self, steps: &[ClockStep]) -> Result<()> {
        let source: Vec<String> = steps.iter().map(|s| self.numbered(s)).map(|(n, noted)| note(n, &noted)).collect();
        let source = source.join(";\n");
        // Together, because a page that is held answers neither before it goes on.
        let (later, now) = tokio::join!(
            biased;
            self.inner.page.add_init_script_for_new_documents(&source),
            self.inner.page.protocol_call("Runtime.evaluate", json!({"expression": source})),
        );
        later?;
        now?;
        Ok(())
    }
}

/// The first step a page gets brings the clock itself.
fn note(number: u64, noted: &Value) -> String {
    let clock = if number == 1 { format!("({})", CLOCK_JS.trim()) } else { "globalThis.__periscopeClock".into() };
    format!("{clock}?.note({noted})")
}

impl Clock<'_> {
    async fn step(&self, kind: StepType, value: f64) -> Result<()> {
        let at = now_ms();
        self.page.step_clock(ClockStep { kind, at, value }).await
    }

    /// Takes over the page's dates and timers. Time goes on from `time`, or from the present.
    pub async fn install(&self, time: Option<i64>) -> Result<()> {
        self.step(StepType::Install, time.map_or_else(now_ms, |t| t as f64)).await
    }

    /// Dates say `time` from now on; timers go on.
    pub async fn set_fixed_time(&self, time: i64) -> Result<()> {
        self.step(StepType::SetFixedTime, time as f64).await
    }

    /// Dates go on from `time`; no timer fires for it.
    pub async fn set_system_time(&self, time: i64) -> Result<()> {
        self.step(StepType::SetSystemTime, time as f64).await
    }

    /// Lets `length` pass, firing every timer due in it as often as it is due. An error a callback throws is returned.
    pub async fn run_for(&self, length: Duration) -> Result<()> {
        self.step(StepType::RunFor, length.as_millis() as f64).await
    }

    /// Jumps ahead by `length`, as a laptop that slept: a timer due in it fires once.
    pub async fn fast_forward(&self, length: Duration) -> Result<()> {
        self.step(StepType::FastForward, length.as_millis() as f64).await
    }

    /// Jumps ahead to `time` and stops there. An error when `time` is past.
    pub async fn pause_at(&self, time: i64) -> Result<()> {
        self.step(StepType::PauseAt, time as f64).await
    }

    /// Lets time go on after `pause_at`.
    pub async fn resume(&self) -> Result<()> {
        self.step(StepType::Resume, 0.0).await
    }
}

fn now_ms() -> f64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0.0, |d| d.as_millis() as f64)
}

/// The `steps` of a call, checked.
pub(crate) fn checked(steps: Vec<ClockStep>) -> Result<Vec<ClockStep>> {
    if steps.iter().any(|s| s.kind == StepType::RunFor && s.value < 0.0) {
        return Err(Error::new(ErrorKind::Invalid, "Negative ticks are not supported"));
    }
    Ok(steps)
}
