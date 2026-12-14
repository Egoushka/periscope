use std::path::Path;

pub use periscope_engines::launch::Launch;

pub const ENGINE_PORT: u16 = 9224;

pub fn launch(engine: &str, bin: Option<&str>, scratch: &Path, egress: Option<u16>) -> Result<Launch, String> {
    periscope_engines::launch::launch(engine, bin, scratch, egress, ENGINE_PORT)
}

/// Engines that speak WebDriver BiDi allow a single session, and a client that vanishes without
/// `session.end` leaves it held until the browser restarts. CDP engines have no such limit and must
/// keep their pages and contexts when a client leaves.
pub fn restart_after_client_loss(engine: &str) -> bool {
    matches!(engine, "firefox")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_engine_binds_loopback_9224() {
        for e in ["chromium", "firefox", "moli", "lightpanda"] {
            let l = launch(e, None, Path::new("/tmp/x"), None).unwrap();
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
}
