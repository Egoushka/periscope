use std::collections::HashMap;
use std::path::Path;

pub fn parse_vmrss_bytes(status: &str) -> Option<u64> {
    let line = status.lines().find(|l| l.starts_with("VmRSS:"))?;
    let kb: u64 = line.split_whitespace().nth(1)?.parse().ok()?;
    Some(kb * 1024)
}

/// The comm field may contain spaces and parentheses, so split after the last ')'.
pub fn parse_ppid(stat: &str) -> Option<u32> {
    let rest = &stat[stat.rfind(')')? + 1..];
    rest.split_whitespace().nth(1)?.parse().ok()
}

pub fn parse_cgroup_limit(memory_max: &str) -> Option<u64> {
    memory_max.trim().parse().ok()
}

/// RSS of `root` and all its descendants under a /proc-shaped directory.
pub fn tree_rss(proc: &Path, root: u32) -> u64 {
    let mut children: HashMap<u32, Vec<u32>> = HashMap::new();
    let Ok(rd) = std::fs::read_dir(proc) else { return 0 };
    for e in rd.flatten() {
        let Some(pid) = e.file_name().to_str().and_then(|s| s.parse::<u32>().ok()) else { continue };
        if let Some(ppid) = std::fs::read_to_string(e.path().join("stat")).ok().and_then(|s| parse_ppid(&s)) {
            children.entry(ppid).or_default().push(pid);
        }
    }
    let mut total = 0;
    let mut stack = vec![root];
    while let Some(pid) = stack.pop() {
        if let Some(b) = std::fs::read_to_string(proc.join(pid.to_string()).join("status"))
            .ok()
            .and_then(|s| parse_vmrss_bytes(&s))
        {
            total += b;
        }
        stack.extend(children.get(&pid).into_iter().flatten());
    }
    total
}

pub fn cgroup_limit() -> Option<u64> {
    parse_cgroup_limit(&std::fs::read_to_string("/sys/fs/cgroup/memory.max").ok()?)
}

/// What counts against the limit: the cgroup's memory without the file cache the kernel drops first. The process tree's
/// RSS cannot say it: pages that processes share are counted once per process (Firefox: twice the real use), and the
/// tmpfs folders are left out. `None` without a limit: the cgroup may then hold more than this engine.
pub fn cgroup_used(dir: &Path) -> Option<u64> {
    parse_cgroup_limit(&std::fs::read_to_string(dir.join("memory.max")).ok()?)?;
    let current: u64 = std::fs::read_to_string(dir.join("memory.current")).ok()?.trim().parse().ok()?;
    let stat = std::fs::read_to_string(dir.join("memory.stat")).ok()?;
    let inactive: u64 = stat.lines().find_map(|l| l.strip_prefix("inactive_file "))?.trim().parse().ok()?;
    Some(current.saturating_sub(inactive))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn used_is_the_cgroup_without_droppable_cache() {
        let d = std::env::temp_dir().join(format!("engined-cgroup-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        let put = |f: &str, v: &str| std::fs::write(d.join(f), v).unwrap();
        assert_eq!(cgroup_used(&d), None);
        put("memory.max", "1000\n");
        put("memory.current", "700\n");
        put("memory.stat", "anon 400\ninactive_file 200\nactive_file 100\n");
        assert_eq!(cgroup_used(&d), Some(500));
        put("memory.max", "max\n");
        assert_eq!(cgroup_used(&d), None);
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn vmrss() {
        let s = "Name:\tchrome\nVmPeak:\t 9 kB\nVmRSS:\t  1234 kB\nThreads:\t3\n";
        assert_eq!(parse_vmrss_bytes(s), Some(1234 * 1024));
        assert_eq!(parse_vmrss_bytes("Name:\tkthreadd\n"), None);
    }

    #[test]
    fn ppid_with_awkward_comm() {
        assert_eq!(parse_ppid("42 (Web Content) (x) S 7 42 42 0 -1"), Some(7));
        assert_eq!(parse_ppid("garbage"), None);
    }

    #[test]
    fn cgroup() {
        assert_eq!(parse_cgroup_limit("536870912\n"), Some(536870912));
        assert_eq!(parse_cgroup_limit("max\n"), None);
    }

    fn fixture(dir: &Path, pid: u32, ppid: u32, kb: Option<u64>) {
        let d = dir.join(pid.to_string());
        std::fs::create_dir_all(&d).unwrap();
        std::fs::write(d.join("stat"), format!("{pid} (p {pid}) S {ppid} 1 1 0\n")).unwrap();
        let rss = kb.map(|k| format!("VmRSS:\t{k} kB\n")).unwrap_or_default();
        std::fs::write(d.join("status"), format!("Name:\tp\n{rss}")).unwrap();
    }

    #[test]
    fn tree_sums_descendants_only() {
        let t = tempfile::tempdir().unwrap();
        fixture(t.path(), 1, 0, Some(100));
        fixture(t.path(), 10, 1, Some(10));
        fixture(t.path(), 11, 10, Some(5));
        fixture(t.path(), 12, 10, None);
        fixture(t.path(), 20, 1, Some(999));
        std::fs::create_dir(t.path().join("self")).unwrap();
        assert_eq!(tree_rss(t.path(), 10), 15 * 1024);
        assert_eq!(tree_rss(t.path(), 99), 0);
    }
}
