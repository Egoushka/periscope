//! The parts of a drag and drop that the pointer calls do not cover: once Chromium hands a drag over
//! (`Input.setInterceptDrags`), the caller moves and drops what is dragged itself.

use serde_json::{json, Value};

use super::Page;
use crate::error::Result;
use crate::input;
use crate::types::MouseButton;

impl Page {
    pub fn left_button_held(&self) -> bool {
        self.inner.state.lock().unwrap().buttons & input::cdp_buttons(MouseButton::Left) != 0
    }

    /// `kind` is `dragEnter`, `dragOver` or `drop`; `data` is what `Input.dragIntercepted` gave. A drop ends the
    /// press: the page sees no mouseup after a drag.
    pub async fn drag_event(&self, kind: &str, x: f64, y: f64, data: &Value, modifiers: &[String]) -> Result<()> {
        let extra = input::from_names(modifiers)?.cdp();
        let mask = {
            let mut st = self.inner.state.lock().unwrap();
            st.mouse_x = x;
            st.mouse_y = y;
            if kind == "drop" {
                st.buttons &= !input::cdp_buttons(MouseButton::Left);
            }
            st.mods.cdp() | extra
        };
        self.cdp("Input.dispatchDragEvent", json!({"type": kind, "x": x, "y": y, "data": data, "modifiers": mask})).await.map(|_| ())
    }

    pub fn pointer(&self) -> (f64, f64) {
        let st = self.inner.state.lock().unwrap();
        (st.mouse_x, st.mouse_y)
    }
}
