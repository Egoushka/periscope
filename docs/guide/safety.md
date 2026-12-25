---
title: "Safety rules"
description: "What periscope refuses on its own: private addresses, sensitive fields, other people's sessions, and the gaps it states."
order: 7
section: "Concepts"
---

These are the rules the code enforces. Each comes from [docs/contract.md](../../docs/contract.md); security reviews are in [docs/audits/](../../docs/audits/).

## Addresses an agent cannot reach

No address an agent supplies, and no request a page makes, may reach a non-public address or a scheme other than `http` and `https`. Non-public means loopback, private (10/8, 172.16/12, 192.168/16), link-local, CGNAT (100.64/10), unspecified, multicast, broadcast, documentation, reserved and IPv6 unique-local addresses. The engine service names are refused too.

- The `fetch` tier resolves a host once, checks every address, and connects to the checked list, so DNS rebinding cannot swap the target. It follows at most 10 redirects.
- On a browser engine, `navigate` refuses `file`, `chrome`, `data`, `javascript`, `view-source` and `about` (except `about:blank`) before the driver is called.
- Each engine's exit proxy checks every connection again, from inside the container.

**Gaps the contract states.** Firefox has no request filter, so only the check at `navigate` time and the exit proxy's address check apply to it, and a session with `allow` or `deny` lists is refused there (on Lightpanda too: it sends WebSockets past a session's own proxy). An engine resolves names itself, so a name that points to a private address only on a later lookup is not caught by the page filter. The proxy catches it for TCP.

For local development, `PERISCOPE_ALLOW_PRIVATE_HOSTS` exempts hosts. Leave it empty in any shared setup.

## Fields an agent cannot fill

Password, card and one-time-code fields are never shown with their value in a snapshot (only `[value-hidden]` or `[filled]`). `type`, `select` and `fill_form` refuse them. The agent calls `handoff` instead. A screenshot is withheld while such a field holds a value.

## Pages a person handled

After a hand-off for a sensitive reason, or a take-over the agent did not ask for, the pages you used stay withheld from the agent. See [Take over and hand back](handoff.md#what-the-agent-sees-afterwards).

## Whose session is whose

A session belongs to the person who opened it. Everyone else, an Admin included, gets "not found". The agent token reaches only sessions opened with an agent token. The live view, the REST screenshot, take over, hand back and profiles are owner-only.

A paired Mac watches, takes over and hands back its person's tabs with a key that never leaves it, and nothing else. Its person removes it on the `/devices` page, which ends its sign-ins and live views at once.

## What is logged

The audit trail records the tool, a short summary and the outcome. Typed text is logged as a length only. `select` never logs the chosen value. URLs in the log are cut to scheme, host, port and path.

## Browser permissions

New browser contexts deny geolocation, camera, microphone, notifications and clipboard access. On Chromium a download lands in a quarantine folder of its session: the agent learns its name, size and hash, only a person signed in from a browser can fetch it, and it is deleted when the session closes. At most 5 downloads run at once per engine, and all of them together may fill half of the engine's scratch disk. Other engines refuse downloads.

## Not verified

- The Chromium request filter (`Fetch.requestPaused`) is covered only by a test against a fake endpoint. The contract says the real engine run in CI is what proves it ([docs/contract.md](../../docs/contract.md), "Domain policy").
- The commands that start each engine were not run against every real binary when they were written ([crates/periscope-engined/README.md](../../crates/periscope-engined/README.md)).
