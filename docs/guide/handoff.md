---
title: "Take over and hand back"
description: "How a person takes over a session from an agent, hands back, and what the agent can and cannot see afterwards."
order: 5
section: "Guides"
---

A hand-off moves control of one session between the agent and a person. Use it for what an agent must not do itself: a captcha, a login, a payment.

## Hand off from the agent

The agent calls `handoff` with a `reason` that says what you have to do, for example "solve the captcha". The call blocks. The session state becomes `needs-you`.

Open the session in the UI (`/sessions/<id>`), do the step in the live view, and press hand back. The agent's call then returns the new URL and a fresh snapshot.

## Take over without being asked

You can take over any session you can see in the UI. The REST call is `POST /api/sessions/{id}/takeover`. Hand back with `POST /api/sessions/{id}/handback`.

Your input in the live view is sent to the page only while you drive: state `human`, or `needs-you` after you take over. Copy, cut and paste key chords are dropped, because every session on an engine shares one clipboard.

## Let the page decide

Instead of waiting for a click, the agent can pass `done_when` to `handoff`:

```json
{ "reason": "pay for the order", "done_when": { "url_matches": "/receipt" } }
```

While you hold the session, periscope re-checks the page. When the condition holds, control returns to the agent. `url_matches` is a regular expression; a bad one is an error at call time. `text_contains` is skipped on pages that are blocked or sensitive.

## What the agent sees afterwards

- If the reason names a card, payment, checkout, billing, bank, password, sign-in, PIN or a one-time or security code, the pages you used stay withheld from the agent for the rest of the session. It gets only the scheme, host and port of them. It has to navigate elsewhere to continue.
- The same applies to pages you clicked or typed on during a take-over the agent did not ask for.
- To withhold the pages of any hand-off, tick "Keep the pages I used from the agent" when you hand back. The REST form is `POST /api/sessions/{id}/handback` with `{"private": true}`.
- A page you only passed through, without acting on it, is not recorded.

The source of these rules is [docs/contract.md](../../docs/contract.md), section "Owner data".

## Get notified

Set `PERISCOPE_NOTIFY_URL` and periscope sends a JSON `POST` when the agent asks for a hand-off:

```json
{ "session": "<id>", "reason": "<reason>", "url": "<PERISCOPE_PUBLIC_URL>/sessions/<id>" }
```

`url` is `null` when `PERISCOPE_PUBLIC_URL` is not set. Only the owner's own hand-offs are sent to this one address.

## If you do not answer

The agent's call waits `PERISCOPE_HANDOFF_SECS` (default 1800) in silence. Then it returns "hand-off timed out" and the session is closed. Any action by you restarts the wait.
