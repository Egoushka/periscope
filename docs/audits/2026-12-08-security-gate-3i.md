Verdict: fail

# Security re-check 3i (PR Egoushka/periscope#3, branch v0, HEAD a6cc094)

Question: are N10 (medium), N11 and N12 (low) closed for the whole class "the agent reads, or acts blind on, a page where the person typed something while they had control"?

Short answer: N10 is closed for the take-over the person starts. N11 and N12 are closed. But the fix opens one new medium route that I established by running it (N15): the agent can call `handoff` while the person is driving, and that call wipes the record of the pages the person typed on and turns the unasked take-over into an "asked" one with an ordinary reason. The person's typing is then readable. The verdict is fail because of N15.

| id | what | severity | status |
|---|---|---|---|
| N10 | take-over without a sensitive reason records nothing | medium | closed (for a take-over the person starts and ends), but see N15 |
| N11 | address read fails open | low | closed |
| N12 | blind click/type/select/fill on a withheld page | low | closed |
| N15 | the agent calls `handoff` while the person drives: record wiped, pages readable | medium | new, open (run) |
| N16 | a second `takeover` (or one during a hand-off) wipes the record | low | new, open (run) |
| N17 | ordinary reason, box not ticked, and `done_when` auto-return gives no chance to tick | low | open, stated limit |

## N15: the agent asks for a hand-off while the person already drives (new, medium, open)

Sequence: the agent has control. The person clicks Take over (no agent request, so `reason` is None). They type on `/pay`; the page is recorded in `acted_on`. The agent calls the MCP tool `handoff` with any ordinary reason, for example "continue please". Then either the person presses Hand back (a natural reaction to an agent request) or the agent set `done_when` (`url_matches` that already holds).

Why it works:
- `handoff.rs:98-103` `request` accepts the state `Human`, sets `reason = Some(...)`.
- `mcp.rs:499-504` the `handoff` tool calls `request_handoff` and checks nothing about who drives (every other tool goes through `agent_page`, which refuses unless the agent drives).
- `manager.rs:696-697` `request_handoff` sets `url_at_handoff` and runs `s.acted_on.clear()`. The record of the pages the person typed on is gone.
- `manager.rs:728, 735` at hand-back `asked` is now true and the reason is not sensitive, so nothing is blocked. `complete_handback` (handoff.rs:267) also blocks nothing.

What the agent gets: a full snapshot of the page the person typed on (`/pay`), with the value of every field the walker does not hide (see N17 for what the walker hides), and later any page the person typed on before the request, through `tabs`, `back`, `snapshot`.

Runs (temporary tests, removed):
- With `done_when {url_matches: "pay"}`: the `handoff` call returned at once with "Control returned to you because the page condition was met" and the full snapshot of `/pay`; the person's control was taken away mid-typing. Afterwards `tabs` on `/pay` was readable.
- Without `done_when`, the person presses Hand back with no tick: the `handoff` result contained `<untrusted-page-content>` for `/pay`, and `tabs` on `/pay` was readable.

Severity: medium. The attacker is a misbehaving agent, it needs only one tool call it is always allowed to make, no unusual site, no luck. It brings back the N10 route for the person who took over by themselves (the person the N10 fix was meant to protect). The person's only protection is to tick the box, and the unasked take-over was designed so that the person does not have to.

Fix direction: refuse `request` (and the `handoff` tool) while the state is `Human`; or keep a sticky flag "the person started this drive" that survives `request` and makes hand-back block the acted pages; and in any case do not clear `acted_on` in `request_handoff` when the state before was `Human`.

## N16: a second `takeover` wipes the record (new, low, open)

`manager.rs:682` `takeover` clears `acted_on` and overwrites `url_at_handoff` every time, also when the state is already `Human` (handoff.rs:80 accepts it) or `NeedsYou` (handoff.rs:76).

Runs: take over, type on `/pay`, take over again, go to `/x`, hand back: `/pay` readable. In a hand-off with an ordinary reason: type on `/pay`, `takeover`, hand back with the box ticked: `/pay` is still blocked, only because `url_at_handoff` was overwritten with the current page and `private` blocks it. Without the tick it would not be blocked.

Severity: low. The Take over button in the UI is disabled unless the state is `agent` (session-view-page.ts:68, 86), the route is Owner-only, so the agent cannot trigger it; it needs a double click that straddles a typed event, or a second client on the REST route. Fix: clear only when the state changes from `Agent`.

## N17: ordinary reason, box not ticked (stated limit, low, open)

Sequence: the agent asks with a reason with no keyword (`is_sensitive_reason`, handoff.rs:161; "pay", "checkout", "log in", "verification code" and "sign in" are not in the list), the person types and hands back without the box. Run: `form` page readable afterwards, as designed.

What the agent gets: the pages the person typed on, as the walker shows them. The walker hides the value of `type=password` and of fields whose `autocomplete` starts with `cc-`, `one-time-code`, `current-password`, `new-password` (walker.js:4); every other input shows its value. Screenshots are withheld while such a hidden field holds a value (mcp.rs:428-431). Card fields in a cross-origin frame are not in the snapshot at all. So what leaks is: a name, address, user name, and any card number, PIN or code typed into a field that has no such `autocomplete` attribute. Where such a page is reached again (hand-back lands on it, or `back`), the browser may restore typed values: UNKNOWN for each engine, I did not run a real engine.

Severity: low. The contract says so openly (contract.md:118-119), it needs a site that does not mark its card field and a person who does not tick. Two aggravating facts, neither changes the rating: the keyword list is chosen by the agent's own words, so a misbehaving agent can pick "complete the checkout" to avoid the block; and with `done_when` the control comes back by itself (`manager.rs:768`, `private=false`) so the person gets no moment to tick the box at all. For a sensitive reason `done_when` is fine (run: `/pay` blocked after an automatic return). Also: the box is shown only in the side panel (session-view-page.ts:83); the collapsed bar (line 66) has a Hand back button with no box, but it reads the same `keepPrivate()` value.

## N11: closed

`manager.rs:845` `page.url().await.map_err(drv)?` returns before `page.input(ev)` (line 853): an address that cannot be read means the event is not sent. Every kind except `move` and `scroll` is recorded, so an unknown event name is recorded (fail closed). Not fully closed in theory: the address is read, then the event is dispatched; a script redirect landing in that gap puts one event on an unrecorded page. The next event records the new page. A window of a few milliseconds that needs a page navigating by itself at that moment: low, left as it is. Hand-back (`manager.rs:732`) still uses `unwrap_or_default` for the end page; the end page is also what the next view reads, so an unreadable address returns an error there (read_checked, mcp.rs:101-103), not content.

## N12: closed

`acting_page` (mcp.rs:379-386) is used by `click`, `type`, `select`, `fill_form`; it refuses when the address cannot be read or is withheld. Run in the repo's test `pages_acted_on_in_an_unasked_takeover...` (blind click refused). The tools are: session_open, navigate, snapshot, click, type, select, fill_form, screenshot, wait_for, tabs, back, handoff, session_close (mcp.rs:571-620). There is no key, scroll or hover tool. `navigate` and `back` leave the page and their result goes through `read_checked`, so a withheld page they land on returns the notice. `wait_for` stops with the notice on a withheld page. `screenshot` and `tabs` use `read_checked`. The check and the action in `acting_page` are two steps (the page can navigate in between), but then the action lands on a page the agent could have read or on another withheld one, whose result is withheld; I found no content leak.

## Other sequences from the brief

- Take-over during a pending hand-off (reason present): closed by design for typed pages (recorded at `input`, blocked at hand-back when the reason is sensitive or `private`), except the wipe in N16.
- Hand-off requested while the person drives: open, N15.
- Two take-overs in a row: N16.
- `done_when` with a sensitive reason: closed (run), the acted pages and the start and end pages are blocked, and the result is URL only (mcp.rs:537, manager.rs:735). With an ordinary reason: N17.
- Session close, escalation: `escalate` swaps the page inside the same `Session` (manager.rs:924, `s.page = page`), `acted_on` and `blocks` stay. A close removes the session and its blocklist, which is per session as the contract says. A new session starts clean.
- Hand-off timeout: `expire_handoff` (manager.rs:387-393) closes the session, so `acted_on` and control go with it; the agent never gets control back on a half-typed page. A cancelled `handoff` call leaves the state `NeedsYou` with the reason, so a later hand-back still uses it.
- `handoff.reason()` is None for an unasked take-over (handoff.rs:40, 70-75) and reset at hand-back (line 90); asserted by the existing `needs_you_flow` test. The exception is N15: `request` from `Human` sets it.
- The blocklist is never lifted: `Blocklist::observe` (handoff.rs:247) is defined but called nowhere.

## Method

Code read: manager.rs (takeover, request_handoff, handback_in, check_done, input, expire_handoff, escalate), handoff.rs (state machine, blocklist, complete_handback), mcp.rs (acting_page, read_checked, all tools), UI buttons. Six temporary tests in mcp.rs ran the sequences; they are removed, `git status --short` shows only this file. No real engine, so everything about what a real page restores or shows is UNKNOWN.
