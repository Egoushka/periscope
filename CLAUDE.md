# periscope

A browser that an AI agent drives over MCP while a person watches live and can take over. The rules an agent and a person can rely on are in `docs/contract.md`; the design is in `docs/superpowers/specs/`.

## Layout

`crates/periscope` control plane (REST, WebSocket, MCP at `/mcp`) | `crates/periscope-driver` CDP and WebDriver BiDi, page script in `js/walker.js` | `crates/periscope-engined` engine supervisor and exit proxy | `crates/periscope-e2e` end-to-end tests on real engines | `ui/` Angular.

## Building and testing

- Devbox has no Docker, no rustfmt and no curl. Release builds and images are built only in CI; images are published on a `v*` tag.
- Devbox Rust: `source /home/node/work/.devbox/env-rust.sh`, set `CC` and `AR` to the wrappers in `/home/node/work/.devbox/tmp/ccw/`, `CARGO_BUILD_JOBS=2`, and a target dir per crate under `/home/node/work/.devbox/tmp/` (one shared target dir makes the crates rebuild each other).
- Fast tier: `cargo test -p periscope -p periscope-driver` and `npm test` in `ui/`. The end-to-end suite runs in CI on all four engines.
- Lightpanda and moli run on the devbox without Docker, so an engine-specific failure on those two can be reproduced locally.

## Engine gotchas

- Lightpanda holds one browser context per connection.
- Lightpanda does not move focus to a field when its label is clicked; tests must target the field, not the label.
- The engine has one clipboard for all sessions. Copy, cut and paste key chords are dropped in the driver (`input::uses_clipboard`); do not add a path that sends them.
- Typed text is sent only when the named element holds focus; a label is not a field.

## Security rules that code must keep

- Anything that shows an address to an agent, a log or a notification goes through `safety::redact_url`, `handoff::origin_path` or, for a withheld or person-driven page, `handoff::origin_only`. `origin_path_raw` is for comparing only.
- Every agent read goes through `read_checked` in `mcp.rs`; every agent write goes through `acting_page`.
- The person's input goes through `Manager::input`, which records the page before the event is sent.
- A security change gets an independent review; reports are in `docs/audits/`.

## UI design check

`ui-gate check` reads a screenshot and a source directory (pass `--src ui/src`, a single `.ts` file is not read). Rules that have failed before: clipped text counts as truncation (`.sr-only` uses clip-path, no `overflow: hidden`); no `margin: auto` on flex children; at most two small monospace labels per screen; spacing on a 4 px grid (a checkbox needs `margin: 0`). Teal means only "the person is in control".
