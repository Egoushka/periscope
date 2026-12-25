# Periscope: review and plan

Written 2026-12-23 from a read-only review of the whole repository; approved the same day ("let's do it all").
Sections 1 to 4 are that review as written, so their line numbers and "uncommitted" notes describe 2026-12-23.
Progress is in section 6.

## 1. Goals and needs

Periscope is not one product; it is **two products on one core**, and the plan should keep that boundary explicit.

### Product 1 — Periscope Test
Success means:
- Existing TypeScript Playwright suites run with the same specs, same `test`/`expect` surface, and only the import changed.
- **Speed is the first feature**, but it is judged by paired measurements: wall time, peak memory, flake rate, and stable failures against Playwright on the same box.
- Tests keep the trusted-author model: no browser-product safety layer, but clean context isolation, teardown, tracing, and reproducible CI.
- One Rust binary/runner plus one consumable TypeScript package (`@periscope/test`), with Chromium/CDP now and Firefox/BiDi as the next engine seam.
- Resource usage is bounded and observable: workers, browser processes, mock daemons, and web servers never survive a run, timeout, or cancellation.

### Product 2 — Periscope Browser
Success means:
- A real daily browser for the owner: native Mac/AppKit shell using system WebKit, plus hub-streamed tabs where needed.
- The shared agent/person session with hand-off, secret withholding, audit, redaction, profiles, and policy enforced below the browser.
- Eventually the daily-browser checklist: tabs, address bar, history, bookmarks, downloads/uploads, clipboard, passwords/passkeys, ad blocking, media, shortcuts, accessibility.

### Shared engineering needs
- Safety layer and test layer stay separate; only the driver, engine supervision, request kernel, and explicit shared primitives are reused.
- One request primitive and one network-policy implementation—not parallel versions that can drift.
- Honest capability documents and measurements; no claims beyond what CI and real suites have proven.
- Maintainable module boundaries, typed errors instead of panics, and CI that tests the products the repo actually ships.

---

## 2. Current picture

### What exists and has been proven
- Rust control plane, driver, engine supervisor, engine containers, and Angular control-plane UI exist.
- Four browser engines + fetch tier: `chromium`, `firefox`, `moli`, `lightpanda`, `fetch`; request kernel K1–K6 is implemented on paper and in code, including MCP `request`/`search`.
- Periscope Test has real suite wins:
  - `web/console`: **121 passed, 2 skipped**, measured **27.7 s vs 133.8 s** median wall time and **1.6 GiB vs 11.8 GiB** peak RSS in one paired run; another run with explicit workers was 98 s vs 158 s.
  - Atlas: **94/94 passed**.
  - nytka-labeler: **59 passed, 1 skipped**.
  - website smoke: all assertions held.
  - targeted wheelhouse UI: 4 files / 10 tests passed in an earlier small run.
- Recent test-library work is still uncommitted in `.claude/worktrees/test-library`: **22 files, roughly +2,400/-270 lines**, covering driver attach/resume, frames/workers, storage state, browser/context refactor, config env propagation, assertions, and API additions.

### What is not done or currently broken
- **Memory/teardown incident**: a 4-worker wheelhouse run reached ~28 GB and left ~100 test daemons alive. This is now the highest operational risk.
- `hub-restart-blank.spec.ts` still times out at `navigator.serviceWorker.ready`. The service-worker attach deadlock was fixed, but the registration path still needs verification against the real fixture/daemon instead of the synthetic server.
- T2 is incomplete: several Playwright APIs are still missing—frame/iframe locators, `routeWebSocket`, `page.clock`, `waitForEvent` for popups/downloads/filechoosers, `setInputFiles`, `tap`, `dispatchEvent`, and several click/input options.
- T4 is not built: `periscope-test trace` is explicitly a stub (`runner_cli.rs:1466-1467`); current tracing writes request-only JSONL, not a failing-action trace with before/after screenshots, network, console, and a checker/viewer.
- `@periscope/test` is still `"private": true`, has no build output, no `.d.ts`, no lockfile, no package tests, and exports raw `./src/index.ts`. T8 is only proven through a local symlink.
- CI has Rust workspace tests, Angular tests, lean checks, and control-plane e2e, but no dedicated job that runs a fixture suite through `periscope-test run`, typechecks/tests the TypeScript package, or proves T7/T8.
- Product 2 is not a daily browser yet: there is no Swift/Mac app code, no WebKit `PageDriver`, and the current Angular UI is an observer/control-plane UI, not a browser shell.
- `Firefox` has no request-level network interception, so its allow/deny enforcement is weaker than Chromium-family engines.
- `webbotauth.rs` (~944 lines) and `webmcp.rs` (~1,219 lines) exist but are only referenced from `lib.rs`—compiled into the binary while not exposed as tools.
- Docs are drifting: `docs/guide/index.md` still says 0.1.0 while Cargo/README say 0.1.1; `docs/test/library.md` still says there is no `goBack`/`goForward` although they are implemented.

---

## 3. Refinement: what to remove, replace, improve, add

### A. Remove

1. **Remove the test library's dependency on the whole control plane.**
   - `crates/periscope-test/Cargo.toml:9` depends on `periscope`, and `rpc.rs:22-25` imports control-plane `request`, `netpolicy`, `safety`, and `manager::estimate_tokens`.
   - Why: the test binary pulls in axum, rmcp, age, reqwest, DNS/feed/HTML dependencies, and safety code it does not own. It also makes test changes collide with browser-security changes. Extract the shared pieces instead of linking the full product.

2. **Remove the separate fetch-tier HTTP stack after moving it onto the request kernel.**
   - `crates/periscope/src/fetch.rs` still has its own `FetchPage`, `GuardedResolver`, redirect handling, timeout/body limits, and reqwest client; `request.rs` has `KernelResolver` and `Kernel`.
   - Why: the request-kernel spec says fetch is a read-only scope over the same transport, but the code still has two DNS guards, two redirect paths, and two limit systems that can diverge. Keep the HTML parser/extractor shared; delete the duplicate HTTP machinery.

3. **Remove duplicated network-policy logic between control plane and engine proxy.**
   - `crates/periscope/src/netpolicy.rs:112` (`is_public_ip`, `NetGuard`) and `crates/periscope-engined/src/egress.rs:63` (`ip_forbidden`, `name_forbidden`) are separate implementations.
   - Why: private-address blocking, loopback names, CGNAT, IPv6-mapped IPv4, and allow-list semantics are security-critical; two implementations will drift six months from now. One shared policy crate/module, tested on both paths, should be the single truth.

4. **Remove or feature-gate unexposed prototypes from the default product.**
   - `webbotauth.rs` and `webmcp.rs` are compiled but not wired anywhere except `lib.rs:20-21`.
   - Why: they add ~2k lines of unreviewed surface area and compile/binary weight while having no product behavior. Either finish them with tests/contracts and expose them behind an explicit flag, or move them to an experimental crate/feature that is not in the default build.

5. **Remove misleading/stale claims and dead stubs.**
   - Replace the `trace` stub, stale version text in `docs/guide/index.md`, and stale "no goBack/goForward" claims in `docs/test/library.md`.
   - Why: users and agents plan from these docs; inaccurate capability statements are worse than missing docs.

6. **Remove panic-based control flow from request/runtime paths.**
   - There are roughly 570 `unwrap` occurrences in `crates/periscope/src`, 210 in `periscope-driver`, 32 in `periscope-test`.
   - Not all are production paths, but unsafe lock unwraps and JSON/URL assumptions are a reliability and security problem. Use typed errors, recover poisoned locks deliberately, and reserve `unwrap` for tests/invariants with comments.

7. **Remove the confusing engine crate split, or make it intentional.**
   - `periscope-engines` owns local launch/supervision; `periscope-engined` owns container PID1, proxy, stats, and egress, while depending on `periscope-engines`.
   - Why: the overlap hides where lifecycle, proxy, and process-kill behavior actually live. Consolidating shared process/health supervision and naming the binaries/roles clearly will make engine work easier to audit.

### B. Replace / extract

1. **Replace `periscope-test -> periscope` with shared `periscope-core` / `periscope-request` / `periscope-net` crates.**
   - Split request/resource types, cookie jar, extraction/masking primitives, and network policy into shared crates with explicit scope capabilities.
   - Why: this matches the stated product split, removes safety/control-plane dependencies from the test binary, reduces compile/binary size, and makes the trusted-test versus untrusted-agent boundary a type/capability decision rather than a flag.

2. **Replace monolith files with domain modules.**
   - `crates/periscope/src/mcp.rs` is ~4,434 lines; `request.rs` ~3,632; `manager.rs` ~2,387; `crates/periscope-test/src/runner_cli.rs` ~1,475; `ts/src/api.ts` ~2,147; `ts/src/worker.ts` ~556.
   - Why: these files mix schemas, transport, business logic, and tests. Splitting by domain (MCP dispatch/tools; request transport/cache/extraction/resource/masking; session lifecycle; runner CLI/config/discovery/webServer/workers/reporters/bench/trace; TS Browser/Context/Page/Locator/Network/Expect/Worker/Fixtures) makes security review, targeted tests, and future changes far safer.

3. **Replace fetch tier with `Kernel` transport + read-only scope.**
   - Implement the fetch engine as a thin `PageDriver`/snapshot renderer over the request kernel. Keep `parse_html`/extraction shared, remove the second client/resolver/redirect code.
   - Why: one request primitive, one URL/header/limit policy, and less code to audit.

4. **Replace worker supervision and memory admission.**
   - `runner_cli.rs:221` spawns Node workers with `.kill_on_drop(true)` but no `process_group(0)`/process-tree kill; default worker count (`runner_cli.rs:512-520`) is half cores capped 12 and ignores free memory despite the spec saying cores + free memory.
   - Replace with: per-worker process group/session, kill whole group on completion/timeout/error/signal, wait for exit, detect/report surviving descendants, per-worker memory cap or runner budget, and memory-aware default workers. Add a regression test that kills a run mid-flight and asserts zero surviving daemons.
   - Why: this is the direct fix for the 28 GB / 100-daemon incident; `kill_on_drop` alone does not kill grandchildren.

5. **Replace the partial trace stub with the real T4 trace.**
   - Current trace is request-only JSONL plus `traceFile`; no action timeline, screenshots, network/console capture, failing action, checker, or viewer.
   - Build a versioned trace schema and `periscope-test trace check <file>`; include before/after screenshots, action target/result, network/console events, attachments, and scrubbing rules. Reuse this schema later for browser flows.
   - Why: T4 is an explicit acceptance gate and the future browser recorder depends on it.

6. **Replace the private raw-TS package with a real distributable.**
   - `ts/package.json` is private and exports `.ts`; there is no build, lockfile, typecheck, or test setup.
   - Add TypeScript build to JS + `.d.ts`, proper exports/types/files/engines/license metadata, lockfile, Node version declaration, version sync with Cargo, tests for the package/worker/axe shim, and `npm pack` install smoke in CI. Then publish/publish-dry-run to satisfy T8.
   - Why: consumers should not need to know the package’s source layout or be forced to run TS directly.

7. **Replace fragile axe optimization with a versioned, fallback-safe implementation.**
   - `ts/src/axe.ts` patches exact minified `axe-core` function strings. If axe changes minification, it silently falls back or stops optimizing.
   - Keep the fast path only when the exact shape is verified for the installed version; add tests against the pinned axe-core version, report when the fast path is inactive, and fall back to real `axe.run()` cleanly.
   - Why: optimization must not depend on brittle internal minified source matching without observability.

8. **Replace permissive/partial Playwright config handling with an explicit runner schema.**
   - Current runner reads a subset of fields and has no sharding, JUnit, `--project`, `--grep`, `--last-failed`, or full `test.extend`/fixture dependency behavior.
   - Define supported config fields and fail clearly on unsupported ones; add `testMatch`, `dependencies`, `outputDir`, `snapshotPathTemplate`, `grep`, `shard`, reporter arrays, and project filtering in a deliberate order.
   - Why: silent partial config support produces suites that appear to run but drop behavior—exactly the kind of parity surprise Periscope is trying to eliminate.

9. **Replace Firefox's policy gap with an explicit decision.**
   - Either implement WebDriver BiDi network interception and verify allow/deny/subresource enforcement, or mark Firefox as unsupported for policy-enforced/auto sessions and keep it for explicit trusted-path use.
   - Why: a weaker hidden policy path is a real security divergence and contradicts the engine capability table.

10. **Replace the driver/engine “reasonable hidden magic” with a capability matrix.**
    - Document and test per engine: protocol, context limits (Lightpanda one context), request interception, certificate/HTTP behavior, clipboard, sandbox flags, and policy enforcement.
    - Why: auto-selection must never choose an engine that cannot enforce the requested policy; bugs like Lightpanda's one-context refusal should be first-class capabilities, not scattered specialties.

### C. Improve

1. **CI should test the actual products, not only unit layers.**
   - Add jobs that:
     - run a small fixture spec suite through `periscope-test run` with real Chromium and assert isolation/retries/projects/webServer/timeout/trace;
     - typecheck and test `@periscope/test`, then install the packed artifact into a fresh fixture consumer (T8);
     - run the repo's own UI e2e suite on Periscope Test (T7);
     - verify kill/leak behavior and bounded resource cleanup.
   - Why: current CI runs workspace Rust tests, Angular tests, and control-plane compose e2e, but does not prove the new test product’s runner/package path end to end.

2. **Add a compatibility conformance suite.**
   - Use small fixture specs that run identically under Playwright and Periscope and report missing calls, behavior differences, and timeouts by API. Track a single generated capability matrix rather than hand-maintained docs.
   - Why: T2 is currently chasing gaps across many external suites; an in-repo conformance suite makes the missing-call list executable and prevents regressions.

3. **Measure speed properly and enforce resource hygiene.**
   - The 27.7 s vs 133.8 s result is promising, but it is one suite on a loaded box with different worker configurations across runs.
   - Add quiet-box benchmarks for console, Atlas, labeler, and wheelhouse UI; record worker counts/tool versions/browser args; sample process counts and RSS; report leaked processes; and identify the longest tests and per-action/setup costs. Keep the fail criterion on leaks/timeouts, not arbitrary speed thresholds.

4. **Refresh security and quality gates after the new surfaces.**
   - Last audit is 2026-12-08 and predates the request kernel, search, Web Bot Auth/WebMCP prototypes, and test-library sharing.
   - Add threat-model review for request-kernel policy/secrets, redaction, DNS pinning, header/cookie parsing, HTML masking, and test-vs-browser scope separation.
   - Add fuzz/property tests for URL parsing, header validation, cookies, redirects, HTML/markdown extraction, and masking; add pinned `cargo clippy` lints, `cargo audit`/`cargo deny`, license checks for bundled engines, and an injection fire-drill fixture.
   - Why: request and agent surfaces are where correctness bugs become security bugs.

5. **Strengthen observability and protocol robustness in the runner.**
   - Worker protocol currently uses stdout JSON lines and tolerates non-JSON lines by ignoring them; add a dedicated protocol channel/sentinel or validate framing so test stdout cannot be confused with control messages.
   - Add per-worker heartbeat/timeout diagnostics, structured failure causes, artifact retention, cleanup summaries, and deterministic exit codes. Why: leaks and hangs should be diagnosable from the runner output, not discovered by inspecting `/proc`.

6. **Fix documentation and release hygiene.**
   - Generate or check version strings (Cargo/Tag/npm/docs), update `docs/test/library.md` after each API batch, separate historical audits from current guidance, and make unsupported claims explicit (Product 2 is not yet a daily browser; Firefox policy limitation; T4/T7/T8 status).
   - Add a docs link/version check and a release checklist. Why: the repository’s strongest recent failures came from assumptions and stale docs, not just code.

7. **Exercise the Angular control-plane UI beyond API wrapper unit tests.**
   - Current UI specs cover mostly service/URL helpers. Add tests for sign-in, session creation, live view, hand-off, profiles, and accessibility using the control plane or deterministic fixtures. Why: the UI is the person’s control surface for hand-off; it deserves real behavioral tests.

8. **Improve the shared core boundary and dependency graph.**
   - Avoid `periscope-test` pulling `axum`/`rmcp`/`age`/`reqwest` indirectly; document crate dependency rules (`driver`/`engines`/`core`/`request`/`net` shared; `safety`/`manager`/`mcp` browser-control-plane only).
   - Why: compile/test times, binary size, and accidental cross-product coupling all improve; security review becomes bounded.

### D. Add

1. **Missing Playwright-compatible test APIs in measured frequency order:**
   - `frameLocator`/iframe locators and frame-scoped actions;
   - `page.waitForEvent('download'|'filechooser'|'popup')`, downloads and file chooser;
   - `page.routeWebSocket`, `WebSocket` client/server events, binary frames;
   - `page.clock` / fake time;
   - `setInputFiles`, `tap`, `dispatchEvent`, click/input options (`force`, `button`, `clickCount`, `delay`, `position`, timeout);
   - `test.extend` fixtures and fixture dependencies, `test.use`, `testInfo` attachments/annotations;
   - `toHaveScreenshot` baselines and pixel comparison;
   - full reporters (JUnit), sharding, `--grep`, `--project`, `--last-failed`.
   - Why: these are the concrete blockers found by the wheelhouse UI, kiwi, and Atlas suites; each should have a fixture test and appear in the conformance matrix.

2. **Trace viewer integration** in the Angular UI or a standalone artifact viewer, sharing the trace schema with future browser “flows.” Why: T4 requires a checkable artifact, and Product 2 plans to reuse trace format.

3. **Release and distribution automation:** an npm package publish path, binary releases/install docs, container image smoke, and version-sync checks. Why: the current product is proven only from a local worktree; shipping requires artifacts that consumers can install.

4. **Product 2 missing baseline features before calling it a browser:** tabs (currently one), uploads, dialogs, history/bookmarks/downloads, clipboard, passwords/passkeys, ad blocking, media, shortcuts, accessibility, profile restore/key rotation, metrics/alerts, and hand-off notification/approval testing. Add WebKit `PageDriver` + Mac shell only after the Test product is stable, or explicitly staff it as a parallel product.

5. **Request-kernel/product-2 follow-through:** resolve the spec’s open questions (§9): default search sources, account connectors, encrypted cache retention, and whether Web Bot Auth/WebMCP are exposed; add real local-server acceptance tests around each decision. Why: K1–K6 are implemented, but leaving these undecided leaves prototypes and defaults in limbo.

---

## 4. Recommended plan

### Phase 0 — stabilize the current branch (highest priority)
- Split and land the uncommitted test-library work in small commits; do not leave a 2.4k-line cross-cutting diff unreviewed.
- Fix worker process-group cleanup, memory-aware default worker count, and leak regression tests; this closes the safety gap exposed by the 28 GB incident.
- Re-run `hub-restart-blank.spec.ts` with the real fixture/mock daemon under `--workers 1`, then verify no leaked processes before any broader run.
- Hide/remove the temporary debug surfaces from production paths and update stale docs touched by the work.

### Phase 1 — shared foundation and quality gates
- Extract shared request/net core; remove `periscope-test`’s dependency on `periscope`.
- Unify fetch tier with the request kernel and unify network policy between control plane and egress proxy.
- Split the worst monoliths (`mcp.rs`, `request.rs`, `manager.rs`, `runner_cli.rs`, `api.ts`, `worker.ts`).
- Build the TS package, fixture runner tests, leak tests, and the conformance harness into CI.
- Implement real T4 traces/checker and refresh the security audit/fuzz gates.

### Phase 2 — finish Product 1 (T2/T3/T5–T8)
- Close Playwright API gaps in measured usage order and use the conformance suite to drive the missing-call list to empty.
- Pass wheelhouse UI, Atlas, labeler, console, website smoke, and kiwi-style library bindings with small, monitored runs; then benchmark on a quiet box with process/memory tracking.
- Add T5 route/response, T6 isolation, T7 self-hosted repo UI tests, and T8 published/npm-installed library smoke tests.
- Update docs/docs capability matrix and release packaging.

### Phase 3 — Product 2 / request kernel expansion
- Resolve open request-kernel decisions; wire or remove Web Bot Auth/WebMCP; finish search/account connectors.
- Decide Firefox policy parity (implement BiDi interception or narrow its advertised role).
- Start the Mac/AppKit + WebKit `PageDriver` shell and daily-browser features only after the Test product is stable, unless the owner explicitly prioritizes the browser sooner.

## 5. Decisions

| Question | Answer (2026-12-23) | What follows |
|---|---|---|
| Test or Mac browser first | Test | Phases 0 to 2 before the Mac app |
| Web Bot Auth and WebMCP prototypes | left to the builder | move behind a feature, out of the default build, until each has a tool and tests |
| Search sources, account connectors, cache retention | asked what to do | keep the shipped defaults: no third-party source, no account connector, memory-only cache |
| Firefox request interception | left to the builder | refuse Firefox for sessions that need an enforced allow-list; interception over BiDi comes later |
| `@periscope/test` on npm | yes | build output, types and a pack-and-install test first, then publish |
| Separate repositories for the browser and the test product | raised as an idea | extract the shared crates first (section 3, B1); while the test crate links the control plane a split would copy code |

## 6. Progress

- 2026-12-23: worker process groups, sweep on exit or signal, worker count from free memory, process-tree tests.
- 2026-12-24: click options, `dblclick`, `tap`, `and`, `dispatchEvent`, `selectText`, `blur`, state readers; per-call `timeout` honoured by the TypeScript locator; `selectOption` matches a label again.
- 2026-12-25: `hub-restart-blank.spec.ts` on wheelhouse's real fixture, one worker: 3 of 3 passed in two runs on f593bb2, peak 0.63 GiB (PSS of the whole process tree), no process left alive. Phase 0 has nothing open.
- 2026-12-25: frame locators, `setInputFiles`, popup/download/filechooser events, `page.clock` and `routeWebSocket` are on main, each with a file in `crates/periscope-test/tests/specs`. A type check of the owner's suites against the package found `page.mouse.click` and `locator.page()` missing (added) and `locator.evaluateHandle` (one use, wheelhouse `surfaces.spec.ts`; needs element handles in the driver, open).
- 2026-12-25: `@periscope/test` is no longer private. The pack-and-install test installs it with the platform package that carries the runner and runs both `periscope-test run` and a plain script in a clean project. The platform package lists every crate compiled into the runner. Not published: no `NPM_TOKEN`, no release job run yet.
- 2026-12-25: nytka-labeler runs `npm test` on Periscope Test; its CI stays on Playwright until the package is published. Numbers in `docs/measurements/2026-12-25-labeler.md`.
