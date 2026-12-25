//! Admission by live memory. Nothing here is a fixed count or timeout: every number comes from measurements.

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Candidate {
    pub id: String,
    pub idle_secs: u64,
    pub has_viewer: bool,
    pub same_engine: bool,
    /// Measured cost of this context when known.
    pub cost: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Decision {
    Admit,
    /// Close these sessions (in order), then admit.
    Close(Vec<String>),
    Refuse(String),
}

/// Memory that can still be used: the smaller of what the engine's limit leaves and what the host has.
/// Unknown inputs are ignored; all unknown gives `None`.
pub fn free_memory(
    limit: Option<u64>,
    engine_rss: Option<u64>,
    host_available: Option<u64>,
) -> Option<u64> {
    let by_limit = match (limit, engine_rss) {
        (Some(l), Some(r)) => Some(l.saturating_sub(r)),
        _ => None,
    };
    match (by_limit, host_available) {
        (Some(a), Some(b)) => Some(a.min(b)),
        (a, b) => a.or(b),
    }
}

/// Cost of one more context: the measured mean, else the engine's current memory spread over contexts plus the new one.
/// With no context and no measurement the memory is the browser's own and says nothing about a context: unknown, so the
/// first session opens and gives the measurement. Else a fresh engine above half its limit would refuse for ever.
pub fn estimate_cost(
    measured: Option<u64>,
    engine_rss: Option<u64>,
    contexts: usize,
) -> Option<u64> {
    measured.or_else(|| match contexts {
        0 => None,
        n => engine_rss.map(|r| r / (n as u64 + 1)),
    })
}

pub fn decide(free: Option<u64>, cost: Option<u64>, candidates: &[Candidate]) -> Decision {
    let (Some(free), Some(cost)) = (free, cost) else {
        return Decision::Admit;
    };
    if free >= cost {
        return Decision::Admit;
    }
    let mut eligible: Vec<&Candidate> = candidates
        .iter()
        .filter(|c| c.same_engine && !c.has_viewer)
        .collect();
    eligible.sort_by(|a, b| b.idle_secs.cmp(&a.idle_secs));
    let mut available = free;
    let mut close = Vec::new();
    for c in eligible {
        available = available.saturating_add(c.cost.unwrap_or(cost));
        close.push(c.id.clone());
        if available >= cost {
            return Decision::Close(close);
        }
    }
    Decision::Refuse(format!(
        "not enough memory: a new context needs about {} MB, {} MB is free, and no idle session without a viewer can be closed to make room",
        mb(cost),
        mb(free)
    ))
}

fn mb(b: u64) -> u64 {
    b / (1024 * 1024)
}

#[cfg(test)]
mod tests {
    use super::*;

    const M: u64 = 1024 * 1024;

    fn c(id: &str, idle: u64, viewer: bool, same: bool) -> Candidate {
        Candidate {
            id: id.into(),
            idle_secs: idle,
            has_viewer: viewer,
            same_engine: same,
            cost: None,
        }
    }

    #[test]
    fn admits_when_it_fits_or_unknown() {
        assert_eq!(decide(Some(300 * M), Some(200 * M), &[]), Decision::Admit);
        assert_eq!(decide(None, Some(200 * M), &[]), Decision::Admit);
        assert_eq!(decide(Some(1), None, &[]), Decision::Admit);
    }

    #[test]
    fn closes_longest_idle_without_viewer() {
        let cands = [
            c("a", 10, false, true),
            c("b", 99, false, true),
            c("v", 500, true, true),
            c("o", 700, false, false),
        ];
        assert_eq!(
            decide(Some(50 * M), Some(200 * M), &cands),
            Decision::Close(vec!["b".into()])
        );
    }

    #[test]
    fn closes_several_when_one_is_not_enough() {
        let mut a = c("a", 10, false, true);
        a.cost = Some(80 * M);
        let mut b = c("b", 20, false, true);
        b.cost = Some(80 * M);
        assert_eq!(
            decide(Some(100 * M), Some(200 * M), &[a, b]),
            Decision::Close(vec!["b".into(), "a".into()])
        );
    }

    #[test]
    fn refuses_with_reason_when_nothing_can_close() {
        let cands = [c("v", 500, true, true)];
        let Decision::Refuse(why) = decide(Some(50 * M), Some(200 * M), &cands) else {
            panic!()
        };
        assert!(why.contains("200 MB") && why.contains("50 MB"));
    }

    #[test]
    fn free_is_the_tighter_bound() {
        assert_eq!(free_memory(Some(1000), Some(400), Some(900)), Some(600));
        assert_eq!(free_memory(Some(1000), Some(400), Some(100)), Some(100));
        assert_eq!(free_memory(None, Some(400), Some(100)), Some(100));
        assert_eq!(free_memory(None, None, None), None);
    }

    #[test]
    fn cost_estimate() {
        assert_eq!(estimate_cost(Some(5), Some(100), 3), Some(5));
        assert_eq!(estimate_cost(None, Some(100), 3), Some(25));
        assert_eq!(estimate_cost(None, None, 3), None);
        assert_eq!(estimate_cost(Some(5), Some(100), 0), Some(5));
    }

    #[test]
    fn a_fresh_engine_above_half_its_limit_opens_its_first_session() {
        // Firefox on 2026-12-25: 903 MB of a 1024 MB limit, nothing open, nothing measured.
        let free = free_memory(Some(1024 * M), Some(903 * M), None);
        assert_eq!(
            decide(free, estimate_cost(None, Some(903 * M), 0), &[]),
            Decision::Admit
        );
        assert!(matches!(
            decide(free, estimate_cost(None, Some(903 * M), 1), &[]),
            Decision::Refuse(_)
        ));
    }
}
