//! Bounded default worker sizing: use half the cores, capped so one suite cannot take the box, and
//! never more workers than the available memory can reasonably hold.

/// Leave room for Chromium, Node and test fixtures per worker.
pub const WORKER_MEMORY_BUDGET_BYTES: u64 = 2 * 1024 * 1024 * 1024;
/// Matches Playwright-style half-box scaling but stops a large host from opening too many browsers.
pub const MAX_DEFAULT_WORKERS: usize = 12;

fn proc_mem_available_bytes() -> Option<u64> {
    let text = std::fs::read_to_string("/proc/meminfo").ok()?;
    for line in text.lines() {
        if let Some(rest) = line.strip_prefix("MemAvailable:") {
            let kb = rest.split_whitespace().next()?.parse::<u64>().ok()?;
            return Some(kb.saturating_mul(1024));
        }
    }
    None
}

fn cgroup_v2_available_bytes() -> Option<u64> {
    let max = std::fs::read_to_string("/sys/fs/cgroup/memory.max").ok()?;
    let max = max.trim();
    if max == "max" {
        return None;
    }
    let limit = max.parse::<u64>().ok()?;
    let current = std::fs::read_to_string("/sys/fs/cgroup/memory.current").ok()?;
    let current = current.trim().parse::<u64>().ok()?;
    Some(limit.saturating_sub(current))
}

fn cgroup_v1_available_bytes() -> Option<u64> {
    let limit = std::fs::read_to_string("/sys/fs/cgroup/memory/memory.limit_in_bytes").ok()?;
    let limit = limit.trim().parse::<u64>().ok()?;
    // A huge limit means "unlimited" on older kernels.
    if limit >= (1u64 << 60) {
        return None;
    }
    let usage = std::fs::read_to_string("/sys/fs/cgroup/memory/memory.usage_in_bytes").ok()?;
    let usage = usage.trim().parse::<u64>().ok()?;
    Some(limit.saturating_sub(usage))
}

/// Best estimate of free memory on this machine, including container cgroup limits.
pub fn available_memory_bytes() -> Option<u64> {
    [
        proc_mem_available_bytes(),
        cgroup_v2_available_bytes(),
        cgroup_v1_available_bytes(),
    ]
    .into_iter()
    .flatten()
    .min()
}

/// Default worker count when the caller did not ask for one.
pub fn default_worker_count(cores: usize, available_bytes: Option<u64>) -> usize {
    let by_cpu = (cores / 2).clamp(1, MAX_DEFAULT_WORKERS);
    match available_bytes {
        Some(bytes) => by_cpu.min(((bytes / WORKER_MEMORY_BUDGET_BYTES) as usize).max(1)),
        None => by_cpu,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_workers_respect_cpu_half_cap_and_memory_budget() {
        let gib = 1024 * 1024 * 1024;
        assert_eq!(default_worker_count(1, None), 1);
        assert_eq!(default_worker_count(8, None), 4);
        assert_eq!(default_worker_count(32, None), MAX_DEFAULT_WORKERS);
        assert_eq!(default_worker_count(8, Some(6 * gib)), 3);
        assert_eq!(default_worker_count(32, Some(4 * gib)), 2);
        assert_eq!(default_worker_count(32, Some(128 * 1024 * 1024)), 1);
    }
}
