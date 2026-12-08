# Security gate 2: periscope (PR #3, branch v0), 2026-12-08

Read-only re-review after the fixes for F1-F8 of `docs/audits/2026-12-08-security-gate.md`, plus the areas that gate did not reach.
Judged against the security skill's `floor.md` (outbound fetch 1-6) and `gate.md` (S1-S10, severity scale) and the contract rules: no secret to an agent; one person never sees or affects another's data (not-found); no page or agent request reaches loopback, private, link-local or metadata addresses; engine control ports need a shared token.
Nothing was run against a live engine; claims about browser behaviour are marked NEEDS VALIDATION where the code alone cannot settle them.

## F1-F8 re-check

| # | Was | Verdict | Evidence and what I tried |
|---|---|---|---|
| F1 | medium: Agent bearer reads the page during a hand-off | fixed | `manager.rs:604-611` `page()` refuses Agent tier unless `agent_may_act()`; REST `snapshot` and `screenshot` (`routes.rs:324,347`) and MCP view (`mcp.rs:210`) go through it; `actions()` (`manager.rs:583`) too. MCP tools use `agent_page` (`manager.rs:614-622`). Tried: session view URL during hand-off (Agent gets `origin_path`, `manager.rs:535`), action log during hand-off (refused). The check-then-use window (lock released before the snapshot runs) is only open to the agent that itself asked for the hand-off, before the person can type; not a path. |
| F2 | low: full URL of a withheld page in the session view | fixed | `manager.rs:531-535`: every Agent-tier `SessionView.url` is `origin_path` (scheme, host, port, path; userinfo, query and fragment dropped, `handoff.rs:171-182`; unparsable URL becomes empty). Covers list and get. |
| F3 | low: `select` value in the action log via `NO_OPTION` | fixed | `walker.js:326` throws `NO_OPTION` with no value. Other throws carry only the ref or tag name (`walker.js:198,300,314,322,342`). |
| F4 | medium: page reaches the engine's tokenless debugging port | partly fixed | New exit proxy refuses loopback for every proxied connection, and Chromium (`--proxy-bypass-list=<-loopback>`, `engine.rs:75`) and Firefox (`allow_hijacking_localhost`, `no_proxies_on ""`, `failover_direct false`, `engine.rs:25-32`) send loopback through it; the control-plane page filter now refuses every loopback name (`netpolicy.rs:71`). Remains: (a) `--remote-allow-origins=*` (Chromium, `engine.rs:67`) and `--remote-allow-origins *` (Firefox, `engine.rs:97-98`) are still set, so the only barrier is the proxy; (b) `PERISCOPE_EGRESS=off` (`egress.rs:28-31`) removes the proxy and reopens F4 in full, with only a stderr warning; (c) Lightpanda and moli get `--http-proxy` plus env vars (`engine.rs:111,123,115,127`): whether their WebSocket client honours the proxy is NEEDS VALIDATION (the CDP `Fetch` filter still sees their HTTP, not WebSocket handshakes). See N2. |
| F5 | medium: every member's hand-off reason goes to the operator's notify URL | fixed | `manager.rs:668` sends only when `s.person == people::BUILT_IN`. Members get no notification at all (a product gap, not a leak). |
| F6 | low: refusal names the internal address | fixed | `netpolicy.rs:65,202` fixed strings; egress refusal body is fixed text (`egress.rs:305-309`) and its log line names host and port only (`egress.rs:210`). |
| F7 | low: live socket survives logout / expiry | fixed | `routes.rs:378-429`: subscribe to sign-in ends before reading the cookie, close on the matching logout, on the cookie's expiry instant, and re-check `signin_holds` before every input message and on a lagged channel. Tried: logout between upgrade check and socket start (covered by subscribing first). Proxy sign-ins carry no cookie and are not closed (the proxy owns that sign-out); bearer sockets are Owner-token only. |
| F8 | low: profile files not bound to their person | fixed | `profiles.rs:38-40,92,115`: `person` is inside the encrypted envelope and checked on load; the legacy unbound format loads only in the built-in person's store, and only the built-in person ever wrote it, so a copied file of another person does not load anywhere else. |

## New findings, worst first / (filled in below...)" with the text below, then end the file with `verdict: fail`. Do not commit. Optionally read `deploy/compose.yaml` (UDP / network policy, decides N2 reach) and `crates/periscope-driver/src/bidi.rs:60-80` (how createBrowserContext maps on Firefox, N1).

## New findings, worst first (1 high, 2 medium, 4 low)

N1 (high; code CONFIRMED, engine behaviour NEEDS VALIDATION) A session with no isolated context shares the default context with other people's sessions.
- `crates/periscope-driver/src/browser.rs:79-91` `new_context` falls back to `default_context()` when `Target.createBrowserContext` errors/unsupported; `crates/periscope/src/adapter.rs:69-76` `DriverHost::new_page` never checks `isolated()` (`adapter.rs:146` only skips closing it). `docs/driver-api.md:49`: "Lightpanda: createBrowserContext may be refused, in which case isolated() is false."
- Attack: A has a Lightpanda session; B opens one on the same engine; B's context is refused and B lands in the shared default context; B's save_profile (`export_state`) exports its cookies, B's page sends them; a closed default-context session leaves cookies for the next.
- Result: another person's cookies / signed-in state. Fix: refuse when `!ctx.isolated()` in `new_page`; make `new_context` return the error.

N2 (medium, CONFIRMED by code + contract) UDP to private/loopback addresses bypasses the TCP-only exit proxy.
- `engine.rs:60-128` set only HTTP proxies; no `--force-webrtc-ip-handling-policy=disable_non_proxied_udp`, no Firefox `media.peerconnection.*` prefs in `firefox_prefs` (`engine.rs:22-37`). `docs/contract.md:88` defers UDP to the container network policy; `deploy/compose.yaml` not read (UNKNOWN).
- Attack: page JS `new RTCPeerConnection({iceServers:[{urls:'stun:10.0.0.1:3478'}]})` (or 127.0.0.1, 100.64/10, docker gateway); ICE results reveal which hosts answer. Blind UDP probes, no HTTP content.
- Fix: those flags/prefs plus a container rule dropping UDP except DNS.

N3 (medium, CONFIRMED) Type guard checks the named node; walker types into another one: a label ref reaches password/card/OTP fields.
- `crates/periscope/src/driver_seam.rs:89-93` (`guarded_type`), `:108-117` (`guarded_fill`) run `check_write` on the ref's node; `safety.rs` `sensitive_reason` returns None for non-fields (`if !is_field(n)`), so a `label` passes. `walker.js:200-207` `field()` resolves label -> `el.control`/`htmlFor`/inner input, used by `domType` (`:310-319`), `focus(ref,true)` (`:242-245`), `holds` (`:303-309`).
- Attack: `type(e8)` on the password field is refused; `type(e7)` on its label writes into it. Same for fill_form, card, CVV, OTP. Guard (S5) bypassed; agent fills credential fields instead of handing off. Not high: gives the agent no secret it did not have.
- Fix: check the resolved control's node (look up the label's control in the same snapshot) or have `field()` refuse a sensitive control.

N4 (low, CONFIRMED; F2 remainder) MCP `tabs` returns full URL and title of a withheld page.
- `crates/periscope/src/mcp.rs:410-416`: no `is_blocked`, raw `url: {url}`, title. view/screenshot/wait_for do check (`mcp.rs:211-213,363,386`). Fix: WITHHELD_NOTICE when blocked, `origin_path` otherwise.

N5 (low, CONFIRMED) Page-controlled error text reaches agent and action log outside the untrusted wrapper.
- `crates/periscope-driver/src/page.rs:261-263` runs the walker in the main world and reuses a page-defined `globalThis.__periscope` with `v===1`; `page.rs:253-255` turns any exception description into `Error::Script`, sent unwrapped via `mcp.rs` `guard`/`after_write`. Page also controls snapshot `redacted`/`filled` and `holds` (no cross-person effect). Fix: isolated world, never reuse a page-provided walker, wrap/replace script error text.

N6 (low, CONFIRMED) One page can kill the engine all people share.
- `crates/periscope-engined/src/egress.rs:214-225` `accept().await?` exits on any accept error (EMFILE); `main.rs:121-124` then `process::exit(1)`. No connection cap, no dial/header timeout (`egress.rs:200`). Fix: back off on accept errors, cap connections, timeouts.

N7 (low, CONFIRMED, config-dependent) Fetch tier honours HTTP(S)_PROXY env, bypassing its resolver check.
- `crates/periscope/src/fetch.rs:489-495` no `.no_proxy()`; with a proxy the target name is resolved by the proxy, `GuardedResolver` (`fetch.rs:437-452`) never judges it. Fix: `.no_proxy()`.

## Tried and held
- egress.rs: inet_aton forms; names always resolved and every address judged (literal-parser misses cannot bypass); IPv6 brackets, mapped, compatible, NAT64 /96, 6to4, ULA, link-local, site-local, zone ids; one lookup + connect to judged address (rebinding-safe); allow-list exact lowercase name+port; plain HTTP rewrites Host from absolute URI, fresh upstream per request (no smuggling), https absolute and origin-form refused; binds 127.0.0.1, container exits if it cannot bind; Chromium no direct fallback, Firefox failover_direct=false; page cannot reach proxy/engine loopback ports through the proxy.
- people.rs/routes.rs:134-190: token routes browser-only, scoped to c.person, 256-bit tokens as SHA-256, no early exit; admin view counts only, not-found otherwise.
- escalation (manager.rs:818-879): closes only opener's sessions, re-applies net policy and re-checks URL. capacity: eviction only own sessions.
- fetch.rs: resolver judges every address, redirects re-checked and capped, http(s) only, body cap, timeout.
- UI ui/src/app: no storage APIs, no innerHTML/bypassSecurityTrust; titles/URLs via escaped interpolation; owner token in cookie; new agent token shown once.

## Hardening
- Drop `--remote-allow-origins=*` (engine.rs:67) and Firefox `--remote-allow-origins *` (engine.rs:97-98); surface PERISCOPE_EGRESS=off beyond stderr or refuse it with >1 person.
- Fetch `is_public_ip` (netpolicy.rs:75-97) lacks 6to4; share one classifier with egress.
- Bare IPv6 allow entry `::1` parses as host `::` port 1 (egress.rs:157).
- TokenStore::find rewrites tokens.json on every request (people.rs:145-163); no token cap.
- valid_person case-sensitive (people.rs:16-18): case-insensitive volumes collapse Alice/alice.
- Escalation holds the global sessions lock across engine calls and goto (manager.rs:819-877).
- No per-person session quota (capacity.rs).
- tokens-page.ts:13 says agent tokens only read; MCP act tools take them; check wording.
- Host's own public address is not a forbidden class (NEEDS VALIDATION against the homelab firewall).

## Rubric
S1 pass; S2 fail (N2, N7); S4 fail (N1); S5 fail (N3); S8 N4, N5; others not assessed.

## Not reached
- deploy/compose.yaml and homelab network policy (N2 reach, host public IP).
- periscope-driver: bidi.rs context mapping (N1 on Firefox), conn.rs, http.rs, input.rs, snapshot.rs beyond masking; Chromium Fetch.requestPaused filter.
- Lightpanda/moli: WebSocket via --http-proxy (F4 c) and second-context refusal (N1); needs real-engine tests.
- walker.js sensitive()/SENSITIVE_AC coverage beyond password + autocomplete.
- UI screencast.ts, people-page.ts, profiles-page.ts not read line by line.
- routes.rs session routes other than live, tokens, admin (passed gate 1, not re-read).

verdict: fail
