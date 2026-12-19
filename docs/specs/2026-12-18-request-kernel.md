# Periscope request kernel: the whole internet as resources

Date: 2026-12-18. Status: design draft; K1–K6 implemented, wiring of the Web Bot
Auth/WebMCP prototypes remains. This extends the two-products spec
(`docs/specs/2026-12-13-two-products.md`) and does not change the safety rules in
`docs/contract.md`; where it adds a route or tool, the slice that ships it edits the
contract.

## 1. The idea

The owner's direction: *"it's all just requests"* — and the internet is more than pages a
browser renders. Email, repositories, issues, feeds, docs, search indexes, maps, bank APIs
and ordinary websites are all resources reachable by HTTP; a browser is one transport that
can render a document, run its script and let a person interact, not the only way an agent
should reach the internet.

Today Periscope has two isolated ways to fetch:

- the fetch tier (`crates/periscope/src/fetch.rs`) is a read-only session engine that does
  a plain GET, parses HTML to text, and throws away headers, JSON structure, cookies and
  identity;
- browser sessions (`periscope-driver`) navigate a page, wait, snapshot and act, with
  cookies, policy, credentials and hand-off rules attached to the session.

Agents need one primitive underneath both: **a request made by an actor, under a policy,
with an identity, answered as a typed resource**. Tests need the same primitive for API
calls, fixtures and the `request` fixture, without launching a browser or duplicating the
session jar.

This document proposes `periscope-request` (working name; it can start as a module of
`crates/periscope` if a crate boundary is premature): one request kernel shared by Periscope
Test and Periscope Browser. A session becomes a **scope** over the kernel — identity jar,
domain policy, history, withholding and token meter — and the fetch tier and browser
navigation become two transports on that scope instead of separate worlds.

## 2. One primitive: Request -> Resource

### 2.1 Request

A request carries:

| Field | Meaning |
|---|---|
| `method`, `url` | HTTP method and absolute `http`/`https` URL; every redirect hop is re-checked |
| `headers`, `body` | Caller-supplied request fields, capped and normalized |
| `principal` | Person + actor (agent name or person) + role, resolved by auth before the kernel sees it |
| `scope` | Session or standalone run scope: cookie/storage jar, domain allow/deny, profile, policy (`read` or `act`), withholding state, token meter |
| `auth` | Opaque credential reference (profile cookie jar, API key id, OAuth account connection). Never a raw secret in the request from an agent |
| `mode` | `http` (default), `render` (document needs JS/DOM), or `auto` (try HTTP, escalate if the extractor says render is required) |
| `extract` | Named extraction: `text`, `html`, `json`, `links`, `feed`, `select`, or an explicit field path; default is format-appropriate |
| `limits` | Per-call overrides bounded by the global config: timeout, max body, max redirects, max decoded bytes |

Limits and network checks are the existing ones, not a second policy path: `NetGuard`
resolves once, refuses non-public addresses and engine hosts, checks every redirect and
pins the checked addresses; body and time caps are enforced; a proxy in the environment is
ignored (the kernel connects through its own filtered resolver; browser transports keep
the engine exit proxy). `PERISCOPE_ALLOW_PRIVATE_HOSTS` and the egress allow-list remain
the only local/test exemptions.

### 2.2 Resource

The answer is not a string and not a page snapshot. It is a **resource**:

```json
{
  "url": "https://api.example/repos/acme/ledger/issues?state=open",
  "finalUrl": "…",
  "status": 200,
  "contentType": "application/json",
  "fetchedAt": "2026-12-18T…Z",
  "fromCache": false,
  "etag": "…",
  "title": null,
  "kind": "json",
  "data": { "items": [ … ] },
  "links": [{ "href": "…", "rel": "next", "text": null }],
  "text": "…",
  "bytes": 4182,
  "truncated": false
}
```

- `kind` is chosen from content type, URL and body sniffing: `html`, `json`, `text`,
  `xml`, `feed`, `markdown`, `binary`, `error`. The parser is a small Rust extractor per
  kind, not a browser: HTML reuses the existing sanitizing HTML-to-tree/text pass; feeds
  parse RSS/Atom/JSON Feed into items; JSON keeps its shape and adds links found in common
  fields only when asked; XML/text stay text; binary is described (type, size) unless a
  byte-range read is requested.
- `data` and `text` are page-supplied content and are untrusted exactly like snapshot text:
  every agent-facing string is wrapped in `<untrusted-page-content>` (or returned in a
  field the contract marks untrusted), never treated as instructions. A JSON API is not
  trusted just because it is JSON.
- Every resource has an opaque `resource` id inside the session. It is not a secret and
  carries no query string when shown; it lets an agent open a link or ask a follow-up
  extract without crossing the wire again if it is in the scope cache.
- The result is **shaped for use**: `extract: "text"` returns text, `extract: "links"`
  returns links, `select` returns the asked fields, `range` reads bytes. The default is the
  smallest useful representation, not the full HTML and headers. The existing token meter
  counts what actually crosses to the agent.

### 2.3 Transports under one scope

The kernel resolves a request through a transport ladder, and every transport shares the
same scope:

1. **HTTP** — pooled `reqwest` connection, HTTP/2 where offered, automatic decompression,
   redirect handling with the network guard on each hop, conditional GET.
2. **Render** — a browser document in an isolated context on the same scope's cookie jar
   (or a scoped copy where engine isolation requires it), using the existing
   `periscope-driver` page/walker and `networkidle` wait, then running the same extractor
   on the rendered DOM. This is where JavaScript, SPA shells, client-side search pages and
   some anti-bot challenges need a browser. It is bounded by navigation/action timeouts and
   never opens the default context.
3. **Interactive hand-off** — when a step needs a person (sign-in, 2FA, captcha, card,
   one-time code, consent), the kernel pauses and asks the session's owner through the
   existing `handoff` flow. After hand-back it resumes the same request with a
   continuation token (new cookie jar state, same extraction, same withholding rules).
   Pages the person acts on stay withheld from the agent under the existing rules.

A caller can force `mode: "http"` to avoid accidentally rendering, or `mode: "auto"` to let
the extractor report `needsRender` when the document is a shell (`<noscript>`, empty root,
script-only body) and the page is allowed to use a browser. `mode: "render"` is refused when
the session has no browser engine or the policy forbids it; it never silently falls back to
an engine that cannot enforce policy.

The existing fetch-tier session remains a read-only scope over transport 1; it is no longer
a separate implementation. Actions that need DOM/click still say so with the same words,
and opening/ escalating with a domain policy still fails closed where no transport can
enforce it.

## 3. Identity, policy and secrets at the request boundary

Every check that protects a browser page applies one level lower, where it is simpler to
enforce because there is one request object.

- **Who is asking.** The kernel receives a `principal` and `scope` from the authenticated
  session/runner, never from the model. An agent token sees only its own person's sessions
  and its own resources. A test runner's scope is the test's world (trusted author, no
  agent safety layer) and is deliberately separate from the browser product's code path.
- **Policy is per request.** Domain `allow`/`deny` lists are checked on every hop,
  including redirects and subresources of a rendered document. `read` policy permits
  safe/idempotent reads (`GET`, `HEAD`); a write (`POST`, `PUT`, `PATCH`, `DELETE`, form
  submit, non-idempotent API call) needs `act` policy and, for sensitive targets (payment,
  account, security, deletion), owner approval or hand-off. A direct `request` tool can
  never bypass the page's write rule by calling the API behind it.
- **Secrets never enter the agent's view.** Credentials live as `auth` references resolved
  at egress: cookies from the scope/profile, API keys from a per-person vault, OAuth
  tokens, basic auth. They are not returned in resources, snapshots, logs, traces or error
  text. `Set-Cookie`, `Authorization`, `Proxy-Authorization`, token-like headers and
  token-like query values are stripped/redacted on the way out. A credential reference may
  be used only for the origins/person it was issued for.
- **Card, one-time code, password, passkey.** Those are not credentials the kernel injects
  on an agent's behalf. A request that needs them goes to interactive hand-off; the person
  types them in the browser or a native prompt, and the kernel resumes with the resulting
  session state, not the value.
- **Untrusted content.** Extracted `data`/`text` is marked untrusted, wrapped, and never
  allowed to supply a URL, header, method or credential reference that the kernel then
  executes without the policy checking it. A link found in a page is a candidate request,
  not an instruction.
- **Private data stays in its scope.** Authenticated resources are cached and indexed per
  person (and per profile where the app distinguishes profiles). No cache entry, search
  result, ETag or connection is shared across persons. Public responses may be shared in a
  process-wide cache keyed by URL + `Vary` headers; anything with an auth reference or
  `Set-Cookie` is never public.
- **Audit.** Every request logs method, scheme/host/port/path (no query/fragment), status,
  bytes, duration, cache/transport outcome and actor. Blocked/refused requests get the
  existing `blocked_request` audit entry. Request bodies and response bodies are not in
  the audit log.

## 4. Search as federated requests

A browser address bar and an agent's `search` should not be the same thing as scraping one
search engine's result page. The kernel exposes two operations over a **resource graph**:

- `request(...)` — fetch one resource by URL, with extraction and transport fallback.
- `search(query, scope?, sources?, limit?)` — produce ranked **hits** from configured
  **sources**, each hit being `{title, url, snippet, source, fetchedAt, resource?}`. Hits
  are metadata; opening a hit is another `request` (often served from cache/graph).

### 4.1 Sources, not hard-coded scraping

A source is a small manifest (plus an optional Rust adapter only when a format needs it):

```json
{
  "id": "github",
  "kinds": ["api"],
  "base": "https://api.github.com",
  "auth": "account:github",
  "search": "/search/issues?q={query}&per_page={limit}",
  "hit": ".items[] | {title: .title, url: .html_url, snippet: .body, id: .id}",
  "follow": { "comments": "/repos/{repo}/issues/{number}/comments" },
  "rate": { "rpm": 30, "respectRetryAfter": true }
}
```

The initial built-ins are deliberately ordinary and inspectable:

1. **Any URL** (`http`) — no search, just fetch/extract; HTML/JSON/feed already cover most
   of the web.
2. **Feeds and sitemaps** (`feed`) — RSS, Atom, JSON Feed, sitemap discovery via page
   `<link rel="alternate">`; search filters/sorts entries already fetched or subscribed.
3. **OpenSearch / site search** (`opensearch`) — discover a site's declared search endpoint
   and call it; results are parsed as HTML or JSON with a manifest.
4. **Configured web search** (`web`) — a search API or a person's chosen engine
   (for example a self-hosted SearXNG, Brave/Bing/Google API, or a browser session's search
   page). The owner supplies the provider or signs in; Periscope does not ship a default
   third-party scraper.
5. **Owner accounts and local resources** (`account`, later) — connected repositories,
   mail, calendar, issue trackers, docs; each is an account-scoped source whose requests
   use that account's credentials and policy.

Sources are user-configurable and declarative where possible, so adding a site is a
manifest and a test, not new control-plane code. A source may declare pagination, ETag
support, rate limits and field mappings; the kernel enforces rate limits per source/person
and respects `Retry-After`.

### 4.2 The resource graph and local index

Every resource a scope fetches (subject to retention) becomes a node in a per-person graph:
canonical URL, title, content type, hash, etag, fetched time, links, and extracted text.
The cache is the store; an index is a byproduct. That gives search three tiers without
new network calls:

1. **scope cache / graph** — "have I already fetched or seen this?" returns the resource
   or a revalidated copy;
2. **live sources** — configured feeds, OpenSearch, account APIs and web search endpoints
   queried in parallel, with per-source timeouts and failure isolation;
3. **fetch a hit** — `request` the URL; if it was already cached, no network request.

Ranking is simple and explainable at first: exact title/URL matches, source authority
(owner-configured ordering), freshness, and graph proximity (a link from an already-open
page/session outranks an unrelated hit). Every hit says which source produced it and when.
The agent can ask for more results from one source without re-running the others.

### 4.3 What search is not

- It is not a claim to index the whole web locally. It federates **reachable sources**:
  configured search, discovered site search, feeds/APIs, the owner's accounts, and the
  cache. The result states which sources answered and which were skipped/blocked.
- It does not bypass domain policy, rate limits or sign-in. A blocked host is absent and
  the result may say a source was blocked without naming secrets.
- It does not execute page-supplied suggestions. A query string is data; it is URL-encoded
  into the source's template and checked like any other request.
- It does not send one person's queries or cached resources to another person's account or
  source.

**K4 slice status (2026-12-18).** Shipped as MCP `search` plus `crates/periscope/src/search.rs`:
source kinds `json`, `searxng`, `opensearch` and `feed`, configured per person through
`PERISCOPE_SEARCH_SOURCES` (or `Manager::add_search_source`; default person `owner`), each with
an optional vault `auth` reference. Hits are `{title, url, snippet, source, fetchedAt}`; each
source reports a fixed status word (`ok`, `blocked`, `timeout`, `failed`) with no address or
error text; hits never fetch bodies; opening a hit is a separate `request` served from the
session cache when already fetched. Markdown-first discovery (`Accept` negotiation,
`rel="alternate"` markdown, `rel="describedby"`/`llms.txt`) landed in the same slice on
`request`. See `docs/contract.md` for the exact schemas. The safe defaults below are what the
slice implements; questions 1–3 still need the owner's explicit answer before shipping a
built-in provider, a default account connector or disk retention.

## 5. Less traffic, not just faster code

The kernel cuts requests/responses by design, and measures it:

- **Coalescing.** Concurrent identical requests (same method, URL, auth scope, relevant
  headers) share one in-flight upstream call; waiters get the same resource. A burst of
  agents/tests asking for the same issue, page or chart makes one request.
- **HTTP caching.** Per-person cache with `ETag`/`Last-Modified` revalidation (304 keeps the
  body), `Cache-Control`/`Vary` awareness, and explicit `maxAge`/`fresh` overrides bounded by
  policy. A session's browser cache and HTTP kernel cache do not duplicate the same asset
  fetch inside a scope where they can share validity metadata.
- **Extraction instead of payload.** `extract` and `select` return only what the caller
  asked for; `search` returns snippets, not fetched full pages; byte ranges avoid pulling a
  large file to answer a small question. The existing token meter reports result tokens and
  page total, so the saving is visible.
- **Batching where round trips dominate.** `request_many` (bounded list of requests) and
  `extract_many` run in parallel inside one RPC call; multi-step flows can stream events
  rather than one request/response per step. This is the same principle as the test runner
  sending one message per browser action and compressing reports once.
- **Connection and encoding discipline.** Keep-alive/pooled connections, HTTP/2, gzip/br
  decompression, and compressed RPC payloads for large structured results. Never send a
  report or page body twice if a reference/id can name it.
- **Budgets.** Per-request time/body caps, per-session/agent request and byte budgets, and
  per-source rate limits. A runaway agent or test gets a named error, not unbounded load.
- **Retention.** Cached authenticated resources are encrypted at rest or kept in memory per
  scope; raw responses have a short default retention and can be dropped on session close.
  Dropping a session drops the scope cache, history and token state as today.

## 6. What this changes in each product

### 6.1 Periscope Browser

- MCP gets the same session-scoped tools plus resource operations: `request`, `search`,
  `open_result`/`extract` (exact names chosen when the slice lands; the contract lists them
  exactly). Browser tools stay for anything that needs rendering, clicking or a person.
- `select`/actions on a rendered page and `request` share the session's identity jar, so an
  agent can sign in on a site with the owner (hand-off), then call that site's API without a
  second login; or the owner's profile supplies the login to both.
- The product promise gets wider: "agents can use the internet for him" now includes APIs,
  feeds, docs, repositories and search, not only clicking pages, while the owner still sees
  the session, policy and hand-offs.
- The Mac app's account hub and profiles become `auth` sources for the kernel; the app can
  show/revoke a source's access, and the same policy/audit/redaction code runs in-process on
  the Mac and on a hub.

### 6.2 Periscope Test

- The `request` fixture (`APIRequestContext` surface already partially stubbed in
  `ts/src/api.ts`) and `page.request` run on the kernel, sharing the test context's cookies
  with its browser page. Tests can assert JSON APIs with the same client they use for pages.
- Test runners can use a scope without a browser: fixtures that only call APIs start in
  milliseconds and never launch Chromium. A browser context still gets one isolated jar.
- `page.route` remains the driver-level interception seam (it must see the browser's real
  requests, including subresources); the kernel handles fixture/API calls and can seed
  caches for tests that opt in. The default is no hidden network magic: a test's requests
  are the test's, with no cross-test cache (fresh scope per test) so isolation T6 stays true.
- Trace can include kernel requests alongside driver network events, using the same scrub
  and token meter. Flows replay kernel requests without a model.

## 7. What it will not do

- Not a general-purpose web crawler or a promise of a complete web index.
- Not a way to store raw passwords/cards for agent use. Interactive secrets stay in the
  person's hand via hand-off/vault fill; credentials injected by the kernel are
  service/account tokens the owner explicitly connected.
- Not a second safety path with weaker checks: the same net guard, policy, withholding,
  audit and redaction apply to every transport. Tests do not carry the browser safety layer
  (per the two-products decision), but still use the network boundary.
- Not a replacement for browser rendering where JavaScript interaction is required; that is
  the `render` transport and the existing browser tools.
- Not a scraper farm. Sources contact the endpoints the owner configured or that a page
  declares, with rate limits and `Retry-After` honored.

## 8. Slices and acceptance checks

Each slice is green before the next; each check is a machine-run test on local servers (no
real third-party account in CI).

| Slice | What it proves | Acceptance check |
|---|---|---|
| K1 | Request -> Resource over HTTP with extraction and limits | Local server: GET HTML, JSON and RSS return structured resources with expected text/links/items; non-public address, redirect to private address, oversized body, slow response and unsupported scheme are refused with named errors; a large response is gzip-compressed in the RPC path or not double-sent. |
| K2 | Identity and safety at the request boundary | A session signs in to a local test site in a browser; `request` to the same site's API is authenticated and the JSON comes back; the agent snapshot, resource, error and audit contain no cookie/token/secret header; a read-policy write is refused and an `act` write succeeds; a credential reference for origin A is refused for origin B; an untrusted response cannot inject a header/method. |
| K3 | Caching, coalescing and budgets | Repeated GET revalidates with ETag (304 reuses the body); ten concurrent identical requests make one upstream hit; two persons with different cookies never share a cache entry or result; per-request caps and per-session budgets produce named errors; repeated fetch after a page is already cached makes zero upstream hits. **Landed 2026-12-18:** per-session memory GET cache keyed by method/URL/mode/extraction/auth/headers and scope fingerprint; `ETag`/`Last-Modified` 304 revalidation, `max-age` freshness capped at 3600 s, plain 300 s freshness, `no-store`/`Vary: *` never stored; watch-based singleflight coalescing; per-session `PERISCOPE_REQUEST_BUDGET` (default 10,000) and `PERISCOPE_REQUEST_BYTE_BUDGET` (default 256 MiB) with named errors and close cleanup; tests `k3_*` green. Contract: `docs/contract.md`. |
| K4 | Search over federated sources | A query returns hits from at least two configured sources (e.g. a local feed/OpenSearch and a JSON API), each with source/freshness; a blocked source is skipped without leaking its address; opening a hit returns the resource, from cache when already fetched; snippets do not fetch every hit's body. **Landed 2026-12-18:** implemented in `crates/periscope/src/search.rs`, wired as MCP `search`; JSON/SearXNG/OpenSearch/Feed sources configured by `PERISCOPE_SEARCH_SOURCES`; markdown-first discovery in `request`; tests `k4_*` green. Contract: `docs/contract.md`. |
| K5 | Render and hand-off continuation | A JS-rendered local page returns extracted text in `render`/`auto` mode using the same session jar; a request requiring a person pauses, hands off, and resumes after the person signs in without exposing the password/card; withheld page rules still block the agent's read/action; fetch-tier actions still refuse with the existing message. **Landed 2026-12-18:** `PageDriver::render_page` on the browser seam, render/auto dispatch in `Manager`, shell and person detectors (401/403, password/card/OTP/captcha), sensitive-input masking and spill scrubbing, continuation tokens bounded by `PERISCOPE_HANDOFF_SECS` that close the session on timeout, post-hand-back re-render and fresh-scope cache keys; tests `k5_*` green. Contract: `docs/contract.md`. |
| K6 | Test-client integration | The `request` fixture signs in via a browser context and calls a local JSON API with the same cookie; a no-browser API test never launches an engine; `web/console` remains green and the T2 suites can use `request`; trace records the request with scrubbed URL and token meter. **Landed 2026-12-18:** `Kernel::execute_with_cookies` exposes scrubbed raw headers/body and `Set-Cookie` cookies to the test client without changing agent `Resource`; RPC `request.new`/`request.fetch`/`request.dispose` run on the session policy/kernel with loopback exemptions and two-way browser-context cookie sync; `@periscope/test` exports `APIRequestContext`/`APIResponse`/`request`, `page.request`/`context.request`, the `request` fixture, and `expect(response).toBeOK`; worker detects fixture use and starts Chromium only for `page`/`context` (request-only tests skip engine launch); trace writes request metadata with audit-scrubbed URL and bytes/4 token estimate. `k6_request_rpc_*` and spec checks green; `web/console` 121 passed/2 skipped. Contract unchanged (test client only). |

### Implementation status (2026-12-18)

- K1–K6 have local acceptance checks green: typed `request` results, `request` identity/policy/credential refusals, markdown-first discovery, federated per-person `search`, per-session cache reuse/revalidation/coalescing, request and response-byte budgets with named errors, secret scrubbing and fixed source statuses; K5 adds rendered `render`/`auto` extraction over the session jar, shell/person detection, sensitive-value masking, bounded hand-off continuation with fresh cookies and withheld-page rules, and fetch-tier refusal; K6 adds the `request` fixture and `APIRequestContext`/`APIResponse`, two-way browser-context cookie sharing, lazy Chromium startup for API-only tests, and scrubbed request traces with token meters.
- The contract fixes the tool names `request` and `search` (no `open_result`; opening a search hit is another `request`).
- K4 ships safe defaults without settling owner policy: no default third-party search source (sources are explicit per-person configuration), metadata-only hits with no body fetches, fixed status words that never leak an address, and a memory-only per-session cache dropped on session close. These defaults remain subject to the owner's answers in §9; optional encrypted cache retention, default sources and account connectors are not built.
- **Web Bot Auth prototype (2026-12-18):** `crates/periscope/src/webbotauth.rs` supplies an Ed25519 key per `(person, agent)`, an allow list of 1–64 exact origins, RFC 9421 `Signature-Agent`/`Signature-Input`/`Signature` signing (`web-bot-auth` tag, 60 s TTL), verification, public JWK directory documents and signed directory responses. Private material is never serialized and `Debug` redacts it; signing returns `None` outside allowed origins. The module is not wired to `request` or MCP, stores no key by default and exposes no tool, so the contract is unchanged.
- **WebMCP bridge prototype (2026-12-18):** `crates/periscope/src/webmcp.rs` supplies a bounded per-origin bridge: atomic page snapshots (max 64 tools, 128 KiB raw, 32 KiB descriptors), origin-scoped calls, missing hints fail closed, only `readOnlyHint` and non-`consequentialHint` claims run under `Policy::Read`, and every write/consequential/tainted tool needs `Policy::Act` plus a single-use, 120 s owner approval bound to the exact tool and descriptor fingerprint. Changed, removed or re-added tools stay tainted; descriptions and outputs are wrapped; audit events use fixed labels with no page text, arguments or addresses. It is not wired to a browser JS bridge or MCP, so no route/tool or contract entry exists.

## 9. Open questions for the owner

1. **Default search source.** Should the browser's address bar / agent `search` default
   to no third-party engine (owner adds one), or to a configured engine such as
   SearXNG/Google/Bing from the start? The spec above requires explicit configuration and
   ships no default scraper.
2. **Accounts first.** Which accounts matter first for the hub (GitHub/issue tracker,
   email, calendar, docs)? The kernel's account source is generic; the first connector is
   a slice of its own after K4.
3. **Cache retention.** Are authenticated responses allowed to be stored encrypted on the
   hub for a profile (so search works while the agent is away), or only in memory for the
   session? The two-products spec already encrypts saved profiles; this extends that to
   per-person resource caches if wanted.

Recommended answers and related technology choices (Web Bot Auth, WebMCP annotations,
JMAP/GitHub connectors, markdown-first discovery, `hickory-resolver`, `moka`/`singleflight`,
`tantivy`, `adblock-rust`, WebRTC streaming, `gVisor`/`OpenBao`) are in
`docs/research/2026-12-18-browser-technology-landscape.md` §7–§9; none is accepted until
the owner says so or a slice lands with its check.

**Shipped defaults while awaiting answers (2026-12-18, K4 slice):** no default third-party
search source (only explicit `PERISCOPE_SEARCH_SOURCES` / owner configuration); resources
cached in memory per session only and dropped on close; snippets are metadata only and hit
bodies are not fetched; source failures use fixed status words without addresses; markdown
is preferred when a site declares it. These are implementation defaults with tests, not
answers to the open questions: a built-in search provider, the first account connector,
encrypted cache retention, Web Bot Auth signing, extension support and hub tenancy/payment
policy still require the owner's decision. The internal Web Bot Auth and WebMCP prototypes
add no defaults either: `request` creates or attaches no signing key, and the WebMCP bridge
is not reachable from MCP while its annotation/approval rules remain library-tested claims
to verify. Neither module exposes an MCP tool or default key storage, so neither settles
any question above.
