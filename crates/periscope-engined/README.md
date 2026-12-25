# periscope-engined

PID 1 of an engine container. `ENGINE=chromium|firefox|moli|lightpanda`; `ENGINE_BIN` overrides the binary
(chromium defaults to `headless_shell`, the others to their own name on PATH).

- Spawns the engine on 127.0.0.1:9224, restarts it 500 ms after every exit, forwards SIGTERM, reaps orphans.
- `0.0.0.0:9222` proxies to the engine: Host is rewritten to `localhost:9224`; URLs in `/json*` responses are
  rewritten to the Host the client used; WebSocket upgrades are tunnelled.
- `0.0.0.0:9223`: `GET /stats` returns `{rssBytes, usedBytes, limitBytes}` (engine process tree from /proc; the cgroup's memory without
  inactive file cache, null without a limit; cgroup v2
  `memory.max`, null when `max` or absent); `GET /healthz` is 200 only while the engine runs and 9224 accepts TCP.

## Engine commands and what was verified

- chromium: `--remote-debugging-port=9224 --remote-debugging-address=127.0.0.1 --remote-allow-origins=* --no-sandbox --disable-gpu --disable-dev-shm-usage --user-data-dir=<tmp> about:blank`. No `--headless` (the headless-shell build has none). UNKNOWN: not run against a real binary.
- firefox: `--headless --no-remote --profile <tmp> --remote-debugging-port 9224 --remote-allow-hosts localhost,127.0.0.1 --remote-allow-origins *`. UNKNOWN: flag names and whether BiDi answers `/session` through the proxy were not verified (docs fetch failed).
- moli: `serve --layout --host 127.0.0.1 --port 9224` (from scratch/research-light-engines.md; not run).
- lightpanda: `serve --host 127.0.0.1 --port 9224` (README; not run).
- UNKNOWN: cgroup v1 hosts report no limit; shared pages are counted once per process in RSS.
- Health is a TCP connect, not a protocol probe.
