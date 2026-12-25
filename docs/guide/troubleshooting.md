---
title: "Troubleshooting"
description: "Error messages and failure modes of periscope, each with its cause and fix, and how to report a problem."
order: 8
section: "Guides"
---

Each heading is what you see. Messages are copied from the source.

## An engine container exits with "PERISCOPE_ENGINE_TOKEN is not set"

The full message is `PERISCOPE_ENGINE_TOKEN is not set: refusing to expose the debugging port without authentication`.

Cause: every engine needs a shared secret on its debugging port, and none was passed.

Fix: set `PERISCOPE_ENGINE_TOKEN` in the environment of `docker compose`, to the same value for the control plane and all engines (compose passes one variable to all). For a throwaway local test only, `PERISCOPE_ENGINE_INSECURE=1` lets the engine start without it.

## An engine container exits with code 2

Two causes, both printed in the container log:

- `unknown ENGINE "..." (chromium|firefox|moli|lightpanda)`: `ENGINE` is unset or misspelled. Set it to one of the four names.
- `PERISCOPE_EGRESS=off is refused unless PERISCOPE_ENGINE_INSECURE=1 is also set`: turning the exit proxy off reopens the engine to private addresses. Remove `PERISCOPE_EGRESS=off`, or set the insecure flag for local use only.

A third, `PERISCOPE_EGRESS_PORT is not a port number`, means that variable holds something other than a port.

## The control plane never starts

Compose starts `periscope` only after all four engines report healthy (`depends_on` with `service_healthy`). Run `docker compose -f deploy/compose.yaml ps` and look at which engine is unhealthy, then read its log. An engine is healthy when its stats port `9223` answers `GET /healthz` with 200 and the engine accepts TCP on `9224`.

If the control plane itself fails with `cannot listen on <address>`, the address in `PERISCOPE_LISTEN` is in use or not valid.

## 401 on /mcp or /api

Cause: the token is missing, wrong, or the tier is off. An unset `PERISCOPE_OWNER_TOKEN` or `PERISCOPE_AGENT_TOKEN` turns that tier off, so every request with it is refused. A revoked per-person token also gets 401.

Fix: set the token in the environment of `docker compose`, restart the control plane, and send it as `Authorization: Bearer <token>`.

## 403 "cross-site request refused"

Cause: a request from a cookie or proxy sign-in carried an `Origin` whose host differs from `Host`. This often happens behind a reverse proxy that rewrites `Host`.

Fix: set `PERISCOPE_PUBLIC_URL` to the public address, and make the proxy pass `Origin` through unchanged. See [Sign in behind a proxy](configuration.md#sign-in-behind-a-proxy).

## 403 "this needs the owner token"

Cause: the route is owner-only (the live view, take over, hand back, profiles) and you used the agent token.

Fix: use the owner token or sign in to the UI.

## 403 "this token is for /mcp only"

Cause: the act token was sent to `/api`.

Fix: it works on `/mcp` only. The person uses the web UI; scripts that need REST use the owner token, which no agent may hold.

## 403 "tokens are managed from a browser sign-in, not with a token"

Cause: `/api/tokens` calls need a cookie or proxy sign-in. A bearer token, owner or agent, is refused.

Fix: sign in to the UI and manage agent tokens on the Tokens page.

## "this token may only open read sessions"

Cause: you opened an `act` session with the agent token.

Fix: open it with `policy` `read`, or give the agent the act token (`PERISCOPE_ACT_TOKEN`). The agent token also gets "this token may not use profiles" when `profile` is set.

## "this session has policy read: it cannot type, select or submit"

Cause: the session was opened with `policy` `read`.

Fix: open an `act` session, with the act token, if the write is intended.

## "Refused: ..." followed by "Call handoff(reason)"

Cause: the agent tried to type or select into a password, card or one-time-code field.

Fix: the agent calls `handoff` with a reason; you enter the value yourself. See [Take over and hand back](handoff.md).

## "navigation refused: ..."

Messages after the colon, from the code:

- `<host> is not on the allow list` or `<host> is denied by <pattern>`: the session's `allow` or `deny` list blocks it.
- `<scheme>: scheme is not allowed; only http and https`.
- `the name resolves to a non-public address`: the host points to a private or loopback address.

Fix: for the first, change the lists in `session_open`. The others are the safety rules working; see [Safety rules](safety.md). For a local test site, `PERISCOPE_ALLOW_PRIVATE_HOSTS=host:port` exempts it.

## "engine <name> is not available"

Cause: `PERISCOPE_ENGINE_<NAME>` is unset or empty for that engine on the control plane.

Fix: set it to the engine's URL on port 9222, for example `http://chromium:9222`. `GET /api/engines` shows what the control plane thinks is available.

## "not enough memory: a new context needs about N MB ..."

Cause: the host does not have free memory for another browser context, and no idle session without a viewer can be closed to make room.

Fix: close sessions you do not need, wait for idle ones to end (`PERISCOPE_IDLE_SECS`, default 900), or give the host more memory. Pick a lighter engine such as `lightpanda` or `fetch` if the page allows.

## "profile key is not configured"

Cause: `PERISCOPE_PROFILE_KEY` is unset or not a valid age identity, so profiles cannot be saved or loaded.

Fix: set it to an `AGE-SECRET-KEY-1...` identity.

## "profile file is damaged or was not written with this key"

Cause: the saved profile was encrypted with a different key, or the file is damaged.

Fix: put back the key that was used when it was saved. If it is lost, delete the profile (`DELETE /api/profiles/{name}`) and sign in again.

## "unknown ref eN: it is not on the page now"

Cause: the page changed since the agent read it, or the ref is from another page. The `fetch` tier has no element tree, so every ref is unknown there.

Fix: call `snapshot` with `full=true` for current refs. Use an engine other than `fetch` for pages that need clicks.

## "hand-off timed out: the person did not respond"

Cause: nobody handed back within `PERISCOPE_HANDOFF_SECS` (default 1800). The session is closed.

Fix: open a new session. Raise the limit if people need longer.

## "the page is withheld from the agent"

Cause: a card or password hand-off, or a take-over, marked the page as handled by a person.

Fix: the agent navigates to another page to continue. See [Take over and hand back](handoff.md#what-the-agent-sees-afterwards).

## "timed out waiting; the page did not show it"

Cause: `wait_for` did not see the text or ref before `timeout_ms`. The cap is `PERISCOPE_WAIT_MAX_MS` (default 60000).

Fix: check the text with a `snapshot`, or raise `timeout_ms` within the cap.

## Report a problem

Open an issue at [github.com/Egoushka/periscope/issues/new/choose](https://github.com/Egoushka/periscope/issues/new/choose). Include:

- the periscope image tag and the engine involved;
- your operating system and Docker version;
- the tool call or command you ran;
- the output and the container log, with tokens and keys removed.
