use std::path::Path;

pub const ENGINE_PORT: u16 = 9224;

#[derive(Debug, PartialEq, Eq)]
pub struct Launch {
    pub program: String,
    pub args: Vec<String>,
    /// Directory that must be empty and exist before launch.
    pub profile_dir: Option<String>,
}

/// Engines that speak WebDriver BiDi allow a single session, and a client that vanishes without
/// `session.end` leaves it held until the browser restarts. CDP engines have no such limit and must
/// keep their pages and contexts when a client leaves.
pub fn restart_after_client_loss(engine: &str) -> bool {
    matches!(engine, "firefox")
}

pub fn launch(engine: &str, bin: Option<&str>, scratch: &Path) -> Result<Launch, String> {
    let port = ENGINE_PORT.to_string();
    let profile = |name: &str| scratch.join(name).to_string_lossy().into_owned();
    Ok(match engine {
        "chromium" => {
            let dir = profile("chromium-profile");
            Launch {
                program: bin.unwrap_or("headless_shell").into(),
                args: vec![
                    format!("--remote-debugging-port={port}"),
                    "--remote-debugging-address=127.0.0.1".into(),
                    "--remote-allow-origins=*".into(),
                    "--no-sandbox".into(),
                    "--disable-gpu".into(),
                    "--disable-dev-shm-usage".into(),
                    format!("--user-data-dir={dir}"),
                    "about:blank".into(),
                ],
                profile_dir: Some(dir),
            }
        }
        "firefox" => {
            let dir = profile("firefox-profile");
            Launch {
                program: bin.unwrap_or("firefox").into(),
                args: vec![
                    "--headless".into(),
                    "--no-remote".into(),
                    "--profile".into(),
                    dir.clone(),
                    "--remote-debugging-port".into(),
                    port,
                    "--remote-allow-hosts".into(),
                    "localhost,127.0.0.1".into(),
                    "--remote-allow-origins".into(),
                    "*".into(),
                ],
                profile_dir: Some(dir),
            }
        }
        "moli" => Launch {
            program: bin.unwrap_or("moli").into(),
            args: ["serve", "--layout", "--host", "127.0.0.1", "--port"]
                .map(String::from)
                .into_iter()
                .chain([port])
                .collect(),
            profile_dir: None,
        },
        "lightpanda" => Launch {
            program: bin.unwrap_or("lightpanda").into(),
            args: ["serve", "--host", "127.0.0.1", "--port"]
                .map(String::from)
                .into_iter()
                .chain([port])
                .collect(),
            profile_dir: None,
        },
        other => return Err(format!("unknown ENGINE {other:?} (chromium|firefox|moli|lightpanda)")),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_engine_binds_loopback_9224() {
        for e in ["chromium", "firefox", "moli", "lightpanda"] {
            let l = launch(e, None, Path::new("/tmp/x")).unwrap();
            assert!(l.args.iter().any(|a| a.contains("9224")), "{e}");
        }
    }

    #[test]
    fn only_the_bidi_engine_restarts_after_client_loss() {
        assert!(restart_after_client_loss("firefox"));
        for e in ["chromium", "moli", "lightpanda", ""] {
            assert!(!restart_after_client_loss(e), "{e}");
        }
    }

    #[test]
    fn bin_override_and_profile() {
        let l = launch("chromium", Some("/opt/hs"), Path::new("/s")).unwrap();
        assert_eq!(l.program, "/opt/hs");
        assert_eq!(l.profile_dir.as_deref(), Some("/s/chromium-profile"));
        assert!(l.args.contains(&"--user-data-dir=/s/chromium-profile".to_string()));
        assert!(launch("lightpanda", None, Path::new("/s")).unwrap().args.starts_with(&["serve".into()]));
        assert!(launch("netscape", None, Path::new("/s")).is_err());
    }
}
