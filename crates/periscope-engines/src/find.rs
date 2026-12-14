//! Where a Chromium lives on this machine: an explicit override, the Playwright cache, then PATH.

use std::ffi::OsStr;
use std::fmt;
use std::path::{Path, PathBuf};

/// The places searched, separate from the environment so each can be tested.
#[derive(Debug, Clone, Default)]
pub struct Lookup {
    /// `CHROMIUM_BIN`. When set it is the only candidate: a wrong path is an error, never a silent fallback.
    pub override_bin: Option<PathBuf>,
    /// Directories that hold `chromium_headless_shell-<rev>` and `chromium-<rev>`.
    pub cache_roots: Vec<PathBuf>,
    /// Directories of `PATH`.
    pub path: Vec<PathBuf>,
}

impl Lookup {
    pub fn from_env() -> Lookup {
        let var = |k: &str| std::env::var_os(k).filter(|v| !v.is_empty());
        let mut cache_roots = Vec::new();
        // "0" means "inside node_modules" to Playwright; there is no fixed place to look then.
        if let Some(p) = var("PLAYWRIGHT_BROWSERS_PATH").filter(|p| p != "0") {
            cache_roots.push(PathBuf::from(p));
        }
        if let Some(home) = var("HOME").map(PathBuf::from) {
            cache_roots.push(home.join(".cache/ms-playwright"));
            cache_roots.push(home.join("Library/Caches/ms-playwright"));
        }
        Lookup {
            override_bin: var("CHROMIUM_BIN").map(PathBuf::from),
            cache_roots,
            path: var("PATH").map(|p| std::env::split_paths(&p).collect()).unwrap_or_default(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NotFound {
    pub searched: Vec<String>,
}

impl fmt::Display for NotFound {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "no Chromium found (looked in: {}). Set CHROMIUM_BIN to a chrome or headless_shell binary, or install one with `npx playwright install chromium`.",
            self.searched.join("; ")
        )
    }
}

impl std::error::Error for NotFound {}

const SHELL_PATHS: &[&str] = &[
    "chrome-headless-shell-linux64/chrome-headless-shell",
    "chrome-headless-shell-linux/chrome-headless-shell",
    "chrome-linux/headless_shell",
    "chrome-headless-shell-mac-arm64/chrome-headless-shell",
    "chrome-headless-shell-mac-x64/chrome-headless-shell",
];
const FULL_PATHS: &[&str] = &[
    "chrome-linux64/chrome",
    "chrome-linux/chrome",
    "chrome-mac-arm64/Google Chrome for Testing.app/Contents/MacOS/Google Chrome for Testing",
    "chrome-mac-x64/Google Chrome for Testing.app/Contents/MacOS/Google Chrome for Testing",
    "chrome-mac/Chromium.app/Contents/MacOS/Chromium",
];
const PATH_NAMES: &[&str] = &["chrome-headless-shell", "headless_shell", "chromium", "chromium-browser", "google-chrome-stable", "google-chrome", "chrome"];

pub fn find_chromium(l: &Lookup) -> Result<PathBuf, NotFound> {
    if let Some(p) = &l.override_bin {
        return if is_executable(p) {
            Ok(p.clone())
        } else {
            Err(NotFound { searched: vec![format!("CHROMIUM_BIN={} (not an executable file)", p.display())] })
        };
    }
    let mut searched = Vec::new();
    // The lighter headless shell first, then the full browser, newest revision of each.
    for (prefix, paths) in [("chromium_headless_shell-", SHELL_PATHS), ("chromium-", FULL_PATHS)] {
        for root in &l.cache_roots {
            searched.push(format!("{}/{prefix}*", root.display()));
            for dir in revisions(root, prefix) {
                if let Some(bin) = paths.iter().map(|p| dir.join(p)).find(|p| is_executable(p)) {
                    return Ok(bin);
                }
            }
        }
    }
    for dir in &l.path {
        for name in PATH_NAMES {
            let p = dir.join(name);
            if is_executable(&p) {
                return Ok(p);
            }
        }
    }
    searched.push(format!("PATH ({})", PATH_NAMES.join(", ")));
    Err(NotFound { searched })
}

/// `<root>/<prefix><rev>` directories, highest numeric revision first.
fn revisions(root: &Path, prefix: &str) -> Vec<PathBuf> {
    let Ok(rd) = std::fs::read_dir(root) else { return Vec::new() };
    let mut v: Vec<(u64, PathBuf)> = rd
        .flatten()
        .filter_map(|e| {
            let name = e.file_name();
            let rev = name.to_str()?.strip_prefix(prefix)?.parse::<u64>().ok()?;
            Some((rev, e.path()))
        })
        .collect();
    v.sort_by_key(|entry| std::cmp::Reverse(entry.0));
    v.into_iter().map(|(_, p)| p).collect()
}

fn is_executable(p: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(p).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
}

/// A headless shell takes no `--headless` switch; the full browser does.
pub fn is_headless_shell(bin: &Path) -> bool {
    matches!(bin.file_name().and_then(OsStr::to_str), Some("headless_shell" | "chrome-headless-shell"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    fn exe(p: &Path) {
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, "#!/bin/sh\n").unwrap();
        std::fs::set_permissions(p, std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    fn lookup(cache: &Path, path: &Path) -> Lookup {
        Lookup { override_bin: None, cache_roots: vec![cache.to_path_buf()], path: vec![path.to_path_buf()] }
    }

    #[test]
    fn the_override_wins_over_the_cache_and_path() {
        let t = tempfile::tempdir().unwrap();
        let (cache, bin) = (t.path().join("cache"), t.path().join("bin"));
        exe(&cache.join("chromium_headless_shell-9/chrome-headless-shell-linux64/chrome-headless-shell"));
        exe(&bin.join("chromium"));
        exe(&t.path().join("mine"));
        let l = Lookup { override_bin: Some(t.path().join("mine")), ..lookup(&cache, &bin) };
        assert_eq!(find_chromium(&l).unwrap(), t.path().join("mine"));
    }

    #[test]
    fn an_override_that_is_not_executable_is_an_error_not_a_fallback() {
        let t = tempfile::tempdir().unwrap();
        let bin = t.path().join("bin");
        exe(&bin.join("chromium"));
        let l = Lookup { override_bin: Some(t.path().join("missing")), ..lookup(t.path(), &bin) };
        let e = find_chromium(&l).unwrap_err();
        assert!(e.to_string().contains("CHROMIUM_BIN=") && e.to_string().contains("missing"), "{e}");
        let plain = t.path().join("plain");
        std::fs::write(&plain, "x").unwrap();
        assert!(find_chromium(&Lookup { override_bin: Some(plain), ..Lookup::default() }).is_err());
    }

    #[test]
    fn the_playwright_cache_gives_the_newest_headless_shell_before_a_full_chromium() {
        let t = tempfile::tempdir().unwrap();
        let cache = t.path().join("ms-playwright");
        for rev in [1254, 1255, 999] {
            exe(&cache.join(format!("chromium_headless_shell-{rev}/chrome-headless-shell-linux64/chrome-headless-shell")));
        }
        exe(&cache.join("chromium-1300/chrome-linux64/chrome"));
        let got = find_chromium(&lookup(&cache, &t.path().join("nobin"))).unwrap();
        assert_eq!(got, cache.join("chromium_headless_shell-1255/chrome-headless-shell-linux64/chrome-headless-shell"));
        assert!(is_headless_shell(&got));
    }

    #[test]
    fn a_full_chromium_in_the_cache_is_used_when_there_is_no_headless_shell() {
        let t = tempfile::tempdir().unwrap();
        let cache = t.path().join("ms-playwright");
        exe(&cache.join("chromium-1254/chrome-linux64/chrome"));
        exe(&cache.join("chromium-1255/chrome-linux/chrome"));
        std::fs::create_dir_all(cache.join("ffmpeg-1013")).unwrap();
        let got = find_chromium(&lookup(&cache, &t.path().join("nobin"))).unwrap();
        assert_eq!(got, cache.join("chromium-1255/chrome-linux/chrome"));
        assert!(!is_headless_shell(&got));
    }

    #[test]
    fn a_cache_entry_without_the_binary_is_skipped() {
        let t = tempfile::tempdir().unwrap();
        let cache = t.path().join("ms-playwright");
        std::fs::create_dir_all(cache.join("chromium_headless_shell-2000/chrome-headless-shell-linux64")).unwrap();
        exe(&cache.join("chromium_headless_shell-1000/chrome-headless-shell-linux64/chrome-headless-shell"));
        let got = find_chromium(&lookup(&cache, &t.path().join("nobin"))).unwrap();
        assert!(got.starts_with(cache.join("chromium_headless_shell-1000")));
    }

    #[test]
    fn path_is_searched_last_and_only_for_executables() {
        let t = tempfile::tempdir().unwrap();
        let bin = t.path().join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        std::fs::write(bin.join("chromium"), "not executable").unwrap();
        assert!(find_chromium(&lookup(&t.path().join("nocache"), &bin)).is_err());
        exe(&bin.join("google-chrome"));
        assert_eq!(find_chromium(&lookup(&t.path().join("nocache"), &bin)).unwrap(), bin.join("google-chrome"));
    }

    #[test]
    fn nothing_found_says_where_it_looked_and_what_to_do() {
        let t = tempfile::tempdir().unwrap();
        let e = find_chromium(&lookup(t.path(), t.path())).unwrap_err();
        let m = e.to_string();
        for want in ["no Chromium found", "chromium_headless_shell-*", "chromium-*", "PATH", "CHROMIUM_BIN", "playwright install"] {
            assert!(m.contains(want), "{want}: {m}");
        }
    }

    #[test]
    fn the_environment_names_the_cache_and_path_it_searches() {
        let l = Lookup::from_env();
        if let Some(h) = std::env::var_os("HOME") {
            assert!(l.cache_roots.contains(&PathBuf::from(h).join(".cache/ms-playwright")));
        }
        assert_eq!(l.path.len(), std::env::var_os("PATH").map(|p| std::env::split_paths(&p).count()).unwrap_or(0));
    }
}
