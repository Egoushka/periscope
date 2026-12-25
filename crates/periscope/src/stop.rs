//! Stop all agents: a latch per person. While it is closed every agent call of that person is refused and the calls
//! already running are dropped. Only the person, signed in from a browser, opens it again. It is also a file in the
//! person's data folder, so a restart does not let the agents back.

use std::collections::HashMap;
use std::io::ErrorKind;
use std::path::PathBuf;
use std::sync::Mutex;

use tokio::sync::watch;

use crate::{people, util};

pub const REFUSAL: &str = "not done: the agents are stopped. The person pressed stop, and only they can let agents back, in the web UI. Do not retry.";

const FILE: &str = "agents-stopped";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Latch {
    /// When the person stopped the agents, in Unix seconds; `None` while agents may work.
    pub since: Option<u64>,
    /// Goes up at each stop, so a call that ran across a stop and a release still sees the stop.
    pub stops: u64,
}

pub struct Stops {
    data_dir: PathBuf,
    latches: Mutex<HashMap<String, watch::Sender<Latch>>>,
}

impl Stops {
    pub fn new(data_dir: PathBuf) -> Self {
        Stops { data_dir, latches: Mutex::default() }
    }

    fn file(&self, person: &str) -> PathBuf {
        people::data_root(&self.data_dir, person).join(FILE)
    }

    fn with<T>(&self, person: &str, f: impl FnOnce(&watch::Sender<Latch>) -> T) -> T {
        let mut all = self.latches.lock().unwrap_or_else(|e| e.into_inner());
        let latch = all.entry(person.to_string()).or_insert_with(|| {
            let since = match std::fs::read_to_string(self.file(person)) {
                Ok(at) => Some(at.trim().parse().unwrap_or(0)),
                Err(e) if e.kind() == ErrorKind::NotFound => None,
                // A latch that cannot be read is closed.
                Err(_) => Some(0),
            };
            watch::channel(Latch { since, stops: 0 }).0
        });
        f(latch)
    }

    pub fn watch(&self, person: &str) -> watch::Receiver<Latch> {
        self.with(person, |l| l.subscribe())
    }

    pub fn since(&self, person: &str) -> Option<u64> {
        self.with(person, |l| l.borrow().since)
    }

    /// Closes the latch at once. The error is only about remembering it across a restart.
    pub fn stop(&self, person: &str) -> std::io::Result<u64> {
        let now = util::unix_now();
        let since = self.with(person, |l| {
            l.send_modify(|l| {
                l.since.get_or_insert(now);
                l.stops += 1;
            });
            l.borrow().since.unwrap_or(now)
        });
        util::create_private_dir(&people::data_root(&self.data_dir, person))?;
        util::write_private(&self.file(person), since.to_string().as_bytes())?;
        Ok(since)
    }

    /// Lets agents work again; stays closed when the file cannot be removed.
    pub fn release(&self, person: &str) -> std::io::Result<()> {
        match std::fs::remove_file(self.file(person)) {
            Err(e) if e.kind() != ErrorKind::NotFound => return Err(e),
            _ => {}
        }
        self.with(person, |l| l.send_modify(|l| l.since = None));
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_stop_outlives_a_restart_and_is_one_persons_alone() {
        let dir = tempfile::tempdir().unwrap();
        let at = Stops::new(dir.path().into()).stop("ann").unwrap();
        let again = Stops::new(dir.path().into());
        assert_eq!(again.since("ann"), Some(at));
        assert_eq!(again.since("bob"), None);
        assert_eq!(again.since(people::BUILT_IN), None);
        again.release("ann").unwrap();
        assert_eq!(Stops::new(dir.path().into()).since("ann"), None);
    }

    #[test]
    fn a_latch_that_cannot_be_read_is_closed() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join(FILE)).unwrap();
        let stops = Stops::new(dir.path().into());
        assert!(stops.since(people::BUILT_IN).is_some());
        assert!(stops.release(people::BUILT_IN).is_err());
        assert!(stops.since(people::BUILT_IN).is_some());
    }

    #[test]
    fn a_watcher_sees_a_stop_that_was_released_before_it_looked() {
        let dir = tempfile::tempdir().unwrap();
        let stops = Stops::new(dir.path().into());
        let seen = stops.watch("ann");
        stops.stop("ann").unwrap();
        stops.release("ann").unwrap();
        assert_eq!(*seen.borrow(), Latch { since: None, stops: 1 });
    }
}
