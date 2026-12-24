//! A browser test library on periscope's own driver: locators, actions that wait until the page is ready, and
//! assertions that retry. Chromium over CDP only. No call has a built-in time limit; the caller's `Timeouts` set
//! every one. Everything is plain data at its edges (ids, strings, JSON, errors with a kind), so a client in
//! another language can drive it through `rpc`.

mod browser;
mod clock;
mod dialogs;
mod downloads;
mod drag;
mod error;
mod expect;
mod files;
mod frames;
mod locator;
mod options;
mod page;
mod popups;
pub mod procgroup;
pub mod resources;
pub mod rpc;
mod script;
mod session;
mod sockets;
mod steps;
mod scrub;
pub mod trace;

pub use browser::{Browser, Context};
pub use clock::Clock;
pub use dialogs::{Dialog, Dialogs};
pub use downloads::{Download, Downloads};
pub use drag::DragOptions;
pub use error::{Error, ErrorKind, Result};
pub use expect::{expect, expect_page, Expect, PageExpect};
pub use files::{FileChooser, FileChoosers, InputFile};
pub use frames::FrameLocator;
pub use locator::{ClickOptions, Locator};
pub use options::{LaunchOptions, Timeouts};
pub use page::Page;
pub use popups::Popups;
pub use periscope_driver::{MouseButton, PageEvent, PageEvents};
pub use periscope_engines::Lookup;
pub use session::{LoadState, RouteAnswer};
pub use sockets::{SocketReport, Sockets};
pub use steps::{MatchKind, RoleOptions, Step, TextMatch, WaitState};
