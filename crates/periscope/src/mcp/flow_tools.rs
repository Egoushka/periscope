//! `flow_record`, `flow_list`, `flow_run`: record a session's steps and replay them without a model
//! (`crate::flow`). A replay uses the caller's own session through the same checks as the caller's own tools.
//! A child of `mcp` for the write and read gates there.

use std::collections::BTreeMap;
use std::sync::Arc;

use async_trait::async_trait;
use periscope_driver::{Node, Snapshot};
use rmcp::handler::server::wrapper::Parameters;
use rmcp::model::{CallToolResult, ContentBlock};
use rmcp::service::RequestContext;
use rmcp::{ErrorData, RoleServer, tool, tool_router};
use schemars::JsonSchema;
use serde::Deserialize;

use super::{
    Caller, ClickP, Mcp, NavigateP, Out, Read, SelectP, SessionP, TypeP, caller, done, mgr,
    read_checked, text,
};
use crate::auth::Tier;
use crate::driver_seam::PageDriver;
use crate::fetch::wrap_untrusted;
use crate::flow::replay::{Facts, Limits, Surface, Unseen, facts_of, replay};
use crate::flow::store::Summary;
use crate::flow::{By, Method, tidy};
use crate::handoff::WITHHELD_NOTICE;
use crate::safety::mask_sensitive;

#[derive(Deserialize, JsonSchema)]
pub struct FlowRecordP {
    pub session: String,
    /// `start`, `stop` (saves the flow) or `discard`.
    pub action: String,
    /// Name of the new flow, for `start`.
    pub name: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
pub struct FlowRunP {
    pub session: String,
    pub name: String,
    /// Values for the flow's variables, by name.
    pub params: Option<BTreeMap<String, String>>,
}

/// The flow tools are for a caller that may act. They give its tier's rights and no more.
fn may_act(c: &Caller) -> Result<(), String> {
    match c.tier {
        Tier::Owner | Tier::Act => Ok(()),
        _ => Err("flows need the act token".into()),
    }
}

/// One line a flow. Recorded values are left out: a flow is run by name, not read.
fn line(f: &Summary) -> String {
    let vars = f
        .vars
        .iter()
        .map(|(name, v)| match v.default {
            Some(_) => name.clone(),
            None => format!("{name} (required)"),
        })
        .collect::<Vec<_>>()
        .join(", ");
    format!(
        "{}: {} steps ({} by the person) on {}; variables: {}",
        f.name,
        f.steps,
        f.person_steps,
        f.hosts.join(", "),
        if vars.is_empty() { "none" } else { &vars },
    )
}

/// The caller's session as its write tools see it.
struct AgentSurface<'a> {
    mcp: &'a Mcp,
    c: &'a Caller,
    session: &'a str,
    flow: &'a str,
    /// The session's take-overs when the run began.
    takeovers: u64,
}

impl AgentSurface<'_> {
    /// The page, for looking only: every write goes through the tool that does it by hand.
    async fn page_to_read(&self) -> Result<Arc<dyn PageDriver>, String> {
        let who = self.c.who();
        let (page, _) = self
            .mcp
            .m
            .agent_page(&who, self.session)
            .await
            .map_err(mgr)?;
        Ok(page)
    }
}

#[async_trait]
impl Surface for AgentSurface<'_> {
    async fn look(&self) -> Result<Snapshot, Unseen> {
        let who = self.c.who();
        let page = self.page_to_read().await.map_err(Unseen::Failed)?;
        let seen = read_checked(&self.mcp.m, &who, self.session, &*page, || async {
            page.snapshot().await.map_err(|e| e.to_string())
        })
        .await
        .map_err(|e| Unseen::Failed(e.to_string()))?;
        match seen {
            Read::Withheld(_) => Err(Unseen::Withheld(WITHHELD_NOTICE.into())),
            Read::Content(_, snap) => Ok(tidy(mask_sensitive(snap))),
        }
    }

    async fn taken_over(&self) -> bool {
        self.mcp.m.takeovers(self.session).await != self.takeovers
    }

    // Writes are the tools themselves, so whatever a tool checks or asks before it acts, a replay does too.
    async fn facts(&self) -> Result<Facts, String> {
        facts_of(&*self.page_to_read().await?).await
    }

    // The navigate tool asks the person itself.
    async fn allow_goto(&self, _url: &str) -> Result<(), String> {
        Ok(())
    }

    async fn goto(&self, url: &str) -> Result<(), String> {
        let p = NavigateP {
            session: self.session.into(),
            url: url.into(),
        };
        self.mcp.navigate(self.c, p).await.map(drop)
    }

    async fn back(&self) -> Result<(), String> {
        let p = SessionP {
            session: self.session.into(),
        };
        self.mcp.back(self.c, p).await.map(drop)
    }

    async fn click(&self, on: &Node) -> Result<(), String> {
        let p = ClickP {
            session: self.session.into(),
            reference: on.reference.clone().ok_or("the element has no ref")?,
        };
        self.mcp.click_on(self.c, p, Some(&on.seal)).await.map(drop)
    }

    async fn fill(&self, on: &Node, value: &str) -> Result<(), String> {
        let p = TypeP {
            session: self.session.into(),
            reference: on.reference.clone().ok_or("the element has no ref")?,
            text: value.into(),
        };
        self.mcp.type_on(self.c, p, Some(&on.seal)).await.map(drop)
    }

    async fn select(&self, on: &Node, value: &str) -> Result<(), String> {
        let p = SelectP {
            session: self.session.into(),
            reference: on.reference.clone().ok_or("the element has no ref")?,
            value: value.into(),
        };
        self.mcp
            .select_on(self.c, p, Some(&on.seal))
            .await
            .map(drop)
    }

    /// No tool presses Enter, so there is no checked path for it: the person does it.
    async fn press_enter(&self, _on: &Node) -> Result<(), String> {
        self.person("press Enter in that field yourself", None)
            .await
    }

    async fn person(&self, reason: &str, done_url: Option<&str>) -> Result<(), String> {
        let who = self.c.who();
        self.mcp
            .m
            .flow_handoff(&who, self.session, reason, done_url, &self.c.actor)
            .await
    }

    async fn note(&self, step: usize, of: usize, method: Method, outcome: &str) {
        let summary = format!("{} step {step}/{of} {}", self.flow, method.name());
        let _ = self
            .mcp
            .m
            .record(self.session, &self.c.actor, "flow", &summary, outcome)
            .await;
    }
}

impl Mcp {
    pub async fn flow_record(&self, c: &Caller, p: FlowRecordP) -> Out {
        may_act(c)?;
        let who = c.who();
        match p.action.as_str() {
            "start" => {
                let name = p.name.ok_or("start needs a name")?;
                self.m
                    .start_recording(&who, &p.session, &name, By::Agent, &c.actor)
                    .await
                    .map_err(mgr)?;
                Ok(text(format!(
                    "recording {name}: use the tools as usual, then flow_record stop. What a person does is not recorded."
                )))
            }
            "stop" | "discard" => {
                let save = p.action == "stop";
                let info = self
                    .m
                    .stop_recording(&who, &p.session, By::Agent, &c.actor, save)
                    .await
                    .map_err(mgr)?;
                Ok(text(if save {
                    format!("saved flow {} with {} steps", info.name, info.steps)
                } else {
                    format!("discarded the recording {}", info.name)
                }))
            }
            _ => Err("action must be start, stop or discard".into()),
        }
    }

    pub async fn flow_list(&self, c: &Caller) -> Out {
        may_act(c)?;
        let flows = self.m.flows(&c.person).list().map_err(|e| e.to_string())?;
        if flows.is_empty() {
            return Ok(text("no flows"));
        }
        // Names of sites and variables come from web pages.
        let lines: Vec<String> = flows.iter().map(line).collect();
        Ok(text(wrap_untrusted(&lines.join("\n"))))
    }

    /// Replays in the caller's session, or stops where it is when `cancel` fires.
    pub async fn flow_run(
        &self,
        c: &Caller,
        p: FlowRunP,
        cancel: impl std::future::Future<Output = ()>,
    ) -> Out {
        may_act(c)?;
        let who = c.who();
        if self
            .m
            .recording(&who, &p.session)
            .await
            .map_err(mgr)?
            .is_some()
        {
            return Err("stop the recording before running a flow in this session".into());
        }
        let flow = self
            .m
            .flows(&c.person)
            .load(&p.name)
            .map_err(|e| e.to_string())?;
        let surface = AgentSurface {
            mcp: self,
            c,
            session: &p.session,
            flow: &p.name,
            takeovers: self.m.takeovers(&p.session).await,
        };
        let params = p.params.unwrap_or_default();
        let end = tokio::select! {
            end = replay(&flow, &params, &surface, Limits::default()) => end,
            _ = cancel => return Err("the call was cancelled; the flow stopped where it was".into()),
        };
        let head = match &end {
            Ok(r) => format!(
                "flow {} done: {} steps, {} by the person",
                p.name, r.steps, r.handed_over
            ),
            // The reason quotes the file and the page, so it is page content.
            Err(s) => format!(
                "flow {} stopped at step {}/{} ({}):\n{}",
                p.name,
                s.step,
                s.of,
                s.method,
                wrap_untrusted(&s.reason)
            ),
        };
        // The page as it is now, through the same read gate as any snapshot.
        let page = match self.m.agent_page(&who, &p.session).await {
            Ok(_) => self.view(&who, &p.session, true, None).await,
            Err(e) => Err(mgr(e)),
        };
        match (end, page) {
            (Ok(_), Ok(mut blocks)) => {
                blocks.insert(0, ContentBlock::text(head));
                Ok(blocks)
            }
            (Ok(_), Err(_)) => Ok(text(head)),
            (Err(_), page) => {
                let page = page.map(|blocks| {
                    blocks
                        .iter()
                        .filter_map(|b| b.as_text().map(|t| t.text.clone()))
                        .collect::<Vec<_>>()
                        .join("\n")
                });
                Err(format!("{head}\n{}", page.unwrap_or_else(|e| e)))
            }
        }
    }
}

#[tool_router(router = flow_router, vis = "pub(super)")]
impl Mcp {
    #[tool(
        name = "flow_record",
        description = "Record this session's steps as a flow that replays without a model: action start (with name), then use the tools, then stop. Passwords and card fields are never recorded."
    )]
    async fn t_flow_record(
        &self,
        Parameters(p): Parameters<FlowRecordP>,
        ctx: RequestContext<RoleServer>,
    ) -> Result<CallToolResult, ErrorData> {
        Ok(done(self.flow_record(&caller(&ctx)?, p).await))
    }

    #[tool(
        name = "flow_list",
        description = "List recorded flows with their sites and variables."
    )]
    async fn t_flow_list(
        &self,
        ctx: RequestContext<RoleServer>,
    ) -> Result<CallToolResult, ErrorData> {
        Ok(done(self.flow_list(&caller(&ctx)?).await))
    }

    #[tool(
        name = "flow_run",
        description = "Replay a recorded flow in your session, with this session's rights. Stops at the first step that no longer matches and returns the page; steps that need the person (password, pay, delete, send) wait for them."
    )]
    async fn t_flow_run(
        &self,
        Parameters(p): Parameters<FlowRunP>,
        ctx: RequestContext<RoleServer>,
    ) -> Result<CallToolResult, ErrorData> {
        let c = caller(&ctx)?;
        Ok(done(
            self.flow_run(&c, p, ctx.ct.clone().cancelled_owned()).await,
        ))
    }
}
