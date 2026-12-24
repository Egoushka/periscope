//! Dragging: `drag_to`, and pointer moves with the left button held. A page that drags with pointer or mouse events
//! gets those. When a move starts an HTML5 drag the browser takes the pointer away from the page, so from there the
//! page gets dragenter, dragover and drop instead.

use std::time::Duration;

use periscope_driver::FrameRef;
use serde_json::Value;
use tokio::time::{timeout_at, Instant};

use crate::error::{Error, ErrorKind, Result};
use crate::page::Page;

#[derive(Default)]
pub(crate) struct Dragging {
    /// What an HTML5 drag carries, from its start until the drop.
    data: Option<Value>,
    /// The frame the button went down in, when it is known.
    source: Option<FrameRef>,
}

/// The options of `drag_to_with`. Any of them can be left at its default.
#[derive(Debug, Clone, Default)]
pub struct DragOptions {
    /// Where to press, from the top-left corner inside the element's border. The centre when not given.
    pub source_position: Option<(f64, f64)>,
    pub target_position: Option<(f64, f64)>,
    /// How many moves the way to the target takes; 0 is 1.
    pub steps: u32,
    pub force: bool,
    /// Does every check but presses nothing.
    pub trial: bool,
}

/// Notes, for the next move, whether the page let a drag begin. The browser reports a drag it starts on another
/// channel than the end of the move, so without this a page that refuses the drag looks like a slow one.
const WATCH: &str = r#"(() => {
  const windows = [];
  const add = (w) => { try { void w.document; } catch { return; } windows.push(w); for (let i = 0; i < w.length; i++) add(w[i]); };
  add(window);
  const ends = windows.map((w) => {
    let begun = null, moved = Promise.resolve(false);
    const start = (e) => { begun = e; };
    const move = () => {
      w.addEventListener('dragstart', start, { once: true, capture: true });
      moved = new Promise((done) => (w.__periscopeClock?.native ?? window).setTimeout(() => done(!!begun && !begun.defaultPrevented), 0));
    };
    w.addEventListener('mousemove', move, { once: true, capture: true });
    return async () => {
      const began = await moved;
      w.removeEventListener('mousemove', move, { capture: true });
      w.removeEventListener('dragstart', start, { capture: true });
      return began;
    };
  });
  Object.defineProperty(window, '__periscopeDrag', { configurable: true, value: async () => {
    delete window.__periscopeDrag;
    return (await Promise.all(ends.map((end) => end()))).some(Boolean);
  } });
})()"#;
const BEGAN: &str = "window.__periscopeDrag ? window.__periscopeDrag() : false";

impl Page {
    fn dragged(&self) -> Option<Value> {
        self.inner.drag.lock().unwrap().data.clone()
    }

    pub(crate) fn press_is_in(&self, frame: Option<FrameRef>) {
        *self.inner.drag.lock().unwrap() = Dragging { data: None, source: frame };
    }

    /// Moves the pointer, and whatever it drags.
    pub(crate) async fn pointer_move(&self, x: f64, y: f64, modifiers: &[String]) -> Result<()> {
        let page = &self.inner.page;
        if let Some(data) = self.dragged() {
            return Ok(page.drag_event("dragOver", x, y, &data, modifiers).await?);
        }
        if !page.left_button_held() {
            return Ok(page.mouse_move_with(x, y, modifiers).await?);
        }
        let limit = self.inner.cfg.timeouts.action;
        let source = self.inner.drag.lock().unwrap().source.clone();
        let mut events = page.events();
        page.protocol_call("Input.setInterceptDrags", serde_json::json!({"enabled": true})).await?;
        let moved = async {
            // The frame can be gone, moved away by the page itself; then nothing in it can start a drag.
            let watched = page.evaluate_trusted_in(source.as_ref(), WATCH, limit).await.is_ok();
            page.mouse_move_with(x, y, modifiers).await?;
            Ok::<bool, Error>(watched && page.evaluate_trusted_in(source.as_ref(), BEGAN, limit).await.is_ok_and(|v| v == true))
        }
        .await;
        let data = match moved {
            Ok(true) => dragged_data(&mut events, limit).await.map(Some),
            Ok(false) => Ok(None),
            Err(e) => Err(e),
        };
        page.protocol_call("Input.setInterceptDrags", serde_json::json!({"enabled": false})).await?;
        if let Some(data) = data? {
            self.inner.drag.lock().unwrap().data = Some(data.clone());
            page.drag_event("dragEnter", x, y, &data, modifiers).await?;
        }
        Ok(())
    }

    /// `pointer_move` in `steps` equal parts from where the pointer is.
    pub(crate) async fn glide(&self, x: f64, y: f64, steps: u32) -> Result<()> {
        let (from_x, from_y) = self.inner.page.pointer();
        let steps = steps.max(1);
        for i in 1..=steps {
            let part = f64::from(i) / f64::from(steps);
            self.pointer_move(from_x + (x - from_x) * part, from_y + (y - from_y) * part, &[]).await?;
        }
        Ok(())
    }

    /// Lets the left button go, which drops what is dragged.
    pub(crate) async fn release(&self, x: f64, y: f64) -> Result<()> {
        let dragging = std::mem::take(&mut *self.inner.drag.lock().unwrap());
        match dragging.data {
            Some(data) => Ok(self.inner.page.drag_event("drop", x, y, &data, &[]).await?),
            None => Ok(self.inner.page.mouse_up(x, y, periscope_driver::MouseButton::Left).await?),
        }
    }
}

async fn dragged_data(events: &mut periscope_driver::PageEvents, limit: Duration) -> Result<Value> {
    let deadline = Instant::now() + limit;
    loop {
        match timeout_at(deadline, events.next()).await {
            Ok(Some(e)) if e.method == "Input.dragIntercepted" => return Ok(e.params["data"].clone()),
            Ok(Some(_)) => {}
            Ok(None) => return Err(Error::new(ErrorKind::Closed, "the page closed during a drag")),
            Err(_) => return Err(Error::new(ErrorKind::Timeout, "the page began a drag but the browser did not report it")),
        }
    }
}
