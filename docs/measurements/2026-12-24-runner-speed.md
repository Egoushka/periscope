# Where a Periscope Test run spends its time

Date: 2026-12-24
Suite: a copy of chargehand `web/console` (127 tests), 24 logical cores shared with other work
Builds: release, old = b894d5c, new = this change. Default worker count, runs alternate old and new.

## Result

| Trace | Old, median (range) | New, median (range) | Load at start | Runs with the stuck click, old / new |
|---|---|---|---|---|
| off | 45.5 s (43.7-61.6) | 34.4 s (32.6-41.7) | 25-71 | 3 / 0 of 5 |
| `retain-on-failure` | 80.6 s (56.5-96.3) | 55.4 s (40.2-94.3) | 36-79 | 5 / 0 of 5 |

An earlier set of 5 pairs with trace off, before the click fix below: 48.2 s (46.2-54.7) to 29.5 s (23.9-38.2), load
34-54. The board's target is 15 s on a quiet box. No quiet box was available, so it is not shown to be met.

Two `start.spec.ts` tests ("tasks come from pasted text", phone dark and light) fail in every run, in both builds and
in Playwright: that is the app or its spec.

## Where the time went (old build, trace off)

- **Too few workers.** The run got 5 or 6 workers instead of 12. `memory.current` of the container counted 14.7 GB of
  file cache as used, and the budget was 2 GiB per worker, while one holds 220-255 MB (PSS: 1.5 GB at 6 workers,
  2.7 GB at 12). With 12 workers against 6: 46.0 s and 52.5 s, at load 55-69.
- **Start.** Workers started one after another, and no test ran before the last was ready: 7.1 s before the first test
  with 12 workers (one run, load 42). Now 1.7 s, with every worker testing at 2.1 s (one run, load 76).
- **One stuck click.** `click({ position })` scrolled the element's centre into view, not the point. On a `body` taller
  than the window the point stayed outside it, and the test waited out its 30 s. It hit 6 of 10 runs, in both
  builds. After the fix the test passed 20 of 20.
- **The rest is the page.** Of about 310 CPU seconds, renderers take 210, GPU processes 34 and the runner with its
  servers 12. Playwright used about 960 CPU seconds and 100 s for the same copy (one run, 12 workers).
  `page.evaluate` is the largest call, and 134 of its 138 s are the suite's own axe scans.
- Setup of a test takes 110-190 ms (`page.new` is most of it), teardown 9 ms, a browser start 100-190 ms per worker.

## One action (static page, median ms, load 37-54)

| | Periscope | Periscope, trace on | Playwright | Playwright, trace on |
|---|---|---|---|---|
| evaluate | 0.7 | 0.8 | 2.7 | 7.5 |
| expect visible | 2.0 | 53.4 | 6.4 | 11.7 |
| click | 66.9 | 116.8 | 47.0 | 58.4 |
| fill | 2.4 | 65.5 | 13.1 | 31.0 |
| press | 2.8 | 59.3 | 13.9 | 26.6 |
| hover | 50.0 | 99.9 | 49.9 | 50.7 |

A click waits for two still animation frames, then for the pointer move, which is why it is slower than `fill`.

## Still open

Trace recording costs about 50 ms per action, because it takes a screenshot before each one and waits for it, and the
traces of passing tests are then deleted. That is in `trace.rs`, which another change is rewriting:

- Reuse the last screenshot for `expect.*` while nothing has acted since, as the other read-only calls do.
- Do not hold a read-only call back for its screenshot, or take before-images from screencast frames.
- Build the forms of the known secrets once, not for every string.
- Buffer the lines of the trace file.

## Guards

`crates/periscope-test/tests/round_trips.rs` limits the protocol calls of six actions (click 6, `expect` 1).
`ts/test/starting.test.ts` checks that workers start side by side, that none starts without work, and limits the calls
of a whole test to 17. Both count, so a busy machine cannot fail them.
