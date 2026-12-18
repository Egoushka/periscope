# Research: replacing Playwright and the browser agents wait for

Date: 2026-12-18. Owner ask: "also new features that do not exist", "more, put more research
in it, deeep", "research report - proceed with it's content" (2026-12-08), and the two-products
turn (2026-12-13). This note is the research pass for the 2026-12-18 run: what the owner's
suites actually use, what a Playwright replacement has to match, what the browser side needs
to be a daily browser, and what was measured on this box.

## 1. What the owner's suites use

Scan of the spec files in the four TypeScript repos (`node_modules` excluded; every
`<receiver>.<method>(` call counted, so hooks and both positive and negated calls are in):

| Suite | Spec files | Calls | Heaviest calls |
| --- | ---: | ---: | --- |
| wheelhouse `packages/ui` | 302 | 3954 | `getByTestId` 1757, `locator` 397, `evaluate` 196, `beforeAll` 160, `afterAll` 157, `poll` 131, `getByRole` 130, `screenshot` 104, `describe` 97, `waitForTimeout` 92, `newContext` 59, `route` 52, `on` 51, `addInitScript` 43 |
| wheelhouse `packages/atlas` | 65 | 973 | `getByTestId` 299, `poll` 201, `evaluate` 99, `waitForTimeout` 56, `getByRole` 54, `beforeEach` 35, `on` 30, `afterEach` 26, `waitForFunction` 20 |
| orchestrator `web/console` | 7 | 354 | `getByRole` 160, `getByText` 78, `getByLabel` 28, `locator` 17, `evaluate` 16, `beforeEach` 11, `describe` 10, `use` 10, `goto` 10 |
| nytka `labeler` | 2 | 82 | `locator` 30, `evaluate` 8, `post` 6, `goto` 6, `get` 4, `poll` 4, `waitForTimeout` 4, `setOffline` 4, `waitForFunction` 2, `on` 2 |

What this says:

1. **Locators and expectations are the bulk; role/name and test id dominate.** A replacement
   lives or dies on `getByRole` accessible-name computation, `getByTestId`, `locator`, and a
   retrying `expect`. Everything else is secondary and can be added by call frequency.
2. **Node-side glue matters as much as browser calls.** `beforeAll`/`afterAll` (317 in ui),
   `poll` (336 across ui/atlas/labeler), `waitForTimeout`, `route`, `on` events,
   `addInitScript`, `newContext`, `use`. A fast browser core with a thin Node surface that
   misses these is not a replacement.
3. **The runner contract is small.** `playwright.config.ts` fields actually used:
   `testDir`, `projects`, `use`, `webServer`, `workers`, `retries`, `timeout`, `expect`,
   `fullyParallel`, `forbidOnly`, `reporter`. The suite bodies run unchanged in Node; only the
   import specifier resolves to `@periscope/test`.
4. **Console is the first proof (T1)** because it exercises role/name, responsive projects
   (desktop/phone × dark/light), a `webServer`, request context, route, dialog and mobile
   overflow. It is 7 files and 123 tests after the 4 projects; once it is green, the remaining
   suites are mostly wider API coverage, not new architecture.

The spec (`docs/specs/2026-12-13-two-products.md` §3.2) chose the TypeScript package over
Rust-only ports because all 895 cases are TypeScript and his web UIs are TypeScript. The scan
supports that: a hand port would rewrite 4000+ call sites before the first number exists.

## 2. What Playwright actually does, and what must be matched

Sources: Playwright docs (`test-parallel`, `test-fixtures`, `browsers`), W3C WebDriver BiDi
editor's draft (2026-12-17), and the repo's driver/engine code.

### 2.1 Runner model

- Playwright runs **worker processes**, not worker threads. By default files run in parallel,
  tests inside one file run in order in one worker; `fullyParallel` or
  `test.describe.configure({ mode: 'parallel' })` parallelizes inside a file. Workers are
  shut down after a test failure to guarantee pristine state. Each test gets a fresh
  `BrowserContext`; cookies/storage never leak between tests.
- Our runner matches the observable contract: Rust `periscope-test run` discovers specs,
  starts/reuses `webServer`, spawns Node workers (`ts/src/worker.ts`) in a pool, hands out
  tests, applies retries, and reports list/JSON. Each Node worker talks JSON-lines to one
  long-lived `periscope-test serve` child which owns the browser and fresh contexts. Today
  the strict per-file ordering/workers-die-after-failure detail is not identical; T6 (two
  workers never share a context) is the check that matters for isolation.
- **Workers must be OS processes, not a shared event loop.** A hung `evaluate` or a page
  crash in one test must not take down another worker; process-per-worker also gives the
  runner a clean kill boundary (`kill_on_drop`, process group for `webServer`).

### 2.2 Driver seam and engines

- Playwright ships patched Chromium, Firefox and WebKit builds. That is a large maintenance
  programme (browser downloads, native patches, per-engine protocols). Periscope's bet is
  thinner: **CDP for Chromium**, **WebDriver BiDi as the standard seam for Firefox** (the
  W3C draft covers `browsingContext`, `script`, `network` intercepts, `input`, `storage`,
  `emulation`, `log` — enough for the test surface and for agents), and **WebKit via
  WKWebView** in the Mac app, not as a CI-heavy test engine in v1.
- The driver already exists for the agent product (`periscope-driver`), and the test library
  reuses the same page walker (`walker.js`) so a role locator and an agent snapshot agree on
  names. This is the main reason to build Test on the same core rather than wrap Playwright.
- The engine list for tests is intentionally small: Chromium over CDP now; Firefox is a
  later seam; WebKit is out of scope for Product 1 v1 (`spec §3.4`).
- A Chromium quirk found by the console suite: a Worker script request starts on the page
  session but finishes on the worker's session (and may be lost if the worker attaches
  late). The driver now sets `Target.setAutoAttach` with `waitForDebuggerOnStart`, enables
  `Network` on each child target and resumes it, and counts child-session network events
  in page idle. Without that, `waitForLoadState('networkidle')` hangs on pages that spawn
  workers.

### 2.3 Async / waiting model

- No built-in timing constants in the library: every wait is bounded by `Timeouts` the
  caller passes; the injected engine script re-checks on animation frames, mutations and
  visibility changes; Rust holds the deadline and cancels the script when it passes.
- Actionability order: attached → scrolled into view → visible → stable (same box three
  animation frames) → enabled → editable (fill only) → receives events (point not covered).
  Failures say which check was last.
- This is where the phone specs found a real bug: `scrollIfNeeded` only scrolled the element
  itself, not ancestor scroll containers, and a fixed footer could cover the click point.
  The fix (ancestor scroll containers + recenter when the hit point is blocked) is in
  `crates/periscope-test/js/engine.js`; the two phone start tests now pass in both real
  Playwright (after the orchestrator CSS `min-width: 0` fix) and Periscope Test.

### 2.4 What a Playwright replacement needs beyond the console suite (T2 list)

Ordered by measured frequency, from the scan:

1. `waitForTimeout`, `waitForFunction`, `expect.poll`, `expect(...).toEqual` /
   `arrayContaining` and other matcher forms.
2. Fixtures/`test.extend` or enough of the fixture object (`page`, `context`, `browser`,
   `request`, `baseURL`, `browserName`) and `test.use`/component project config.
3. `page.route` / `page.unroute`, request interception and `waitForResponse`/
   `waitForRequest`, `page.on('request'|'response'|'console'|'pageerror'|'dialog')`.
4. `context.setOffline`, `addInitScript`, `setViewportSize`, `reload`, `goBack`/`goForward`,
   multiple pages/popups per context, `page.request` API context.
5. Trace recording (`periscope-test trace check <file>`), screenshots + `toHaveScreenshot`
   baselines, JUnit reporter.
6. Library binding (`chromium.launch()` in `ts/src/index.ts`) for the two script repos
   (T8). `personal-website` and `kiwi` do not use the test runner.

## 3. What the browser product needs (Product 2)

From the owner's words and the two-products spec, the browser is not "another Chromium
wrapper"; it is the thing agents and he share all day. Research findings that shaped the
vision:

- **Engine on the Mac is WebKit (`WKWebView`), not an embedded Chromium.** Apple patches it,
  it is already on the machine, it brings passkeys/protected video/extensions. It has no CDP,
  so the Mac app implements the existing `PageDriver`/walker seam over the view; tabs that
  need Chromium can be moved to the hub (spec §4.3, §4.6).
- **Mac shell is Swift/AppKit, Rust core in-process.** The control plane (MCP, policy,
  audit, redaction, hand-off) is the same code on the Mac and the hub; only the window,
  sidebar, pasteboard, keychain, downloads, media and shortcuts are native.
- **Hub tabs** start as frames + input (v0 today), then H.264/WebRTC with audio, then
  text input as text (IMEs/dead keys) — each step measured before the next.
- **Safety model stays split.** Periscope Test has trusted test authors and links none of
  the safety layer; Periscope Browser treats pages as untrusted and refuses secret fields,
  masks card/CVV, records hand-offs. One product with a "test mode" flag was rejected
  because the flag becomes the attack.
- **The browser's acceptance is a table of daily-browser checks** (tabs, address bar and
  history, bookmarks, downloads, uploads, clipboard, passwords/passkeys, ad blocking, media,
  shortcuts, logins, accessibility) plus B1–B6 in the spec. Today none of those exist in v0
  — the research question "is ui of periscope exist?" was answered honestly: a web control
  plane exists, a usable browser does not.
- **Research on the wider agent-browser field** (`docs/research/agent-browser-ideas.md`,
  2026-12-08) found the gaps: effect preview / request-level approval (N1), information-flow
  guard (N2), injection fire drills (N3), evidence-bound answers (N4), point-and-tell (N6).
  These stay in the browser backlog; the test product does not carry the safety layer, so
  they do not block T1/T3.

## 4. Benchmark method and result (T3)

`periscope-test bench --against playwright <suite> --runs N --workers N --out <file>` runs
the same suite with both tools, alternating order each round, and writes
`docs/measurements/<date>-<suite>.md`. Method details are in that file:

- wall time from process spawn to exit (includes server start and browser launch),
- peak RSS by sampling the process tree's `VmRSS` every 100 ms,
- `/proc/loadavg` before and after each run,
- cases paired by file, project and title path; flake rate is cases that passed in at least
  one run and failed in at least one, skipping-only cases excluded,
- no pass mark set in advance.

Result file for this run: `docs/measurements/2026-12-18-console.md` (numbers quoted from it
are the measurement; this note does not duplicate them as prose that can drift).

What to watch in the result:

- wall-time spread under the same box load, and whether either tool leaves a server or
  browser process behind;
- peak RSS: the runner's Rust + Node worker set vs Playwright's Node + patched browser;
- stable failures: a case that fails every run on one tool is a parity bug to file, not a
  flake;
- flake rate on identical runs: if one tool's cases flake only there, that is a bug with an
  issue, per the spec.

## 5. Conclusions for the board triage

1. **The test-replacement architecture is validated on the first suite**; T1 is green on
   `web/console` (121 passed, 2 skipped, 0 failed with `--workers 3`). T2 (remaining suites)
   is now a coverage/API exercise, not a redesign.
2. **Keep one umbrella for two-products work**, with child tasks for (a) T2–T8 test
   coverage, (b) Browser B-a/B-b skeleton + WebKit tab. Old v0 asks are superseded by the
   2026-12-13 spec and should be closed with a link, not reopened as duplicate work.
3. **Some old asks belong to other systems** (Sonnet effort, free-model cooldown). They are
   already addressed outside periscope; drop them here with the evidence.
4. **Later parts** (flows, email masking, password rotation, accounts hub, extensions)
   stay in the browser backlog; flows reuse the test trace format, which is why T4's trace
   format comes before the browser's recorder.
