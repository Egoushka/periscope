# Build contract (v0): shared by all slices (final design 2026-12-08; the spec wins on conflict)

Rust workspace, no .NET, no Playwright, no Node at runtime, no docker socket, no Neko, no container per session.
Layout: `Cargo.toml` | `crates/periscope-driver` (CDP + BiDi client, JS walker, snapshot diff; API in `docs/driver-api.md`) | `crates/periscope` (axum control plane, rmcp MCP, fetch engine, profiles, capacity) | `crates/periscope-engined` (supervisor inside each engine container) | `crates/periscope-e2e` (spec checks 1-5, 8-10, 13, UI e2e; uses periscope-driver and an rmcp client; needs the compose engines) | `session/` (engines image) | `deploy/compose.yaml` (control plane + one service per engine; used by CI e2e and as the homelab reference; no docker.sock/neko/UDP) | `ui/` (Angular) | `Dockerfile` | `.github/workflows/ci.yml` | `scripts/`.

## Engine services (image `ghcr.io/egoushka/periscope-session`, one compose service per engine)
- `ENGINE` = `chromium|firefox|moli|lightpanda`. `periscope-engined` (PID 1) starts the engine headless (chromium-headless-shell with remote debugging; firefox headless with BiDi; moli with --layout; lightpanda serve), forwards **0.0.0.0:9222** to it, and serves `GET :9223/stats` `{rssBytes, limitBytes}` (engine process tree RSS; cgroup limit or null) and `GET :9223/healthz`.
- Protocol on :9222: CDP for chromium|moli|lightpanda (discover with `GET /json/version`), WebDriver BiDi for firefox (`ws://<host>:9222/session`).
- Compose service names = engine names; ports are not published except for e2e from the host (`9222`→ per-engine host ports in `deploy/compose.e2e.yaml`).

## Control plane config (env)
`PERISCOPE_ENGINE_CHROMIUM|FIREFOX|MOLI|LIGHTPANDA` (base URL of the engine's :9222; unset = engine not available) | `PERISCOPE_ENGINE_STATS_<NAME>` (url of :9223, default derived) | `PERISCOPE_DATA_DIR` (/data) | `PERISCOPE_PROFILE_KEY` (age identity, secret) | `PERISCOPE_OWNER_TOKEN` (act+profile sessions, Yehor's sessions only) | `PERISCOPE_AGENT_TOKEN` (reader tier: read sessions, no profile) | `PERISCOPE_NOTIFY_URL` (POST json on hand-off) | `PERISCOPE_PUBLIC_URL` | `PERISCOPE_LISTEN` (default 0.0.0.0:8080) | `PERISCOPE_WWWROOT` (default ./wwwroot). Tokens are Bearer on `/mcp`; missing config = that tier refused (fail closed). Agent name from header `X-Periscope-Agent`.

## Sign-in (`/api` and the live WebSocket; `/mcp` is Bearer-only)

Three ways in, tried in this order:
1. `Authorization: Bearer <token>`: owner or agent tier, no Origin check.
2. Trusted proxy: when `PERISCOPE_PROXY_USER_HEADER`, `PERISCOPE_PROXY_USERS` (comma list) and `PERISCOPE_PROXY_SECRET` are all set, a request carrying the secret in `X-Periscope-Proxy-Secret` and a listed value in the user header is Owner. Without a matching secret the user header is ignored. Any unset = off.
3. Cookie: `POST /api/login` `{"token": "<owner token>"}` sets `periscope_session` (HttpOnly, SameSite=Strict, Path=/, Secure behind `X-Forwarded-Proto: https`); the agent token cannot log in. Lifetime `PERISCOPE_LOGIN_SECS` (default 28800). `POST /api/logout` ends it; `GET /api/me` returns `{"tier":"owner"|"agent"}` or 401.

Proxy and cookie callers are always Owner, and every non-GET request and WebSocket upgrade from them must carry an `Origin` whose host equals `Host` (or the host of `PERISCOPE_PUBLIC_URL` when set), else 403.
- A live socket opened with a cookie sign-in closes when that sign-in ends (logout or expiry); input after that is dropped.

## REST + WS (UI and tests)
- `GET /healthz` -> 200 `ok` ; `GET /api/stats` -> `{rssMb}` (control-plane process RSS) ; `GET /api/engines` `[{name, tier:"fetch"|"light"|"full", protocol, available, footprintMb|null}]`
- `GET /api/sessions`, `GET /api/sessions/{id}`; `POST /api/sessions` `{engine:"auto"|<engine>, profile?, purpose, policy:"read"|"act", driver:"agent"|"human"}` -> Session; `DELETE /api/sessions/{id}?saveProfile=<name>`
- `POST /api/sessions/{id}/takeover`, `POST /api/sessions/{id}/handback` (releases a pending `handoff` call)
- `GET /api/sessions/{id}/snapshot?ref=&depth=` -> `{url, title, nodes, text, tokens, pageTokens}`; whole page, or only the subtree under `ref` to `depth` levels below it (0 = the element alone); unknown ref -> 404. Never a diff.
- `GET /api/sessions/{id}/actions` (audit `{at, actor, tool, summary, outcome}`); `GET /api/sessions/{id}/screenshot` (png, downscaled)
- `WS /api/sessions/{id}/live`: ONE socket. Server -> client: binary jpeg frames (screencast), text JSON events `{type:"state"|"url"|"escalated", ...}`. Client -> server: text JSON input `{type:"click"|"move"|"down"|"up"|"key"|"text"|"scroll", x?, y?, key?, text?, dy?}` honoured only while the human drives (state `human` or `needs-you` after take over). Frame size = page viewport; x/y are in frame pixels.
- `GET /api/profiles` `[{name, createdAt}]`; `POST /api/profiles/{name}/save-from/{sessionId}`; `DELETE /api/profiles/{name}`
- Session: `{id, engine, tier, profile, policy, purpose, state:"starting"|"agent"|"human"|"needs-you"|"closed", driver, url, viewer:"screencast"|"none", escalatedFrom?, handoffReason, createdAt, lastActivityAt, contextCostMb}`. `viewer` is `none` for the fetch tier.

## MCP: `/mcp` Streamable HTTP; tools exactly as in the spec. Every tool except session_open takes `session`. Action results carry a snapshot diff by default; `snapshot(session, full?)`; `screenshot` only on request, downscaled. Page text is wrapped in `<untrusted-page-content>`.

## People

- Every authenticated request has a person id (1 to 64 of letters, digits, `.` `_` `-` `@`, not starting with a dot) and a role, Admin or Member; `GET /api/me` returns `tier`, `person`, `role`.
- `PERISCOPE_OWNER_TOKEN`, `PERISCOPE_AGENT_TOKEN` and the cookie login are the built-in person `owner`, role Admin; their data stays where it was (`/data/profiles`, `/data/audit`).
- A trusted-proxy user is the person named by the header value, which must be one of `PERISCOPE_PROXY_USERS` and a valid id; `owner` and unusable ids in that list are ignored with a warning.
- Role is Admin when the proxy user is also listed in `PERISCOPE_ADMINS` (comma list), else Member; an Admin manages, and never reads another person's data.
- `POST /api/tokens {name}` returns the agent token once (201); `GET /api/tokens` lists name, created, lastUsed; `DELETE /api/tokens/{name}` revokes (204, 404 when not the caller's).
- Token routes need a browser sign-in (cookie or proxy); any bearer token, owner or agent, gets 403, and a person sees and revokes only their own.
- A per-person token is that person at Agent tier, role Member (read sessions, no profiles); it works on `/api` and `/mcp`; a revoked token gets 401.
- Tokens are stored as SHA-256 only, in `/data/people/<person>/tokens.json` mode 0600; a file that cannot be read refuses its tokens.
- A session belongs to the person who opened it; every route, the live socket and every MCP tool answer not-found (never forbidden) for another person's session, an Admin included.
- Session lists show only the caller's sessions.
- Saved profiles and action logs live under the person's data root (`/data/people/<person>/`); profile names are per person, and list, save, load and delete see only the caller's.
- Making room for a new session may close only the caller's own idle sessions; when that is not enough the open is refused with the capacity error.
- `GET /api/admin/people` (Admin, browser sign-in) returns per person the number of sessions and tokens, and `disabled`, and nothing else; anyone else gets 404.
- `POST /api/admin/people/{person}/disable` and `/enable` (Admin, browser sign-in) answer 204; 409 for the built-in `owner` and for the caller; 404 for a name that is not a valid person or has never been seen. While disabled a person cannot sign in through the proxy (401), their agent tokens are refused on `/api` and `/mcp`, their open live sockets close, and their open sessions are closed (the one admin action that ends another person's sessions; nothing about them is returned). The state is `/data/people/<person>/state.json`, mode 0600, written atomically; it survives a restart, and a file that cannot be read means disabled.
- `DELETE /api/admin/people/{person}/tokens` (Admin, browser sign-in) revokes all of that person's agent tokens and answers 204; same 404 rules; allowed on the caller.
- Each of these actions is appended to `<data>/audit/admin-actions.jsonl` with the admin, the action and the target person, and nothing else.
- A hand-off notification goes to the operator's notify URL only for sessions of the built-in person; other people's hand-offs send nothing there.
- A saved profile records its person inside the encryption and loads for no one else; files from before this rule load only for the built-in person.

## Profile-reading agent token

`PERISCOPE_ME_TOKEN` is the built-in person `owner` at Agent tier, role Member, with one more right: `session_open` may name a saved profile (of the person `owner`). A session started that way has policy `look`, whatever policy was asked for (`act` is still refused): `navigate`, `snapshot`, `screenshot`, `wait_for`, `tabs`, `back`, `handoff` and `session_close` work; `click`, `type`, `select` and `fill_form` are refused. `session_close` with `save_profile` is refused (owner only). `session_open` with a profile needs a non-empty `allow` (the hosts the session may reach), because a signed-in page can send what it shows out through a URL it is steered to. Such a session is seen only by the owner and by this token: the plain agent token gets not-found for it and does not list it. On `/api` the token is a plain Agent token and sees none of these sessions. Without a profile its sessions are ordinary `read` sessions.

## Session ownership

A session records the token tier that opened it. The Agent tier may touch (MCP tools, REST get, actions, snapshot, close) only Agent-opened sessions; on an Owner-opened session it gets the same not-found as for an unknown id. `GET /api/sessions` lists only Agent-opened sessions to an Agent token; Owner sees all. Owner-only whoever opened the session: the live view (WebSocket), REST screenshot, take over, hand back, profiles (Agent gets 403). REST screenshot of a withheld page returns 403, no image.

## Scoped snapshots and token meter
- `snapshot(session, full?, ref?, depth?)`: with `ref` only that element's subtree is returned (root at depth 0, `depth` levels below it, default all); refs are the page's own and stay stable. A ref not on the page is an error (`unknown ref eN ...`). Diffs of a scoped call compare the same subtree with what the agent last saw, and the stored page is updated only inside that subtree, so a later unscoped diff stays correct. The fetch engine has no node tree, so every ref is unknown there.
- Every tool or route that returns page content (snapshot, screenshot, tabs, `wait_for`, the view after an action, `GET .../snapshot` and `.../screenshot`) reads the URL before and after the read. If either URL is withheld the result is the withheld notice (REST 403) and no content; if the URL changed it reads once more, and a second change is an error saying the page was navigating (REST 409).
- A URL shown to an agent (the `url:` line of a view, the REST snapshot `url`) never carries the fragment or user info, and the value of a query parameter named like a credential (`token`, `access_token`, `id_token`, `refresh_token`, `code`, `key`, `api_key`, `secret`, `sig`, `signature`, `session`, `sid`, `auth`, `password`, `cvv`, `otp`, any name containing `session`, `sessid`, `auth`, `passw`, `token`, `secret` or `credential`, and `state` when `code` is present) is replaced by `REDACTED`; pairs split by `;` are treated like pairs split by `&`, and a query segment with no name is replaced whole. The same holds for every address an agent, a log or a notification gets without the query (the tab list, the hand-off result, action targets). In the path, parameters after `;` are dropped, a segment that looks like a random token (a JWT, a UUID, a long run of mixed letters and digits) is replaced, after a segment containing a word such as `reset`, `verify`, `invite`, `token` or `password` every later segment is replaced, and after `login`, `auth`, `share` or `key` every later segment holding a digit. A query value that is itself an address is treated the same way. A query value shaped like a random token is replaced whatever its name, and so is a `name=value` path segment with a credential name. For a page that is withheld or that the person is on, the agent gets only scheme, host and port, in the hand-off result and in the session view alike. Not recognised: a short code (under 16 letters and digits) in a path with no such word before it, a token in the host name, and a token of lower-case letters and hyphens only with no such word before it.
- Every successful MCP tool result except `session_close` ends with one extra text block: `tokens: ~N (estimate, bytes/4); page total: ~M`. N is an estimate, not a tokenizer count: UTF-8 bytes of the result's text (image: base64 length) divided by 4, rounded up, excluding that line. M is the running sum for the session's current page URL; navigating to a different URL restarts it. The REST snapshot reports the same as `tokens` and `pageTokens`.

## Domain policy and predicate hand-back
- `session_open(allow?, deny?)`: host lists (exact `bank.example`, or `*.example` for subdomains only; it does not match the apex). Deny beats allow. Enforced on every request (redirects and subresources included) by the driver's request filter, not only on `navigate`. No lists means no change.
- A refused request fails with `BlockedByClient`; the next `navigate`/view result starts with a note naming the blocked hosts, and the audit trail gets a `blocked_request` entry.
- The fetch tier cannot enforce a policy, so opening or escalating with a policy fails closed (open refused; escalation refused). Engines whose page driver has no filter (BiDi/Firefox) are `Unsupported`, so open fails closed too.
- `handoff(done_when?: {url_matches?, text_contains?})`: while the person has the session, the call re-checks the page; when it holds, control returns to the agent without a hand-back click (audited as `done_when`, result says "Control returned to you because the page condition was met"). `url_matches` is a regex, validated at call time (bad regex is an error). `text_contains` is skipped on blocked or sensitive pages.
- Unverified live: the real CDP `Fetch.requestPaused` path is covered only by the driver's cdp-gaps test against a fake endpoint.


## Network boundary

No agent-supplied or page-initiated request may reach a non-public address or a non-http(s) scheme. Public means not loopback, private (10/8, 172.16/12, 192.168/16), link-local (169.254/16, fe80::/10), CGNAT (100.64/10), unspecified, multicast, broadcast, documentation, reserved, or IPv6 unique-local (fc00::/7); IPv4-mapped, -compatible and NAT64 IPv6 forms are judged by the IPv4 address inside. The engine service names (`chromium`, `firefox`, `moli`, `lightpanda`, and the hosts of every configured engine URL) are refused too, because their debugging ports are unauthenticated.

- Fetch tier: http/https only. The host is resolved once by a filtering resolver that refuses if any address is non-public, and the connection uses that checked list (no second lookup, so DNS rebinding cannot swap it). Every redirect hop goes through the same resolver and an IP-literal/scheme check, max 10 hops. Timeout and body cap default to 30 s and 5 MiB (`PERISCOPE_FETCH_TIMEOUT_SECS`, `PERISCOPE_FETCH_MAX_BODY_BYTES`); an oversized body is refused, not truncated. The fetch tier takes no session domain policy, so allow/deny does not apply to redirects there.
- Real engines: `navigate` refuses other schemes (file, chrome, about except about:blank, data, javascript, view-source), non-public IP literals, and names that resolve to non-public addresses, before the driver is called. Where the CDP Fetch filter is installed (Chromium family), it now always runs, so page-initiated requests to non-public IP literals and engine service names are denied by default.
- Gap: Firefox (BiDi) has no request filter, so only the navigate-time check applies; redirects and subrequests of a Firefox page are not checked. Engines also resolve names themselves, so a hostname that resolves to a private address only on a later lookup, or in a subrequest, is not caught (the filter sees names, not addresses).
- Local development and tests only: `PERISCOPE_ALLOW_PRIVATE_HOSTS` is a comma list of `host[:port]` exempt from these rules. Default empty.
- The page filter refuses `localhost`, `*.localhost`, loopback literals in every notation, and the engine service names; on Chromium-family engines it does not see WebSocket upgrades, and Firefox has no page filter (the egress proxy closes both).

## Exit proxy

`periscope-engined` runs a forward HTTP proxy on `127.0.0.1:${PERISCOPE_EGRESS_PORT}` (default 9225) and starts the engine so every TCP connection it makes goes through it: plain http (WebSocket upgrades included) and `CONNECT` tunnels for https and wss. Chromium gets `--proxy-server` and `--proxy-bypass-list=<-loopback>`, Firefox `network.proxy.*` prefs in the profile's `user.js` (including `allow_hijacking_localhost`), Lightpanda `--http-proxy`, moli the `HTTP_PROXY`/`HTTPS_PROXY`/`ALL_PROXY` variables. The proxy binds before the engine starts; if it cannot bind, the container exits.

- Per request the proxy resolves the host itself, refuses if any resolved address is non-public (same classes as Network boundary, IP literals in decimal, hex and octal notation included), and connects to an address it checked: one lookup, so DNS rebinding cannot swap the target. Names without a dot and `localhost`, `*.localhost`, `*.internal`, `*.local` are refused before resolution.
- A refusal is `403` with a body that names no address. Only host and port are logged, never a URL. `GET /stats` on :9223 adds `egress` (bool) and `egressRefused` (count since start).
- `PERISCOPE_EGRESS_ALLOW`: comma list of `host` or `host:port`, exact match, exempt from the address and name checks (tests reach the fixture as `host.docker.internal`; self-hosters list their own services). Default empty.
- `PERISCOPE_EGRESS=off` disables the proxy and starts engines unproxied, with a warning in the log; it is refused (exit 2) unless `PERISCOPE_ENGINE_INSECURE=1` is also set. Allow-list entries take `host`, `host:port`, `[v6]`, `[v6]:port` or a bare IPv6 address.
- Scope: TCP only; UDP does not pass an HTTP proxy, so each engine is told not to send any: Chromium `--force-webrtc-ip-handling-policy=disable_non_proxied_udp` and `--disable-quic`, Firefox prefs `media.peerconnection.enabled=false`, `network.http.http3.enable=false`, `network.dns.disablePrefetch=true`, `network.trr.mode=5`; moli and lightpanda have no WebRTC or QUIC and no such switch. `NO_PROXY`/`no_proxy` are set empty in every engine's environment. Compose cannot filter UDP by destination: blocking private ranges for the engine networks needs host firewall rules.
- Load: the proxy keeps accepting after an accept error (backs off, retries), closes new connections past a cap of a quarter of the process's file-descriptor limit (two descriptors per tunnel), and drops a dial or a request head that takes longer than its timeout (defaults 10 s and 15 s). moli and lightpanda take `--http-proxy` (checked on the pinned binaries); whether each sends every connection through it is proven only by the real-engine tests.

## Engine boundary

- Token: `PERISCOPE_ENGINE_TOKEN` is set on the control plane and every engine. `periscope-engined` requires `Authorization: Bearer <token>` on :9222 (discovery and WebSocket upgrade, after the Origin/Host checks) and on `/stats`; the header is not forwarded to the browser. `/healthz` on :9223 stays open. Without a token the engine refuses to start unless `PERISCOPE_ENGINE_INSECURE=1` (local and e2e only).
- Origins: no engine is started with `--remote-allow-origins`; the control proxy refuses any request that carries an `Origin`, so the engine never sees one (unproven until the CI real-engine run).
- Networks: each engine has its own network (`eng-<engine>`); `periscope` joins all of them plus `front`, so engines cannot reach each other.
- Read-only: every container has a read-only root filesystem; writable paths are tmpfs (`/tmp`, and `/home/engine` for engines) plus the `/data` volume on `periscope`. All capabilities dropped, `no-new-privileges`.

## Limits

Nothing lives or waits without a bound. Read once at start from the environment (positive integers; anything else falls back to the default):

- `PERISCOPE_IDLE_SECS` (default 900): a session with no agent or owner activity this long is closed, reason `idle` in its action log.
- `PERISCOPE_HANDOFF_SECS` (default 1800): the idle limit for a session in a hand-off, and how long the agent's waiting `handoff` call waits in silence before it returns "hand-off timed out" and the session is closed (the agent never gets back a page the person may be half way through). Any action by the person restarts the wait.
- `PERISCOPE_WAIT_MAX_MS` (default 60000): upper bound for `wait_for`'s `timeout_ms`.

Closing or evicting a session also drops its stored snapshot and token state.

## Owner data
- Typed text reaches the action log as a length only, for `type` and `fill_form`; `select` never logs the chosen value.
- Fields the page marks sensitive (password, card, one-time code) are never in a snapshot with their value; only `[value-hidden]` and `[filled]`.
- An agent `screenshot` is withheld while any such field holds a value; the owner's REST screenshot is unaffected.
- Agents cannot type or select into sensitive fields; they use `handoff`.
- After a hand-off whose reason was sensitive, the page it started on, the page it ended on and every page the person clicked or typed on in between stay withheld from the agent for the rest of the session. A page the person only passed through without acting on it is not recorded.
- The same holds for every page the person clicked or typed on during a take-over the agent did not ask for, and, when the person hands back with `POST /api/sessions/{id}/handback {"private": true}` (the "Keep the pages I used from the agent" box), for any hand-off whatever its reason. An input event is not sent to the page when the page's address cannot be read first. A `handoff` the agent calls while the person already drives their own take-over does not change this. A reason counts as sensitive when it names a card, payment, checkout, billing, bank, password, sign-in, PIN or a one-time or security code. The agent's `click`, `type`, `select` and `fill_form` are refused on a withheld page; it has to navigate elsewhere first.
- Every URL in the action log, in a notification or in an error stored as an outcome is cut to scheme, host, port and path (`handoff::scrub_urls`); queries and fragments are never kept.
- After a hand-off for a card or password, the page content is withheld from the agent and a screenshot returns no image.
- The action log directory is mode 0700 and its files 0600; profile files and their directory likewise, and profile contents are age-encrypted.
- New browser contexts deny geolocation, camera, microphone, notifications, clipboard access and downloads. The copy, cut and paste key chords (Ctrl or Cmd with C, X or V, Ctrl+Insert, Shift+Insert, Shift+Delete, and the Copy, Cut and Paste keys) are dropped before they reach the engine, from the live view and from any agent call: the engine has one clipboard for every session on it, so what one person copied could be pasted by another.
- Typed text is sent only when the element the agent named itself holds focus; otherwise nothing is sent and the call is refused. An isolated session never reads or writes cookies through a call that carries no session context.
- While the person drives or a hand-off is pending, an Agent-tier caller gets no snapshot, screenshot or action log, on REST as on MCP; the session view it sees carries origin and path only, never a query string.
- Error text returned to a caller or written to the action log carries no typed or chosen value and no internal address or resolved IP.
- A session never runs in a context shared with another session: when the engine refuses a new context, opening the session fails instead of falling back to the default context.
- Typing into a label is refused: the safety check and the write act on the one element named by the ref, never on the field the label points to.
- `tabs` follows the snapshot rule: nothing while the page is withheld, otherwise origin and path only.
- Nothing the page supplies is trusted by the driver: its script is injected fresh on every call and never read back from the page, and a script error reaches the caller only as one of our own codes (`ELEMENT_NOT_FOUND`, `VALUE_NOT_SET`, `NOT_EDITABLE`, `NO_FOCUSED_FIELD`, each with a ref of the form `e<digits>`) or as "the page script failed".
- The fetch tier ignores proxy settings in the environment and connects only through its own filtered resolver.
