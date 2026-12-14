use std::path::PathBuf;
use std::time::Duration;

use periscope_engines::Lookup;
use serde::{Deserialize, Serialize};

/// How long each kind of wait may take. There is no default: the caller says, so a slow machine is a decision in
/// one place and never a constant in this library.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(from = "TimeoutsWire", into = "TimeoutsWire")]
pub struct Timeouts {
    /// Starting the browser and reading its DevTools endpoint.
    pub launch: Duration,
    /// `goto` and the protocol calls under it.
    pub navigation: Duration,
    /// One action waiting for its element to be ready.
    pub action: Duration,
    /// One assertion waiting to hold.
    pub expect: Duration,
}

impl Timeouts {
    /// The longest of the four, used to bound a call that has no better bound.
    pub(crate) fn longest(&self) -> Duration {
        self.launch.max(self.navigation).max(self.action).max(self.expect)
    }
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct TimeoutsWire {
    launch_ms: u64,
    navigation_ms: u64,
    action_ms: u64,
    expect_ms: u64,
}

impl From<TimeoutsWire> for Timeouts {
    fn from(w: TimeoutsWire) -> Timeouts {
        Timeouts {
            launch: Duration::from_millis(w.launch_ms),
            navigation: Duration::from_millis(w.navigation_ms),
            action: Duration::from_millis(w.action_ms),
            expect: Duration::from_millis(w.expect_ms),
        }
    }
}

impl From<Timeouts> for TimeoutsWire {
    fn from(t: Timeouts) -> TimeoutsWire {
        TimeoutsWire {
            launch_ms: t.launch.as_millis() as u64,
            navigation_ms: t.navigation.as_millis() as u64,
            action_ms: t.action.as_millis() as u64,
            expect_ms: t.expect.as_millis() as u64,
        }
    }
}

/// What a page needs to know, shared by everything made from one browser.
#[derive(Debug, Clone)]
pub struct Config {
    pub timeouts: Timeouts,
    /// The attribute `get_by_test_id` reads.
    pub test_id_attribute: String,
}

#[derive(Debug, Clone)]
pub struct LaunchOptions {
    pub timeouts: Timeouts,
    /// `data-testid` when unset.
    pub test_id_attribute: Option<String>,
    /// A browser binary to use instead of searching.
    pub bin: Option<PathBuf>,
    /// Where to search; the environment when unset.
    pub lookup: Option<Lookup>,
    pub extra_args: Vec<String>,
    /// Where the fresh profile directory is made; the system temp directory when unset.
    pub scratch_root: Option<PathBuf>,
}

impl LaunchOptions {
    pub fn new(timeouts: Timeouts) -> LaunchOptions {
        LaunchOptions { timeouts, test_id_attribute: None, bin: None, lookup: None, extra_args: Vec::new(), scratch_root: None }
    }
}
