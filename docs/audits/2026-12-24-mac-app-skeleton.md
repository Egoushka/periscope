Verdict: FAIL at cd02f62

# Security review: branch feat/mac-app-skeleton (PR #38), 565c0cf and cd02f62

One independent read-only review of the Mac app and its two crates. "Proven" means run by the reviewer; "code" means read. The fixes below are in the branch after cd02f62. They have no verdict yet: the reviewer sets the next one.

The handling of the token and of the control socket held. The app could send input to a page that the person did not mean to send.

## Findings and fixes

| Finding | Fix | Test that fails without it |
|---|---|---|
| **H1 High**: Hand Back by shortcut (Shift+Command+Return) went to the page as Control+Enter and handed nothing back | `Keys.action` keeps it for the app, and with it every Command chord that has Control or Option | `testNoShortcutOfTheMenuBarReachesThePage` walks the app's own menu bar; the UI test hands back by shortcut and reads the hub |
| **M1 Medium**: when a tab closed, the next tab the person held got the keyboard | A page gets input only after a take-over in this window or a click into it (`Store.attended`); a repeat, a release or a drag counts only where the press began | `AttendedTabTests`, `testAKeyHeldFromBeforeDoesNotGoOn`, `testAMouseButtonHeldFromBeforeDoesNotGoOn`; the UI test closes a tab during typing |
| **M2 Medium**: a long host was cut at the end, where the registrable domain is | `shown_address` splits the host by the public suffix list; the sidebar cuts the front only, and grows when the domain alone is too long | `the_registrable_domain_is_apart_from_what_stands_in_front_of_it`, `testOnlyTheFrontIsCut`, `testTheSidebarShowsTheDomainOfAnyHost` |
| **M3 Medium**: the owner token is on the Mac; the spec asks for a device key | **Open.** Not in this branch. `mac/README.md` says so, and [the plan](../specs/2026-12-24-device-key.md) is the next slice, before the app goes on the owner's Mac | none |
| **L1**: a slash at the end of the control folder's path got a link past the check | `private_dir` drops it | `an_open_folder_is_closed_and_a_link_or_a_file_is_refused` |
| **L2**: `HTTP_PROXY` applied to a hub on this Mac, so a proxy got the token in the clear | No proxy for an `http` hub, which can only be this Mac | `a_hub_on_this_mac_is_asked_without_the_proxy` |
| **L3**: answers were unpacked and read without a limit | No compression is asked for or opened, and 4 MiB is the most that is read | `an_answer_larger_than_a_hub_gives_is_dropped`, `a_compressed_answer_is_not_opened` |
| **L4**: the scheme was not shown, and the address was up to 2 seconds old | `http://` is shown; the hub's live socket sends the `url` event that the contract already named, within about 250 ms of a change; an address nobody knows is empty, also while the hub is out of reach | `an_address_that_is_not_https_says_so`, `a_new_address_is_told_at_once_and_an_unknown_one_is_blank`, `testTheLinkKnowsTheAddressBeforeTheList` |
| **L5**: any image type and size was decoded | JPEG only, sides up to 8192 and 40 million pixels, read from the header before decoding | `PictureTests` |
| **L6**: the release build carried `get-task-allow` | Off for Release; `mac/scripts/closed.sh` reads the signature in every release build | the workflow runs the check on the release build, and on the debug build, where it must fail |
| **L7**: the delay counted from any mouse move, was called the answer to an input, and there was no frame rate | Counted from the last click, key or text; the words say "the next picture"; pictures per second are measured | `the_delay_is_not_counted_from_mouse_moves`, `frames_are_counted_by_the_whole_second`, `LatencyTests` |

Nits: this record; XcodeGen is a fixed version with its checksum; the `mac` workflow also runs on `main`; secure event input is on while a page has the keys (`testOtherProgramsDoNotReadTheKeys` tests the switch, not the moment it is thrown).

## What the fixes leave

- A hub older than this branch sends no `url` event. The app then has the address from the tab list, which is up to 2 seconds old.
- The address can trail the picture by about 250 ms, and by 2 seconds on a page that does not answer.
- The next picture after a click may show something else that moved, so the delay is not proof of an answer. The spec's measure from a key press to the changed frame stays open.
