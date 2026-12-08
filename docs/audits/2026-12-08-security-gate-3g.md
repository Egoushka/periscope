Verdict: fail

# Security re-check 3g: N5 at d9eab80 (branch v0, PR #3)

## Bottom line

N5 is closed. The session view (`view`, manager.rs:557-565) now gives an agent-tier caller scheme, host and port only when the person drives, when a hand-off is pending, or when the current address is on the blocklist. I ran it: after a card hand-off, `GET session`, the session list, the hand-off result, `snapshot` and `tabs` all gave `https://shop.test` or the withheld notice, never the path. The action log is not a second route to the address (step 2 below).

The verdict is still fail because of one new finding I established by running the code (N7, medium): the blocklist holds only two addresses per sensitive hand-off, so a page the person drove through in between is not withheld. It is the same class (address of a page the person was driving, reaching the agent with a path) and it also shows the page text.

## Findings

### N5: session view ignores the sensitive hand-off block (closed)
Fixed at manager.rs:562 (`origin_only` when `human`, `NeedsYou` or `blocks.is_blocked`). Test at tests/api.rs:876 asserts it. Tier check: `Tier` has only Owner and Agent (auth.rs:83), so the `_ => url` arm is the owner only.

### N7: a page the person drove through during a sensitive hand-off is not withheld (new, medium, open)
Where: handoff.rs:271-272 (`complete_handback` blocks only `url_before` and `url_after`); handoff.rs:247 (`observe`, the only thing that lifts a block, has no caller outside tests, so blocks last for the session).

Run (temporary test, removed): agent session on `https://shop.test/join/x9k2`; agent requests a hand-off with reason "enter the credit card"; person takes over, goes to `https://shop.test/pay/q7w8e9`, then to `https://shop.test/order/zz77`, hands back.
- hand-off result, view, list, snapshot, tabs: origin only or withheld notice (correct for the final page).
- Then the page returns to `/pay/q7w8e9` (I simulated the agent's `back` call with a `goto` to that address; the real engine `back` step goes to the previous history entry, `mcp.rs:478`, I did not run a real engine, so that step is by reading, not by running): `GET session` gave `https://shop.test/pay/q7w8e9`; `snapshot` gave `url: https://shop.test/pay/q7w8e9` and the page text. `redact_path` does not hide `q7w8e9` (no keyword, short).

Why medium: this is the page the person typed on or saw during a card or password hand-off, and both its address and its content reach the agent, which is what the block exists to prevent. A normal checkout (cart, payment form, order page) has exactly this shape. Reach needs the agent to land on the middle page: `back` does it without knowing the address.

Fix: while a hand-off is open and sensitive, add every address the page reports to the blocklist (or all addresses seen by the live/driver URL changes), not only the two ends; and give `back` the same check on the page it lands on (the read already withholds, but the block list must contain the page).

### N8: blocked-request note after a sensitive hand-off shows redacted paths (new, low, open; from code, not run)
`blocked_note` (manager.rs:765-777) turns every request the domain policy refused since the last call into `origin_path`, and `view` adds it to every result including the withheld one (mcp.rs:250-254). Requests refused while the person drove (a sub-request of the sensitive page, or an address the person typed that the allow list refuses) are shown to the agent with a path through `redact_path`, and also written to the log as `blocked_request`, which the agent reads. Only for sessions with an allow or deny list. Low: these are the targets the page asked for, usually third-party resources, and the path is still passed through the redaction. Fix: origin only for a note produced while the person drove or while the page is blocked.

### N9: `done_when` is a one-bit oracle on the address of a person-driven page (new, low, open)
`check_done` (manager.rs:731-748) matches the agent's regex against the full current address including query (handoff.rs, `DoneWhen::met`) while the person drives, and the hand-off result tells the agent whether it matched (`back_line`, mcp.rs:544). One bit per hand-off, each costing the person a hand-off; not a practical way to read a token. Noted because it is the only route where the agent's own text is compared with the full address of a page it may not see. UNKNOWN whether this was accepted earlier.

## Step 1: where the agent tier gets an address (and what it gets)

(a) blocked after a sensitive hand-off, (b) person driving, (c) hand-off pending. "origin" means scheme, host and port.

| Place | file:line | (a) blocked | (b) person drives | (c) pending |
|---|---|---|---|---|
| REST `GET /sessions/{id}`, list | manager.rs:557-565 | origin | origin | origin |
| REST `GET .../snapshot` | routes.rs:392-418 (`read_checked`, then `redact_url`) | 403, no address | 409 (not agent-driven) | 409 |
| REST `.../screenshot`, `.../actions` | manager.rs:608, 633 | no image | 409 | 409 |
| REST `.../live` (WebSocket) | routes.rs:449 | owner only | owner only | owner only |
| MCP `snapshot`, action results (view) | mcp.rs:225-262, 313 | notice only | refused (agent may not act) | refused |
| MCP `tabs` | mcp.rs:466-475 | notice only | refused | refused |
| MCP `wait_for` | mcp.rs:464 (same view) | notice only | refused | refused |
| MCP `handoff` result | mcp.rs:525-531 | origin | n/a (waits) | n/a |
| action log entry for `navigate` | mcp.rs:367, audit.rs:38 | agent's own target, `origin_path` | not readable (conflict) | not readable |
| action log: person's moves | none recorded | none | none | none |
| `blocked_note` and `blocked_request` log lines | manager.rs:765-777, mcp.rs:250 | N8: redacted path of refused requests | accumulates, shown after hand-back | accumulates |
| navigate error text | mcp.rs:343-350 | the agent's own address | n/a | n/a |
| escalation view | manager.rs:900 (result unused for the address) | n/a | n/a | n/a |
| hand-off result of non-sensitive reason | mcp.rs:529 | not blocked; address via `redact_url`, content readable anyway | | |

Everything at (a) is judged on the blocklist, which holds two addresses (N7).

## Step 2: action log and session list

- The log only holds what the agent tools and the control plane write: `session_open`, `navigate` (the target the agent itself sent, cut to origin and path by `origin_path`, then again by `scrub_urls` in `AuditLog::record`), click/type/select by ref, `handoff` (the agent's reason), `takeover`, `handback`, `done_when`, `escalate`, `blocked_request`. The live socket and the REST routes record nothing about what the person does: routes.rs has no `audit` or `record` call apart from admin actions. Run: while the person moved through two other pages, the log after hand-back held only the five entries above.
- A reset link the agent navigated to before the hand-off is in the log with its path (`/join/x9k2` in my run). That address is the one the agent sent, so it adds nothing; but a redirect target is not recorded (only `p.url`). Not a finding.
- The log is readable by the agent only while the agent drives (manager.rs:608-612): not while the person drives and not while pending. Run: error while the person drove.
- Session list for the agent tier: the same `view` as `get`; run: `["https://shop.test"]` while pending, while driven and after hand-back.

## Step 3: the three stated limits after the stems change

Confirmed by a temporary test (removed): a 43-letter lower-case token after `/reset/` gives `/reset/REDACTED`, also with `/more` after it; `/Reset/`, `/RESET/`, `/%72eset/` (encoded), `/reset%2Fabcdef`, `/passwordreset/`, `/resetpassword/`, `/resets/`, `/invite/<26 letters>` all hide what follows. `/reset-abc123def/x` hides only `x`; the code in the same segment as the word stays (low, new shape of limit 1).

1. Short code with no keyword (`/join/abc123`, `/claim/abc123`, `/s/abc123def456ghi`, `/pay/q7w8e9`): clear. Low as a page the agent may read; but for a page the person drove it matters, which is N7, not the limit.
2. Token in the host name: clear, and by design (scheme, host, port is what the agent gets even for a withheld page). Low.
3. Lower-case-only token: now hidden after any word in `PATH_CREDENTIAL_STEMS`. Still clear with no keyword (`/x/<43 letters a-z>`) and for a word not in the list. Low, narrower than before.

With N5 fixed, all three stay low for a page the agent may read, and none matters for a withheld or person-driven page except through N7.

## What I checked and did not find

- `view` reads the URL once and judges the same string (no race inside it).
- Only two tiers; no third tier takes the `_ => url` arm.
- Live WebSocket is owner only (routes.rs:451); escalation result does not reach the agent's address.
- `cargo test -p periscope`: 132 + 33 passed, no failure, after removing my temporary test. `git status --short` shows only this report.

## Summary

| Id | Finding | Severity | Status |
|---|---|---|---|
| N5 | session view ignores sensitive hand-off block | medium | closed |
| N7 | intermediate pages of a sensitive hand-off are not withheld (address and content) | medium | new, open |
| N8 | blocked-request note and log show redacted paths after a sensitive hand-off | low | new, open |
| N9 | `done_when` one-bit oracle on the full address | low | new, open |
| limits 1-3 | stated limits | low | still low |
