Verdict: FAIL at 48623ea (48623ea358db1d2892787cbb57448ef9aefa5318)

# Security review: branch feat/day-mac (PR #47), the Mac app's device key

One independent read-only review of the hub, the app, the web page and the deployment text, at the commit above. "Proven" means run by the reviewer; "code" means read. Proofs ran on a `git archive` copy of that commit, outside the worktree: 7 temporary probe tests beside the 12 in `crates/periscope/tests/devices.rs`, all 19 passed, then deleted. `periscope-core` (5 tests) and `periscope-mac` (25 tests) passed there too.

One Medium blocks: the code the person compares does not depend on the key, so it does not show that the key being accepted is the Mac's. The fix is small. The rest of the change held: a device reaches its five routes and nothing else, a sign-in is bound to the origin, the device and a one-time challenge, only public keys are on the hub's disk, and no path puts the owner token into the app.

## What blocks

**M1 Medium: the pairing code is not bound to the key.** `crates/periscope-mac/src/device.rs:93-102` draws eight random letters; `crates/periscope/src/devices.rs:240` stores whatever code arrives beside whatever key arrives.

- Proven at the hub: a request with a different key and the same code and name showed the same row on the page, and after accept that key signed in as the owner. The relay steps below are from code.
- Attack: whoever can change the request on its way (a proxy that ends TLS, or a relay at a mistyped or phished hub address) keeps the Mac's name and code and puts in their own public key. The page shows exactly what the Mac shows, the person accepts, and the other key is paired: watch, take over and type on every tab of that person, with no end date.
- A relay passes the app's own check (`device.rs:120`) by rewriting `origin` in the answer, and can send the browser from its own `/devices` to the real hub's page.
- The origin in the sign-in signature does not help here: the relay signs with its own key, for the real origin.
- `docs/specs/2026-12-24-device-key.md:21` says a swapped answer "shows another one". That holds for an answer, not for a swapped key.
- Fix: derive the code from the public key (letters of a domain-separated SHA-256 of the key). The hub computes it from the key it stores and takes no code from the caller; the app computes it from its own key and never from the hub's answer. Use at least 10 of the 20 letters (43 bits), because 8 (34.6 bits) is within reach of grinding keys during the 5 minutes. Correct the spec's sentence.
- Test that should fail today: ask with another key and the first key's code; the page must not show that code.

## Other findings

**L1 Low (proven at the hub; the page behaviour from code): anyone who reaches the pairing route can keep every place taken.** `devices.rs:256-261`. The limit is 5 waiting and 10 a minute for the whole hub. About one request a minute keeps the person's Mac at 429 for as long as it goes on, and each request carries any name, the Mac's own included. On the page (`ui/src/app/devices-page.ts:24-37`) rows look alike but for the code, the heading still speaks of one Mac, and when an older request expires the rows below move up under the pointer. The comparison is then the only guard. Fix: limit per source at the proxy; say on the page that more than one request means stop; do not let rows move (or ask the person to type the code, which also removes the click without comparing).

**L2 Low (proven): a user taken off `PERISCOPE_PROXY_USERS` keeps a working Mac.** `crates/periscope/src/routes/device_routes.rs:105-107` and `auth.rs` (device branch of `authenticate_request`) ask only whether the person is switched off. After the operator removes the name, the browser sign-in ends and the Mac still signs in, watches and drives. Named agent tokens behave alike, but they only read. Fix: a device signs in only for the built-in person or a current proxy user.

**L3 Low (proven): a removal that cannot be written comes back after a restart and cannot be repeated.** `devices.rs:344-356` drops the device from memory and then saves. If the save fails the person gets 500, a second try gets 404, the page no longer lists the device, and the next start loads it again. Fix: keep the removal pending so that DELETE writes again, or keep the device listed as "removed, not saved".

**L4 Low, hubs with more than one person: any signed-in person sees and can accept every waiting request (proven at the hub).** `routes/device_routes.rs:128-145`. If another member accepts first, the Mac is paired to them and shows their tabs; what the person types lands in pages the other one controls, and nothing in the app says whose sign-in it is. Accepting needs no code entry, only the click. Fix: show the person's name in the app after pairing and ask to confirm; typing the code on the page would stop a blind accept by someone who cannot see the Mac.

**L5 Low (429 and eviction proven; the app's reaction from code): someone who knows a device id can stop that Mac signing in.** `devices.rs:369-389`. Thirty challenge requests a minute give the holder 429; eight between the Mac's challenge and its answer push its challenge out, the answer gets 401, and the app treats 401 as "key not accepted" and goes to the sign-in page (`mac/App/Errors.swift:16`) until it is restarted or paired again. The id is 128 random bits, but it is in every request path, so proxy logs hold it. Fix: per-source limits at the proxy; in the app, try a fresh challenge once before giving up.

**L6 Low (code): during the 15 minute renewal the window still says live.** `crates/periscope-mac/src/live.rs:141-154`. No link change is told, so the old picture and address stay undimmed while a new sign-in and socket are made: up to about 30 s on a bad link (two requests of 10 s and a 10 s dial). Input then is dropped with "Not sent", so nothing goes to a wrong page. Fix: report `Connecting` once the renewal takes longer than a moment.

**L7 Low (code): the deployment text leaves out what makes it safe.** `docs/guide/configuration.md:136-143` does not name `PERISCOPE_PROXY_OWNER` (without it a paired Mac belongs to a new, empty person), does not say that the proxy must remove the client's identity headers on the route without sign-in, and does not limit the `Bearer psd_` pass-through to the five paths a device may call.

## Deployment

Deployment notes are not part of this report. What any deployment behind a proxy needs is in [the configuration guide](../guide/configuration.md) under "Pairing a Mac behind a proxy".

## Notes, no change needed to merge

- Proven: a device sign-in got 403 on `HEAD /api/sessions`, reading or deleting one session, a screenshot, `/api/devices`, `/api/devices/pairings`, `/api/tokens` and `/api/profiles`, and 401 on `/mcp`. The existing tests show removal ending sign-ins and open sockets.

- A device never expires and outlives a change of the owner token. After a leaked token or cookie, `/devices` is part of the clean-up.
- On a Mac without a Secure Enclave the private key is a keychain item with no `ThisDeviceOnly` class (`mac/App/Keychain.swift:44-54`), so a Mac migration or a backup may carry it. The spec says it stays on this Mac.
- The "enter that address" message shows an address chosen by whatever answered. It is shown, never opened or saved.
- The app opens only `<the typed origin>/devices`; nothing the hub returns is opened.
- `mac/scripts/closed.sh` still speaks of the owner token in memory.

## Not verified, and what would settle it

- That an ad hoc signed app keeps its Secure Enclave key across two builds: install one build, pair, install the next, start it. The runner had an enclave, within one build only.
- That no other program on the Mac can use the key handle from the keychain: try to read the item from a second, differently signed binary.
- The end-to-end suite and the app were not run here; `ci` and `mac` are green on this commit (27 unit and 3 UI tests in the `mac` log). Swift was read, not built.

## Job 2: the fixes after the FAIL at cd02f62

Verdict: PASS for H1, M1, M2 and L1-L7 as they stand at 48623ea. M3 (owner token on the Mac) is closed by this branch: the app has no field, store or request for it, an older keychain item is deleted unread, and `/api/me` must answer `device`. That closing does not cover M1 above.

| Finding | Verdict | Checked at |
|---|---|---|
| H1 Hand Back shortcut reached the page | fixed | `mac/App/Keys.swift` (`.app` for Command+Shift+Return and Command with Control or Option), walked against the menu in `App.swift` |
| M1 next tab got the keyboard | fixed | `Store.attended` and `takesInput`; `HubTabView` `pressed`, `keysDown`; a change of `driving` resets them |
| M2 long host cut at the end | fixed | `periscope-core/src/wire.rs` `shown_address` (public suffix list, closing dot) |
| L1 trailing slash past the folder check | fixed | `periscope-mac/src/local.rs:142-156` |
| L2 `HTTP_PROXY` for a hub on this Mac | fixed | `hub.rs` `client` (`no_proxy` on http); pairing uses the same client |
| L3 unlimited answers | fixed | `hub.rs` `read`, no decompression; pairing and sign-in answers go through it |
| L4 scheme not shown, address late | fixed, see L6 above | `wire.rs`, the `url` event in `routes.rs`, `Sidebar.swift` blanks it while offline |
| L5 any image decoded | fixed | `HubTabView.decode`: JPEG only, sides and pixel count read before decoding |
| L6 `get-task-allow` in Release | fixed | `mac/project.yml`, `closed.sh` run by `mac.yml` on the release build |
| L7 delay and frame rate | fixed | `live.rs`: moves and scrolls do not start the clock; frames counted |

The Rust crates' tests pass here; H1, M1 and the Swift parts of M2, L4, L5 and L7 rest on reading plus the green `mac` run, since Swift cannot be built on this box.

## Recheck at d9a8319

Verdict: PASS at d9a8319 (d9a831916c566db69106e7a12260bf76131fc67a). No finding above Low is open. One point of M1 is not met: ten letters are not out of reach of a search (R1).

Scope: `git diff 48623ea d9a8319`. Run by the reviewer on a `git archive` copy: the 16 device tests of the commit and 3 temporary probes (19 passed, probes deleted), and the `periscope-core` and `periscope-mac` tests (5 and 29 passed). Swift was read, not built; `ci` and `mac` are green on this commit.

| Finding | Verdict | Evidence |
|---|---|---|
| M1 code not bound to the key | fixed for the swap; see R1 for the length | proven: a request with another key and a `code` field copied from the Mac showed `KHFXQDDXMD` on the page where the Mac shows `NZKGSGRXCK`. Both sides use `devices::pairing_code` on the key, the hub takes no code, the app takes none from the answer |
| L1 waiting places | partly fixed; may land | proven: one request a minute from a stranger keeps all five places, the Mac was refused 35 times out of 35. Fixed: rows do not move and the page says to accept none that does not match |
| L2 removed proxy user | fixed | `Auth::may_sign_in`, used by the sign-in and by every bearer request; test run |
| L3 unsaved removal | fixed | signed out at once, listed as `removalUnsaved`, the same `DELETE` saves it; test run |
| L4 another person accepts | fixed | the app names the account and saves nothing before Continue (`Store.confirmAccount`). Continue has no key equivalent, so Return does not confirm |
| L5 challenges | partly fixed; may land | a live challenge is no longer pushed out and one refusal gets a second try (tests run). Proven still open: someone who knows the device id and asks 30 times a minute gets the Mac refused, 10 tries out of 10. The app now waits instead of signing out (code) |
| L6 renewal shown as live | fixed | the link is reported `Connecting` after 1 s; test run |
| L7 proxy text | fixed | the guide names `PERISCOPE_PROXY_OWNER`, the header stripping, one `Authorization` and each method and path |

Why L1 and L5 may land: both only stop a pairing or a sign-in while the attack lasts, and give no access. The hub sees only the proxy's address, so the limit per caller belongs in the proxy. It must be strict to help with L1: a place lasts five minutes and one request a minute holds all five, so allow each caller a few pairing requests and then less than one in five minutes. For L5 the limit on the challenge route must be well below 30 a minute. The guide could give these numbers.

**R1 Low: a key with the same ten letters can be searched for.** `crates/periscope/src/devices.rs`, `CODE_LEN = 10`. That is 43 bits, about 10^13 keys on average. My first report named ten letters as enough; that was too low. The five minute life of a request does not bound the search: whoever stands between can answer the Mac itself, the app shows the code for as long as the answer says `waiting`, and the matching key goes to the real hub when it is found. The VanitySearch README shows 236 million keys a second on a GTX 1050 Ti, for another curve (https://github.com/JeanLucPons/VanitySearch, read 2026-12-25), which is half a day for 10^13; several current GPUs would take minutes (inferred; the P-256 rate is not measured here). It still needs someone who can change the request, that hardware and a person who keeps waiting. Fix: 14 letters (60 bits) on both sides, in the page's and the app's grouping and in the spec; no device is paired yet, so nothing has to be paired again.

R1 closed: the code is 14 letters since commit 390414e.

**N1 Low: rows of requests that left pile up.** `ui/src/app/devices-page.ts`, `rows`. They stay while anything waits, so under the L1 attack the list grows by about one row a minute and a new request is added at the bottom. Fix: drop a gone row after a short while, keeping the places of the others.

No other new defect found in the confirm step, the challenge and pairing limits, the removal flag or the renewal. A Mac that is refused at the confirm step stays in the other account's list with a key that was never saved. A Mac accepted by the `PERISCOPE_PROXY_OWNER` user belongs to the built-in person and stays when that name leaves the list.
