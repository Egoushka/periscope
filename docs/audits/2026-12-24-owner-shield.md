Verdict: PASS at 17d9451 (second review, 2026-12-24). The first review was FAIL at ce315aa.

# Security review: branch feat/prevent-attacks (PR #39), b894d5c..ce315aa

An independent read-only review of attack prevention, section A of `docs/superpowers/specs/2026-12-08-periscope-owner-shield.md`: session `allow` and `deny` lists held by an exit proxy of the session's own, and the download quarantine. "Proven" means run by the reviewer on Chromium headless shell 1259, moli 1.1.31 or Lightpanda; "inferred" means read from the code.

| Review | Range or head | Verdict |
|---|---|---|
| 1 | b894d5c..ce315aa | FAIL |
| 2 | the fixes, ce315aa to 17d9451 | PASS |

## Short result

- No way out of the allow-list was found on Chromium or moli.
- Two things broke what the change promised: a session with lists and a saved profile could fail to open, and the engine-wide download limit in the contract did not exist.
- The reviewer undid 23 protections; the tests caught 20.

## Findings, ranked

All fixes are in 2963a2e; the contract follows in e887947.

#### F1 Medium: a session with lists and a saved profile failed to open (proven)
- Where: `storage_import` loads a page of every saved origin. One that the lists refuse failed with `ERR_TUNNEL_CONNECTION_FAILED`, and the open with it.
- Fix: `open_page` in `manager.rs` leaves such origins out before the engine sees them, on open and on escalation, and names them (scheme, host and port) in `degraded`, in the warning of `session_open` and in the audit trail.

#### F2 Medium: the engine-wide download limit did not exist (proven)
- Where: `downloads.rs`. Each session counted only for itself: three sessions ran 15 downloads at once, about 700 MB each at worst, on a tmpfs without a size.
- Fix: one ledger per browser counts the running downloads and the bytes of all sessions. The byte limit is half of the disk, at most 1 GiB, and comes from the engine; without it there are no downloads. The engines' `/tmp` has a size in `deploy/compose.yaml`, and `scripts/check-lean-compose.sh` fails without one.
- Found while fixing: Chromium reports nothing for the downloads of a closed session, so their slots stayed taken. Closing a session now cancels them first.

#### F3 Medium: a deny entry in Unicode matched nothing (proven)
- Where: `clean` in `guard.rs` and `HostLists::parse_lines` in `rules.rs`. `bücher.example` was compared with `xn--bcher-kva.example`.
- Fix: the control plane converts each entry the way a URL parser spells the host, or refuses the lists and names the entry's position only. The exit proxy refuses any entry not in that form. Both compare one spelling per address. These two are the only readers of session lists; no code reads a block-list file.

#### F4 Low: an ended lease still served open connections (proven)
- Where: `lease.rs` stopped accepting, but a kept-alive connection answered two more requests.
- Fix: `serve_with` in `egress.rs` ends each connection with the lease.

#### F5 Low: `EXCLUDE 127.*` let names such as `127.x.invalid` reach the system resolver (proven without a proxy; no lookup seen behind one)
- Where: `launch.rs`, and the contract's "resolves no names itself".
- Fix: `EXCLUDE 127.0.0.1`. Chromium could then no longer reach a session proxy on `127.64.x.y`, so a lease now listens on `127.0.0.1` with a port of its own, never reused. The contract states what is checked and what was only seen once.

#### F6 Low: the test for popups proved nothing (proven)
- Where: `shield.rs` in `periscope-e2e`. Its control run without lists never opened the popup.
- Fix: the test clicks a button that opens a window and a `target=_blank` link, for the allowed and the refused host, and the control run fails unless both arrive on Chromium. moli 1.1.31 loads new windows in some runs and not in others, so the control run asserts nothing about them there. When it did load them, the lists held.

#### F7 Gaps in the tests: three protections could be removed unnoticed (proven)
- The quarantine folder's mode 0700, the refusal of an `Origin` on `/session`, and `no_proxy` on the engine control client. Each has a test now.

## How the fixes were checked

- 45 protections, old and new, were undone one at a time; a test failed for each. The first round missed one, a session that goes on downloading after lost events, and a test was added for it. One undo made the port test spin without end; that test has a limit of 10 s now.
- Every crate's tests except `periscope-e2e` at 17d9451, main (cee1f62) merged in: 566 passed, 0 failed.
- `periscope-e2e` `shield` ran on Chromium, moli and Lightpanda on the devbox before main was merged in, and on all four engines in CI at 17d9451 (run 51653877842).

## What held

- The allow-list on Chromium and moli; one session cannot use another's proxy; the proxy alone holds with the page filter switched off; Lightpanda refuses lists.

## Found by the second review, open after the merge

- Medium-low (proven, new with these fixes): one page can switch off downloads in the other sessions of its engine. A burst of 200,000 or more console lines makes the event channel drop events, and `lost` in `downloads.rs` then denies downloads in every session until it is opened again. No file escapes, but nobody is told.
- Low (proven, inferred to be older than this change): `storage_import` in `browser.rs` follows a redirect, so a saved value can be written into another origin when the lists allow both or there are none.
- Note (seen, inferred to be older): a page that logs without end stalls the engine's connection, and `navigate` in other sessions times out after 30 s.

## Not checked by the review

- Firefox on a real engine, the shipped compose file with its tmpfs, full Chrome, DNS rebinding with a controlled server, QUIC and WebTransport on the wire, running out of file descriptors (each session proxy has a connection cap of its own), a restart of `periscope-engined`.
- By design: a `PERISCOPE_EGRESS_ALLOW` entry without a port opens every port of that host.
