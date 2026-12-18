# Periscope Test bench: console

Date: 2026-12-18  
Box: `c90e397d42c0`, 24 CPU cores  
Suite: `/home/node/work/personal/orchestrator/web/console`  
Config: `/home/node/work/personal/orchestrator/web/console/playwright.config.ts`  
Command: `periscope-test bench --against playwright /home/node/work/personal/orchestrator/web/console --runs 3`

## Method

- Runs alternate tool order each round (`periscope` then `playwright`, then reversed) on the same box and suite, the same number of times each.
- `periscope` runs this binary with `run --config ... --reporter json`; `playwright` runs `node_modules/.bin/playwright test --reporter=json`. Both start and stop the suite's configured `webServer`. If `--workers` is omitted each tool uses its own default.
- Wall time is from process spawn to exit, and includes the suite's server start and browser launch. Peak RSS is the maximum sum of `VmRSS` across the process tree sampled every 100 ms (approximate; includes Node, browser and any server the tool started).
- `load1` is the first field of `/proc/loadavg` read immediately before and after each run; the full reading is kept in the JSON runner data if needed.
- Cases are paired by file, project and full title path (`file :: project :: title path`). Flake rate is the share of cases (with any pass/fail in the tool's runs) that passed in at least one run and failed in at least one run. Skipped cases are excluded from the denominator. No pass mark is set: the numbers are the result.

## Runs

| Round | Slot | Tool | Wall (ms) | Peak RSS (MiB) | load1 before | load1 after | Result (pass/fail/skip, exit) | Process |
| ---: | ---: | --- | ---: | ---: | ---: | ---: | --- | --- |
| 1 | 1 | periscope | 27695 | 1648.4 | 35.02 | 36.90 | 121/0/2 (exit 0) | ok |
| 1 | 2 | playwright | 132118 | 11781.1 | 36.90 | 52.25 | 121/0/2 (exit 0) | ok |
| 2 | 1 | playwright | 133822 | 11843.5 | 52.25 | 58.54 | 121/0/2 (exit 0) | ok |
| 2 | 2 | periscope | 27735 | 1628.5 | 58.54 | 49.81 | 121/0/2 (exit 0) | ok |
| 3 | 1 | periscope | 26718 | 1646.1 | 49.81 | 49.54 | 121/0/2 (exit 0) | ok |
| 3 | 2 | playwright | 172680 | 11846.6 | 49.54 | 66.42 | 117/4/2 (exit 1) | tests failed |

## Summary

| Tool | Runs | Wall median (ms) | Wall min–max (ms) | Peak RSS median (MiB) | Peak RSS max (MiB) | Flake rate |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| periscope | 3 | 27695 | 26718–27735 | 1646.1 | 1648.4 | 0.0% |
| playwright | 3 | 133822 | 132118–172680 | 11843.5 | 11846.6 | 3.3% |

## Cases that passed and failed across runs

### periscope

- Runs: 3; cases with a pass/fail outcome: 121; skipped cases: 2
- Flake rate: 0.0% (0 of 121 cases passed in at least one run and failed in at least one run)
- No case both passed and failed across identical runs.

### playwright

- Runs: 3; cases with a pass/fail outcome: 121; skipped cases: 2
- Flake rate: 3.3% (4 of 121 cases passed in at least one run and failed in at least one run)
- `runs.spec.ts :: chromium :: desktop, dark › Runs: a bulk cancel asks first and cancels only the runs that are running` — passed 2/3, failed 1/3
- `runs.spec.ts :: chromium :: desktop, dark › Runs: a long list, filters, a saved view and a bulk cancel` — passed 2/3, failed 1/3
- `runs.spec.ts :: chromium :: desktop, light › Runs: a bulk cancel asks first and cancels only the runs that are running` — passed 2/3, failed 1/3
- `runs.spec.ts :: chromium :: desktop, light › Runs: a long list, filters, a saved view and a bulk cancel` — passed 2/3, failed 1/3

