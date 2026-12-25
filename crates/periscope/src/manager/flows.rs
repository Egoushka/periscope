//! Starting and stopping the recording of a session (`crate::flow`). A child of `manager` because the
//! recording lives in the session.

use std::sync::Arc;

use serde::Serialize;

use super::{Manager, ManagerError, Session, Who, visible, visible_mut};
use crate::driver_seam::PageDriver;
use crate::flow::capture::{Capture, Recording};
use crate::flow::record::Recorder;
use crate::flow::store::{Store, StoreError};
use crate::flow::{By, valid_name};
use crate::util;

impl Session {
    /// The page to act through: watched while the session is recorded.
    pub(super) fn writing_page(&self) -> Arc<dyn PageDriver> {
        match &self.recording {
            Some((_, by, capture)) => Arc::new(Recording {
                inner: self.page.clone(),
                capture: capture.clone(),
                withheld: (*by == By::Agent).then(|| self.blocks.clone()),
            }),
            None => self.page.clone(),
        }
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RecordingInfo {
    pub name: String,
    pub by: By,
    pub steps: usize,
}

fn stored(e: StoreError) -> ManagerError {
    match e {
        StoreError::Invalid(s) => ManagerError::Invalid(s),
        other => ManagerError::Conflict(other.to_string()),
    }
}

impl Manager {
    pub fn flows(&self, person: &str) -> Store {
        Store::new(&self.data_dir, person)
    }

    /// Starts recording what is done in the session. `by` decides what is taken: an agent's recording never
    /// takes what a person does.
    pub async fn start_recording(
        &self,
        who: &Who,
        id: &str,
        name: &str,
        by: By,
        actor: &str,
    ) -> Result<(), ManagerError> {
        if !valid_name(name) {
            return Err(ManagerError::Invalid(
                "name must be letters, digits, '.', '_' or '-'".into(),
            ));
        }
        if self.flows(&who.person).exists(name).map_err(stored)? {
            return Err(stored(StoreError::Taken));
        }
        let mut sessions = self.sessions.lock().await;
        let s = visible_mut(&mut sessions, id, who)?;
        if s.recording.is_some() {
            return Err(ManagerError::Conflict(
                "the session is being recorded already".into(),
            ));
        }
        let url = s.page.url().await.unwrap_or_default();
        if by == By::Agent && (!s.handoff.agent_may_act() || s.blocks.is_blocked(&url)) {
            return Err(ManagerError::Conflict(
                "this page is not yours to record now".into(),
            ));
        }
        let (allow, deny) = s.net.lists();
        let recorder = Recorder::new(name, by, allow.to_vec(), deny.to_vec());
        let capture: Capture = Arc::new(tokio::sync::Mutex::new(Some(recorder)));
        // Held until the first step is in, so nothing done meanwhile gets ahead of it.
        let mut held = capture.clone().lock_owned().await;
        let held_capture = capture.clone();
        s.recording = Some((name.to_string(), by, capture));
        s.last_activity = util::unix_now();
        s.audit
            .record(actor, "record", format!("start {name}"), "ok");
        let watched = Recording {
            inner: s.page.clone(),
            capture: held_capture,
            withheld: (by == By::Agent).then(|| s.blocks.clone()),
        };
        drop(sessions);
        let now = watched.seen().await;
        if let Some(r) = held.as_mut() {
            r.start(&now);
        }
        Ok(())
    }

    pub async fn recording(
        &self,
        who: &Who,
        id: &str,
    ) -> Result<Option<RecordingInfo>, ManagerError> {
        let (name, by, capture) = {
            let sessions = self.sessions.lock().await;
            match &visible(&sessions, id, who)?.recording {
                Some(r) => r.clone(),
                None => return Ok(None),
            }
        };
        let steps = capture.lock().await.as_ref().map_or(0, Recorder::len);
        Ok(Some(RecordingInfo { name, by, steps }))
    }

    /// Ends the recording and, with `save`, writes the flow. `stopper` is who asks: an agent ends only what
    /// an agent started.
    pub async fn stop_recording(
        &self,
        who: &Who,
        id: &str,
        stopper: By,
        actor: &str,
        save: bool,
    ) -> Result<RecordingInfo, ManagerError> {
        let (name, by, capture, watched, may_look) = {
            let mut sessions = self.sessions.lock().await;
            let s = visible_mut(&mut sessions, id, who)?;
            let Some((_, by, _)) = &s.recording else {
                return Err(ManagerError::Conflict(
                    "the session is not being recorded".into(),
                ));
            };
            if stopper == By::Agent && *by == By::Person {
                return Err(ManagerError::Conflict(
                    "a person started this recording; only they end it".into(),
                ));
            }
            let url = s.page.url().await.unwrap_or_default();
            let may_look =
                *by == By::Person || (s.handoff.agent_may_act() && !s.blocks.is_blocked(&url));
            let withheld = (*by == By::Agent).then(|| s.blocks.clone());
            let (name, by, capture) = s.recording.take().ok_or(ManagerError::NotFound)?;
            s.last_activity = util::unix_now();
            let watched = Recording {
                inner: s.page.clone(),
                capture: capture.clone(),
                withheld,
            };
            (name, by, capture, watched, may_look)
        };
        let recorder = capture
            .lock()
            .await
            .take()
            .ok_or_else(|| ManagerError::Conflict("the recording has ended already".into()))?;
        let now = match may_look && save {
            true => Some(watched.seen().await),
            false => None,
        };
        let flow = recorder.finish(now.as_ref());
        let info = RecordingInfo {
            name: name.clone(),
            by,
            steps: flow.steps.len(),
        };
        let outcome = if !save {
            Ok(())
        } else if flow.steps.is_empty() {
            Err(ManagerError::Invalid("nothing was recorded".into()))
        } else {
            self.flows(&who.person).create(&flow).map_err(stored)
        };
        let what = if save { "stop" } else { "discard" };
        let _ = self
            .record(
                id,
                actor,
                "record",
                &format!("{what} {name}, {} steps", info.steps),
                if outcome.is_ok() { "ok" } else { "failed" },
            )
            .await;
        outcome.map(|()| info)
    }
}
