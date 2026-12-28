use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Cookie {
    pub name: String,
    pub value: String,
    pub domain: String,
    pub path: String,
    /// Unix seconds; `None` = session cookie.
    pub expires: Option<f64>,
    pub http_only: bool,
    pub secure: bool,
    /// `Strict`, `Lax` or `None`.
    pub same_site: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct OriginStorage {
    pub origin: String,
    /// `localStorage` as an ordered list of key/value pairs.
    pub local_storage: Vec<(String, String)>,
    /// Tagged JSON dump (see `js/storage.js`); `Null` when the origin has none.
    pub indexed_db: Value,
}

/// What `Context::storage_export` returns and `storage_import` accepts. Serialises to JSON.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct StorageState {
    pub cookies: Vec<Cookie>,
    pub origins: Vec<OriginStorage>,
}

/// What `Context::storage_import` reports: origins whose page redirected elsewhere were skipped.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct StorageImportResult {
    /// Saved origins that were not restored because the page had redirected to a different origin.
    pub skipped: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct JsError {
    /// `exception` (uncaught), `console.error`, or `log.error`.
    pub kind: String,
    pub text: String,
    pub url: Option<String>,
    pub line: Option<u32>,
}

#[derive(Debug, Clone)]
pub struct Frame {
    pub jpeg: Vec<u8>,
    pub width: Option<u32>,
    pub height: Option<u32>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LayoutMode {
    /// Probe `getBoundingClientRect` per action; zero geometry means DOM-level actions.
    Auto,
    /// Always real input (coordinates).
    Real,
    /// Always DOM-level actions.
    Dom,
}

#[derive(Clone)]
pub struct ConnectOptions {
    /// Default timeout for protocol calls and navigation.
    pub timeout: Duration,
    pub layout: LayoutMode,
    /// Shared secret sent as `Authorization: Bearer` on every connection to the engine.
    pub token: Option<String>,
}

impl std::fmt::Debug for ConnectOptions {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ConnectOptions")
            .field("timeout", &self.timeout)
            .field("layout", &self.layout)
            .field("token", &self.token.as_ref().map(|_| "<set>"))
            .finish()
    }
}

impl Default for ConnectOptions {
    fn default() -> Self {
        ConnectOptions { timeout: Duration::from_secs(30), layout: LayoutMode::Auto, token: None }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum MouseButton {
    #[default]
    Left,
    Middle,
    Right,
}
