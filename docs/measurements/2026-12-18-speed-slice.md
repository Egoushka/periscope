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

## T9 follow-up (2026-12-18, after axe/networkidle changes)

Command: `PLAYWRIGHT_BROWSERS_PATH=... PERISCOPE_TEST_PACKAGE=... periscope-test run --config playwright.config.ts --reporter list` from `orchestrator/web/console`, with default workers (12 on this 24-core box), debug binary `/home/node/work/.devbox/tmp/periscope-ws/debug/periscope-test`.

| Run | Wall (ms) | Runner reported (ms) | Result | load1 before | load1 after |
| ---: | ---: | ---: | --- | --- | --- |
| 1 | 26143 | 24168 | 121 passed / 0 failed / 2 skipped | 24.04 | 28.35 |
| 2 | 28496 | 25921 | 121 passed / 0 failed / 2 skipped | 26.80 | 29.75 |

The box was not quiet during these runs (other work held load1 around 24–30). One earlier run was discarded when a reused preview server closed mid-run (connection refused); reruns with the server lifecycle settled were clean. Loaded-box wall times are 26.1–28.5 s here, versus the earlier 22.565/23.990 s at load ~10–13, with all checks kept. The ≤15 s quiet-box target is **not yet met**.

### Engine and axe hot-path follow-up

- `axe.ts` caches `Color.prototype.parseString` per document and rewrites the known
  axe-core `_flattenColors` shape with an identical normal-blend fast path (non-normal
  blends keep the original). Installation, configuration and the marker are now one
  evaluate; the first `analyze()` checks the marker and runs axe in as few as three
  evaluates. On a page with low contrast, alpha layers, multiply blend and a gradient,
  optimized minified and unminified builds had identical `violations` + `incomplete`
  digests to the originals; the same held for `violations` on the console runs page.
- The page engine now tries each wait synchronously before creating observers/frames.
  Stability still requires two matching animation-frame samples after the initial
  sample; a transition can report the same rect on the first frame, and a regression test
  caught that before shipping. `waiting` covers stepping motion and moving transitions.

| Run | Workers | Wall (ms) | Runner reported (ms) | Sum of test durations (s) | Result | load1 before → after |
| ---: | ---: | ---: | ---: | ---: | --- | --- |
| final | 12 | 23092 | 21445 | 249.53 | 121 passed / 0 failed / 2 skipped | 5.79 → 15.67 |
| earlier official | 12 | 25971 | 24404 | 284.62 | 121 passed / 0 failed / 2 skipped | 7.54 → 16.87 |
| worker trial | 16 | 25624 | 23642 | 357.53 | 121 passed / 0 failed / 2 skipped | 24.63 → 31.95 |
| worker trial | 18 | 38368 | 36152 | 645.44 | 116 passed / 5 failed (5 s wait timeouts under overload) / 2 skipped | 16.28 → 24.63 |

The default cap stays 12 workers. The final run is 0.5–2.9 s faster than the earlier
12-worker runs in a similar load band, but the ≤15 s quiet-box target is still open.

## Paired bench (2026-12-18)

`periscope-test bench --against playwright /home/node/work/personal/orchestrator/web/console --runs 3 --out docs/measurements/2026-12-18-console-speed-slice.md` ran alternating slots on the same box while load1 moved from 35.0 to 58.5. All periscope runs were green (121 passed / 2 skipped / 0 failed, exit 0); one Playwright run failed four `runs.spec.ts` cases.

| Tool | Wall median (ms) | Wall min–max (ms) | Peak RSS median (MiB) | Flake rate |
| --- | ---: | ---: | ---: | ---: |
| periscope | 27695 | 26718–27735 | 1646.1 | 0.0% |
| playwright | 133822 | 132118–172680 | 11843.5 | 3.3% |

The box was not quiet during the paired runs, so the ≤15 s quiet-box target remains open; full per-run load and pass/fail detail is in `docs/measurements/2026-12-18-console-speed-slice.md`.

## Remaining per-call costs to profile next

- `locator.click` actionability waits, `page.goto`, `expect.toBeVisible`, route answers
  and per-test context/page setup; use spans/Perfetto before guessing.
