# Speed slice after the console bench

Date: 2026-12-18  
Suite: `/home/node/work/personal/orchestrator/web/console`  
Binary: `/home/node/work/.devbox/tmp/periscope-ws/debug/periscope-test` (debug build)

These are targeted measurements during the speed work, not a replacement for the paired
`periscope-test bench --against playwright` baseline in `2026-12-18-console.md`. The box
load is recorded because it moved during the runs (24 logical cores, load average ~10–26
from other work while these ran).

## What changed

- **Axe runs in the document instead of through a blank-page round trip.**
  `@axe-core/playwright` is redirected to `ts/src/axe.ts`. Playwright's builder injects the
  1.3 MB axe source and runs `runPartial`/`finishRun` on a blank page for every `analyze()`.
  The shim injects the minified build once per document, configures it once, and calls
  `axe.run()` in place. The full report is gzip-compressed in the page before it crosses CDP
  and the RPC pipe, then decoded in Node; a report of ~500 KB travels as ~30 KB.
- **The default axe result group is `violations`.** Every `AxeBuilder.analyze()` call across
  the owner's scanned suites inspects only `violations`. Axe still runs all enabled rules;
  `resultTypes: ['violations']` stops it serializing every passed/inapplicable node. A caller
  that needs `passes`, `incomplete` or `inapplicable` passes the normal axe option through
  `.options({ resultTypes: [...] })`. On a comparison page, the violations array was equal
  with and without the option.
- **Network idle is event-driven and bounded.** `wait_network_idle` wakes on page events and
  a single deadline instead of polling every 25 ms. The quiet period is clamped to 50–100 ms
  (it used to be unbounded above as twice the slowest observed request).
- **A new document clears old-document inflight requests.** Chromium can omit
  `loadingFailed` for preloads aborted by navigation; one leaked request used to stop every
  later `networkidle` from settling. Main-frame `Page.frameNavigated` now clears the page's
  inflight set; subframe navigation does not. Covered by
  `a_new_document_drops_requests_aborted_by_navigation`.

## Results (same box, load recorded)

- Full `web/console` suite, default 12 workers, before the axe shim: **53.0 s** at load
  23–40 (documented in `VISION.md`).
- Full suite after the in-place axe shim and event-driven network idle, before gzip and
  violations-only: **22.565 s** and **23.990 s** wall, load ~10–13, **121 passed / 2 skipped /
  0 failed**, sum of reported test durations 239.35 s.
- Single 8-tab ELK batch case (`desktop, light a batch: the header…`), same load band:
  full axe report + gzip **3943–4091 ms**; violations-only group **3381–3416 ms**. The
  earlier full-report pre-shim measurement on this case was ~5.6 s; Playwright's own result
  is tracked by the paired bench.
- Full suite after the violations-only group passed **121 / 2 skipped / 0 failed** at
  34.1 s with box load rising 8 → 25.9 during the run; that wall time is not comparable to
  the quieter 22–24 s runs.

## Still to measure

- A quiet 24-core box run at default workers against the T9 target (≤15 s) and a fresh
  paired `bench --against playwright` that includes these changes.
- Remaining per-call costs after axe: `locator.click` actionability waits, `page.goto`,
  `expect.toBeVisible`, route answers and per-test context/page setup.
