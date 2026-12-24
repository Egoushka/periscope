//! Bounded default worker sizing: use half the cores, capped so one suite cannot take the box, and
//! never more workers than the available memory can reasonably hold.

/// Room per worker for Chromium, Node and test fixtures: about four times what one was measured to hold (220-255 MB,
/// docs/measurements/2026-12-24-runner-speed.md).
pub const WORKER_MEMORY_BUDGET_BYTES: u64 = 1024 * 1024 * 1024;
/// Matches Playwright-style half-box scaling but stops a large host from opening too many browsers.
pub const MAX_DEFAULT_WORKERS: usize = 12;
/// Load per core from which the box is taken to be overcommitted and a suite starts half the workers. At 2.5 per core
/// 12 workers still finished before 6 (same measurements), so the limit is above that.
pub const OVERLOAD_PER_CORE: f64 = 3.0;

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

/// File cache the kernel gives back when memory is needed. `memory.current` counts it as used, so on a box that has
/// read many files a group looks full while it is not. Of the recently used pages only half count, as in MemAvailable.
fn reclaimable_bytes(memory_stat: &str) -> u64 {
    let field = |name: &str| {
        memory_stat
            .lines()
            .find_map(|l| l.strip_prefix(name)?.strip_prefix(' ')?.trim().parse::<u64>().ok())
            .unwrap_or(0)
    };
    field("inactive_file") + field("active_file") / 2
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
    let stat = std::fs::read_to_string("/sys/fs/cgroup/memory.stat").unwrap_or_default();
    Some(limit.saturating_sub(current.saturating_sub(reclaimable_bytes(&stat))))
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

/// The one-minute load average, where the system reports one.
pub fn load_average() -> Option<f64> {
    std::fs::read_to_string("/proc/loadavg").ok()?.split_whitespace().next()?.parse().ok()
}

/// Default worker count when the caller did not ask for one: half the cores up to the cap, half of that on an
/// overloaded box, and never more than the free memory holds.
pub fn default_worker_count(cores: usize, available_bytes: Option<u64>, load: Option<f64>) -> usize {
    let by_cpu = (cores / 2).clamp(1, MAX_DEFAULT_WORKERS);
    let overloaded = load.is_some_and(|l| l >= cores as f64 * OVERLOAD_PER_CORE);
    let by_load = if overloaded { (by_cpu / 2).max(1) } else { by_cpu };
    match available_bytes {
        Some(bytes) => by_load.min(((bytes / WORKER_MEMORY_BUDGET_BYTES) as usize).max(1)),
        None => by_load,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_workers_respect_cpu_half_cap_and_memory_budget() {
        let gib = 1024 * 1024 * 1024;
        assert_eq!(default_worker_count(1, None, None), 1);
        assert_eq!(default_worker_count(8, None, None), 4);
        assert_eq!(default_worker_count(32, None, None), MAX_DEFAULT_WORKERS);
        assert_eq!(default_worker_count(8, Some(3 * gib), None), 3);
        assert_eq!(default_worker_count(32, Some(2 * gib), None), 2);
        assert_eq!(default_worker_count(32, Some(128 * 1024 * 1024), None), 1);
    }

    #[test]
    fn an_overloaded_box_gets_half_the_workers() {
        assert_eq!(default_worker_count(24, None, Some(60.0)), 12);
        assert_eq!(default_worker_count(24, None, Some(72.0)), 6);
        assert_eq!(default_worker_count(2, None, Some(50.0)), 1);
    }

    /// Numbers from the devbox: 18 of 28 GiB "used", 14 of them file cache.
    #[test]
    fn file_cache_is_free_memory() {
        let stat = "anon 2387865600\nfile 14745489408\ninactive_file 11385970688\nactive_file 3128909824\nworkingset_refault_file 5\n";
        assert_eq!(reclaimable_bytes(stat), 11385970688 + 3128909824 / 2);
        assert_eq!(reclaimable_bytes(""), 0);
    }
}
