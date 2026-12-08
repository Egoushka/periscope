Verdict: fail

# Security gate 3d: re-check of the open findings from 3c

Commit under test: 9178568 (the clipboard and URL fix). HEAD is df2bad3; `git diff 9178568 HEAD -- crates` is empty, so the code is the same. Read-only review. No engine was run (none on this box), so anything that depends on engine behaviour is marked UNKNOWN. Unit tests run: `clipboard_chords_are_recognised` passes in `periscope-driver`; `safety::tests::urls_lose_fragment_user_info_and_credential_values` passes in `periscope`.

## Results

| Finding | Severity | Status |
|---|---|---|
| F4 shared clipboard | was medium | closed for every path I could reach; four low hardening gaps listed below |
| L1 URL redaction, query names | low | open, still low |
| L1b credentials in the URL path | new, medium | open |
| N3a, N3b, G1a, G5 | low | all still low |

## F4: clipboard (closed, with low residuals)

What an attacker gets if it were open: person B presses a paste chord and reads what person A (or A's agent) copied, because the engine has one clipboard for all sessions.

What I tried and found:

- Chord detection. `uses_clipboard` (`crates/periscope-driver/src/input.rs:142-150`) lower-cases the key name, so `c`, `C`, `x`, `v` with Ctrl or Meta are caught in any case and with any extra modifier (Shift, Alt). It also catches Ctrl+Insert, Shift+Insert, Shift+Delete and the names Copy, Cut, Paste. `parse_key` (`input.rs:41-65`) turns `ctrl`, `cmd`, `command`, `super`, `option` into modifiers, so `Control+c`, `Meta+V`, `cmd+v`, `Ctrl+Shift+V` all reach the check. The test at `input.rs:263-272` covers these.
- Entry points. `Page::key`, `key_down` and `key_up` all return early before any engine call (`page.rs:347`, `:384`, `:393`). The Firefox path (`bidi.rs:154-160`) is only reached through the same `Input.dispatchKeyEvent` call, so it is covered. The `commands` field only ever carries selectAll, undo, redo (`input.rs:153-165`; the copy, cut and paste commands were removed).
- Other input. `insert_text` (`page.rs:400-406`) sends a given string, never the clipboard. `evaluate` is not exposed by `mcp.rs` (no match). Mouse: the only callers pass the left button (`adapter.rs:178-181`; grep finds no Middle or Right use anywhere in `periscope` or `periscope-engined`), so no context menu and no middle-click paste. Drag and drop of selected text: only left-button down, move, up exist; headless engines have no OS drag session. Cross-session effect UNKNOWN, no mechanism found.
- What the live view really sends. `ui/src/app/screencast.ts:85-87` sends only `ev.key` with no modifiers, so Ctrl+V from the UI types a plain `v`. It is never a chord. Only a hand-made request to the input route could carry `Control+v`, and that is caught.
- Permission. `deny_powerful_features` (`browser.rs:98-103`) denies `clipboard-read` per context (`browserContextId`), plus geolocation, camera, microphone, notifications, midi.

Low residuals (none established as an exploit):

1. `key_down` and `key_up` check one key spec at a time. On Firefox (BiDi), key state persists across `performActions` calls, so `key_down("Control")` then `key_down("v")` would be a real Ctrl+V: the second call has no modifier, so the check passes. No code in `periscope` or `periscope-engined` calls them (grep), so it is a latent hole in the public driver API. On Chromium the modifier is a per-event field, so it does not apply. Fix: refuse `v`, `c`, `x`, `Insert`, `Delete` in `key_down` when a modifier key is tracked as held, or drop the two functions.
2. Key names are not fully canonical. `Control+KeyV` parses to the name `KeyV`, which `uses_clipboard` does not match. `cdp_key` gives it virtual key code 0 (`input.rs:114-146` branch for multi-character names), and Blink's shortcut table is keyed by that code, so I expect no paste. Whether Chromium derives the code from `code: "KeyV"` when the number is 0: UNKNOWN. Fix: with Ctrl or Meta held, allow only an explicit list of known names, refuse the rest.
3. `deny_powerful_features` discards errors (`let _ =`, `browser.rs:101`). If Chromium rejects `Browser.setPermission`, nothing is denied and nothing is reported. Default behaviour in headless then: UNKNOWN. `clipboard-write` is not denied; a page can overwrite the shared clipboard, but nothing in Periscope reads it back now.
4. The test at `tests_cdp_gaps.rs:175-188` uses a fake engine; the real two-context Chromium test the earlier gate asked for still does not exist.

## L1: URL redaction (open)

Where URLs reach an agent (checked): `snapshot` prints `redact_url` (`mcp.rs:313`); `tabs` (`mcp.rs:475`), the handoff result (`mcp.rs:527`), the navigate trail (`mcp.rs:367`) and the session view for an agent (`manager.rs:559`) print `origin_path` (scheme, host, port, path; no query, no fragment: `handoff.rs:171-183`). `meter` stores the URL internally and does not print it. The person-side route uses `redact_url` (`routes.rs:418`). No path found where a full URL goes out raw.

### L1a: query names (low, open)

What changed: bare segments with no `=` are now redacted, `;` splits pairs, `session`, `sessid`, `auth`, `passw`, `credential` are contained-words, and the invalid-URL branch drops the query. These cases are closed (`safety.rs:66-100`, test at `:228-245`).

Still in clear when read from the lists (`safety.rs:27-30`, `:66-67`), judged by the name only:

- `ticket` (CAS and Auth0 reset or sign-in tickets), `assertion`, `samlresponse`
- `pass`, `pw`, `pin` (a GET login form with a field called `pass` puts the typed password into the URL)
- `otpcode`, `smscode`, `verifycode`, `pincode` (one token, no listed word inside)
- any value under a neutral name: `?next=https%3A%2F%2Fapp%2Fcb%3Fcode%3D...`, `?continue=`, `?k=`, `?t=`
- path parameters such as `;jsessionid=` (`u.set_query` never touches the path)

A name denylist cannot cover this class; each hole is one more word. Severity stays low because on a page the person handled under a sensitive hand-off, the page is withheld and `snapshot` prints no URL (`mcp.rs:275`); the leak needs a non-withheld page.

### L1b: credentials in the URL path (new, medium, open)

What an attacker gets: a prompt-injected or malicious agent reads a live one-time link. Example: the person opens a password-reset or invite link inside the session, for instance `https://site.example/reset/uidb64/<token>/` (Django) or `/password/reset/<token>` (Laravel). The agent sees the full path in `tabs`, in the handoff result `url:` line and in the session view, even when the page itself is withheld (`mcp.rs:527` prints `origin_path` in exactly the withheld case). The token is still valid until the person submits the new password. The agent opens its own session at that URL and sets a password. Account takeover of an account whose password the person was resetting.

Evidence: `origin_path` keeps `u.path()` unchanged (`handoff.rs:178`); `redact_url` leaves the path alone and says so in its own doc comment (`safety.rs:77-81`). Every agent-facing output above uses one of the two. The test at `safety.rs:228-245` has no path case.

I did not run it; this is by reading the two functions. Severity medium because the effect is full account takeover and the flow (a person resets or verifies something in a session the agent watches) is the main use of the product. The needed condition is a site that puts the token in the path.

Fix size: small to medium. Options: (a) agent outputs show origin plus a path where each segment that is a random-looking string (judged from the path itself, not a fixed length) is replaced by a mark; (b) agent outputs show origin only after a sensitive hand-off; (c) add `ticket`, `pass`, `pw`, `otpcode` style words and redact values that are themselves URLs for the query side. Do (a) or (b) plus (c).

## The four lows from 3c

**N3a (guard judges a snapshot, write re-resolves the ref): still low.** A page can copy a `data-periscope-ref` onto another field between the check and the write. What the agent gets: its own text typed into a sensitive field. It reads nothing back: `type_text` returns Ok on both the real-input path and the DOM fallback (`page.rs:312-332`), and `holds` compares the field with the agent's own text and returns only a yes or no that the code swallows into the fallback. So no value reaches the agent, and the agent only wrote its own text. The page needs to cooperate. Not worse than stated.

**N3b (focus moves after the check): still low.** Same reasoning: text the agent chose lands in a different field, nothing is read out. The closed-shadow-root `delegatesFocus` case needs the page to build it. No read primitive found. Not worse than stated.

**G1a (same-URL round trip, framed same-origin path): still low.** `read_checked` (`mcp.rs:96-117`) compares URL strings before and after. Defeating it needs a withheld page that redirects back to the first URL within one read, so the withheld site must cooperate (an open redirect). The framed variant (`walker.js:186-190` reads same-origin iframes, judged by the top URL only) needs a site that frames its own withheld page, for example a webmail with a preview pane. Field values in either case are still redacted by the walker (`walker.js:136`), so what leaks is page text. Not worse than stated.

**G5 (`done_when` is a one-bit oracle): still low.** `check_done` (`manager.rs:726-757`) matches the agent's regex against the raw URL including query and fragment, and its text against the full page text, only while the person is driving (`input_allowed`). Each probe needs the person to take over once, and the agent learns one bit per hand-off. It is visible to the person and slow, but it is a real leak of the content of a page while the person drives; the fix is small: match `url_matches` against `redact_url` output, and make `text_contains` use the same redacted snapshot text the agent would get.

## Not reached

Real Chromium or Firefox (clipboard across two contexts, whether `Browser.setPermission` succeeds, whether code 0 plus `code: "KeyV"` pastes). Drag and drop between contexts. The routes layer's own check of the key string sent by the person (the input route in `routes.rs`) was not read; if it validates names that closes residual 2.

## Counts

Closed: F4 (with four low residuals). Open: L1a (low), L1b (medium, new). Lows re-judged: N3a, N3b, G1a, G5, all still low. Verdict fails on L1b.
