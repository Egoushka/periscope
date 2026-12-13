Verdict: PASS WITH FIXES

# Security review: commit 6471c3b (branch fix/engines-reachable, parent 3163cea)

Read-only review of `git diff 3163cea 6471c3b`; no cargo run (box loaded), nothing edited except this file. Findings marked "read" are from code only, not run.

## Short result

- The engine-proxy Host change (area 1) does not let a page, a rebinding name or a network peer reach the debugging port in the default (token) mode. One low finding in the no-token mode (F4).
- The new health text (area 2) puts engine addresses in front of every signed-in tier (F1) and the probe can be used to stall session opens (F2).
- The fetch tree (area 3) shows no field values and keeps `read_checked` / `acting_page`; the link click is newly live and its target check is weaker than `navigate` (F3).

## Findings, ranked

### F1 Medium: engine address and DevTools path reach an agent, the audit trail and any tier via `reason`
- Where: `manager.rs:307` (`"{engine} is unreachable: {e}"`) and `manager.rs:292-294` feed `registry.rs` `EngineInfo.reason`, `degraded_note` (`manager.rs:62`, shown in `mcp.rs:335` as `warning:`), `SessionView.degraded`, and the `engine_fallback` audit record (`manager.rs:148`, readable at `GET /api/sessions/{id}/actions`). `e` is `Error::Connect`; its text includes `websocket {url}: ...` (`periscope-driver/src/conn.rs:47,58`, the IP-pinned URL, with the `/devtools/browser/<id>` path from `/json/version`) and `resolve {host}: ...` (`http.rs:61`, internal service name).
- Attack: with a wrong token or Host refusal at the WebSocket step, the reply is `chromium is unreachable: connect: websocket ws://10.x.y.z:9222/devtools/browser/<id>: HTTP error: 401`. Any agent or per-person Member token gets it by `GET /api/engines` (`routes.rs:303`, no tier check) or from the `warning:` of its own fallback session. Before, only the first refusal came back, and only when every engine refused. The repo rule is that an address shown to an agent, a log or a notification goes through `redact_url` / `origin_path`; these strings bypass all three. The token itself is a header, not in the URL, so no secret leaks; the harm is internal topology and the DevTools id.
- Smallest fix: one function that maps a driver `Error::Connect` to a fixed phrase (`not reachable`, `refused (HTTP N)`, `timed out`, `not resolvable`) used at `manager.rs:292` and `:307`; keep the full text only in the `eprintln!` (operator log).

### F2 Medium: `GET /api/engines` can hold the connector lock for the length of a dial, per call
- Where: `manager.rs:289-295` calls `connector.host(e)` for each down engine; `adapter.rs:46` holds the `hosts` mutex across `connect_with` (`adapter.rs:59`), whose HTTP GET and WebSocket handshake each default to 30 s (`periscope-driver/src/types.rs:87`). Any signed-in caller may call it; there is no limit.
- Attack: an agent token calls `/api/engines` in a loop (or in parallel) while one configured engine is blackholed. Every call re-dials that engine (a down engine keeps no connection, so nothing is reused) and blocks every other `host()` caller: `session_open`, escalation, `shutdown`. Before this commit the route read memory only. Connections are serialised, so this is time amplification, not a connection flood.
- Smallest fix: dial outside the lock and share one in-flight probe (single flight) with its last answer kept until the next `open` or `closed()` change; derive the probe timeout from the driver timeout rather than a new constant.

### F3 Medium-Low: fetch-tier link click is now reachable and uses a weaker address guard than `navigate`
- Where: `adapter.rs:212` builds `FetchPage::new()` (`fetch.rs:479`, `NetGuard::from_env()`), while the manager's guard adds the engine service hosts (`manager.rs:237`, `registry.rs:151`). Before 6471c3b every fetch ref was "unknown" (empty tree, `driver_seam.rs:87-90`), so `click` never reached `FetchPage::click` (`fetch.rs:550`); now it does and calls `goto(href)` with the page-supplied link.
- Attack (read): a fetched page links to an engine whose configured URL has a public address. `navigate` refuses it by service name; the click goes through (the resolver check only stops non-public addresses). The engine still wants the Bearer token, so the reply is 401 and the impact is a probe, not a breach. Redirect hops use the same weaker guard (already so before).
- Policy `read`: a link click is allowed now and on real engines (`safety.rs:284-292` refuses only submit/image controls); `<button>` defaults to type submit and is refused under `read` (`fetch.rs:309`); under `act` a control click ends in `ReadOnly` (`fetch.rs:558`). So `read` can do no more than on a browser engine; this is parity, and it was never reachable on the fetch tier before.
- Smallest fix: build `FetchHost` with the manager's guard (with services) instead of `from_env()`.

### F4 Low (no-token mode only): the own-address Host rule reopens blind GETs from a browser elsewhere on the network
- Where: `proxy.rs:66-68`, `main.rs:70-71` (`local` = the address the client dialled).
- Attack (read): `PERISCOPE_ENGINE_INSECURE=1` (no token; e2e compose, `deploy/compose.e2e.yaml`). A person's browser that can reach the engine IP opens a hostile page with `<img src="http://<engine-ip>:9222/json/close/<id>">`. A no-cors GET carries no `Origin` and now a Host equal to the dialled address, so it passes; before it got 403 (`127.0.0.1` was the only IP literal allowed). Blind side effects only (close, activate); the response is opaque. In token mode the same request is 401 (a page cannot set `Authorization`, and a cross-origin fetch with it sends `Origin`, refused at `proxy.rs:55`).
- Smallest fix: pass `local = None` to `refusal` when the token is `None`, and give e2e an `ENGINE_ALLOWED_HOSTS` entry or a token if its client dials by address.

### F5 Low, pre-existing, found on the way: fetch snapshot text prints the raw page URL
- `fetch.rs:356` writes `page {url}` into the text the agent reads (inside the untrusted wrapper) with no `redact_url`; engine snapshots do not print the URL. A redirect to a magic link with a credential query shows its value to the agent. Not introduced here (the diff did not change `render`). Fix: print `redact_url(url)` there.

### F6 Info: contract text is stale
- `docs/contract.md:62` still says the fetch engine has no node tree; line 25 lacks `configured` and `reason`; `degraded` is not in the Session line. Update with the fix.

## What I tried and found closed (area 1, `proxy.rs:54-72`)

| Request | Result |
|---|---|
| Host is a name (rebinding, `evil.test`), any case | 403, name not in list and not an IP |
| Any `Origin` header (WebSocket from a page, cross-origin fetch with `Authorization`) | 403 first |
| IP literal other than the accepted socket's own address, including 0.0.0.0 | 403, "host address is not this engine's" |
| `[::ffff:a.b.c.d]`, `a.b.c.d`, bracket and port forms | canonicalised on both sides, accepted only when it is the same address |
| decimal, hex, octal, leading-zero IPs; trailing dot; `user@ip`; `ip%zone`; `ip:port:port` | Rust `IpAddr` parse fails, so 403 (fail closed) |
| Unbracketed `fd00::2:9222`, `[10.0.0.2]` | parse as the same own address: accepted, same address, harmless |
| Missing Host; two Host headers | missing is 403; the first is checked and every Host is replaced by `localhost:port` before forwarding (`proxy.rs:183`), so no split view |
| Absolute-form request URI | checked on Host only, forwarded in origin form with Host rewritten; unchanged by this commit |
| `local_addr()` unavailable | `None`, literals refused |
| Page inside the engine to `127.0.0.2:9222` | same reach as `127.0.0.1` before; egress proxy refuses loopback; token still needed |
| WebSocket upgrade path | same `refusal` then `authorized` before the upgrade (`proxy.rs:152-157`) |

Token check (`authorized`, constant time) is untouched and comes after `refusal`; the port bound is still 0.0.0.0, and the accepted-socket address is what the client really dialled, so a wildcard bind adds no name a client did not choose.

## Area 3 checks

- `read_checked` still wraps view, screenshot, `wait_for`, `tabs` (`mcp.rs:260,429,457,482`); `click` goes through `acting_page` (`mcp.rs:390`). No new read or write path was added.
- Fetch tree nodes (`fetch.rs:577-590`) carry role, name, level, tag, href, input type; `value` is never set and the parser never reads input values (`fetch.rs:312-335`, only button `value` as a label). A password, card or OTP value cannot appear. Password inputs keep `input_type = password` and role `textbox`, so `sensitive_reason` still fires (it cannot be typed into here anyway).
- `href` in the tree was already printed by `render` (`fetch.rs:361`), so the diff and scoped views add no new disclosure. `snapshot_diff` only runs when the URL is unchanged, so it prints no URL.
- `/api/sessions/{id}/snapshot` reports `node_count` only (`routes.rs:420`).

## What was done with the findings (same branch, before landing)

| Finding | Fix |
|---|---|
| F1 | `manager.rs` `unreachable_why` returns a `&'static str`; the driver's text goes to the log only. Test: `the_reason_an_engine_is_unreachable_never_carries_the_drivers_own_text`. |
| F2 | `adapter.rs`: one slot per engine, the map lock is not held while dialling. `Manager::engines` runs one probe at a time and a caller that waited takes that probe's answer. |
| F3 | `FetchHost` holds `NetGuard::from_env().with_services(registry.service_hosts())`, the guard `navigate` uses. |
| F4 | `main.rs`: with no token configured the proxy is given no local address, so the Host rule stays names-only. |
| F5 | `fetch.rs` `render` prints the page address through `safety::redact_url`. |
| F6 | `docs/contract.md` lines 25 and 62 rewritten. |
