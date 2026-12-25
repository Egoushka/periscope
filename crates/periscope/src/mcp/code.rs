//! `run_code`: the person is asked once about the script, then every call it makes goes through `call_tool`, so it
//! meets the stop latch, the session's policy, the questions and the audit exactly as a call of the agent's own does.

use rmcp::model::{CallToolRequestParams, CallToolResponse, ContentBlock};
use rmcp::service::RequestContext;
use rmcp::{RoleServer, ServerHandler};

use super::ask::{origin, refusal, visible_code};
use super::{Caller, Mcp, Out, RunCodeP, mgr, text};
use crate::approvals::{Ask, Class, Kind};
use crate::fetch::wrap_untrusted;
use crate::safety::redact_url;
use crate::script::{self, Args};

/// derive: about one large page snapshot; a script is meant to send back what it found, not what it read.
const MAX_RESULT: usize = 64 * 1024;

impl Mcp {
    pub(super) async fn run_code(&self, c: &Caller, p: RunCodeP, context: RequestContext<RoleServer>) -> Out {
        if p.code.len() > script::MAX_CODE {
            return Err(format!("not done: a script is at most {} bytes, so the person can read it", script::MAX_CODE));
        }
        let (page, _) = self.acting_page(c, &p.session).await.map_err(mgr)?;
        // Taken before the person is asked: a yes to a script that then could not run would be a question wasted.
        let Some(_slot) = self.m.script_slots().take(&c.person) else {
            return Err("not done: too many scripts are running. Try again shortly.".into());
        };
        let url = page.url().await.unwrap_or_default();
        let ask = Ask {
            class: Class::Script,
            site: origin(&url),
            why: "run a script; \"until stopped\" also covers later scripts, which are not shown".into(),
            page: redact_url(&url),
            action: visible_code(&p.code),
            kind: Kind::Script,
            targets: Vec::new(),
            files: Vec::new(),
        };
        if self.consent(c, &p.session, ask, "run_code", None).await.map_err(refusal)? {
            self.acting_page(c, &p.session).await.map_err(mgr)?;
        }
        let session = p.session.as_str();
        let outcome = script::run(p.code, script::WHOLE_RUN, |tool, mut args: Args| {
            // A script works in the session it was allowed in, whatever it names.
            args.insert("session".into(), session.into());
            let request = CallToolRequestParams::new(tool).with_arguments(args);
            let context = context.clone();
            async move { answered(self.call_tool(request, context).await) }
        })
        .await;

        let calls: Vec<String> = outcome
            .calls
            .iter()
            .map(|(tool, ok)| format!("{tool} {}", if *ok { "ok" } else { "failed" }))
            .collect();
        let calls = if calls.is_empty() { "none".into() } else { calls.join(", ") };
        let how = if outcome.result.is_ok() { "finished" } else { "did not finish" };
        let _ = self
            .m
            .record(session, &c.actor, "run_code", &format!("{} calls", outcome.calls.len()), how)
            .await;
        // What a script returns, and why it stopped, may quote the page.
        match outcome.result {
            Ok(value) if value.is_empty() => Ok(text(format!("the script finished. calls: {calls}"))),
            Ok(value) => Ok(text(format!("the script finished. calls: {calls}\n{}", wrap_untrusted(&cut(value))))),
            Err(why) => Err(format!("the script stopped. calls: {calls}\n{}", wrap_untrusted(&cut(why)))),
        }
    }
}

fn cut(mut s: String) -> String {
    if s.len() > MAX_RESULT {
        let at = (0..=MAX_RESULT).rev().find(|i| s.is_char_boundary(*i)).unwrap_or(0);
        s.truncate(at);
        s.push_str("\n[cut: return less]");
    }
    s
}

/// A tool's answer as the script sees it: its text, as an error when the tool refused.
fn answered(response: Result<CallToolResponse, rmcp::ErrorData>) -> Result<String, String> {
    let result = match response {
        Ok(CallToolResponse::Complete(result)) => result,
        Ok(_) => return Err("not done: the tool did not finish".into()),
        Err(e) => return Err(e.message.to_string()),
    };
    let text: Vec<&str> = result
        .content
        .iter()
        .filter_map(|block| match block {
            ContentBlock::Text(t) => Some(t.text.as_str()),
            _ => None,
        })
        .collect();
    let text = text.join("\n");
    if result.is_error == Some(true) { Err(text) } else { Ok(text) }
}
