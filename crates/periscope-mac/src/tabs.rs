//! What the person does with the Mac's own tabs. These are the owner's calls into the control plane, made by the
//! app directly; nothing here is reachable from the socket.

use std::sync::Arc;

use periscope::approvals::Answer;
use periscope::driver_seam::InputEvent;
use periscope::handoff::State;
use periscope::manager::{ManagerError, OpenRequest, SessionView, Who};
use periscope::netpolicy::NetPolicy;
use periscope::people::BUILT_IN;
use periscope::registry::Driver;
use periscope_core::wire::TabState;

use crate::hub::{Address, HubSession};
use crate::local::{LocalControl, LocalError};
use crate::on_runtime;

const ACTOR: &str = "person";

/// One tab of the Mac's own, as the person sees it.
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct LocalTab {
    /// The same record a hub tab has. The address is the real one: it is the person's own screen.
    pub tab: HubSession,
    /// The view that shows it.
    pub view: String,
    /// Agents can see and use it: one they opened, or one the person handed to them.
    pub shared: bool,
    /// The person opened it, so it has their sign-ins and an agent they share it with stays on its site.
    pub opened_by_person: bool,
}

/// A step an agent waits to take until the person says yes or no.
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct LocalQuestion {
    pub id: String,
    pub tab: String,
    /// The origin the step acts on.
    pub site: String,
    pub why: String,
    /// The step, in words that can quote the page.
    pub action: String,
}

fn refused(e: ManagerError) -> LocalError {
    LocalError::Refused(e.to_string())
}

fn state(s: State) -> TabState {
    match s {
        State::Starting => TabState::Starting,
        State::Agent => TabState::Agent,
        State::Human => TabState::Human,
        State::NeedsYou => TabState::NeedsYou,
        State::Closed => TabState::Closed,
    }
}

impl LocalControl {
    async fn tab(&self, view: SessionView) -> Option<LocalTab> {
        let who = Who::owner();
        let page = self.manager.page(&who, &view.id).await.ok()?;
        let key = page.view_key()?;
        // Where the view is now: the person's own browsing does not pass through the control plane.
        let url = page.url().await.unwrap_or(view.url);
        Some(LocalTab {
            view: key,
            shared: self.manager.shared(&who, &view.id).await.ok()?,
            opened_by_person: page.persons_own(),
            tab: HubSession {
                id: view.id,
                purpose: view.purpose,
                state: state(view.state).into(),
                yours: view.driver == "human",
                address: Address::of(&url),
                has_picture: true,
                reason: view.handoff_reason,
            },
        })
    }
}

#[uniffi::export]
impl LocalControl {
    /// Every tab, the agents' included, oldest first.
    pub async fn tabs(self: Arc<Self>) -> Vec<LocalTab> {
        on_runtime(async move {
            let mut tabs = Vec::new();
            for view in self.manager.list(&Who::owner()).await {
                tabs.extend(self.tab(view).await);
            }
            tabs
        })
        .await
    }

    /// A private tab of the person's, on `url`. No agent sees it until the person shares it.
    pub async fn open_tab(self: Arc<Self>, url: String) -> Result<LocalTab, LocalError> {
        on_runtime(async move {
            let who = Who::owner();
            let opened = self
                .manager
                .open(OpenRequest {
                    engine: "webkit".into(),
                    profile: None,
                    purpose: String::new(),
                    policy: periscope::safety::Policy::Act,
                    driver: Driver::Human,
                    actor: ACTOR.into(),
                    net: NetPolicy::default(),
                    person: BUILT_IN.into(),
                    owner_tier: who.tier,
                })
                .await
                .map_err(refused)?;
            let page = self.manager.page(&who, &opened.id).await.map_err(refused)?;
            // The view shows what went wrong with the address; the tab stays either way.
            let loading = page.clone();
            tokio::spawn(async move {
                let _ = loading.open_for_person(&url).await;
            });
            self.tab(opened).await.ok_or_else(|| LocalError::Refused("the tab has no view".into()))
        })
        .await
    }

    pub async fn take_over(self: Arc<Self>, id: String) -> Result<(), LocalError> {
        on_runtime(async move { self.manager.takeover(&Who::owner(), &id, ACTOR).await.map(drop).map_err(refused) }).await
    }

    /// A private tab is not handed back: no agent can see it, and the person would be left unable to use it.
    pub async fn hand_back(self: Arc<Self>, id: String) -> Result<(), LocalError> {
        on_runtime(async move {
            let who = Who::owner();
            if !self.manager.shared(&who, &id).await.map_err(refused)? {
                return Err(LocalError::Refused("share the tab with agents before you hand it back".into()));
            }
            self.manager.handback(&who, &id, ACTOR).await.map(drop).map_err(refused)
        })
        .await
    }

    pub async fn set_shared(self: Arc<Self>, id: String, shared: bool) -> Result<(), LocalError> {
        on_runtime(async move { self.manager.share(&Who::owner(), &id, shared, ACTOR).await.map(drop).map_err(refused) })
            .await
    }

    pub async fn close_tab(self: Arc<Self>, id: String) -> Result<(), LocalError> {
        on_runtime(async move { self.manager.close(&Who::owner(), &id, None, ACTOR).await.map_err(refused) }).await
    }

    /// The person's own input on the tab: the page it lands on is recorded, then the app's view gets the event it
    /// holds. `acts` is false for what only looks around (moving, scrolling), which records nothing.
    pub async fn person_input(self: Arc<Self>, id: String, acts: bool) -> Result<(), LocalError> {
        on_runtime(async move {
            let event = InputEvent::pointer(if acts { "down" } else { "move" }, 0.0, 0.0);
            self.manager.input(&Who::owner(), &id, &event).await.map_err(refused)
        })
        .await
    }

    pub fn questions(&self) -> Vec<LocalQuestion> {
        self.manager
            .approvals()
            .waiting(BUILT_IN)
            .into_iter()
            .map(|q| LocalQuestion {
                id: q.id,
                tab: q.session,
                site: q.ask.site,
                why: q.ask.why,
                action: q.ask.action,
            })
            .collect()
    }

    /// Yes covers this one step.
    pub fn answer(&self, id: String, allow: bool) -> bool {
        let answer = if allow { Answer::Once } else { Answer::Deny };
        self.manager.approvals().answer(BUILT_IN, &id, answer)
    }

    /// Ends every agent's hold at once; none gets back in until `release_agents`.
    pub async fn stop_agents(self: Arc<Self>) -> Result<(), LocalError> {
        on_runtime(async move { self.manager.stop_agents(BUILT_IN, ACTOR).await.map(drop).map_err(refused) }).await
    }

    pub fn release_agents(&self) -> Result<(), LocalError> {
        self.manager.release_agents(BUILT_IN).map_err(refused)
    }

    pub fn agents_stopped(&self) -> bool {
        self.manager.stops().since(BUILT_IN).is_some()
    }
}

#[cfg(test)]
mod tests;
