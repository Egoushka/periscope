# Security gate: periscope control plane (PR #3, branch v0), 2026-12-08

Read-only review of `crates/periscope/src` and `crates/periscope-engined/src/proxy.rs` against `docs/contract.md`.
Scope: one party reaching what belongs to another, or a secret ending up where it can be read.

Verdict: FAIL. 0 high, 3 medium (F1, F4, F5), 5 low (F2, F3, F6, F7, F8). F4 is the one to settle first: if it validates on Firefox or Lightpanda it is high (one hostile page reads every person's sessions on that engine).

## Findings

### F1 (medium, CONFIRMED) Agent-tier bearer reads the page while the person is typing in a hand-off (REST snapshot / session view)

- Where: `crates/periscope/src/routes.rs:323-343` (`snapshot`), `routes.rs:250` (`get_session`), `manager.rs:584-587` (`page`), `manager.rs:541` (`get`).
- Who: the person's own agent (per-person `pst_` token, or `PERISCOPE_AGENT_TOKEN`), Agent tier. Per-person tokens work on `/api` (`auth.rs` `authenticate_request` tries bearer first; `routes.rs:90`).
- Sequence: agent opens a read session (`session_open`), calls MCP `handoff` (reason e.g. "log in"), person takes over in the live view and types. Meanwhile the agent polls
  `GET /api/sessions/{id}/snapshot` with its bearer. The handler checks only `visible` (person + tier) and the hand-back blocklist (`is_blocked`); it never checks `handoff.agent_may_act()` (MCP tools do, via `agent_page`, `manager.rs:590-598`). The blocklist is filled only at hand-back (`handoff.rs:242-247`), so during `Human`/`NeedsYou` the page is not blocked.
- Obtains: the live page text the person is working on (account pages after sign-in, non-sensitive form values such as user name, address, OTP codes shown on screen, recovery codes); `GET /api/sessions/{id}` also returns the full `url` including query and fragment (`manager.rs:520`, OAuth `code=`, reset tokens). Fields the page marks sensitive stay `[value-hidden]` (driver), so passwords/card numbers themselves are not exposed. Contract (Limits): "the agent never gets back a page the person may be half way through".
- Fix: in `routes.rs::snapshot` (and the session view's `url` for `Tier::Agent`), refuse with 409 unless the session's hand-off state lets the agent act, e.g. route through a `Manager::agent_view(who, id)` that applies `agent_may_act()` when `who.tier == Agent`; return `origin_path(url)` instead of the raw URL to the Agent tier.

### F2 (low, CONFIRMED) Session view returns the full URL of a page withheld after a sensitive hand-back

- Where: `manager.rs:520` (`view` -> `url`), served by `routes.rs:246-251` and the MCP `session_open` output path.
- Sequence: after a card/password hand-back the MCP `handoff` result deliberately returns only `origin_path(url)` (`mcp.rs:459-461`) and snapshot/screenshot are withheld, but the Agent-tier `GET /api/sessions` / `GET /api/sessions/{id}` still return `url` with query and fragment.
- Obtains: query strings of the withheld page (payment session ids, tokens in redirect URLs).
- Fix: when `blocks.is_blocked(url)` (or for any Agent-tier caller) return `handoff::origin_path(url)` in `SessionView.url`.

### F3 (low, CONFIRMED) `select` / `fill_form` value reaches the action log through the driver error

- Where: `crates/periscope-driver/js/walker.js:269` (`throw new Error('NO_OPTION ' + value)`), surfaced through `Error::Script` -> `guard(e)` (`mcp.rs:65`) -> `after_write` outcome `failed: {e}` (`mcp.rs:262-264`) -> `audit.rs` `record` (persisted JSONL; `scrub_urls` only cuts URLs).
- Sequence: agent calls `select` (or `fill_form` on a `<select>`) with a value that matches no option; the error text including the value is stored in `<root>/audit/<session>.jsonl` and returned by `GET /api/sessions/{id}/actions`.
- Obtains: the value the agent tried to choose (personal data in a form); contract (Owner data) says "select never logs the chosen value". Same person, so not cross-person; it is a secret-at-rest leak.
- Fix: throw `NO_OPTION` without the value in `walker.js:269` (the agent already knows what it sent).

### F4 (medium, NEEDS VALIDATION) Hostile page reaches the engine's own unauthenticated debugging port, which accepts any Origin

- Where: `crates/periscope-engined/src/engine.rs:22-24` (Chromium `--remote-debugging-port=9224 --remote-debugging-address=127.0.0.1 --remote-allow-origins=*`), `engine.rs:43-48` (Firefox `--remote-allow-hosts localhost,127.0.0.1 --remote-allow-origins *`), `engine.rs:55,64` (Lightpanda/moli serve on 127.0.0.1); page-request filter `crates/periscope/src/netpolicy.rs:150-166` (`check_request`).
- The engined token (`proxy.rs:101`) guards only the public :9222. The real debugging port 9224 listens on the engine's loopback with no token, and every engine is told to accept WebSocket upgrades from any Origin. A page running in that engine is on that loopback.
- Gaps on the page side: `check_request` blocks the literal `127.0.0.1` but not the name `localhost` (or `*.localhost`), and the CDP `Fetch` filter does not see WebSocket handshakes at all, so `new WebSocket("ws://127.0.0.1:9224/...")` from page JS is not filtered on any engine; Firefox has no filter (contract gap).
- Sequence (hostile page, one person's session): page JS opens a WebSocket to the engine's loopback debugging endpoint. Firefox: `ws://127.0.0.1:9224/session` needs no id (`periscope-driver/src/bidi.rs:1,42`). Lightpanda: CDP WebSocket at the root path. Chromium: `/devtools/browser/<guid>` needs the GUID, which a cross-origin page cannot read from `/json/version` (no CORS), so Chromium is likely not exploitable.
- Obtains if it connects: control of the whole engine process, which holds every person's sessions on that engine (one browser, one context per session, `adapter.rs:61-62`): other people's cookies, page content, typed input. That is the largest cross-person path in the design.
- Missing facts: (a) Firefox allows one BiDi session; does a second `session.new` fail while the control plane holds one, and can a page grab it after a control-plane restart? (b) Does Lightpanda/moli expose a page-side `WebSocket` API and check Origin on its CDP server?
- Smallest fix: drop `--remote-allow-origins` / `--remote-allow-origins *` entirely (the engined proxy already refuses requests carrying `Origin`, `proxy.rs:49-51`, and the control plane sends none, so Chromium/Firefox accept it with no Origin flag). Add `localhost`, `*.localhost` and the control plane's own service name to the refused names in `check_request`.

### F5 (medium, CONFIRMED) Every member's hand-off reason goes to the operator's single notify URL

- Where: `crates/periscope/src/manager.rs:643-651` (`request_handoff`), `PERISCOPE_NOTIFY_URL` is one process-wide value.
- Sequence: member B's agent calls MCP `handoff(session, reason="enter the card for the flight to X")`; the control plane POSTs `{session, reason, url}` to the operator's notify endpoint (Yehor's), without naming the person.
- Obtains: the Admin/operator receives every member's hand-off reasons (agent-written free text about the member's task, URLs scrubbed only of query) and session ids. Contract: an Admin "never reads another person's data". It also means B is never notified, and the operator gets a link to a session he cannot open.
- Fix: send the notification only when `s.person == people::BUILT_IN` until a per-person notify target exists (or make the URL per person in `people/<p>/`).

### F6 (low, CONFIRMED) Navigate refusal reveals internal addresses to any agent

- Where: `crates/periscope/src/netpolicy.rs:185` (`"{d} resolves to non-public address {a}"`), returned to the MCP caller (`mcp.rs` navigate, `navigation refused: ...`).
- Sequence: a member's agent calls `navigate` with `http://periscope/`, `http://grafana/`, other compose names or internal DNS names; the error names the private IP each resolves to.
- Obtains: a map of the operator's internal network (which names exist, their addresses). No content.
- Fix: return "resolves to a non-public address" without the address.

### F7 (low, CONFIRMED) Live socket keeps streaming and accepting input after logout / cookie expiry

- Where: `crates/periscope/src/routes.rs:373-419` (`live`, `live_socket`); auth is checked only at upgrade (`routes.rs:90-99`).
- Sequence: the person signs in on a shared machine, opens the live view, presses log out (`POST /api/logout`, `routes.rs:125-132`) or the cookie expires; the open socket is not closed.
- Obtains: whoever has that browser tab next keeps the live frames and, during a hand-off, can type. Same-person data to a later party at the same screen.
- Fix: keep the cookie id in `Caller` for ambient sockets and close the socket when `session_valid` stops holding (check on each received message and on a timer of `login_life`), and close all sockets of that cookie in `logout`.

### F8 (low, NEEDS VALIDATION) Profile files are not bound to their person

- Where: `crates/periscope/src/profiles.rs` `Envelope {format, name, state}`; one age identity for all people (`ProfileStore::scoped` clones the same key).
- Sequence: anyone who can write under `/data` copies `people/a/profiles/bank.age` to `people/b/profiles/bank.age`; B's `session_open(profile="bank")` loads A's cookies (the name check passes).
- Obtains: A's signed-in sessions in B's browser. Needs filesystem write to `/data` (operator, backup restore, a future import feature); not reachable through the API today.
- Fix: add `person` to `Envelope` and refuse on mismatch in `load`.

## Area-by-area trace

1. Manager ownership (CONFIRMED pass apart from F1/F2). Every REST route and MCP tool that takes a session id goes through `visible`/`visible_mut` (`manager.rs:144-150`, `seen_by` `manager.rs:178-180`) before any effect. Id-only helpers and their call sites:
   - `meter`: `mcp.rs:193` via `metered`, always after `page`/`agent_page`/`open` in the same handler; `routes.rs:341` after `page` (`routes.rs:324`).
   - `blocked_note`: `mcp.rs:203` (`view`, after `view_inner` succeeded `page()`), `mcp.rs:290` (navigate, after `agent_page` `mcp.rs:286`).
   - `record`: `mcp.rs:264` (`after_write`, every caller did `agent_page` first), `mcp.rs:366` (screenshot, after `agent_page` `mcp.rs:355`), `manager.rs:697` (`check_done`).
   - `check_break`: `mcp.rs:293`, after `agent_page`. It may call `escalate` with the session's own opener.
   - `escalate`: `manager.rs:617` (`takeover`, after `visible`), `check_break`.
   - `activity`, `wait_handback`, `check_done`, `expire_handoff`: only in MCP `handoff` (`mcp.rs:432-454`), after `request_handoff` checked `visible_mut` (`mcp.rs:426`).
   - `is_blocked` takes `who`; `blocked_by_id` only inside `check_done`.
   - `snapshots` map: keyed by session id (`random_id(16)`, 128 bit, never reused); written in `view_inner` after `page()`, removed in navigate/handoff/close after checks.
   The check-then-id pattern has no cross-person race because ids are never reused. Tier: takeover, handback, screenshot, profiles, live need `c.owner()`; `close?save_profile` and MCP `session_close(save_profile)` refuse Agent; `may_open` refuses Agent profile/act. Eviction (`decision_for`, `manager.rs:286-288`) only offers the caller's own sessions. `GET /api/admin/people` needs ambient + Admin + Owner and returns counts only.
2. Paths (pass). `valid_person` blocks `/`, `..`, leading dot; proxy users and token dirs are validated; `owner` cannot be claimed by the proxy (`auth.rs:38`). Built-in `owner` uses `/data/{profiles,audit}`; others `/data/people/<p>/{profiles,audit}`; owner's own tokens sit in `/data/people/owner/tokens.json` (no other person can be named `owner`). Profile names `valid_name`, session ids filtered in `AuditLog::persisted`. Dirs 0700, files 0600 via `write_private`. Symlink planting needs filesystem access (not reachable from the API or engines, which do not mount `/data`).
3. Sign-in (pass). Proxy header ignored unless `X-Periscope-Proxy-Secret` matches (constant-time); header value must equal a configured user. Bearer tokens: owner/agent compared constant-time, per-person tokens SHA-256 of a 256-bit random token. Cookie: server-generated 256-bit id, HttpOnly, SameSite=Strict, no fixation. Origin check on every ambient non-GET and upgrade; `logout` checks it when a valid cookie is present. Token routes need ambient. Login delay is per request, not serialised, so parallel guessing is unthrottled; only matters if `PERISCOPE_OWNER_TOKEN` is low-entropy (not a finding). The built-in `PERISCOPE_AGENT_TOKEN` carries `Role::Admin` (`auth.rs:116-118`) but every admin check also needs ambient + Owner tier, so no effect.
4. Profiles (pass apart from F8). Key from `PERISCOPE_PROFILE_KEY`, one key for everyone, encryption before write, no plaintext on disk, no API returns profile contents; list/save/load/delete are scoped to `who.person`; Admin has no profile route for others.
5. Content and secrets in outputs: F1, F2, F3, F5, F6. Audit fields pass `scrub_urls`; `type` logs length only; no `tracing` of content found.
6. Live WebSocket (pass apart from F7). Owner tier and `visible` before upgrade; ambient upgrade needs Origin; input only when `input_allowed`, same `who`; agent tier cannot open it. Frames after hand-back go only to the same person's Owner tier.

## Not reached

- `crates/periscope-driver` beyond the `select`/`type_text` error path and the BiDi session path: the Chromium `Fetch.requestPaused` filter itself, sensitive-field detection in `walker.js`, and whether `screenshot` withholding holds for every sensitive field type.
- `fetch.rs` (fetch-tier resolver and redirects), `escalation.rs`, `capacity.rs`, the UI under `wwwroot`, and the compose/network files in `personal/homelab` that the Network/Engine boundary sections depend on.
