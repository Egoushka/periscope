# Audit: periscope v0 branch, 2026-12-08

Depth: quick (two code finders plus the lead's own checks; no multi-agent workflow). Code read at commit 38b4500; slice 2 (domain policy, hand-back condition) landed after it and was not audited. Machine-readable findings: `2026-12-08-periscope-v0.audit.json` (validated).

## 1. Bottom line

The code is built and passes its own tests, but **no real browser has ever been driven by it and CI had never run**: every test uses a fake. Two things would have stopped first use outright: the UI cannot sign in to the real backend, and the end-to-end tests do not exist. The security model has a hole that matters for the card flow: the lower-privilege agent token can drive, watch and type into any session, including one where a card is being typed.

Counts: 11 to fix now, 7 minor, 7 to build, 3 bets, 4 skipped. Run is incomplete: 4 areas were not read (section 8).

## 2. Last audit's yield

None; this is the first audit of this repo.

## 3. Fix now

Each item was checked by the lead against the cited lines unless it says otherwise.

1. **The agent token can drive any session** (high, M). The token tier is checked only when a session is opened. After that any valid token can click, type, read or close any session, including a signed-in one opened with the owner token; `GET /api/sessions` lists every id. Evidence: `crates/periscope/src/manager.rs:425` (`agent_page` checks hand-off state only). Fix: record who opened the session, refuse a lower tier on every tool and route.
2. **The agent token can watch and type during a hand-off** (high, S). The live socket sends frames to any token and ignores who is calling; the REST screenshot skips the "page withheld" check. A reader agent could see the card and CVV as they are typed. Evidence: `routes.rs` `live_socket` (`_c: Caller` unused), `screenshot`. Fix: owner token only for live view, screenshot, take over and hand back.
3. **Fetches and navigation reach internal addresses** (high, M). Only the URL scheme is checked. The control plane will fetch the cloud metadata address, private-network hosts and the engines' own unauthenticated debugging port (`http://chromium:9222`), directly or through a redirect; real-engine `navigate` has no filter, so `file://` goes through. Evidence: `fetch.rs:412`, `fetch.rs:402`; grep for any address check found none. Fix: resolve, refuse non-public addresses on every hop, deny internal ranges by default in the session's domain policy.
4. **The UI cannot sign in** (high, M). Every `/api` route needs a token header. The UI sends none, has no token screen, and a browser WebSocket cannot set headers. Against the real backend every call returns 401. The contract says "no in-app auth", which contradicts the code. Evidence: `routes.rs:83`; no `authorization|bearer|token` anywhere in `ui/src`. Fix (decision taken): the control plane accepts the homelab sign-in proxy's identity header as owner, plus a same-origin cookie for local use; a UI end-to-end test covers it.
5. **Acceptance checks 1-5, 8, 9, 10, 13 have no test** (high, L). `crates/periscope-e2e` is a manifest, six fixture pages and an empty file. Forms on four engines, hand-off, profiles, isolation, escalation: none has run against a real engine. `docs/driver-api.md` says so itself.
6. **CI had never run** (medium, done in this audit). The branch existed only on the devbox. It is now PR https://github.com/Egoushka/periscope/pull/3. The first push conflicted with `main`, and GitHub skips workflows on a conflicting PR (0 workflows registered); main is now merged in. The first run's result was not in when this was written.
7. **The "no Playwright" check fails on our own comments** (medium, S). `crates/periscope-driver/src/lib.rs:2` and `crates/periscope/src/profiles.rs:1` contain the word. Found by the finder; first hit known to the lead.
8. **The fetch tier crashes on some pages** (medium, S). `fetch.rs:37` cuts 12 bytes after an `&`; when the cut lands inside a non-ASCII character the request panics. Example: `&amp;` followed by accented letters.
9. **`wait_for` can probe a withheld page** (medium, S). After a hand-back on a sensitive page the snapshot is withheld, but `wait_for` still reads the page text, so "found" versus "timed out" leaks it. Evidence: `mcp.rs:363`.
10. **The card and password refusal misses real fields** (medium, S). Only `input`, `textarea`, `select` count, and only name, id and placeholder are read. A field built from an editable `div`, or labelled only by `aria-label` or a `<label>`, is typed into. Evidence: `safety.rs:71`, `safety.rs:88`.
11. **Nothing expires or is capped** (medium, M). No idle-session expiry; a hand-off nobody answers waits forever; `wait_for` timeout and fetch body size are unbounded; an evicted session leaves its last page tree in memory. Evidence: grep for expiry found only memory-pressure eviction; `fetch.rs:418`.

### Minor

- The action log stores full URLs including query strings (low). A redacting helper already exists at `handoff.rs:134`.
- Chromium and Firefox run with their own sandbox off (low); the container is the only wall around a page exploit.
- The control-plane service has no healthcheck in compose (low).
- **Needs validation**: a hostile page may reach the engine's debugging port (`engined/main.rs:88`, `proxy.rs:57`). Missing fact: a run against a real chromium container.
- **Needs validation**: one lock held across engine calls stalls every route when an engine is slow (finder's claim, `manager.rs` open/escalate). Missing fact: a read at the current head.
- **Needs validation**: the hand-off notification has never been seen to arrive (`manager.rs:449`, errors swallowed, no test).
- **Needs validation**: image pins (`rust:1.100.1`, four engine versions and hashes, Firefox flags) have never been built. Missing fact: the first CI image build.

## 4. Build

1. **Homelab deploy with a health probe** (M). Acceptance check 6; nothing exists yet. Signal: probe green, `ws wired periscope` passes.
2. **File upload, page dialogs, real tabs** (M). Applying to a program (check 7) needs a CV upload; `tabs` always reports one tab (`mcp.rs:364`). Signal: those tool calls in the action log.
3. **Agent switch-over** (S). Register the MCP server in `context/ai-setup` and put a client config in the README. Signal: `session_open` calls per day.
4. **Profile backup and key rotation** (M). Saved sign-ins sit in one volume under one key with no restore path. Signal: a restore test in CI.
5. **Metrics and alerts** (S). Sessions, escalations, refusals, hand-off wait, engine restarts into the existing Grafana. Signal: a dashboard with data.
6. **Remaining research slices, then the UI pass on Fable** (M). Hand-off notification with approve/deny, challenge detection, diagnostics tool.
7. **Build-speed setup** (S). Asked earlier, not started. Signal: build times in the PR body.

## 5. Wild (bets, spike only)

1. **Enforce the domain policy below the browser.** Engines on a network whose only way out is a small allow-listing proxy in the control plane. Plausible because the in-browser filter is untested live and Firefox refuses policies. Spike: one compose network and a proxy, half a day.
2. **Injection fire drill in CI.** A fixture page with a planted instruction; the test fails if any tool output carries it outside the untrusted wrapper. Spike: one fixture, one test.
3. **Saved-page corpus.** Five saved real pages; CI prints snapshot size and token cost per engine. Check 10 measures one toy form only.

## 6. Skip

- Stealth, fingerprint spoofing, CAPTCHA solving: ruled out by the research report.
- Pinning base images by digest now: engines are already hash-pinned.
- Accounts and roles: one owner; two token tiers are enough once sessions have an owner.
- A CHANGELOG file: PR titles are the release notes.

## 7. Already exists or planned

- Domain allow/deny lists and hand-back conditions: landed after the audited commit.
- Scoped snapshots and the token meter: commit 38b4500.
- Share link, per-site notes, trust ladder, recording: in `docs/research/agent-browser-ideas.md`.

## 8. Coverage and unknowns

10 of 17 units covered. Not audited:
- `profiles.rs` (encryption, profile names) and `handoff.rs` races: the finder hit the cost guard first.
- `periscope-driver` (CDP, BiDi, input) and `adapter.rs` (real profile save/load, cookies across escalation): not read; only a real engine run settles them.
- `fetch.rs` lines 140-385 (the HTML reader).
- UI look and mobile layout: left to the UI pass.
- Slice 2 code (domain policy, hand-back condition).
- Live system: nothing is deployed.

UNKNOWN: the usage governor's current level. `ws limits` did not show it; the last value seen was "hold", 65% of the 7-day window.

The free-model route was tried first for both finders: one answer was fabricated (it read no files) and was discarded, the other refused to start.

## 9. Needs Yehor

Nothing physical. Decision taken without asking: UI sign-in goes through the homelab proxy's identity header (item 4).

=== audit ===
target: Egoushka/periscope branch v0 @ 38b4500
date: 2026-12-08
items:
- id: agent-token-drives-any-session  tier: fix  status: proposed  signal: n/a
- id: live-view-open-to-agent-token  tier: fix  status: proposed  signal: n/a
- id: ssrf-no-address-check  tier: fix  status: proposed  signal: n/a
- id: ui-cannot-authenticate  tier: fix  status: proposed  signal: n/a
- id: e2e-tests-missing  tier: fix  status: proposed  signal: n/a
- id: ci-never-ran  tier: fix  status: built Egoushka/periscope#3 (first run pending)  signal: n/a
- id: check11-false-positive  tier: fix  status: proposed  signal: n/a
- id: fetch-entity-panic  tier: fix  status: proposed  signal: n/a
- id: wait-for-reads-withheld-page  tier: fix  status: proposed  signal: n/a
- id: card-refusal-gaps  tier: fix  status: proposed  signal: n/a
- id: no-expiry-unbounded  tier: fix  status: proposed  signal: n/a
- id: homelab-deploy  tier: build  status: proposed  signal: probe green, ws wired periscope passes
- id: file-upload-dialogs-tabs  tier: build  status: proposed  signal: tool calls in the action log
- id: agent-switch-over  tier: build  status: proposed  signal: session_open calls per day
- id: profile-backup-key-rotation  tier: build  status: proposed  signal: restore test in CI
- id: metrics-and-alerts  tier: build  status: proposed  signal: dashboard with data
- id: remaining-report-slices  tier: build  status: proposed  signal: tools used in the action log
- id: build-speed-setup  tier: build  status: proposed  signal: build times in the PR body
- id: policy-below-the-browser  tier: wild  status: proposed  signal: n/a
- id: injection-fire-drill-in-ci  tier: wild  status: proposed  signal: n/a
- id: saved-page-corpus  tier: wild  status: proposed  signal: n/a
=== end ===
