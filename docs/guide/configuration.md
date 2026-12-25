---
title: "Configuration"
description: "Every environment variable of the control plane and the engine supervisor, with defaults, plus the ports and the health check."
order: 3
section: "Reference"
---

periscope is configured only through environment variables. The control plane reads them in `crates/periscope`; the engine supervisor, `periscope-engined`, reads its own in `crates/periscope-engined`. In compose, secrets are passed through from the environment of `docker compose` ([deploy/compose.yaml](../../deploy/compose.yaml)).

## Control plane

### Engines

| Variable | Default | Meaning |
|---|---|---|
| `PERISCOPE_ENGINE_CHROMIUM` | unset | Base URL of the engine's port 9222, for example `http://chromium:9222`. Unset or empty: the engine is not available. |
| `PERISCOPE_ENGINE_FIREFOX` | unset | The same, for Firefox. |
| `PERISCOPE_ENGINE_MOLI` | unset | The same, for moli. |
| `PERISCOPE_ENGINE_LIGHTPANDA` | unset | The same, for Lightpanda. |
| `PERISCOPE_ENGINE_STATS_<NAME>` | derived | URL of the engine's stats port 9223. `<NAME>` is `CHROMIUM`, `FIREFOX`, `MOLI` or `LIGHTPANDA`. Derived from the engine URL when unset. |
| `PERISCOPE_ENGINE_TOKEN` | unset | Shared secret sent as `Authorization: Bearer` to every engine's debugging port and `/stats`. Must match the value the engines have. |

### Server

| Variable | Default | Meaning |
|---|---|---|
| `PERISCOPE_LISTEN` | `0.0.0.0:8080` | Listen address. |
| `PERISCOPE_DATA_DIR` | `/data` | Where profiles, people, tokens, audit logs and the cost book are kept. The image declares it a volume. |
| `PERISCOPE_WWWROOT` | `./wwwroot` | Directory of the built UI. The image sets `/wwwroot`. |
| `PERISCOPE_PUBLIC_URL` | unset | Public URL of the control plane. Used in hand-off notifications and in the cross-site check ([Sign in behind a proxy](#sign-in-behind-a-proxy)). |
| `PERISCOPE_NOTIFY_URL` | unset | URL that receives a JSON `POST` when an agent asks for a hand-off ([Take over and hand back](handoff.md#get-notified)). |
| `RUST_LOG` | `info` | Log level filter, read by the `tracing` setup in `main.rs`. |

### Tokens and sign-in

| Variable | Default | Meaning |
|---|---|---|
| `PERISCOPE_OWNER_TOKEN` | unset | Bearer token for the owner tier: `act` sessions, profiles, the UI. It is the person's: do not give it to an agent. Secret. Unset: the tier is refused. |
| `PERISCOPE_ACT_TOKEN` | unset | Bearer token for agents that act: `read` and `act` sessions on `/mcp` only, under the approval rules; no sign-in, no profiles. Secret. Unset: the tier is refused. |
| `PERISCOPE_AGENT_TOKEN` | unset | Bearer token for the agent tier: `read` sessions, no profiles. Secret. Unset: the tier is refused. |
| `PERISCOPE_LOGIN_SECS` | `28800` | Lifetime of a cookie sign-in, in seconds. A value that is not a positive integer falls back to the default. |
| `PERISCOPE_PROXY_USER_HEADER` | unset | Name of the header a trusted proxy puts the signed-in user in. |
| `PERISCOPE_PROXY_USERS` | unset | Comma list of the user names allowed to sign in through the proxy. |
| `PERISCOPE_PROXY_SECRET` | unset | Secret the proxy sends in `X-Periscope-Proxy-Secret`. Secret. |
| `PERISCOPE_ADMINS` | unset | Comma list of proxy users who are Admins; the others are Members. |
| `PERISCOPE_PROXY_OWNER` | unset | The one proxy user who is the hub's own person: the same tabs and profiles as the owner token. A name that is not in `PERISCOPE_PROXY_USERS` is ignored. |

Trusted-proxy sign-in is on only when all three `PERISCOPE_PROXY_*` variables are set.

### Profiles and people

| Variable | Default | Meaning |
|---|---|---|
| `PERISCOPE_PROFILE_KEY` | unset | An age identity (`AGE-SECRET-KEY-1...`). Saved profiles are encrypted with it. Secret. Unset or unparsable: profiles are unavailable. |

Profiles hold a session's cookies and storage. Each person has their own profiles under `PERISCOPE_DATA_DIR/people/<person>/`. The built-in `owner` keeps its data in `profiles` and `audit` under the data directory ([docs/contract.md](../../docs/contract.md), section "People").

> [!NOTE]
> The age tool's `age-keygen` prints an identity in this format. The repository does not say how to generate one, so that step is not verified here.

### Limits

Read once at start. A value that is not a positive integer falls back to the default.

| Variable | Default | Meaning |
|---|---|---|
| `PERISCOPE_IDLE_SECS` | `900` | A session with no activity this long is closed. |
| `PERISCOPE_HANDOFF_SECS` | `1800` | Idle limit during a hand-off, and how long a waiting `handoff` call waits before it times out and closes the session. |
| `PERISCOPE_WAIT_MAX_MS` | `60000` | Upper bound for `timeout_ms` in `wait_for`. |
| `PERISCOPE_FETCH_TIMEOUT_SECS` | `30` | Timeout of the `fetch` tier. |
| `PERISCOPE_FETCH_MAX_BODY_BYTES` | `5242880` | Body cap of the `fetch` tier (5 MiB). An oversized body is refused, not cut. |

The defaults are the ones in [docs/contract.md](../../docs/contract.md), section "Limits" and "Network boundary".

### Network policy

| Variable | Default | Meaning |
|---|---|---|
| `PERISCOPE_ALLOW_PRIVATE_HOSTS` | empty | Comma list of `host` or `host:port` exempt from the rule that refuses non-public addresses. For local development and tests only. |

## Engine supervisor

Set on each engine container (`periscope-engined`).

| Variable | Default | Meaning |
|---|---|---|
| `ENGINE` | none, required | `chromium`, `firefox`, `moli` or `lightpanda`. Any other value stops the container with exit code 2. |
| `ENGINE_BIN` | the engine's name on `PATH` | Path to the engine binary. For chromium the default is `headless_shell`. |
| `PERISCOPE_ENGINE_TOKEN` | unset | Required on port 9222 and `/stats`. Without it the engine refuses to start, unless `PERISCOPE_ENGINE_INSECURE=1`. |
| `PERISCOPE_ENGINE_INSECURE` | unset | `1` lets the engine run without a token. Local and end-to-end tests only. |
| `ENGINE_ALLOWED_HOSTS` | empty | Extra comma-separated host names the debugging port answers to. It always answers to `localhost`, `127.0.0.1`, `[::1]`, the engine name and the container's hostname. |
| `PERISCOPE_EGRESS` | on | `off` turns the exit proxy off. It is refused unless `PERISCOPE_ENGINE_INSECURE=1` is also set. |
| `PERISCOPE_EGRESS_PORT` | `9225` | Port of the exit proxy on `127.0.0.1`. |
| `PERISCOPE_EGRESS_ALLOW` | empty | Comma list of `host` or `host:port`, exact match, exempt from the address and name checks of the exit proxy. |

## Ports and endpoints

| Port | Where | What |
|---|---|---|
| 8080 | control plane | UI, `/api/*`, `/mcp`, `/healthz`. Not published by compose. |
| 9222 | each engine | CDP (chromium, moli, lightpanda) or WebDriver BiDi (firefox). Needs the engine token. |
| 9223 | each engine | `GET /stats` returns `{rssBytes, usedBytes, limitBytes}`; `GET /healthz` is 200 while the engine runs. |
| 9224 | inside an engine container | The engine itself, on `127.0.0.1`. |
| 9225 | inside an engine container | The exit proxy, on `127.0.0.1`. |

## Health checks

The control plane image has no shell or `curl`. Its health check runs the binary itself:

```bash
/usr/local/bin/periscope --healthcheck
```

It exits 0 when `GET /healthz` on `PERISCOPE_LISTEN` answers 200, and 1 otherwise. An engine's health is a TCP connect to its engine port, not a protocol probe ([crates/periscope-engined/README.md](../../crates/periscope-engined/README.md)).

## Compose variables

| Variable | Default | Meaning |
|---|---|---|
| `PERISCOPE_IMAGE` | `ghcr.io/egoushka/periscope:latest` | Control plane image. |
| `PERISCOPE_SESSION_IMAGE` | `ghcr.io/egoushka/periscope-session:latest` | Engine image. |
| `PERISCOPE_SHM_SIZE` | `512m` | `/dev/shm` size of each engine container, for browser IPC. It is not a memory cap. |
| `PERISCOPE_SCRATCH_SIZE` | `1g` | Size of the `/tmp` tmpfs of each engine container. It is memory. Downloads in quarantine may take half of it, at most 1 GiB. |

## Sign in behind a proxy

periscope accepts these ways in, tried in this order ([docs/contract.md](../../docs/contract.md), section "Sign-in"):

1. `Authorization: Bearer <token>`: owner or agent tier.
2. A trusted proxy that sends `X-Periscope-Proxy-Secret` and a listed user in the user header. That person is the Owner tier.
3. A cookie, from `POST /api/login` with `{"token": "<owner token>"}`. The agent token cannot sign in.

A paired Mac is a fourth: a short sign-in of its own (`Authorization: Bearer psd_...`), described in the contract under "Devices".

Requests that arrive by the proxy or the cookie must carry an `Origin` whose host equals `Host` on every non-GET request and WebSocket upgrade, or they get 403. Behind a proxy that rewrites `Host`, set `PERISCOPE_PUBLIC_URL` so its host is used instead. The cookie is marked `Secure` when the proxy sends `X-Forwarded-Proto: https`.

### Pairing a Mac behind a proxy

Set `PERISCOPE_PUBLIC_URL` to the address the Mac app will be given. Set `PERISCOPE_PROXY_OWNER` to your own proxy user: without it a Mac you accept belongs to that proxy user, who has none of the hub's own tabs. The proxy then has two jobs:

- For the person's browser: sign them in and pass the identity headers above. Pairing and removing a Mac need a proxy or cookie sign-in, so a proxy that adds a token in `Authorization` to every request cannot do it.
- For the app, which has no browser sign-in: pass through, without a sign-in of its own, these requests and no other (method and path both checked):

| Request | `Authorization` |
|---|---|
| `POST /api/devices/pairings` | none |
| `GET /api/devices/pairings/{id}` (with `X-Periscope-Device-Proof`) | none |
| `POST /api/devices/{id}/challenge` | none |
| `POST /api/devices/{id}/signin` | none |
| `GET /api/me`, `GET /api/sessions` | one, starting `Bearer psd_` |
| `GET /api/sessions/{id}/live` (WebSocket) | one, starting `Bearer psd_` |
| `POST /api/sessions/{id}/takeover`, `POST /api/sessions/{id}/handback` | one, starting `Bearer psd_` |

On these requests the proxy removes whatever the caller sent in the identity headers, `X-Periscope-Proxy-Secret` and `Cookie`, adds none of its own, and refuses a request with more than one `Authorization` header.

The hub limits the requests without a sign-in as a whole, not for each caller, because it sees only the proxy's address: whoever reaches them can fill the five waiting places or use up a device's 30 challenges a minute. Limit the rate for each caller in the proxy and open these routes on your private network only.
