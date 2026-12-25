//! Thin browser driver: CDP (Chromium, moli, Lightpanda) and WebDriver BiDi (Firefox) behind one API.
//! No browser automation framework, no Node, no browser download. See `docs/driver-api.md` in the repository.

mod bidi;
mod browser;
mod cast;
mod conn;
mod device;
mod downloads;
mod engine;
mod error;
mod http;
mod input;
mod page;
mod popups;
mod snapshot;
mod types;

#[cfg(test)]
mod testutil;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod tests_bidi;
#[cfg(test)]
mod tests_cdp_gaps;
#[cfg(test)]
mod tests_test_support;

pub use browser::{connect, connect_with, Browser, Context, ONE_SESSION};
pub use downloads::{DownloadEnd, Quarantine, QuarantinedFile, MAX_FILES, MAX_FILE_BYTES};
pub use engine::{Engine, Protocol};
pub use error::{Error, Result};
pub use cast::Screencast;
pub use device::{Device, DEVICES};
pub use page::{FrameLookup, FrameRef, NavigationResponse, Page, PageEvent, PageEvents, Progress, WALKER_JS, FILES_JS, FRAMES_JS, GUARD_JS, known_script_error};
pub use popups::Popup;
pub use snapshot::{snapshot_diff, ElementBox, Node, Seal, Snapshot};
pub use types::{ConnectOptions, Cookie, Frame, JsError, LayoutMode, MouseButton, OriginStorage, StorageState};
