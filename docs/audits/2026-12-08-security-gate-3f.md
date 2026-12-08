Verdict: fail

# Security re-check 3f: URL redaction at 0bfbe5c (N1, N2, N3, L1a)

Read-only review. I ran the code with temporary tests (about 180,000 random tokens, 60 framework and edge-case URLs, 24 ordinary URLs, one end-to-end hand-off test) and then removed them. `git status --short` shows only this file. Every result below is what `redact_url` (safety.rs:164), `origin_path` (handoff.rs:172) or the manager's session view (manager.rs:557) returned.

## Bottom line

N1, N2, N3 and L1a are closed for the shapes that were reported: random URL-safe tokens of 22 characters and more, `name=value` and `a&value` path segments, all-encoded and triple-encoded path segments, mixed-case schemes and relative nested values. The verdict is still fail, for one new finding I established by running the code (N5, medium): after a sensitive hand-off, the origin-only protection applies to the hand-off result only. The session view an agent-tier REST caller gets still shows the path through `redact_path`. The three limits the contract states are not medium on their own only because of that origin-only protection, so N5 changes their weight. The fix is one line.

## Findings

### N5: the session view ignores the sensitive hand-off block (new, medium, open)

What an attacker gets: an agent holding an agent-tier REST token calls `GET /sessions/{id}` or the list after the person finished a card or password hand-off. It receives the path of the page the person handled, shown by `redact_path`. Anything `redact_path` cannot recognise (the stated limits: a short code, a lower-case-only token, a compound keyword) comes back in clear, on exactly the page that was withheld from the agent for being sensitive.

Run: session opened at tier read, page `https://shop.test/passwordreset/abc123?x=1`, hand-off with reason "enter the credit card", handed back by the person.
- hand-off result: `url: https://shop.test` (origin only, correct)
- `manager.get` as agent tier: `https://shop.test/passwordreset/abc123`

Where: `manager.rs:559` uses `handoff::origin_path` for every agent-tier view, and does not ask `Blocklist::is_blocked` (`handoff.rs:242`). `mcp.rs:527` is the only place that uses `origin_only` (`handoff.rs:185`; its only caller besides `handoff.rs:273`). The contract sentence "After a hand-off whose reason was sensitive the agent gets only scheme, host and port" (docs/contract.md:64) is therefore false for the REST view; line 123 of the contract says the REST view carries origin and path.

Why medium and not low: the page is a sensitive one by definition, the code needed is the very kind the shape test cannot judge, and the earlier argument for calling the stated limits acceptable rested on this protection. Reach is limited: MCP `tabs` returns nothing for a withheld page (`mcp.rs:471`), so the exposure is the REST agent-tier view. UNKNOWN whether real agents use that route.

Fix: in `manager.rs` `view`, for the agent tier, use `origin_only` when the session's blocklist holds the current URL (or while `needs_you` or a sensitive hand-off is open). Add a test like the run above.

### N1: random token containing `-` or `_` (medium) closed for 22 characters and longer, with a stated limit below it
Measured below: 0.08% in clear at 22 characters, 0.00% at 32 and above. At 16 to 21 characters the miss rate is 43.6% (16), 14.3% (17), 6.0% (18), 4.1% (19), 1.8% (20) and 0.5% (21). Reason: `segment_is_opaque` (safety.rs:97) counts only letters and digits (`core`), so each `-` or `_` shortens the count below 16. This is the stated "under 16 letters and digits" limit; I rate it low (see the limits section).

### N2: `name=value` or `a&value` in a path segment (low) closed
- `/x/token=<tok>` gives `/x/REDACTED`; `/x/a&<tok>`, `/x/a%26<tok>`, `/x/a,<tok>`, `/x/a.<tok>`, `/x/a+<tok>`, `/x/a~<tok>`, `/x/foo:<tok>`, `/x/foo@<tok>` and `/x/<tok>.json` all give `/x/REDACTED`; `/x/a;<tok>` gives `/x/a` (path parameters dropped). Tested token: `Zk3pQ9xL2mVb7RtY8wNc4HdA`.

### N3: all characters double and triple percent-encoded in a path (low) closed
- `/x/%74oken%3D<tok>`, `%2574oken%253D`, `%25252574oken%2525253D`, and the token itself encoded byte by byte once (`%5A%6B...`) and twice (`%255A%256B...`) all give `/x/REDACTED` (`percent_decode`, safety.rs:112, repeats until stable).

### L1a: query values under a name not on the list (low) closed for tokens of 22 characters and more
- `?foo=<24 chars>`, `?foo=ab-<tok>`, `?foo=<tok>&bar=1`, `?<tok>` (no name) all give `REDACTED` for the value.
- Nested: `?u=HtTp://ex.com/reset/<tok>` (mixed-case scheme), `?u=hTTPS://ex.com/y?token=abc&z=<tok>`, `?next=/reset/<tok>`, `?next=/y?token=short12`, `?next=//evil.com/reset/<tok>`, `?next=%2Fa%3Ftoken%3Dshort12`, `?next=https%3A%2F%2F...%3Ftoken%3Dshort12`, `?u=%48ttp://...` and `?v=%2F%2Fex.com%2Freset%2F<tok>` all come back with the credential replaced.
- Not closed, low (new, N6): a nested address encoded twice or more, holding a short named credential. `?next=https%253A%252F%252Fex.com%252Fy%253Fcode%253D123456` and `...%25253Ftoken%25253Dshort12` come back unchanged, and so does `?u=%20http://ex.com/y?token=short12` (leading space). Reason: the nested check in `redact_url` (the `starts_with("http://")` test on the value parsed by `form_urlencoded`, safety.rs:187 to 190) sees the value after one decoding only. A long token in the same place is still replaced, because `segment_is_opaque` decodes fully. Low: only short values under a credential name are affected; fix is to decode the value fully (`percent_decode`) and trim before the scheme test.

## The three stated limits, judged

Each is low on its own. The hand-off block (N5) is what made me hesitate; once N5 is fixed they remain low.
1. Short code (under 16 letters and digits), no keyword before it. Low. The agent sees such an address only for a page whose content it can read anyway; a one-use reset link carries a keyword in almost every product, and after a keyword any segment holding a digit is replaced (`/reset/abc123` gives `REDACTED`). Measured: 100% clear for 12, 14 and 15 character random base64 under `/x/`.
2. Token in the host name. Low and by design: the host is what the agent needs to navigate, and `origin_only` keeps it too.
3. Lower-case letters and hyphens only. Low, with a note: random lower-case tokens are clear at every length, also directly after a keyword. `/reset/<43 random a-z>` is 100% clear (20,000 of 20,000), because the keyword rule requires a digit in the segment (`redact_path`, safety.rs:147 to 158) and the shape rule requires a digit or mixed case. Real systems rarely issue a-z-only secrets, so low; but where a keyword is present the code knows a credential follows, and it could hide a long segment there. I did not establish prevalence (UNKNOWN).

Other gaps with a short code, all under the same limit (all low):
- compound keywords: `/passwordreset/abc123`, `/resetpassword/abc123`, `/emailverification/abc123` stay in clear (`PATH_CREDENTIAL_WORDS` matches whole words only); `/reset_password/` and `/verify-email/` are fine.
- an encoded slash inside one segment: `/x/reset%2Fabc123` stays in clear.
- words not in the list: `/join/abc123`, `/redeem/abc123`, `/claim/abc123`, `/approve/abc123`, `/forgot/abc123`, `/signup/abc123`; query names `t=` and `k=`.
- letters-only after a keyword: `/invite/abcdefghijklmnopqrstuvwxyz`, `/verify/abcdefghi`, `https://discord.com/invite/AbCdEfGhIj`; `https://discord.gg/AbCdEf12`; Dropbox `https://www.dropbox.com/s/abc123def456ghi/file.pdf` (15 characters). These are share and invite codes for content or a server, not a session credential or a reset secret.

## Measurement

20,000 tokens per row, deterministic xorshift, no dependency. "Clear" means the whole token appears in the output. A token placed in a path segment (`/x/<tok>`), as the only path segment (`/<tok>`) and as a query value under a neutral name (`?ref=<tok>`) gave identical rates; `origin_path` gave the same rate as `redact_url`.

| Alphabet | Length | Clear in path | Clear in query (`ref=`) | Clear in `origin_path` |
|---|---|---|---|---|
| base64url | 16 | 43.33% | 43.33% | 43.33% |
| base64url | 22 | 0.08% | 0.08% | 0.08% |
| base64url | 32 | 0.00% | 0.00% | 0.00% |
| base64url | 43 | 0.00% | 0.00% | 0.00% |
| base64url | 64 | 0.00% | 0.00% | 0.00% |
| base32 lower | 26 | 0.56% | 0.56% | 0.56% |
| base32 lower | 32 | 0.14% | 0.14% | 0.14% |
| hex lower | 26 | 0.01% | 0.01% | 0.01% |
| hex lower | 32 | 0.00% | 0.00% | 0.00% |

Extra rows (path, second seed): base64url 12, 14, 15 characters 100%; 17: 14.29%; 18: 6.04%; 19: 4.10%; 20: 1.82%; 21: 0.52%. Under `/login/` or `/reset/`: base64url 16 gives 6.2% and 6.7%, 20 gives 1.7%, 22 gives 0.1%. Letters and digits (no `-` `_`): 12 characters 100% under `/s/` and 12.2% under `/invite/`; 16 characters 6.1% and 5.8%; 22 characters 0%. Lower-case letters only: 16, 24, 32, 43 characters 100% under both `/x/` and `/reset/`. The base32 misses are tokens with no digit in the set 2-7 (the shape rule needs a digit).

Since 3e the base64url 22 to 64 character rates went to near zero. The earlier report's N1 rate for these lengths was the reason for the medium rating, so N1 is closed at these lengths.

## Frameworks (what `redact_url` returned)

All replaced the secret: Django `/accounts/reset/MQ/cb4w5k-6f8a...8d/` gives `/accounts/reset/MQ/REDACTED/`; Rails/Devise `reset_password_token=`, `confirmation_token=`, `invitation_token=`; Laravel reset path (64 hex) and signed email verify (`/email/verify/REDACTED/REDACTED?expires=1700000000&signature=REDACTED`); Firebase `oobCode=` and `apiKey=`; Auth0 `ticket=` and `state=`; Supabase `token=pkce_...`, `token_hash=` and `code=<uuid>` (the path `/auth/v1/` becomes `/auth/REDACTED/`, over-redaction); Google Drive and Docs `/d/<id>/` and folder ids, with `resourcekey=0-...` replaced; Dropbox `rlkey=`, and the 12 character folder id in `/scl/fo/abcdefghij12/` stays (the `rlkey` is the secret and is replaced); Slack `shared_invite/zt-...` (both shapes); Discord `discord.com/invite/hTt4Pq` (replaced by the keyword rule, the code holds a digit). In clear, under the stated limits: Discord `AbCdEf12` and `AbCdEfGhIj`, Dropbox `/s/<15 chars>`, Slack `slack.com/join/signup?i=abc`.

## Navigation

`navigate` uses the real URL: `page.goto(&p.url)` (mcp.rs:347; manager.rs:884). `redact_url` is used only for the printed `url:` line (mcp.rs:313) and `origin_path` only for the trail, tab line and view (mcp.rs:367, 475; manager.rs:559, 770). Nothing feeds a redacted address back into navigation. Not broken.

## Over-redaction (usability note, 24 ordinary addresses)

No loss: Google `search?q=...&hl=en&start=10`, shop `product/48213/blue-widget?color=blue&size=m`, Amazon-style `p/B07XJ8C8F5?ref=sr_1_3&qid=...`, dated blog `/2026/12/08/how-we-moved-to-rust/`, GitHub issue and pull request URLs, `blob/...#L100` (fragment dropped, as designed), pagination, `Hyper-V`, YouTube `watch?v=dQw4w9WgXcQ&t=42s` (the `v` id is kept), Stack Overflow question slug, long hyphenated blog slug, booking dates, map coordinates, docs.rs version path, `sku=ABC-12345-XL`, 22-digit order id.

Lose information (the agent sees `REDACTED`):
- `https://github.com/rust-lang/rust/commit/9f8e7d6c...` (40 hex) becomes `/commit/REDACTED`; the commit is not identifiable.
- `https://en.wikipedia.org/wiki/List_of_programming_languages_by_type` becomes `/wiki/REDACTED`. Any Wikipedia title with a capital letter and 20 or more letters, joined by `_`, is hidden (mixed-case rule in `segment_is_opaque`, safety.rs:104). This is the largest everyday loss.
- `https://example.com/files/2026-12-08T10-30-00Z-report-final-v2.pdf` becomes `/files/REDACTED` (timestamp slug).
- `https://www.youtube.com/watch?v=...&list=PLrAXt...` becomes `list=REDACTED` (playlist ids are mixed case, 34 characters).
- `https://www.amazon.com/dp/B08N5WRWNW/ref=sr_1_1?keywords=usb+c+cable` becomes `keywords=REDACTED`: the name contains `key`, so every `keyword(s)` search term is lost.
- Supabase `/auth/v1/verify` becomes `/auth/REDACTED/verify` (`v1` after the word `auth` holds a digit).

None of these break navigation (agents navigate by the URL they hold), but an agent reading `tabs` or the view cannot tell a Wikipedia article or a search term from the address. Not a security finding.

## Summary of status

| Item | Severity | Status |
|---|---|---|
| N1 random token with `-` `_` (22+ chars) | medium | closed (0.08% at 22, 0.00% above); 16 to 21 chars stated limit, low |
| N2 `name=value` / `a&value` in path | low | closed |
| N3 triple percent-encoding in path | low | closed |
| L1a query value under unlisted name, nested values | low | closed for the reported shapes |
| N5 session view ignores sensitive hand-off block | medium | new, open |
| N6 twice-encoded nested address with short named value | low | new, open |
| Stated limits (short code, host token, a-z-only token) | low | open, documented; a-z-only after a keyword is the weakest |
| Compound keywords, `%2F` inside a segment, unlisted words | low | new, open |
