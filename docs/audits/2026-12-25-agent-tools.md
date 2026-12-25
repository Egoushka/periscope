# Security review: approvals and stop-all at 8ec84c9, and `screenshot_devices` (2d9ba28)

One independent review. "Proven" means run by the reviewer: the server built from 8ec84c9, driven over MCP and REST against a local Chromium and a local test site, unless the row says otherwise. "Code" means read. The repo's test tiers were not run. No fix is in this review.

## Verdicts

| Change | Verdict |
|---|---|
| Approvals and stop-all, `8ec84c9~4..8ec84c9` | **FAIL**: H1, H2 and H3 |
| `screenshot_devices`, 2d9ba28 | **PASS**, with L5 |

Stop-all held in every run: a waiting call returned the refusal, a new call was refused, an agent token got 423, hand-back answered 409, and a cross-origin or origin-less `POST /api/stop` got 403. The answer routes refuse every bearer token and the agent token cannot sign in.

## Findings

| Finding | Evidence | What fixes it |
|---|---|---|
| **H1 High**: a file is sent without a question when its file input is hidden, the usual styled upload button. `walker.js:17-26` leaves hidden elements out of the snapshot, and `risk.rs:94-116` looks for a chosen file only there | Proven. A form with `<input type=file style="display:none">` holding a file, click on Continue: no question, and the site received the file's bytes. The same form with a visible input asked. The file was put in the input by the test page's script, standing for a person's choice | Ask the page for every file input that holds a file, hidden ones too, through shadow roots and same-origin frames, as `frame_urls` does; test on an engine with a hidden input |
| **H2 High**: a percent-encoded letter in the path passes the sensitive-address list, for `request` and for every write tool. `risk.rs:56-62` compares path and fragment segments undecoded, and the agent chooses the address | Proven. `request` POST to `/settings/%70assword` and `/check%6Fut/confirm`: no question, the site got `/settings/password` and `/checkout/confirm`. After `navigate` to `/check%6Fut`, `type` went through unasked; on `/checkout` it asked. The test site serves both spellings as a server that decodes paths does | Percent-decode each segment (path and fragment) before matching, repeatedly or refusing what stays encoded; also decide matrix parameters (`;`) and extensions (`checkout.php`) |
| **H3 High**: the question does not show what is approved. `ask.rs:19-25,75-88` cuts the whole line at 120 characters with the agent's value first, and `ask.rs:163-167` does the same to a request, whose headers are never shown | Proven. `fill_form` with a 150-character first value, then a recipient and an amount: the card ends inside the first value; recipient and amount are not on it, and a yes fills all three. A `request` body padded in front hides `to` and `amount` | List every field, element name before value, each cut on its own; show a request body whole up to a larger bound; where something is cut, say how much, or refuse the step |
| **M1 Medium**: a held download is asked about under the page that is open at the next call, not the page it came from (`ask.rs:214-229`; the held entry carries no address). A page can start a download and go on to a trusted site; a standing "download" answer for that site then keeps the file without a question | Proven with the unit-test rig (temporary test, removed): after "until stopped" for downloads on `shop.test`, a second held file was kept with nothing asked once the tab was on `shop.test`. That the rig's file "came from" another site is the test's premise; the code has nowhere to record it | Keep the download's own address from the engine's begin event and ask and remember under its origin |
| **M2 Medium** (known gap 1): the owner token signs in for a cookie, then answers its own questions and lifts a stop. Only the owner token may open `act` sessions (`auth.rs:450-461`), so every agent that types or submits through periscope holds it | Proven: with the owner token, `POST /api/login`, then `POST /api/approvals/{id}` 204 and `DELETE /api/stop` 200. It needs an agent that can send HTTP as well as MCP. The contract says to give agents the agent token, which leaves them `read` sessions | An agent credential that may act and may not sign in, or a sign-in secret that no MCP client holds. The pull request should not say "no token can answer" until then |
| **L1**: a second call while a question waits is refused as busy, but the operator is notified and the trail written first (`ask.rs:196-201`), with no limit; a denied step can be asked again at once | Proven: 20 busy `click` calls, 20 notify posts, one question pending | Check for a waiting question before notifying; limit repeats after a no |
| **L2**: a write `request` to an unlisted path that the site answers with a same-origin 307 or 308 to a listed one is delivered unasked (`request.rs:1256-1263` compares origins only) | Code. A test with such a redirect would settle it | Run the address list on each redirect target of a write |
| **L3**: an answer is bound to the address and the element, not to the rest of the form. `navigate` is not held back while a question waits, so the same address can be loaded again under the person's question with other contents | Code. An engine test that reloads a changed form between question and answer would settle it | Refuse `navigate` and `back` while the session has a question waiting |
| **L4**: `stop_agents` holds the lock of all sessions while it asks each page for its address; a page stuck in script delays the taking over, and every other session call. The latch is already closed | Code. A stop against a page in an endless loop would settle the delay. A `session_close` already running when stop lands can also close the session that just became the person's (`mcp.rs` lets it finish) | Read addresses outside the lock, with a time limit |
| **L5** (2d9ba28): a `screenshot_devices` call that is dropped while its throwaway context is being made leaves that context in the engine; the guard closes only a finished page, and `Context` has no `Drop` | Code. Cancel during creation and count `Target.getBrowserContexts` | Own the context by a guard from the moment it exists |

## The builder's known gaps

| Gap | Judgement |
|---|---|
| 1. Owner token signs in and answers | Finding M2 |
| 2. Sensitive-address lists are heuristics | Acceptable as a list; H2 is not a missing site but a spelling that passes the list |
| 3. Frame addresses are `src` read in the main world | Acceptable: the agent runs no script in the page |
| 4. Window between the last recheck and the click | Acceptable; L3 is wider and can be closed |
| 5. An agent's download that ends after a take-over is not held | Acceptable: the agent learns nothing of it. The person sees it in their list as if it were theirs |
| 6. A dropped call may have reached the site or left a page open | Acceptable, and the contract says the first |

## Checked, nothing found

- Write tools: `click`, `type`, `select`, `fill_form`, `request` and held downloads reach the question; there is no script, key, drag or dialog tool, popups are denied, and `navigate` allows `http` and `https` only. GET navigation to a form's address is not asked about, as the contract's method list says.
- Lists and answers are per person; the cookie routes refuse cross-site writes.
- Stop: the latch closes before the sessions lock, open and hand-back check it, it survives a restart and an unreadable file counts as stopped (unit tests read, not run).
- `screenshot_devices`: the session's ownership, the withheld-page rule on the address asked for and the one loaded, the host rules, downloads and popups hold in the code; one call on Chromium returned four pictures. A filled field inside a cross-origin frame shows in a picture, as it already does in `screenshot`.

## Recheck at 8e13d207cb6f667548b93652f566bbd5e901a221: FAIL

Scope: 5d2d113, 52392cd and the merge. The merge tree equals the automatic merge of its parents, so it holds no hand edits. `cargo test -p periscope` passed. Live probes ran against headless Chromium on loopback.

### Earlier findings

| Finding | State | How checked |
| --- | --- | --- |
| H1 | Fixed for hidden inputs, open shadow roots and same-origin frames. A file in a closed shadow root or held only in script still leaves unasked, as `docs/contract.md:170` says | Run |
| H2 | Fixed: 13 encoded, matrix, extension and case spellings asked. `/checkout:confirm` did not; a colon now separates the words of a path | Run; the colon by `an_encoded_or_dressed_up_path_is_still_the_listed_one` |
| H3 | Fixed: every field listed, each cut says how much, over-long steps refused. Query values named `token`, `code` or `key` show as REDACTED on the card | Run |
| M1 | Fixed: asked and remembered under the download's source | Read; no lease broker here, so no live download |
| M2 | Fixed: the act token got 401 at sign-in and 403 on approvals, stop, sessions, tokens, live and takeover. It holds only where agents get `PERISCOPE_ACT_TOKEN` and not the owner token | Run |
| L1 | Fixed: 20 busy calls, 1 notify; a denied step is refused for 60 s in that session | Run |
| L2 | Fixed: 307 to a listed address refused, nothing sent | Run |
| L3 | Fixed: navigate, back, type and request refused while a question waits | Run |
| L4 | Fixed: addresses read outside the lock with a time limit; agent close refused once stopped | Read |
| L5 | Fixed: the device page is made in its own task and closed by its guard | Read |

### New findings

| Finding | Evidence | Fix |
| --- | --- | --- |
| **N1 High**: a hostile page makes an agent's click land on another origin's sensitive page with no question. Refs restart at `e1` in each document (`walker.js:117-126`), and the write is by ref after the check (`ask.rs:292-295`, `driver_seam.rs:201-209`), bound to no document. The first review called this window acceptable; that was wrong | Run. A page on origin A navigates to B when it sees the ask step's snapshot; the agent's `click` on "Next" pressed "Delete account" on B's `/security` page. 12 of 12 unasked with a local victim, 8 of 12 with a victim answering after 300 ms. Controls: no redirect sends nothing; a direct click on B asks | Bind the check and the write to one document: give each document's refs a random base, or carry a document id from `look` and refuse in the same evaluation that resolves the ref. Cover coordinate clicks (`rect`, then mouse events) too |
| N2 Low: a `run_code` script can hold hundreds of MB. `script.rs:47,215` bound one string, not the arguments of a call | Run on a harness with `script.rs`: a 4 KiB script reached 334 to 514 MB; four at once about 2 GB. Note: the compose example, `deploy/compose.yaml`, sets no memory limit | Lower `MAX_STRING` or bound the bytes of call arguments |
| N3 Low: a new session may ask again at once after a no, because the key holds the session (`approvals.rs:109-118`) | Run: 3 new sessions, 3 new questions and notifications | Keep the refusal by person, class and site |
| N4 Low: the 4 script slots are shared by all people (`code.rs:18,40`), and are taken after the yes, so one person's scripts can refuse another's approved one | Limit run (4 ran, 3 refused); the cross-person part read | Count per person; take the slot before asking |

### run_code

No way past the tools, approvals or stop was found apart from N1, which direct calls share. Over 52,000 extreme-argument and index cases gave no panic, abort or run past the 5 s own-time limit. Run live: inner writes ask their own question; stop ends a script and removes its waiting question; takeover refuses later calls; a named foreign session is overwritten; a `read` session cannot click.

### The builder's four points

- Closed shadow root, cross-origin frame, script memory: acceptable as documented. periscope has no upload route, so a file gets there by the page's own script or a person at the engine (read).
- A write already past `acting_page` when a question is raised: acceptable; the step is compared again after the yes (read). N1 is the separate, serious gap after that comparison.
- "Until stopped" for scripts: acceptable. It is per session and start origin, stop clears it, and inner writes still ask (run). The card should say it covers later scripts it does not show.
- The 4-script limit works (run); add a test.

The builder's finding-to-test map and open-gap list named in the task are not in this file at 8e13d20.

## Fixes after the recheck: finding to test

The builder's map. Each N test failed against 8e13d20 and passes now unless the row says otherwise.

| Finding | Fix | Test |
| --- | --- | --- |
| N1 | Each walked element carries a seal: a random mark of its document, what the element is and where it leads. An agent act works the seal out again before acting. `type`, `select`, `fill_form` and every act on Firefox, moli and Lightpanda act in the same evaluation, by events the page script dispatches. A click on Chromium is real engine input, sent only after a guard script in an isolated world has been armed for one press on the checked element: the guard stops the marked press anywhere else, also in frames and in a document that replaced the checked one. A person's input carries no mark and is never stopped. An agent has no act by coordinates, key, drag or file choice. What is left is in `docs/contract.md`, "Acting on what was checked" | `binding.rs` on Chromium, moli and Lightpanda: the reviewer's redirect at 0 and 300 ms for `click`, a script's `click`, `type`, `select`, `fill_form`; the same element changed in place (name, form target); an unchanged page is acted on. Before: Chromium 10 of 10 redirect and 10 of 10 in-place acts done unasked, moli the same, Lightpanda 10 of 10 in place; its redirect cases passed before the fix in the last run (one had pressed in an earlier run), so they prove less there. `input.rs` (Chromium): the click is trusted and opens a new tab; one arm serves one press; an element renamed, moved, covered or replaced under the press gets nothing; a marked press in a frame nothing armed does nothing; a zoomed page. The disarm after a press that reported nothing: `a_failed_press_leaves_nothing_armed_when_the_element_moved_to_a_frame_chromium` |
| N2 | The interpreter's thread is counted and a script is stopped above 64 MiB | `script::tests::memory_no_size_limit_sees_is_bounded_too` (fails with the bound removed); `pages_read_one_after_another_do_not_count_against_the_limit_once_dropped`. Peak of the test process over those cases: 87 MiB, against 334 to 514 MB reported for one script |
| N3 | A no is kept by person, class and site, and survives the session; one question of that key waits at a time | `approvals::tests::a_no_holds_for_the_person_class_and_site_in_every_session_until_the_minute_is_over`, `sessions_can_not_queue_up_the_same_question`; `api.rs` `a_script_is_asked_about_once_and_its_calls_are_checked_like_any_other` |
| N4 | Four scripts per person, sixteen in all, the place taken before the question | `script::tests::a_person_has_four_places_and_gets_one_back_when_a_run_ends`; `api.rs`, the same script test |
| Card for a script | The question's reason and `untilStopped.scripts` say later scripts are covered | `approvals::tests::until_stopped_says_what_it_would_cover` |

Added after the recheck: the question carries `target`, the box of the one element it is about (`docs/contract.md`). Nothing is decided by it. It is read by the page script once a second while the question waits, so a page can feed it false numbers and can notice that it is being read. Test: `target.rs` (Chromium, moli, Lightpanda, Firefox).

Earlier findings, checked as fixed by the recheck: H1 `a_file_held_by_any_input_makes_the_step_ask_hidden_ones_too`; H2 `an_encoded_or_dressed_up_path_is_still_the_listed_one`; H3 `every_field_of_a_step_is_shown_and_a_cut_one_says_how_much_is_missing`, `a_request_shows_its_headers_and_whole_body_or_is_refused`; M1 `a_download_is_asked_about_and_remembered_under_where_it_came_from`; M2 `the_act_token_drives_act_sessions_and_is_nothing_of_the_persons`; L1 `after_a_no_the_same_kind_of_step_is_refused_unasked_and_busy_calls_raise_nothing`; L2 `a_sessions_request_is_not_redirected_to_an_address_that_would_ask`; L3 `nothing_moves_or_changes_the_page_while_a_question_waits`; L4 `stop_does_not_wait_for_a_stuck_page_and_a_close_under_way_leaves_the_persons_session`; L5 `a_call_dropped_while_a_page_is_being_made_still_closes_it`.

## Recheck at bcee5a0: PASS

Nothing blocking. The reviewer left these, closed after bcee5a0. The same reviewer passed those closing changes at ef39bb61 with nothing blocking.

| Finding | State | Test |
| --- | --- | --- |
| F1: names a page gives its elements, in the walker and the press guard | Fixed | `input.rs`: `a_named_element_does_not_open_the_guard_chromium`, `a_check_that_throws_holds_the_press_chromium`, `the_guard_installs_beside_an_element_of_its_name_chromium`; `binding.rs`: `names_that_shadow_members_are_read_past` |
| F2: no test depended on the mark of the document | Added; it fails with the mark taken out of the seal | `binding.rs`: `a_twin_of_the_page_is_not_the_page` |
| F3: the end of an arm after a press that failed | Fixed | `input.rs`: `a_failed_press_leaves_nothing_armed_when_the_element_moved_to_a_frame_chromium`, `an_arm_no_press_came_for_expires_chromium` |
| F5: `page changed` can be answered although the element's handler already ran | Documented in `docs/contract.md`, narrowed after ef39bb61 (below) | none, a documented limit |

Builder's run of the closing changes: the workspace tests without the end-to-end crate, 724 passed; `binding.rs` on Chromium three times and once each on Chromium with a process per site, Firefox, moli and Lightpanda; `input.rs` on Chromium three times and once with a process per site; the other end-to-end files once on each engine they cover. On a heavily loaded machine, running the engines side by side, some runs answered `page changed` or `closed`, or missed an element, on pages that had not changed; each of those sets passed when run alone.

## After ef39bb61

Changes made after the reviewed commit. An independent reviewer passed them at 0fe08104, with no important finding: `input.rs` 12 of 12 on Chromium, `binding.rs` 6 of 6 on moli and on Lightpanda. Firefox was not run for this part.

Left open, all minor:

- A page that rewrites itself with `document.open()` and adds its own capture listener before the guard listens again can act on the click, and the answer is still `not done`.
- The guard also reports a press as held at `pointerup` or `click`, after earlier handlers ran.
- A press the engine refused answers `may have happened` after 2 s, without the cause.

| Finding | State | Test |
| --- | --- | --- |
| A click that ran was answered `not done` when its report fell out of the event channel, as after a handler that logs 10000 lines | Fixed: the report is read while the press is sent. `not done: the page changed` only where the guard says it held the press; with no word back, `the click on eN may have happened` | `input.rs`: `a_click_that_floods_the_console_is_answered_as_done_chromium`, `a_page_that_changes_under_the_press_gets_nothing` |
| A page whose `mousedown` handler ran over 5 s never got the click | Fixed: the 5 s is checked only where a press takes the arm | `input.rs`: `a_slow_handler_does_not_lose_the_click_chromium` |
| H2: `/checkout:confirm` was not asked about | Fixed | `risk.rs`: `an_encoded_or_dressed_up_path_is_still_the_listed_one` |

Known limit, in `docs/contract.md`: two clicks at once on one page can hold each other's press. Nothing lands unchecked.

Builder's run of these changes: `binding.rs` on Chromium once (6 passed), `input.rs` on Chromium twice (12 passed each), the driver crate and the `periscope` crate. The other engines were not run again.
