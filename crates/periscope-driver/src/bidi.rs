//! WebDriver BiDi backend (Firefox). Not implemented in this crate revision: `connect` reports
//! `Unsupported`. The planned shape is documented in `docs/driver-api.md` (Engine notes).
//!
//! To implement: connect `ws://host/session`, `session.new`, `session.subscribe`
//! (`log.entryAdded`, `network.*`), `browser.createUserContext`, `browsingContext.*`,
//! `script.evaluate` (RemoteValue -> JSON), `input.performActions` (keys via `input::bidi_key`),
//! `storage.getCookies/setCookie`, screencast by polling `browsingContext.captureScreenshot`.

use crate::browser::Browser;
use crate::error::{Error, Result};
use crate::types::ConnectOptions;

pub(crate) async fn connect(_endpoint: &str, _opts: ConnectOptions) -> Result<Browser> {
    Err(Error::Unsupported("WebDriver BiDi (Firefox) is not implemented yet".into()))
}
