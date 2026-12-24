Verdict: PASS

# Security review: branch refactor/shared-crates (PR #36), 90907aa..4570d25

Three independent read-only reviews of the move of the network rules, the request kernel and the test runner into their own crates, and a fourth of the commits after them. The first two failed; the third passed at 4570d25 and the fourth at 407cc93. "Proven" means run on a copy of the commit with local listeners; "inferred" means read from the code.

| Review | Range or head | Verdict |
|---|---|---|
| 1 | 90907aa..c7167d9 | FAIL |
| 2 | 5002fac | FAIL |
| 3 | 4570d25 | PASS |
| 4 | 4570d25..407cc93 | PASS |

## Short result

- No address or name rule is looser than before the move: 6,000,000 random addresses, URL host forms on six schemes and 47,988 exemption entries, old code beside new, 0 looser at 5002fac.
- Every fix has a test that fails without it: 17 of 17 undo mutations at 4570d25, for the fixes to the second review's findings; the first review's fixes were tested the same way in the second review.
- The third review found two low problems and one nit. They are fixed after it, in commits the fourth review read (see the end).

## Findings, ranked

### Review 1

#### F1 High: the landing check skipped the moved tests (proven)
- Where: the workspace manifest's fast tier ran `-p periscope -p periscope-driver`; 36 tests had moved to `periscope-net` and `periscope-http`. Two guards could be removed and the check still passed.
- Fix: the landing command covers every crate except `periscope-e2e` since efcbb23d of the workspace repository, where it is kept.

#### F2 Low: some exemption entries opened what the old parser refused (proven)
- Where: `parse_exempt` and `exempt_for` in `periscope-net`: brackets around an IPv4 address or a name, a port with `+`, plain http to a name with a trailing dot. Only an owner's setting reaches it, never a page.
- Fix: b638081.

#### F3 Medium: the split between the exempt and the ordinary client had no test (proven)
- Where: `periscope-http/src/request.rs`. The code was right, but no test failed when every DNS answer went unjudged.
- Fix: 8c30807, a test with its own resolver.

#### F4 Low: the fetch tier sent a cookie and Basic auth across a redirect (proven)
- Where: `fetch_raw`. Both values came from the redirecting server, none from Periscope.
- Fix: 05ec7c2 drops user info, `Authorization` and `Cookie` on a redirect to another origin.

#### F5 Low: the nine prototype tests ran nowhere automatically
- Fix: ba04787 runs them in GitHub CI.

#### F6 Low: an exemption entry that cannot be read was ignored in silence (proven, stricter)
- Fix: f2ab974 warns at start.

#### F7 Low: `cargo test -p periscope-net` alone skipped 13 of 17 tests (proven)
- Fix: 5435936.

#### Older than this branch: ranges treated as public
- `64:ff9b:1::/48` and Teredo `2001::/32` are refused since b4430c2. Still public: `100::/64`, `5f00::/16`, `3fff::/20`, `::ffff:0:127.0.0.1`, `2001:20::/28`, `192.88.99.1`.

### Review 2

#### R1 Medium: the new start-up warning printed the whole entry (proven)
- Where: `periscope-net/src/rules.rs`, called by three programs. An entry pasted as a URL with a password reached the log.
- Fix: dea52e3 prints the setting's name and the entry's position, never its text.

#### R2 Medium: a cookie's `Domain` was stored for one host only (function, no security fault; proven at the parser)
- Where: `parse_set_cookie_header`. A sign-in at one subdomain did not reach the next.
- Fix: 4570d25 judges `Domain` by the public suffix list.

#### R3 Low: two behaviours had no test (proven)
- Fix: 4570d25 (user info on a markdown alternate), dea52e3 (the test runner's warning).

#### R4 Low: the prototype tests run only in GitHub CI (inferred)
- Open, unchanged: the landing command does not turn the feature on.

### Review 3

#### T1 Low: no notice for the public suffix list, MPL-2.0
- Fix, after the review: 0dc4f07.

#### T2 Low: `__Host-` and `__Secure-` cookie names were not enforced (proven)
- Attack: a sibling host answers with a `__Host-` cookie that has a `Domain`; the jar sends it to the other hosts of that domain. A browser refuses it.
- Fix, after the review: c2a3afc.

#### T3 Nit: the contract did not say which hosts never widen a cookie
- Fix, after the review: c2a3afc.

## Checked with no finding

- The dialled address is the judged one on every hop; no proxy from the environment, no automatic redirects; hop limit and body cap unchanged.
- Redaction functions moved without change. `read_checked` and `acting_page` are untouched.
- All 10,637 rules of the public suffix list are recognised in wire form.
- Merge a91166d: one conflict, an import block; nothing of main's was lost and no redaction bypassed.
- `cargo test --workspace --exclude periscope-e2e --locked` at 4570d25: 472 passed, 0 failed.

## Not checked

- `periscope-e2e` on real engines, the image build, and the `ui` and `ts` tests.
- Whether Chromium rejects an invalid `__Host-` cookie when the test runner writes it back.
- Whether the other engines apply a public suffix list of their own.

## Commits after the third review

The fourth review read these and passed them:

- 20527ef merges main at 6eaa57a (dialogs, `setContent`, service workers) without a conflict. That commit of main was outside all three reviews.
- c2a3afc refuses cookies that break their name prefix. It goes one step past the finding: both prefixes also need https or a loopback address.
- 0dc4f07 adds the third-party notice to the image and the npm package.
- The commit that adds this file.

It found no bypass of the prefix rules and no redaction lost in the merge. Left open, none of it new network access:

- Low, on main since 6eaa57a (proven): `serviceWorkers: 'block'` misses a cross-site frame that runs in its own process, so the frame can register a worker.
- Nit: the newer `__Http-` and `__Host-Http-` cookie prefixes are not enforced.
- Nit: a prefixed cookie from `http://localhost.` (trailing dot) is refused, which is stricter than needed.
