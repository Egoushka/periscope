Verdict: fail

Round 3h, read-only re-check of PR Egoushka/periscope#3, branch v0, HEAD bf33726. Question: is N7 closed for the class "after a hand-off whose reason was sensitive, the agent reads a page that showed what the person typed"?

Short answer: N7 is closed for that class. The verdict is still fail because I established one new medium finding (N10) from the code and a run: the same protection does not exist when the person takes over without a sensitive reason, and a person cannot mark a take-over as sensitive. It is outside the literal N7 class but inside the purpose of the block.

I ran the existing suite (`cargo test -p periscope`: 133 + 33 pass, 0 fail). I added two temporary tests (an address-variant probe in handoff.rs, a sequence probe in mcp.rs), ran them, and removed them. Engines were not run; anything that depends on a real engine is marked UNKNOWN.

## Findings

| id | what | severity | status |
|----|------|----------|--------|
| N7 | page the person acted on mid-hand-off is not withheld | medium | closed |
| N10 | take-over without a sensitive reason records nothing; the person cannot mark it sensitive | medium | new, open |
| N11 | fail-open when the page address cannot be read at the person's event; address read and dispatch are not atomic | low | new, open |
| N12 | the agent can click, type, select, fill and go back on a withheld page without seeing it | low | new, open (from code, not run) |
| N13 | page reached only by redirect or script and never acted on is not recorded | low | stated limit, open |
| N14 | blocklist key differs for a trailing slash, `//`, path case, percent-encoding, trailing-dot host, `;params`, another scheme | low | new, open |

### N7: closed

`Manager::input` (manager.rs:811-833) takes the page address with `page.url()` (the live `location.href`, so a pushState path change is seen, page.rs:241) and calls `blocks.block(&at)` at line 829 before `page.input(ev)` at line 832, for every event except `move` and `scroll` (line 821), when the hand-off reason is sensitive. `complete_handback` (handoff.rs:267-274) still adds the start page and the end page.

Run, fake page, sensitive reason "enter the credit card": start `/start`; person goes to `/a` (move, scroll), then `/pay` (move, text), then `/order/1`, then `/thanks` (no events), hands back. Afterwards the agent's `tabs` call gave: `/start` withheld, `/a` readable, `/pay` withheld, `/order/1` readable, `/thanks` withheld.

- Enter that navigates away: the page is recorded before dispatch (line 829 before 832), so the form page is recorded and the page after the redirect is not (see N13).
- A `move` or `scroll` first, then `text`: the `text` event records the page. Confirmed by the run.
- pushState between events: the address read at each event is the live one, so the path current at that event is the one recorded. A path change with no event in between is the N13 case.
- POST to the same path with a different query: the key drops query and fragment (handoff.rs:196-208), so both are the same entry. That blocks more, not less. Side effect: a hash-routed app that lives on one path is withheld as a whole once it is recorded (availability only).
- Typing in an iframe: the event is recorded under the top page address, so the whole page is withheld. Good.
- Popup or new tab: the driver holds one page per session (mcp.rs:467), the live view streams that page only, and the driver has no code for other browsing contexts. What a real engine does with `window.open` is UNKNOWN (not run).
- Other routes to `Manager::input`: only the live socket (routes.rs:517), owner token only (routes.rs:451). `takeover` and `handback` routes carry no page events. Closed.
- The hand-off timeout closes the session (manager.rs:384-390), so there is no unrecorded return to the agent.

The existing test `a_page_the_person_acted_on_mid_handoff_stays_withheld` (mcp.rs:1013) passes. It is thin (one click, fake page), but the sequence run above covers the rest.

### N10: take-over without a sensitive reason records nothing (new, medium, open)

Where: manager.rs:822 (`reason().is_some_and(is_sensitive_reason)`); handoff.rs:90 and 40 (reason is `None` for a take-over the person starts, and is cleared at hand-back); routes.rs:362-365 (the `takeover` route takes no body, so the person has no way to say "sensitive"); handoff.rs:161-168 (sensitivity is a keyword list on text the agent wrote).

Run: session on `/login`, `takeover` with no hand-off, a `text` event, `handback`. Then `tabs` on `/login`: not withheld, content returned (`reasonNone login withheld=false`).

What the agent gets: the full snapshot of the page the person typed on. The snapshot hides a field's value only if it is `type=password` or its `autocomplete` starts with `cc-`, `one-time-code`, `current-password`, `new-password` (walker.js:4, 111-115, 136). Every other input shows its `value` (walker.js:137-140). A card number typed into a field without `autocomplete=cc-number` (many sites), a bank PIN in a text field, a recovery code, a name and address are returned as text. Same result when the agent's own reason has no keyword ("sign in", "checkout", "pay"): `is_sensitive_reason` is false and nothing is recorded.

Why medium: "a person watches and can take over" is the core flow, and the person who takes over to type a card is exactly the person the block is for. The gate depends on words the agent chose, not on what the person did.

Fix direction: when the person drives and a page receives a `text` or `key` event, record it whatever the reason (the cost is only that such pages are withheld), or let the take-over route carry a sensitive flag, or record when the walker reports a filled field that is `redacted` or card-shaped. Not a fixed list of words.

### N11: address read fails open; read and dispatch are two steps (new, low, open)

Where: manager.rs:826 `page.url().await.unwrap_or_default()`; handoff.rs:235-239 `block` ignores an empty key; manager.rs:832 dispatches regardless. Same pattern at manager.rs:719 and 677.

If the address cannot be read at the moment of the event (an engine error while a navigation commits), nothing is recorded and the person's event is still delivered. If the page navigates between the read (line 826) and the dispatch (line 832), the event lands on a page that was not recorded (the earlier page is). I could not run a real engine: how often `location.href` evaluation fails during a navigation is UNKNOWN. The same fail-open at hand-back (line 719) can leave the end page unrecorded. Low because a single failure must coincide with the one event that carries the secret. Fix: on an unreadable address, refuse the event or withhold everything until the next readable address; also record again after dispatch.

### N12: blind actions on a withheld page (new, low, open, from code not run)

Where: `agent_page` (manager.rs:643-651) checks only that the agent drives; `click`, `type_text`, `select`, `fill_form` (mcp.rs:377-412) run the action first and only the result goes through `view` and `read_checked`. Refs (`e1`, `e2`...) are guessable.

After a hand-off the agent can click a ref on the withheld page it cannot see. If the click changes the page to one not recorded (a single-page app route that keeps the typed data in memory, such as a "review" step), `view` then reads that new page. It is the N13 route with the agent supplying the click. Low because it needs a page that echoes typed data and a lucky ref. Fix: refuse write tools while the current address is withheld, with a message that says to navigate.

### N13: a page only passed through is not recorded (stated limit, low, open)

The order-confirmation example: `/pay` (typed, recorded) then a redirect to `/order/123` showing the last four card digits, then a script or second redirect to `/thanks`, hand-back there. `/order/123` is never recorded (my run: `/order/1` readable). If the person clicks anything on `/order/123`, or hands back while on it, it is recorded. `back` from `/thanks` lands on it. What the agent gets: whatever the site echoes, normally masked card digits, name, address, order number. The typed secret itself (full card number, CVV, password, one-time code) is not echoed by a normal site, and the screenshot path also withholds when a redacted field is filled (mcp.rs:419). Rated low. A site that echoes a one-time code or a reset link on such a page is the exception and is UNKNOWN for any given site.

### N14: address variants (new, low, open)

Run on a recorded `https://shop.test/pay/q7w8e9`. Same entry (blocked): query, fragment, `SHOP.test`, `:443`, `HTTPS://`, `user@`, `/./`, `/x/../`, backslashes. Different entry (readable): `http://` scheme, trailing slash `/pay/q7w8e9/`, upper case `/PAY/...`, `//pay/...`, percent-encoded `%71%37`, `%2F`, trailing space `%20`, `;jsessionid=1`, `/index.html`, trailing-dot host `shop.test.`, `www.shop.test`.

The agent knows the start page path (it was there before the hand-off), so it can try these. Each is a fresh page load, which drops the typed DOM state, so what comes back is what the server returns on a plain GET for that address. For a server that renders a stored value at that path (an order or profile page), that can be the same data. Low: it needs the server to serve the same stateful content under the variant. `www.` and the other scheme are usually different cookie origins, so nothing typed is there. Fix: normalise the key (strip one trailing slash, collapse `//`, decode percent-encoding of unreserved characters, drop `;params`, strip a trailing dot, compare path case-insensitively).

### Does every read tool check the withheld rule on the page it lands on? Closed

All of these go through `view` -> `read_checked` (mcp.rs:97-116, address read before and after, re-read once, error on a second change): `navigate` (mcp.rs:358), `snapshot` (:374), `click`, `type`, `select`, `fill_form`, `back` (:481), `wait_for` (:445, and a withheld page stops the wait without an answer), `tabs` (:470), `screenshot` (:417). REST snapshot and screenshot use `read_checked` (routes.rs:395, 424). The session view uses `origin_only` for a blocked address (manager.rs:562). `check_done` skips the text read on a blocked page (manager.rs:741). I found no tool that returns page content outside `read_checked`.

## Why fail

The acceptance rule is that no medium-or-worse finding I established remains. N10 is established by a run and by reading the walker, and it is medium. N7 itself would pass.
