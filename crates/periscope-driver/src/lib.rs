//! Thin browser driver: CDP (Chromium, moli, Lightpanda) and WebDriver BiDi (Firefox) behind one API.
//! No Playwright, no Node, no browser download. See `docs/driver-api.md` in the repository.

mod browser;
mod engine;
mod error;
mod page;
mod snapshot;
mod types;

pub use browser::{connect, connect_with, Browser, Context};
pub use engine::{Engine, Protocol};
pub use error::{Error, Result};
pub use page::{Page, Screencast};
pub use snapshot::{snapshot_diff, Node, Snapshot};
pub use types::{ConnectOptions, Cookie, Frame, JsError, LayoutMode, MouseButton, OriginStorage, StorageState};
