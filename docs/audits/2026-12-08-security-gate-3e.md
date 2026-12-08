Verdict: fail

# Security re-check 3e: URL redaction at 23768e0 (L1a, L1b)

Read-only review. I ran the code with a temporary test (51 URL shapes, plus 20,000 random tokens per length) and then removed it; `git status` is clean apart from this file. Existing tests `safety` and `handoff`: 21 passed. Method: each URL went through `redact_url` and `origin_path`; the lines below are what they returned.

## Bottom line

L1b is closed for the named reset and invite flows (Django, Laravel, Shopify-style `/reset/<id>/<token>`, `/invite/`, `/magic/`, Slack `shared_invite`, JWT, hex, Google Docs ids). It is not closed for the class: a random token in the path is shown in clear when it sits in a segment with no keyword before it and contains `-` or `_` (N1, medium). L1a is closed for the names added in 3d and still open for any query value under a name not on the list (L1a-rest, low). Verdict fails on N1 only.

## Findings

### N1: a random token that contains `-` or `_` is often shown in clear (new, medium, open)

What an attacker gets: a prompt-injected agent reads a live capability link (magic link, share link, invite) from `tabs`, the navigate result, the session view, or the `url:` line of a withheld hand-off result (`mcp.rs:475`, `:527`, `manager.rs:559`), and opens it in its own session.

Cause: `segment_is_opaque` splits the segment on every non-alphanumeric character (`safety.rs:96`), so `-` and `_`, which are part of the URL-safe base64 alphabet, cut the token into pieces. A piece is judged opaque only at 16 or more characters with a digit and a letter, or 20 or more with both cases (`safety.rs:91`). A token whose pieces are all shorter passes. The keyword rule (`safety.rs:115`) rescues it only after a word such as `reset` and only if the segment has a digit.

Measured: random URL-safe tokens (64-letter alphabet), path `/a/<token>` with no keyword, 20,000 each, shown in clear:

| token length | shown in clear |
|---|---|
| 22 (`secrets.token_urlsafe(16)`) | 5857 of 20000 (29%) |
| 32 | 2120 of 20000 (11%) |
| 43 (`token_urlsafe(32)`) | 770 of 20000 (3.9%) |
| 64 | 99 of 20000 (0.5%) |
| 32 hex | 0 of 20000 |

Exact URL: `https://s.example/a/Ab1Cd2Ef3Gh4-Ij5Kl6Mn7Op8_Qr9St0Uv1Wx` returned unchanged by both `redact_url` and `origin_path`.

Same cause, other shapes that returned unchanged: `https://s.example/confirm_email/ABCDEFGHJKLMNPQRSTUVWXYZ` (single-case, no digit, after a keyword), `https://discord.gg/aBcD3fGh` and `https://s.example/invite/AbCdEfGh` (codes under 16 characters; no rule can tell these from a slug, so only a different approach closes them), `https://s.example/p/123456` (short number, no keyword; `/verify/123456` is redacted).

Fix: run the shape test over each segment as one token (keep `-` and `_` inside a run, drop only `.` and other separators when judging pieces), and judge the run's length and alphabet, not each hyphen piece. For short codes the only closed option is option (b) from 3d: after a sensitive hand-off, and in `tabs`, show origin only.

### N2: `name=value` or `a&value` inside a path segment skips the shape test (new, low, open)

`percent_decode` (`safety.rs:103-105`) parses the segment as a form string and returns only the first key, so everything after `=` or `&` is dropped before the test. `https://s.example/x/token=Ab1Cd2Ef3Gh4Ij5Kl6Mn7Op8`, `.../x/t=Ab1...` and `.../x/a&Ab1...` came back unchanged. Low because it needs a site that puts a pair in a path segment; after a keyword with a digit the second rule hides it anyway. Fix: decode the whole segment, not the first pair.

### N3: all characters double percent-encoded (new, low, open)

`https://s.example/x/%2541%2562%2531...` (every character encoded twice) came back unchanged: one decode gives `%41%62...` and the pieces are two characters long. Single encoding, one encoded character in a token, and `%2F` in a segment were handled (`.../x/%41%62...` and `.../a/ab%2Fcd/<token>` redacted). A site would have to encode its own link this way; low.

### L1b: credentials in the URL path (from 3d, medium) -> closed for named flows, residual under N1

Returned `REDACTED` in the token position: `/accounts/reset/MQ/c1x2y3-8f3a4b5c6d7e8f90a1b2/`, `/password/reset/<64 hex>`, `/auth/magic/AbCdEfGhIjKlMnOpQrSt`, `/u/12345/confirm/678901`, `/dl/<token>.pdf` (extension), `/r/eyJ...` (JWT), `/a/ab%2Fcd/<token>`, `blob:https://s.example/<uuid>`, Slack `shared_invite/zt-2abc-def-ghiJKL`, a Google Docs id. Matrix parameters (`/reset;jsessionid=...`) are dropped. `data:`, `javascript:` and `mailto:` URLs were handled without a crash (`data:text/REDACTED`, `javascript:REDACTED`, `mailto://a@b.example`). `data:` and `javascript:` cannot be reached by navigation anyway: `check_navigate` allows only http and https (`netpolicy.rs:193-195`).

Not covered, stated as facts: a token in the host name (`https://Ab1Cd2Ef3Gh4Ij5Kl6Mn7Op8.s.example/home` is shown unchanged; no site I know uses that for a credential, low and UNKNOWN in practice). A URL that does not parse: `redact_url` keeps the path in clear (`safety.rs:129`), `origin_path` returns an empty string. A real browser URL always parses, so this is not reachable from a page.

### L1a-rest: query values under a name not on the list (from 3d, low) -> open, narrowed

Closed since 3d: `ticket`, `assertion`, `saml`, `pass`, `pw`, `otp`, `smscode` and bare segments. Returned unchanged by `redact_url` (`https://s.example/f?...`): `rlkey=` (Dropbox share key), `resourcekey=` (Drive), `t=`, `k=`, `c=`, `hash=`, `invite=`, `magic=`, `pin=1234`, `verifycode=123456`, `oobcode=...` (lowercase; `oobCode` is caught), `next=/reset/<token>` (a path in a value is not judged), `to=HTTPS://a.example/cb?code=QQ` (the URL-value check is case-sensitive, `safety.rs:153`). Query values get no shape test, only a name test (`safety.rs:147-148`), although the shape test exists for path segments. Where it reaches the agent: only the `snapshot` line `url:` (`mcp.rs:313`), and a withheld page prints no URL there (`mcp.rs:275`), so it needs a page that was not handled under a sensitive hand-off. Low, as in 3d. Fix: run `segment_is_opaque` on every query value, and on the value of `next`/`continue` read as a path.

## Where an address reaches an agent, a log or a notification

Checked each output line; all pass through `redact_url` or `origin_path` except where noted.

- `snapshot` `url:` line `mcp.rs:313` uses `redact_url`. Person-side `routes.rs:418` uses `redact_url`.
- `tabs` `mcp.rs:475`, withheld hand-off result `mcp.rs:527`, navigate trail `mcp.rs:367`, session view for the agent `manager.rs:559`, blocked-request note and audit `manager.rs:770-771` (internal targets reduced to "an internal address"): `origin_path`.
- Audit log: `audit.rs:38` runs `scrub_urls` over summary and outcome, which calls `origin_path` per `scheme://` token. Notification reason `manager.rs:694` also uses `scrub_urls`; its link is the session address on the public host (`manager.rs:695`), no page URL.
- `tracing::` calls (`people.rs:104,217`, `auth.rs:40,256`, `main.rs:49`) carry no page address.
- Snapshot diff prints `~ url old -> new` (`snapshot.rs:186`) with full URLs, but `mcp.rs:280` takes a diff only when `p.url == n.url`, so that line cannot appear through MCP. Fact, not a finding: nothing else calls `snapshot_diff` in the product path (checked by grep).
- `done_when` result prints the agent's own condition text (`manager.rs:743`), not the page URL.
- Navigate errors: `guard` errors name the host only; `page.goto` errors are the driver's `e.to_string()` (`mcp.rs:347-349`). I did not check whether an engine error text can contain a redirect target: UNKNOWN (no engine was run).
- Fact, not a finding: link hrefs in a page snapshot are shown to the agent in clear (`snapshot.rs:145-146`, `walker.js:149`; the HTML-only path prints `-> {href}`, `fetch.rs:354`). That is page content the agent may read unless the page is withheld.

## Over-redaction and the blocklist

`origin_path_raw` (`handoff.rs:184-193`) keeps scheme, host, port and the unredacted path, and is used only by `Blocklist::block` and `is_blocked` (`handoff.rs:224,231`). `origin_path` (redacted) is used for display only (`handoff.rs:207,261`; `mcp.rs`; `manager.rs`). No comparison uses the redacted form; the blocklist stays exact (two different reset links are different keys). Tests for handoff and safety pass. Cost of redaction: ids in agent-visible paths read `REDACTED` (for example a Google Docs id), which hides which document is open but does not break any tool.

## Counts

Closed: L1b for the named flows. Open: N1 (medium), N2, N3, L1a-rest (all low). Verdict fails on N1; the fix is small (one function) and the same function change addresses N2.
