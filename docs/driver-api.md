# periscope-driver API

Crate `crates/periscope-driver`. Async (tokio), no Playwright, no Node, no browser download. CDP and BiDi messages are hand-rolled `serde_json` (about 30 methods), not `chromiumoxide_cdp`: lighter build, and the engines (Lightpanda, moli) implement only subsets, so typed full-protocol structs buy nothing.

The API below is stable. Internals may change.

## Connect

```rust
pub async fn connect(endpoint: &str, engine: Engine) -> Result<Browser>;
pub async fn connect_with(endpoint: &str, engine: Engine, opts: ConnectOptions) -> Result<Browser>;
```
- `endpoint` is the engine base URL: `http://host:9222` (CDP; the driver reads `/json/version` for the WebSocket URL), `ws://host:9222/session` (BiDi; sends `session.new`), or any `ws://` URL directly.
- Hostnames are resolved to an IP before connecting: Chromium rejects a `Host` header that is neither an IP nor `localhost`.
- `Engine {Chromium, Firefox, Moli, Lightpanda}`, `engine.protocol() -> Protocol {Cdp, Bidi}` (Firefox: Bidi; everything else Cdp, moli included), `engine.supports_screencast()`, `FromStr`.
- `ConnectOptions { timeout: Duration (default 30 s), layout: LayoutMode {Auto, Real, Dom} }`. `Auto` probes geometry per action.

## Types

- `Browser` (Clone): `engine()`, `protocol()`, `version()`, `default_context()`, `new_context().await`, `new_context_through(proxy).await` (an exit proxy of its own; `Unsupported` over BiDi), `disconnect().await`.
- `Context` (Clone): `id()`, `isolated()` (false when the engine has no isolated contexts and the default one is shared), `new_page`, `pages`, `cookies`, `set_cookies(&[Cookie])`, `storage_export() -> StorageState`, `storage_import(&StorageState)`, `close`.
- `StorageState { cookies: Vec<Cookie>, origins: Vec<OriginStorage{origin, local_storage: Vec<(k,v)>, indexed_db: Value}> }`, serde (camelCase). Cookies come from CDP `Storage.getCookies` / BiDi `storage.getCookies` (fallback `Network.getCookies` through a page where `Storage` is missing); local storage and IndexedDB through `evaluate` on every http(s) origin open in the context. Import opens a temporary page on `<origin>/robots.txt` per origin.
- `Page` (Clone):
  - navigation: `goto`, `url`, `title`, `back`, `close`, `id`
  - script: `evaluate(expr) -> serde_json::Value` (promises awaited; throws give `Error::Script`)
  - snapshot: `snapshot() -> Snapshot`
  - ref actions: `click(ref)`, `type_text(ref, text)` (replaces content), `select(ref, value)` (option value or label), `submit(ref)` (`requestSubmit`)
  - raw input, viewport pixels: `mouse_move`, `mouse_down(x,y,MouseButton)`, `mouse_up`, `mouse_click(x,y)`, `scroll(x,y,dx,dy)`, `key(name)`, `key_down`, `key_up`, `insert_text(text)`. Safe to call from a WebSocket handler (each call is one protocol round trip; the page handle is Clone and Send).
  - output: `screenshot_png`, `screencast() -> Screencast` (`next().await -> Option<Frame{jpeg,width,height}>`: the current frame first, then newer ones). Every viewer calls it for itself; they share one screencast, which starts with the first and stops after the last is dropped
  - waits: `wait_network_idle(timeout)`, `wait_for_text(text, timeout)`, `wait_for_ref(ref, timeout)`
  - diagnostics: `js_errors() -> Vec<JsError>`, `has_layout()`
- `Error` (non_exhaustive): `Unsupported`, `ElementNotFound`, `Protocol{code,message}`, `Timeout`, `Closed`, `Script`, `Connect`.

## Snapshot

`Snapshot { url, title, nodes: Vec<Node> }`; `text()` renders `- role "name" [ref=e3] [type=email] [autocomplete=...] [field=name] [disabled] value="x"`, two spaces per depth. `Node` carries `reference, role, name, value, tag, input_type, autocomplete, field_name, id, placeholder, href, depth, disabled, readonly, required, focused, checked, selected, expanded, level, in_frame, redacted`. The safety layer reads `input_type`, `autocomplete`, `field_name`. The walker never reads values of password, card (`cc-*`) or one-time-code fields: `value` is `None`, `redacted` true.

Refs are stamped as `data-periscope-ref="eN"`, stay stable while the element lives, and are never reused on a page. After navigation old refs are gone (`ElementNotFound`).

Helpers: `Snapshot::node_count()`, `text_len()`, `diff_from(&prev)`, and `snapshot_diff(&prev, &next) -> String` (`+` added, `-` removed, `~ old -> new` changed, `no changes`).

## Actions: real input or DOM fallback

With layout (nonzero `getBoundingClientRect`): CDP `Input.dispatch*`, BiDi `input.performActions`. Without (Lightpanda, moli without `--layout`): focus, native value setter plus `input`/`change` events, `element.click()`, `form.requestSubmit()`. `select` and `submit` are always DOM-level.

## Engine notes and limits

- Screencast: CDP `Page.startScreencast` + ack (Chromium, moli with `--layout`); Firefox polls `browsingContext.captureScreenshot`; Lightpanda `Unsupported`.
- Lightpanda: no layout, so DOM actions; `Target.createBrowserContext` may be refused, in which case `isolated()` is false.
- moli without `--layout` may report mock geometry; force `LayoutMode::Dom` if clicks miss.
- Firefox needs `--remote-allow-hosts`/`--remote-allow-origins` for non-local connections.
- Frames: same-origin iframes and open shadow roots are walked (`in_frame`); cross-origin iframes appear as an `iframe` node only. `pages()` for isolated contexts lists pages made through the handle.

## Current limits

- BiDi (Firefox) is a CDP-to-BiDi translation layer (`bidi.rs`). `back()` is emulated via `browsingContext.traverseHistory(-1)`; `insert_text` uses `document.execCommand`; screencast is JPEG polling with unchanged frames skipped. No real Firefox is exercised yet. CDP engines are complete.
- The default context's `id()` is `"default"`; contexts from `new_context()` carry the browser's context id.
- Raw input (`mouse_*`, `scroll`, `key_down`, `key_up`) needs real layout and returns `Error::Unsupported` on pages without geometry; use ref actions there.
- Tests run against an in-process fake CDP server (`src/testutil.rs`); no real browser is exercised yet.
