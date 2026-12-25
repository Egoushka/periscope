//! The live picture of a page. A still page sends one frame and then none, so the newest frame is kept for as long as
//! somebody watches, and starting is not tied to the caller that asked first.

use std::sync::Arc;

use serde_json::json;
use tokio::sync::{broadcast, watch};

use crate::conn::{Event, CLOSED_EVENT};
use crate::engine::Engine;
use crate::error::{Error, Result};
use crate::page::{parse_screencast_frame, Page};
use crate::types::Frame;

/// The newest frame, or nothing while the screencast starts or stops.
pub(crate) type Slot = watch::Sender<Option<Arc<Frame>>>;

/// One viewer of a page. The screencast runs while there is at least one, and ends after the last is dropped.
pub struct Screencast {
    frames: watch::Receiver<Option<Arc<Frame>>>,
}

impl Screencast {
    /// The current frame at the first call, then each time a newer one than this viewer has seen; a slow viewer skips
    /// the ones between. `None` when the connection closed or the engine has no screencast.
    pub async fn next(&mut self) -> Option<Frame> {
        loop {
            self.frames.changed().await.ok()?;
            let frame = self.frames.borrow_and_update().clone();
            if let Some(f) = frame {
                return Some(f.as_ref().clone());
            }
        }
    }
}

impl Page {
    /// Joins the page's screencast, which starts with its first viewer.
    /// CDP: `Page.startScreencast` with ack. BiDi (Firefox): polls `browsingContext.captureScreenshot` (JPEG).
    pub fn screencast(&self) -> Result<Screencast> {
        if self.engine() == Engine::Lightpanda {
            return Err(Error::Unsupported("Lightpanda has no screencast".into()));
        }
        let mut cast = self.cast_slot().lock().unwrap();
        let mut frames = join(&mut cast, |slot| {
            tokio::spawn(run(self.clone(), slot));
        });
        frames.mark_changed();
        Ok(Screencast { frames })
    }
}

/// Adds a viewer to the running screencast, or calls `start` for a new one. The viewer joins first: a task that starts
/// with nobody watching stops the screencast and starts it again.
fn join(cast: &mut Option<Arc<Slot>>, start: impl FnOnce(Arc<Slot>)) -> watch::Receiver<Option<Arc<Frame>>> {
    let slot = cast.clone().unwrap_or_else(|| Arc::new(Slot::new(None)));
    let frames = slot.subscribe();
    if cast.is_none() {
        *cast = Some(slot.clone());
        start(slot);
    }
    frames
}

/// The only place that starts and stops the page's screencast, one after the other, so no stop follows a newer start.
async fn run(page: Page, slot: Arc<Slot>) {
    loop {
        let mut events = page.events_of_browser();
        let on = page.cdp("Page.startScreencast", json!({"format": "jpeg", "quality": 70, "everyNthFrame": 1})).await.is_ok();
        let unwatched = on && follow(&page, &mut events, &slot).await;
        slot.send_replace(None);
        let _ = page.cdp("Page.stopScreencast", json!({})).await;
        // Under the lock nobody can join: whoever joined during the stop gets a fresh start, whoever comes later a new task.
        let mut cast = page.cast_slot().lock().unwrap();
        if !unwatched || slot.receiver_count() == 0 {
            *cast = None;
            return;
        }
    }
}

/// Keeps the newest frame in `slot`. True when the last viewer left, false when the connection closed.
async fn follow(page: &Page, events: &mut broadcast::Receiver<Event>, slot: &Slot) -> bool {
    loop {
        tokio::select! {
            _ = slot.closed() => return true,
            ev = events.recv() => match ev {
                Ok(ev) if ev.method == "Page.screencastFrame" && page.is_session(ev.session_id.as_deref()) => {
                    if let Some((frame, ack)) = parse_screencast_frame(&ev.params) {
                        slot.send_replace(Some(Arc::new(frame)));
                        // Ack at once so the browser keeps producing; a slow viewer skips frames instead of stalling it.
                        let _ = page.cdp("Page.screencastFrameAck", json!({"sessionId": ack})).await;
                    }
                }
                Ok(ev) if ev.method == CLOSED_EVENT => return false,
                Ok(_) | Err(broadcast::error::RecvError::Lagged(_)) => {}
                Err(_) => return false,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_screencast_starts_with_its_first_viewer_already_there_and_only_once() {
        let mut cast = None;
        let mut watching = Vec::new();
        let one = join(&mut cast, |slot| watching.push(slot.receiver_count()));
        let two = join(&mut cast, |slot| watching.push(slot.receiver_count()));
        assert_eq!(watching, [1]);
        drop((one, two));
    }
}
