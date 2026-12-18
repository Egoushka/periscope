//! When a session moves from a light engine to a full one. Pure decisions; the move itself is the hub's job.
use periscope_driver::Snapshot;

use crate::capacity::Decision;
use crate::registry::{Engine, Tier};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Signals {
    pub snapshot_empty: bool,
    /// Uncaught page exceptions since the last navigation.
    pub js_exceptions: u32,
    /// An action still failed with element-not-found after one retry on a fresh snapshot.
    pub element_missing_after_retry: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Trigger {
    Break,
    TakeOver,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Plan {
    Stay,
    Escalate {
        target: Engine,
        close: Vec<String>,
    },
    /// Cannot escalate; the text is told to whoever asked.
    Fail(String),
}

/// A snapshot with no nodes or with nothing a person could read or act on.
pub fn snapshot_looks_empty(s: &Snapshot) -> bool {
    s.nodes.is_empty()
        || s.nodes
            .iter()
            .all(|n| n.reference.is_none() && n.name.trim().is_empty())
}

pub fn detect_break(s: &Signals) -> Option<&'static str> {
    if s.snapshot_empty {
        Some("the page rendered empty")
    } else if s.js_exceptions > 0 {
        Some("the page threw JavaScript errors")
    } else if s.element_missing_after_retry {
        Some("an element was not found after a retry")
    } else {
        None
    }
}

/// `options` are the full engines in preference order with the capacity verdict for one more context on each.
pub fn decide(
    engine: Engine,
    pinned: bool,
    trigger: Trigger,
    break_reason: Option<&str>,
    options: &[(Engine, Decision)],
) -> Plan {
    let wanted = match trigger {
        Trigger::Break => break_reason.is_some() && engine.tier() != Tier::Full,
        Trigger::TakeOver => !engine.can_host_input(),
    };
    if !wanted {
        return Plan::Stay;
    }
    let why = match trigger {
        Trigger::Break => break_reason.unwrap_or("the page is broken").to_string(),
        Trigger::TakeOver => format!("{} cannot show a page to a person", engine.name()),
    };
    if pinned {
        return Plan::Fail(format!(
            "{why}, and this session is pinned to {}, which never escalates. Open a session with engine=auto or a full engine.",
            engine.name()
        ));
    }
    let mut first_refusal = None;
    for (target, d) in options {
        match d {
            Decision::Admit => {
                return Plan::Escalate {
                    target: *target,
                    close: vec![],
                };
            }
            Decision::Close(ids) => {
                return Plan::Escalate {
                    target: *target,
                    close: ids.clone(),
                };
            }
            Decision::Refuse(r) => {
                first_refusal.get_or_insert_with(|| r.clone());
            }
        }
    }
    match first_refusal {
        Some(r) => Plan::Fail(format!("{why}, but it cannot move to a full engine: {r}")),
        None => Plan::Fail(format!(
            "{why}, but no full engine (chromium, firefox) is available"
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use periscope_driver::Node;

    fn admit() -> Vec<(Engine, Decision)> {
        vec![
            (Engine::Chromium, Decision::Admit),
            (Engine::Firefox, Decision::Admit),
        ]
    }

    #[test]
    fn break_signals() {
        assert!(detect_break(&Signals::default()).is_none());
        assert!(
            detect_break(&Signals {
                snapshot_empty: true,
                ..Default::default()
            })
            .is_some()
        );
        assert!(
            detect_break(&Signals {
                js_exceptions: 2,
                ..Default::default()
            })
            .is_some()
        );
        assert!(
            detect_break(&Signals {
                element_missing_after_retry: true,
                ..Default::default()
            })
            .is_some()
        );
    }

    #[test]
    fn empty_snapshot() {
        let mut s = Snapshot::default();
        assert!(snapshot_looks_empty(&s));
        s.nodes.push(Node {
            role: "generic".into(),
            ..Default::default()
        });
        assert!(snapshot_looks_empty(&s));
        s.nodes.push(Node {
            reference: Some("e1".into()),
            ..Default::default()
        });
        assert!(!snapshot_looks_empty(&s));
    }

    #[test]
    fn auto_light_break_escalates_to_first_full() {
        let p = decide(Engine::Moli, false, Trigger::Break, Some("empty"), &admit());
        assert_eq!(
            p,
            Plan::Escalate {
                target: Engine::Chromium,
                close: vec![]
            }
        );
        let p = decide(
            Engine::Fetch,
            false,
            Trigger::Break,
            Some("empty"),
            &admit(),
        );
        assert!(matches!(p, Plan::Escalate { .. }));
    }

    #[test]
    fn pinned_never_escalates() {
        for t in [Trigger::Break, Trigger::TakeOver] {
            let p = decide(Engine::Lightpanda, true, t, Some("empty"), &admit());
            let Plan::Fail(r) = p else { panic!("{t:?}") };
            assert!(r.contains("pinned"));
        }
    }

    #[test]
    fn healthy_or_full_stays() {
        assert_eq!(
            decide(Engine::Moli, false, Trigger::Break, None, &admit()),
            Plan::Stay
        );
        assert_eq!(
            decide(Engine::Chromium, false, Trigger::Break, Some("x"), &admit()),
            Plan::Stay
        );
        assert_eq!(
            decide(Engine::Moli, false, Trigger::TakeOver, None, &admit()),
            Plan::Stay
        );
        assert_eq!(
            decide(Engine::Chromium, true, Trigger::TakeOver, None, &admit()),
            Plan::Stay
        );
    }

    #[test]
    fn takeover_without_input_escalates() {
        for e in [Engine::Fetch, Engine::Lightpanda] {
            assert!(matches!(
                decide(e, false, Trigger::TakeOver, None, &admit()),
                Plan::Escalate {
                    target: Engine::Chromium,
                    ..
                }
            ));
        }
    }

    #[test]
    fn capacity_shapes_the_plan() {
        let opts = vec![
            (Engine::Chromium, Decision::Refuse("full".into())),
            (Engine::Firefox, Decision::Close(vec!["s9".into()])),
        ];
        assert_eq!(
            decide(Engine::Moli, false, Trigger::Break, Some("x"), &opts),
            Plan::Escalate {
                target: Engine::Firefox,
                close: vec!["s9".into()]
            }
        );
        let opts = vec![(Engine::Chromium, Decision::Refuse("no memory".into()))];
        let Plan::Fail(r) = decide(Engine::Moli, false, Trigger::Break, Some("x"), &opts) else {
            panic!()
        };
        assert!(r.contains("no memory"));
        let Plan::Fail(r) = decide(Engine::Moli, false, Trigger::Break, Some("x"), &[]) else {
            panic!()
        };
        assert!(r.contains("no full engine"));
    }
}
