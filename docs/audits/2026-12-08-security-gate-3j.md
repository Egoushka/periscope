Verdict: pass

# Security re-check 3j: N15 and N16 on HEAD f44e0b7 (branch v0)

Read-only review. I ran temporary tests beside `a_handoff_called_during_the_persons_own_takeover_does_not_unhide_their_pages` (same setup, fake engine, no network) and removed them. `git status --short` shows only this file.

## Short result

- N15 (agent `handoff` while the person drives): closed.
- N16 (second `takeover` wipes the record): closed.
- No medium-or-worse finding that I established by running a sequence.
- Two new low findings (N18, N19). N18 I ran, N19 I only read in the code.

## How I ran it

Each run: the agent opens a session and goes to `https://shop.test/pay` (page P) and reads it once. Then the letters below happen in order. At the end, if control is not back with the agent, the person hands back. Then the agent goes to P and tries: full snapshot, diff snapshot, screenshot, `tabs`, `click`. "Blocked" means all of them were refused or withheld; "readable" means the snapshot returned page content and `click` worked.

Letters: `t` person take-over, `i` person types on P, `a` agent `handoff` with an ordinary reason ("continue please"), `s` agent `handoff` with a sensitive reason ("enter the credit card"), `d`/`D` the same with `done_when` url `ok` (ordinary/sensitive), `q` ordinary with `done_when` url `pay` (already true), `g` the page moves to `/ok` (fires a `done_when`), `h` person hand-back, `p` hand-back with the "keep my pages" box, `o` hand-off timeout. Prefix `F`: session opened with `auto` on a light engine, so take-over escalates it to a full engine. Prefix `H`: session opened with driver `human`.

## Sequences and outcome

Person typed on P while holding control unasked, or during a sensitive hand-off. Expected and found: P blocked.

| Sequence | Outcome for P |
|---|---|
| t i h | blocked |
| t i a h (the N15 sequence) | blocked, the handoff result has no page content |
| t i q (done_when already true, auto-return at once) | blocked |
| t i d g (take-over, ordinary hand-off with done_when, auto-return) | blocked; the handoff result shows `/ok`, which the person did not act on |
| t i s h, t i D g | blocked |
| t t i h, t i t h, t i t a h (N16 sequences) | blocked |
| s i h, s t i h, D i g | blocked |
| t i a o, t i s o (timeout) | session closed, nothing left to read |
| F t i h, F s t i h, F t i a h (escalation at take-over) | blocked |
| t i h t i h, t i h a i h, a i h t i h, a i h s i h (two periods) | P blocked after the unasked/sensitive period |
| t i p a h, a i p, a p | blocked |

Not in the class (the agent asked with an ordinary reason): readable, as the contract states (N17).

| Sequence | Outcome for P |
|---|---|
| a i h, a t i h, a i t i h, F a t i h | readable (N17, stated limit) |
| d i g (ordinary hand-off, done_when auto-return) | readable (N17: the person gets no moment to tick the box) |
| a s i h (second hand-off refused while one is open) | readable, the first reason was ordinary |

Original N16 route: `a i t(2nd) g p` and `a i t p` now block P through the record (`acted_on`), not through the overwritten start page.

Not exercised meaningfully: `back` and `wait_for` (the fake page has no history and no text), so I rely on the N12 reading that they go through the same checked read.

## State after timeout and escalation

- Timeout: `expire_handoff` closes the session (manager.rs:389-395, `close_inner` at manager.rs:307-316 removes the whole `Session`). `acted_on`, `unasked` and the blocklist go with it. Nothing can unhide P because there is no session. Ran `t i a o`, `t i s o`.
- Escalation (manager.rs:884-940): replaces only `page`, `engine`, `cost`, `escalated_from`. `blocks`, `acted_on`, `unasked` stay as they were. Ran `F t i h` and `F s t i h`: P blocked after the escalation. The new page re-opens the same address, but the agent can read it only through the withheld checks.
- The sweeper (`sweep_at`, manager.rs:341) also only closes.

## Carry-over between control periods

`handback_in` takes `acted_on` and `unasked` (manager.rs:738-739) after the state check succeeds. A failed hand-back (state not Human/NeedsYou) returns before the take, so nothing is lost. `request` clears nothing now. So a finished period leaves nothing behind except the blocklist, which only grows. What carries over hides more, never less: `t i h` then `a i h` leaves P blocked; `a i h` (P readable) then `t i h` blocks P. Nothing from an earlier period turned out to unhide a page in a later one.

## Findings

### N15: closed
Sequence: take over, type on P, agent calls `handoff` with an ordinary reason, then hand-back or `done_when`. Result now: P blocked, the handoff result has no content (runs `t i a h`, `t i q`, `t i d g`).
Why: manager.rs:687 `unasked |= reason.is_none()` is set at take-over and kept until hand-back; manager.rs:740 blocks `acted` when `unasked`. `request_handoff` (manager.rs:695-717) no longer clears `acted_on`.

### N16: closed
`takeover` no longer clears `acted_on` (manager.rs:672-693 sets only `url_at_handoff` and the flag). Runs `t t i h`, `t i t h`, `t i t a h`, `a i t p`: P blocked.
Remaining detail, not a leak: `url_at_handoff` is still overwritten on a second take-over (manager.rs:684), so for a sensitive or private hand-back the "page it started on" can be the later page. The typed-on pages are in `acted_on`, so P is still covered.

### N18: a session opened with driver human has no unasked flag (new, low, open)
Sequence: a session opened with `driver: "human"` (manager.rs:489-491 calls `handoff.takeover()` directly; `unasked` starts false, manager.rs:522). The person types on P. The agent calls `handoff` with an ordinary reason. The person hands back without the box. Run `H i a h`: P readable, `click` works, the handoff result has content. `H i h` (no agent call) is blocked, because `asked` is false. Also `H i q` and `H i d g`: readable.
What the agent gets: the content of the pages the person typed on, as the walker shows them.
Why low: who can make this call. An Agent-tier token cannot reach an Owner-opened session (contract.md:59); the Owner tier can already take the REST screenshot of any page, which is not withheld (contract.md:116), so an agent with an Owner token gains nothing. An Agent-tier agent can open a human-driven read session itself through REST (auth.rs:355-361, routes.rs:335-340), but then it is the one who asked the person in, and the same agent can already pick an ordinary reason and get the N17 result. So the route adds nothing the contract does not already state. It is still inconsistent with the rule "unasked take-over", and the person-opened "Sign in once" and the new-session page default (`new-session-page.ts:57`) are human-driven.
Fix: start `unasked` as `req.driver == Driver::Human` (manager.rs:522), or treat a session without any reason as unasked until the first agent-driven period.

### N19: input racing a hand-back (new, low, open, read in code, not run)
`input` (manager.rs:835-858) checks `input_allowed`, releases the lock, awaits the page address, then takes the lock again and records the page, then sends the event. A hand-back or `done_when` auto-return that lands between the check and the record is processed first by `handback_in`; the event is still sent, and the page is pushed into `acted_on` after the take. Effect: one event typed after control returned, on a page not blocked in the finished period (blocked only at the next hand-back). Needs the hand-back inside a window of one address read and an event that is the first one on that page. I could not interleave it with the fake page, so this is established by reading only. Fix: re-check `input_allowed` under the lock before the event is sent, or record and send under one lock hold.

### Stated limit seen again (not new)
The page an unasked take-over ends on is blocked only if the person acted on it. A form submitted by Enter or a click that lands on a confirmation page leaves that page readable (`t i d g`: handoff result showed `/ok`). Contract.md:118-119 says only pages clicked or typed on are recorded, so this is as written; low.

## Not established

- Real engines: I used the fake page, so whether a real engine restores typed values on a revisited page is UNKNOWN (as in 3i).
- N19 timing in a real browser: UNKNOWN.
