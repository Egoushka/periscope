# Measured claims

This file lists claims made in the README and elsewhere that can be checked. Each claim names its source, the command or file that supports it, and when it was last checked. No numeric threshold is a pass/fail gate here; record what was observed.

## Claims

| Claim | Source | How to check | Last checked | Observed |
| --- | --- | --- | --- | --- |
| MCP endpoint serves Streamable HTTP at `/mcp` and exposes the named tool set | [docs/contract.md](contract.md) ("MCP"), [crates/periscope/src/mcp.rs](../crates/periscope/src/mcp.rs) | Read `docs/contract.md` tool list; run `cargo test -p periscope` (includes MCP contract tests such as `tool_list_matches_contract` in `crates/periscope/src/mcp.rs`) | 2026-12-19 | Source inspected and `cargo test -p periscope -p periscope-driver` passed (285 tests total, 0 failed). |
| Control-plane and driver fast test suite passes | [CLAUDE.md](../CLAUDE.md), [.github/workflows/ci.yml](../.github/workflows/ci.yml) | `cargo test -p periscope -p periscope-driver` | 2026-12-19 | Passed: 178 + 35 + 69 + 3 tests, 0 failed. CI `unit` job runs this command on pull requests. |
| UI tests pass | [CLAUDE.md](../CLAUDE.md), [.github/workflows/ci.yml](../.github/workflows/ci.yml) | `cd ui && npm test -- --watch=false` (after `npm ci`) | 2026-12-19 | Passed: 4 test files, 10 tests, 0 failed. CSP check skipped because `ui/dist` was not built; CI `unit` job also builds. |
| Fetch-tier quickstart can open a session, read example.com, and refuse a non-public address | [docs/demo.txt](demo.txt), [README.md](../README.md) "Quickstart" | Run the README quickstart commands; confirm `page.txt` contains `Example Domain` and the `https://127.0.0.1/` navigation returns `navigation refused: a non-public address is not reachable` | 2026-12-27 | Re-run from a source build. `docs/demo.txt` still shows the refusal for an `http://` address, which current builds refuse earlier as not HTTPS. |
| Private/non-public addresses are refused (network boundary) | [docs/contract.md](contract.md) "Network boundary", [docs/guide/safety.md](guide/safety.md) | Run `cargo test -p periscope` (network policy tests) and/or reproduce the demo refusal | 2026-12-19 | Documented in contract and demo; the fast test suite passed (285 tests). |

## Not measured yet

| Claim to measure | Why it matters | How to measure |
| --- | --- | --- |
| Agent task success rate on real websites | Shows whether an agent can complete useful work through periscope | Define a fixed task set on public test sites, run each task N times, record success/failure/hand-off-needed, publish script and logs |
| Session time and memory overhead per engine | Shows cost of running sessions | Start N sessions per engine, record RSS/latency over time, publish commands and raw output |
| Hand-off frequency by reason on real tasks | Shows how much human intervention is needed | Run the task set, log `handoff` reasons from audit records, report counts by reason |
| End-to-end real-engine pass rate outside CI environment | Confirms the four-engine stack works on a clean host | Run `cargo test --locked -p periscope-e2e` against `deploy/compose.yaml` + `deploy/compose.e2e.yaml` and publish the log |
