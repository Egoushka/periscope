# Vision

## What it is for

Two jobs on one core:

1. **Tests should be near-instant.** The owner's existing Playwright suites run much faster
   with the same checks, so feedback arrives in seconds, not minutes. Speed is the first
   product requirement and is judged by wall time against Playwright on the same box.
2. **Agents should use the internet for him, with him, and around the clock.** An agent can
   sign in to his accounts, use websites and do work while he is away; he can open the same
   session, watch, talk to it, take over or approve at any moment. Security is what makes
   that possible: pages are untrusted, agents are limited, secrets never reach them, and he
   stays in control.

## The problem

Two problems share one cause: browser automation is built around a test tool that grew into a
browser engine, and around agent browsers that cannot be trusted with a person's real
browser.

1. **Tests are tied to one vendor's stack.** The owner's seven TypeScript suites hold 895
   Playwright cases, over 5,300 browser/API calls in `packages/ui`, `packages/atlas`,
   `web/console` and `labeler` alone. Playwright ships patched browser builds and a private
   client protocol; a suite's speed, flakiness and stability are decided by that stack.
2. **Agents have no browser that is actually his.** A v0 control plane exists, but as a
   daily browser it has no tabs, address bar, history, bookmarks, downloads, uploads,
   clipboard, passwords, ad blocking or sound. Agents either use a black-box browser with no
   hand-off, or share a browser with no rules about which pages and secrets they may touch.

## What Periscope is

Two products on one core, in one repo (`docs/specs/2026-12-13-two-products.md`).

| | Periscope Test | Periscope Browser |
| --- | --- | --- |
| For | a test suite, a CI job | a person, with agents beside them |
| Shape | one Rust binary `periscope-test`, a Rust library, a TypeScript binding `@periscope/test` that runs existing `@playwright/test` specs | a Mac app (Swift/AppKit shell, Rust core in-process) and the hub it connects to |
| Holds state | none between runs | profiles, history, bookmarks, passwords |
| Safety model | test author is trusted; the page is theirs | the page is untrusted; the agent is limited; the person decides |
| Ships as | one binary, one package | one `.app`, one hub image |

Shared, built once: `periscope-driver` (CDP / WebDriver BiDi, page walker, refs, waiting),
engine launch and supervision (`periscope-engines`), and the `PageDriver` seam. Not shared:
the safety layer (`read_checked`, `acting_page`, redaction, hand-off). A test never pays for
a check it has no use for, and the browser's rules are never loosened to make a test pass.

## What this run proved

- **T1 is green.** `periscope-test run --workers 3` in orchestrator `web/console` runs the
  suite with its spec files unchanged except the `@playwright/test` → `@periscope/test`
  import: **121 passed, 2 skipped, 0 failed** across desktop/phone × light/dark. The two
  phone failures that remained were an orchestrator CSS bug (`min-width: 0` on the phone
  dependency select), proven by the same two tests failing under real Playwright until that
  fix; both now pass on both tools.
- **T3 has a method and a first measurement.** `periscope-test bench --against playwright`
  alternates tools on the same suite and box, records wall time, peak process-tree RSS,
  box load before/after, paired cases, flake rate and stable failures, and writes
  `docs/measurements/<date>-<suite>.md`. No pass mark is set in advance; a case that flakes
  only on Periscope is a bug with an issue. On 2026-12-18 `web/console` (`--workers 3`, 3
  runs each): Periscope median **98.0 s** (95.2–104.0 s) and **1.0 GiB** peak RSS vs
  Playwright median **157.9 s** (156.4–159.2 s) and **3.7 GiB**, both **0.0% flake** across
  121 pass/fail cases (2 skipped each), with no server or browser process left behind after
  the run (`docs/measurements/2026-12-18-console.md`).
- **98 s is a starting point, not the target.** The runner adds little overhead (sum of
  test times / 3 matches wall time), so the old default worker cap of 4 and the bench's
  `--workers 3` were leaving most of a 24-core box idle. The default is now half the
  logical cores, capped at 12: the same suite took **53.0 s wall** (50.0 s reported) at 12
  workers on a loaded box (load 23–40) versus 132 s at 3 workers at load 27. After replacing
  Playwright's per-analysis axe injection/blank-page round trip with an in-document cached
  axe shim (violations group by default, gzip report on the wire), making `networkidle`
  event-driven with a bounded quiet period, and clearing inflight requests on main-frame
  navigation, the full suite ran **22.565 s** and **23.990 s** wall at load ~10–13 with all
  checks kept (`docs/measurements/2026-12-18-speed-slice.md`). Target remains **≤15 s** on a
  quiet 24-core box with every check kept, then lower per-action and per-test cost.
- **The research is measured, not guessed.** `docs/research/2026-12-18-playwright-replacement.md`
  scans the real suites: role/name and test id dominate; Node-side hooks, `poll`,
  `waitForTimeout`, `route`, events, `addInitScript` and contexts are the next tier. That
  call-frequency order is the T2 list.
- **The old asks are triaged.** Board items are merged into one umbrella with child tasks
  for T2–T8 and the Mac app, old v0 asks are closed as superseded, off-topic items are
  dropped with evidence, and later parts stay in the browser backlog.

## Product 1: Periscope Test

- **A replacement, not a wrapper.** Same specs, same `test`/`expect` surface, same
  `playwright.config.*` fields the suites use. The test body runs in Node; locating, waiting,
  actions, tracing and scheduling are in Rust on our own driver. The suite keeps its text.
- **Waiting has no magic numbers.** Every wait is bounded by timeouts the suite passes; the
  injected page script re-checks on animation frames, mutations and visibility, and Rust
  cancels at the deadline. Actionability is attached → scrolled into view → visible → stable
  → enabled → editable → receives events, and a timeout names the last check.
- **Workers are processes with isolated contexts.** One Node worker per runner worker, one
  fresh `BrowserContext`/`Page` per test, one `periscope-test serve` child per worker.
  Default worker count is half the logical cores (1–12), overridable by config, env or
  `--workers`. The `webServer` starts in its own process group and dies with the run,
  leaving no preview or browser behind.
- **Engines are a seam, not a fork.** Chromium over CDP now; Firefox over WebDriver BiDi is
  the next seam; WebKit is not a test-runner engine in v1 (the Mac app drives the system
  WebKit instead). We do not fork a browser or speak Playwright's private server protocol.
- **It is judged by numbers.** Wall time median and spread against Playwright on the same
  box, peak memory, flake rate on identical runs, stable failures. No "feels faster".

## Product 2: Periscope Browser

A Mac app the owner can use as his main browser, and the same session an agent works in.

- **The window is native.** Swift/AppKit owns the sidebar, page views, menus, shortcuts,
  pasteboard, keychain, downloads, media, passkeys and the system WebKit (`WKWebView`) tab.
  The Rust control plane runs in-process on a user-only Unix socket; MCP, policy, audit,
  redaction and hand-off are the same code as on the hub.
- **A tab has a home.** On the Mac it is the system engine; on a hub it is a streamed
  Chromium tab watched from the Mac; on a busy box it can be moved ("keep going while I
  close the lid", or "this site needs Chromium"). A move carries address, scroll and that
  site's storage, reports a forced sign-out instead of looping, and never moves a passkey.
- **Agents are limited by default.** Agents see a tab only when it is shared or opened for
  them; page text is untrusted; secret fields are never read; writes need the `act` policy;
  card and one-time code are typed by the person; hand-off is a native moment, with teal
  meaning only "the person is in control".
- **It gets to a main browser in the open.** Tabs, address bar, history, bookmarks,
  downloads, uploads, clipboard, passwords/passkeys, ad blocking, media, shortcuts, lasting
  logins and accessibility each have a machine check (B-tabs … B-a11y in the spec). A day
  counter the app keeps locally makes "main browser" a reading, not a claim.
- **Later parts keep his earlier asks:** recorded flows (a trace that can be replayed),
  email masking, password rotation, accounts hub, extensions, other people and a paid plan.
  Flows reuse Periscope Test's trace format, so T4's trace comes before the browser's
  recorder.

## What it will not do

- Convert code or suites by hand: the TypeScript binding is the bridge; Rust-native tests
  are first-class but not required.
- Ship a "test mode" flag on the browser that disables the safety layer.
- Fork or patch Chromium/Firefox/WebKit, or wrap Playwright's private protocol.
- Claim equivalence for suites or pages it has not run. Every report states what was
  measured and what was not (the T2 list starts as "missing calls", not "compatible").
- Call WebKit a CI test engine or promise video/component testing/codegen in Product 1 v1.

## What's next

1. **T9 speed first**: keep the suite green while driving `web/console` toward ≤15 s on a
   quiet 24-core box. Default worker scaling, the in-place axe shim and event-driven
   `networkidle` are done; the paired bench measured 27.7 s vs 133.8 s median wall
   (0.0% vs 3.3% flake) at load ~35–58. Next: bench on a quiet box, cut the longest test
   and per-action/test setup cost, then re-run the paired bench.
2. **Request kernel** (`docs/specs/2026-12-18-request-kernel.md`): one request -> resource
   primitive shared by Test and Browser (typed extraction, session-scoped identity and
   policy, cache/coalescing/budgets, federated search over configured sources and the
   session graph, render/hand-off continuation). K1–K4 landed (`request` and `search`
   MCP tools, markdown-first discovery, per-person sources, per-session cache with
   revalidation/coalescing and named budgets); build K5 and K6 next on local servers.
   Web Bot Auth and WebMCP bridges exist as internal prototypes in
   `webbotauth.rs`/`webmcp.rs`, not exposed as MCP tools until the owner answers the open
   questions. The browser-technology survey
   (`docs/research/2026-12-18-browser-technology-landscape.md`) lists what else to wrap
   (`hickory-resolver`, `feed-rs`/`dom_smoothie`, `moka`/`singleflight`, `tantivy`, Web Bot
   Auth, WebMCP/annotations, `adblock-rust`, `webrtc-rs`) and the inner-logic ideas.
3. **T2**: run `labeler`, `packages/atlas`, `packages/ui`; close the missing-call list in
   frequency order (`waitForTimeout`, `waitForFunction`, `expect.poll`, route/events,
   fixtures, `beforeAll`/`afterAll`, `page.request`, screenshots baseline).
4. **T4–T8**: trace for a failing test, route/waitForResponse test, context isolation test,
   self-hosted CI on Periscope Test, library scripts in `personal-website` and `kiwi`.
5. **B-a / B-b**: Mac app skeleton with hub sign-in and one live session, then the WebKit
   tab behind `PageDriver` in the app's control plane.
6. **Then the browser's 4.5 table** in its order, video path, moves, and the later parts.

## How it is judged

- Product 1: T1–T8 in the spec; the bench files are the numbers, and stable failures/flakes
  are issues.
- Product 2: B1–B6 and the 4.5 table, each check run by a machine; security-relevant slices
  get an independent review in `docs/audits/` before landing.
- Both: the board is the record of what is planned, merged, dropped or added — one umbrella
  for two-product work, child tasks for concrete slices.
