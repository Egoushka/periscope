//! Per-session action trail. Typed text is never recorded, only its length.
use std::io::Write;
use std::path::PathBuf;

use serde::Serialize;

use crate::handoff::scrub_urls;
use crate::util::iso_now;

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct Entry {
    pub at: String,
    pub actor: String,
    pub tool: String,
    pub summary: String,
    pub outcome: String,
}

#[derive(Debug, Default)]
pub struct AuditLog {
    entries: Vec<Entry>,
    file: Option<PathBuf>,
}

impl AuditLog {
    pub fn in_memory() -> Self {
        Self::default()
    }

    /// Entries are also appended as JSON lines to `<root>/audit/<session>.jsonl`; `root` is the person's data root.
    pub fn persisted(root: &std::path::Path, session: &str) -> Self {
        let safe: String = session
            .chars()
            .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'))
            .collect();
        AuditLog {
            entries: Vec::new(),
            file: Some(root.join("audit").join(format!("{safe}.jsonl"))),
        }
    }

    pub fn record(
        &mut self,
        actor: &str,
        tool: &str,
        summary: impl Into<String>,
        outcome: impl Into<String>,
    ) {
        // Every free-text field passes the URL scrub here, so no call site can log a query string.
        let e = Entry {
            at: iso_now(),
            actor: actor.into(),
            tool: tool.into(),
            summary: scrub_urls(&summary.into()),
            outcome: scrub_urls(&outcome.into()),
        };
        if let Some(path) = &self.file {
            // The trail is best effort: a full disk must not break the session.
            if let Some(dir) = path.parent() {
                let _ = crate::util::create_private_dir(dir);
            }
            if let Ok(mut f) = crate::util::open_private_append(path) {
                if let Ok(line) = serde_json::to_string(&e) {
                    let _ = writeln!(f, "{line}");
                }
            }
        }
        self.entries.push(e);
    }

    pub fn entries(&self) -> &[Entry] {
        &self.entries
    }
}

pub fn summarize_type(reference: &str, text: &str) -> String {
    format!("typed {} characters into {reference}", text.chars().count())
}

pub fn summarize_fill(fields: usize) -> String {
    format!("filled {fields} fields")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn type_summary_hides_text() {
        let s = summarize_type("e3", "hunter2");
        assert!(!s.contains("hunter2"));
        assert!(s.contains('7'));
    }

    #[test]
    fn records_and_persists() {
        let dir = tempfile::tempdir().unwrap();
        let mut log = AuditLog::persisted(dir.path(), "s1");
        log.record("claude", "navigate", "https://a.test/", "ok");
        log.record("human", "click", "e1", "ok");
        assert_eq!(log.entries().len(), 2);
        let text = std::fs::read_to_string(dir.path().join("audit/s1.jsonl")).unwrap();
        assert_eq!(text.lines().count(), 2);
        assert!(text.contains("\"tool\":\"navigate\""));
    }

    #[test]
    fn query_string_tokens_never_reach_the_log() {
        let dir = tempfile::tempdir().unwrap();
        let mut log = AuditLog::persisted(dir.path(), "s2");
        log.record(
            "a",
            "navigate",
            "https://a.test/cb?token=abc#frag=abc",
            "ok",
        );
        log.record(
            "a",
            "session_open",
            "purpose=check http://b.test/x?k=abc now",
            "failed: goto https://c.test:8080/p?token=abc: timeout",
        );
        let disk = std::fs::read_to_string(dir.path().join("audit/s2.jsonl")).unwrap();
        let mem = format!("{:?}", log.entries());
        for t in [disk, mem] {
            assert!(!t.contains("abc"), "{t}");
            assert!(
                t.contains("https://a.test/cb")
                    && t.contains("https://c.test:8080/p")
                    && t.contains("now")
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn audit_file_and_dir_are_private() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let mut log = AuditLog::persisted(dir.path(), "s3");
        log.record("a", "t", "s", "o");
        let mode = |p: &std::path::Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&dir.path().join("audit/s3.jsonl")), 0o600);
        assert_eq!(mode(&dir.path().join("audit")), 0o700);
    }

    #[test]
    fn session_id_cannot_escape_dir() {
        let dir = tempfile::tempdir().unwrap();
        let mut log = AuditLog::persisted(dir.path(), "../x");
        log.record("a", "t", "s", "o");
        assert!(dir.path().join("audit/x.jsonl").exists());
    }
}
