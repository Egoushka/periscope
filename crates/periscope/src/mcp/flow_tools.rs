//! `flow_record` and `flow_list`: record a session's steps as a flow (`crate::flow`).

use rmcp::handler::server::wrapper::Parameters;
use rmcp::model::CallToolResult;
use rmcp::service::RequestContext;
use rmcp::{ErrorData, RoleServer, tool, tool_router};
use schemars::JsonSchema;
use serde::Deserialize;

use super::{Caller, Mcp, Out, caller, done, mgr, text};
use crate::auth::Tier;
use crate::fetch::wrap_untrusted;
use crate::flow::By;
use crate::flow::store::Summary;

#[derive(Deserialize, JsonSchema)]
pub struct FlowRecordP {
    pub session: String,
    /// `start`, `stop` (saves the flow) or `discard`.
    pub action: String,
    /// Name of the new flow, for `start`.
    pub name: Option<String>,
}

fn owner_only(c: &Caller) -> Result<(), String> {
    if c.tier == Tier::Owner {
        Ok(())
    } else {
        Err("flows need the owner token".into())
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

impl Mcp {
    pub async fn flow_record(&self, c: &Caller, p: FlowRecordP) -> Out {
        owner_only(c)?;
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
        owner_only(c)?;
        let flows = self.m.flows(&c.person).list().map_err(|e| e.to_string())?;
        if flows.is_empty() {
            return Ok(text("no flows"));
        }
        // Names of sites and variables come from web pages.
        let lines: Vec<String> = flows.iter().map(line).collect();
        Ok(text(wrap_untrusted(&lines.join("\n"))))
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
}
