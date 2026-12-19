# Browser technology landscape: what Periscope can wrap and where inner logic belongs

Date: 2026-12-18. Ask: research other technologies Periscope can bring in and innovations
across every direction of browsers — what it can wrap with, and where it can add its own
inner logic.

This pass extends, and does not repeat, `docs/research/agent-browser-ideas.md` (agent-browser
gaps N1–N6), `docs/specs/2026-12-13-two-products.md` (the two products) and
`docs/specs/2026-12-18-request-kernel.md` (the request/resource primitive). It is a survey
and a ranked recommendation, not an implementation slice. Vendor performance numbers are
labelled as vendor claims. Crate names were checked against crates.io on 2026-12-18.

## 1. Short answer

Periscope should not try to win at engine rendering code. The engines are commodity or
embeddable, and the two products need different things from them: Test needs parity and
speed against Playwright on sites tests already use; Browser needs the Mac's own WebKit for
daily use and Chromium/Firefox/Lightpanda for sites that need them. The defensible layer is
the **request kernel plus owner/agent safety boundary**: one `Request -> Resource` primitive
with identity, policy, taint, search and budgets, shared by both products.

What is worth wrapping now:

1. **DNS and cache plumbing** — `hickory-resolver` for the NetGuard resolve-and-pin path;
   `moka` + `singleflight` for the session cache and in-flight coalescing (K3).
2. **Typed extraction** — `feed-rs` (Atom/RSS/JSON Feed), `dom_smoothie` or `readability` for
   article extraction, `scraper`/`lol_html` where a DOM/streaming rewrite is needed, `ammonia`
   before any HTML is handed back.
3. **Markdown-first discovery** — `llms.txt` v2.1 and `rel="alternate" type="text/markdown"`
   / `Link` headers let the kernel return clean text instead of rendering; this is cheaper
   and lower-risk than more scraping.
4. **Honest agent identity** — Web Bot Auth (RFC 9421 signatures + Ed25519 key directory;
   Rust crate `web-bot-auth`) and `robots.txt`/rate limits. This turns "bot" from an arms race
   into a declared identity the owner can revoke.
5. **WebMCP with annotation-aware gating** — the December 2026 WebMCP draft carries
   `readOnlyHint`, `untrustedContentHint` and `consequentialHint`; Periscope can be the bridge
   that maps those hints onto read/act policy, taint and approval instead of trusting them.
6. **Content blocking shared across engines** — `adblock-rust` for the hub/fetch proxy and
   its Apple content-blocking conversion for the Mac's WebKit view; `WKWebExtension` on
   macOS 15.4+/Safari 18.4 for real extensions.
7. **Live view transport** — `webrtc-rs`/`str0m`, with Neko and Selkies as proof that
   containerised browser/desktop streaming is a solved pattern. Build the Periscope session
   model; wrap the media transport.
8. **Search and index** — `tantivy` for the local resource graph; SearXNG or an owner-supplied
   search API as a configured source; OpenSearch discovery and `feed-rs` for site feeds.
9. **Accounts** — JMAP (HTTP+JSON, OAuth/Bearer, EventSource push) for mail/calendar where
   offered, provider APIs (GitHub etc.) otherwise. Manifests/adapters, not browser scraping.
10. **Test/trace support** — `odiff` for fast screenshot diffs (when screenshots matter), and
    Perfetto-compatible trace export for engine-level performance work; keep the suite trace
    format snapshot-text-first.
11. **Mac and hub plumbing** — `Automerge` for encrypted local-first profile sync,
    `OpenBao` for multi-user hub secrets, `gVisor` (or equivalent) as the hub's untrusted-engine
    sandbox tier, `biscuit-auth`/`cedar-policy` only if policy outgrows simple host lists.
12. **Later plugin seam** — `extism` (WASM) only for third-party source/connector adapters,
    after declarative manifests; never as the policy boundary itself.

What to defer or refuse is in §6: engine forks/embedded CEF, stealth/CAPTCHA/proxy farms,
payment credentials in the agent path (including ACP's shared payment token flow as-is),
whole-web crawling, and arbitrary JS tools.

## 2. Direction map

| Direction | What it covers | Periscope owns | Best wrap candidates | Inner-logic opportunity |
|---|---|---|---|---|
| Engine and driver protocols | CDP, WebDriver BiDi, WebKit view seam | `periscope-driver`, `PageDriver` | CDP, BiDi, WPT fixtures | One driver seam, engine capability probes |
| Engines and runtimes | Chromium, Firefox, WebKit, Lightpanda, Servo, Ladybird | Engine supervision and selection | System WebKit, Chromium, Firefox, Lightpanda | Lite render tier behind `PageDriver`, never a silent downgrade |
| Native shell and extensions | Swift/AppKit, WKWebView, WebExtensions, blockers | Mac app and control-plane UI | `WKWebExtension`, `adblock-rust` content-blocking conversion | Shared policy between Mac view and hub proxy |
| Network and request kernel | DNS, TLS, HTTP, proxy, cache, redirects, budgets | `NetGuard`, `NetPolicy`, request kernel | `hickory-resolver`, `reqwest`, `moka`, `singleflight`, `quinn` | Principal-partitioned cache, DNS pinning, request-level policy/taint |
| Extraction and search | HTML, feeds, JSON, markdown, OpenSearch, llms.txt, indexes | Resource kinds and graph | `feed-rs`, `dom_smoothie`, `scraper`, `ammonia`, `tantivy`, SearXNG | Source manifests, freshness/authority ranking, resource receipts |
| Identity and accounts | Cookies, OAuth, API keys, passkeys, mail/calendar | Principal, scopes, vault, hand-off | JMAP, provider APIs, WebAuthn/passkey platform integration | Capability manifests, owner-granted source permissions |
| Safety and policy | Untrusted page text, prompt injection, write approval, audit | Safety layer only in Browser product | Cedar/Biscuit if needed; WebMCP annotations | Taint-aware tools, WebMCP gating, effect preview for requests |
| Streaming and live view | Frames, audio, input, IME, clipboard | Session model, take-over state | `webrtc-rs`/`str0m`, Neko/Selkies patterns, Selkies audio | "Person in control" state machine, text-as-text IME |
| Testing, tracing, visual diff | Runner, traces, screenshots, perf | `periscope-test`, trace format | `odiff`, Perfetto-compatible spans | Token-metered resource traces; evidence-bound claims |
| Agent interoperability | MCP, WebMCP, A2A, Web Bot Auth | MCP tools/resources, hand-off | MCP 2026-07-28 features, Web Bot Auth | Honest agent identity, MCP Tasks for watches/async |
| Storage, sync, hub | Profiles, history, bookmarks, multi-user | `periscope-core` | `Automerge`, `OpenBao` | E2EE local-first sync; per-person encrypted caches |
| Isolation and sandboxing | Untrusted pages/agents, hub load | Session/principal isolation | OS process isolation, `gVisor` tier | "Site isolation for agents" |
| UI, accessibility, local AI | Mac shell, snapshots, a11y, classification | Walker, axe shim, Mac design | Platform accessibility, axe-core | Schema-constrained reading without exposing raw text |

## 3. Findings by direction

### 3.1 Engine and driver protocols

**Wrap:** CDP for Chromium and WebDriver BiDi as the standard seam for Firefox. CDP remains
the rich Chromium surface (`Network`, `Fetch`, `Page`, `Runtime`, `Storage`, `Target`,
`Emulation`); BiDi covers `browsingContext`, `script`, `network` interception, `input`,
`storage`, `emulation`, `log` [S10][S11]. There is no reason to speak Playwright's private
server protocol; that was already rejected in the decision record.

**Build:** the engine capability probe and the `PageDriver` seam. Lightpanda now offers both
CDP and BiDi, an MCP server with isolated HTTP sessions, `fetch --dump markdown`, robots.txt
and an adblocker [S13]. That makes it a credible **light render/fetch tier** for agent tools
and cheap fixture reads, not a parity engine for the Playwright suites. Chrome's own
`chrome-devtools-mcp` is a useful reference for tool surface (performance traces, network,
screenshots, a11y debugging) but it is a general devtools bridge, not a safety boundary
[S12].

**Recommendation:** keep the driver thin, continue CDP-first + BiDi-next; evaluate Lightpanda
behind the render transport only after K1/K5 fixtures define what "good enough extraction"
means. Never let a lightweight engine silently satisfy an `act` policy that needs a real DOM.

### 3.2 Browser engines and runtimes

- **Chromium** is the compatibility and test baseline; CDP is first-class.
- **WebKit** (`WKWebView`) is the Mac app's system engine: passkeys, protected video,
  hardware codecs, extensions, battery and OS updates come with it. It has no CDP; the app
  implements `PageDriver` over view APIs + injected walker [S16].
- **Firefox** over BiDi is the second test/browser engine seam.
- **Lightpanda** (Zig + V8 + html5ever) is intentionally partial: no full visual rendering
  parity, layout for agents still improving; vendor claims 16× less memory and ~9× faster on
  a 100-page benchmark [S13]. Treat as vendor data, test on our own fixtures.
- **Servo** (Rust, embeddable WebView API, WebGL/WebGPU; 0.9.0 Dec 2026) and **Ladybird**
  (new C++/Rust engine, alpha on macOS/Linux Nov 2026, adding WebRTC/passkeys) are promising
  long-horizon embeddable engines, not drop-in daily drivers or test replacements today
  [S14][S15].
- **CEF/embedded Chromium** was already rejected for the Mac app (size, update cadence,
  battery).

**Recommendation:** no new engine work now. Keep engines behind capability descriptors and
record the known gaps (WebKit lacks CDP; Lightpanda lacks full layout). Revisit Servo as an
embedded option only if Apple's WebKit blocks a browser requirement and the hub path is not
acceptable.

### 3.3 Native shell, extensions and content blocking

Safari 18.4 / macOS 15.4 added `WKWebExtension`, `WKWebExtensionContext` and
`WKWebExtensionController` so WebKit-based browsers (not only Safari) can host web
extensions; it also added temporary extension installation and Developer ID/notarized
extensions [S16]. That directly enables Product 2's "extensions" ask on the Mac with far
less code than a custom extension runtime. For Chromium/Firefox hub tabs, standard web
extensions remain the engine's own mechanism.

`adblock-rust` (Brave's engine) does network blocking, cosmetic filtering, resource
replacement, hosts syntax, uBlock Origin syntax extensions, and can compile rules to Apple's
content-blocking format; it has Rust and JS/WASM bindings [S18]. That is a single rule
source for: the hub's exit proxy, a Chromium session, and the Mac's WebKit content blocker —
plus a per-site off switch.

**Recommendation:** for the Mac, start with content-blocker rules compiled from the same
lists; add `WKWebExtension` support when extensions become a slice. Keep adblocking at the
network boundary so an agent cannot fetch blocked hosts via the kernel either. This matches
the shield/ads checks in the two-products spec.

### 3.4 Network, DNS, proxy and request kernel

Existing code already has `NetGuard`/`NetPolicy` (public-IP check, engine-host refusal,
HTTPS-only by default) and `reqwest` with rustls/gzip [repo]. The request kernel spec puts
every transport behind it. The gaps worth wrapping:

- **DNS:** `hickory-resolver` (0.26) is a Rust resolver with DNSSEC, DNS-over-TLS/HTTPS and
  caching [S26]. Use it in the kernel's resolve-once/pin-address path so `NetGuard` checks
  and the connection use the same answer (no re-resolution TOCTOU), and optionally validate
  DNSSEC. This is a concrete hardening of K1/K2.
- **Coalescing/cache:** `singleflight` (0.3) collapses concurrent identical in-flight
  requests (K3's ten-identical-requests check); `moka` (0.12) is a concurrent cache with
  size/ttl policies. Both are small and fit the key `(principal, auth id, method, URL,
  relevant Vary headers)`.
- **HTTP/3/QUIC:** `quinn` (0.11) if a site only offers HTTP/3; not required for K1. HTTP/2
  and keep-alive are already the big wins.
- **Egress proxy pattern:** Stripe's Smokescreen is a CONNECT proxy with host ACLs, public-IP
  checks after resolution, and per-client identity from mTLS [S27]. Periscope need not wrap
  Go, but the hub's exit proxy should copy the invariant: resolve, check, then connect to the
  checked IP, per principal/source ACL, no query strings in logs.
- **Header/signature handling:** for Web Bot Auth, sign at egress; never let a caller-supplied
  header or URL select the signing key or alter the signed components.

**Recommendation:** implement K1–K3 with `hickory-resolver`, `moka`, `singleflight`; keep the
HTTP transport pooled and decompressing. Do not add a general MITM proxy for agent traffic:
the kernel is the request boundary, and `page.route` already exists for tests.

### 3.5 Extraction, search and the resource graph

- **Feeds:** `feed-rs` parses Atom, RSS 0.x/1.0/2.0 and JSON Feed [crates].
- **Readable content:** `dom_smoothie` (0.20, Rust readability-style extraction) and
  `readability` (0.3) can turn HTML into article text; Mozilla's Readability is the reference
  for reader mode, with explicit "sanitize with DOMPurify/ammonia" guidance [S35].
- **HTML parsing/rewriting:** `scraper` (CSS selectors), `lol_html` (streaming rewriter for
  caps/URL rewriting), `ammonia` (sanitizer). The current homegrown tokenizer in
  `crates/periscope/src/fetch.rs` is small and fast; move to these where correctness matters,
  while keeping the `<untrusted-page-content>` wrapping and size caps.
- **Markdown-first web:** `llms.txt` v2.1 proposes `/path/llms.txt` overviews plus `.md`
  versions of pages, advertised with `rel="alternate" type="text/markdown"` and
  `rel="describedby"` (HTML `<link>` or HTTP `Link` header) [S7]. The kernel should look for
  these and `Accept: text/markdown` before paying for a render.
- **Search providers:** SearXNG is a self-hosted meta-search with many engines and a JSON API
  [S34]; OpenSearch discovery is already in the kernel spec; site feeds/RSS are already
  enumerated. Brave/Kagi/Bing/Google/Exa/Jina-style APIs are owner-configured sources, not
  defaults.
- **Local index:** `tantivy` (0.27) gives Rust full-text search, BM25, facets, incremental
  indexing and <10 ms startup [S25]. Keep the graph per principal; snippets only in search
  results; raw bodies in the session cache with retention.
- **Optional embeddings:** `fastembed`/`usearch` exist, but do not add vectors until lexical
  search + source authority proves insufficient; embeddings cost tokens/storage and make
  ranking less explainable.

**Recommendation:** K1 should return typed resources with `feed-rs` + `dom_smoothie` and
markdown alternates; K4 should use `tantivy` only if the graph is larger than a simple
in-memory scan, and must expose which sources answered/skipped. Fix the open questions:
default to no third-party search source (owner configures), rank by source order/freshness/
graph proximity.

### 3.6 Identity, accounts, credentials and payments

- **Accounts as APIs first.** GitHub's API is the obvious first connector (issue/repo/doc
  search, ETag/conditional requests, OAuth/PAT). For email/calendar, **JMAP** is a modern
  HTTP+JSON standard (`/.well-known/jmap`, OAuth 2.0 or bearer, EventSource push) replacing
  IMAP/CardDAV/CalDAV where providers support it [S33]; otherwise use the provider API
  (Gmail/Graph) rather than scraping webmail. Docs (Google Docs/Notion/etc.) use provider
  APIs/exports.
- **Secrets storage:** the Mac app has Keychain + `age` already in the control plane; a
  multi-user hub benefits from a secret manager such as **OpenBao** (Vault fork with dynamic
  secrets, leases, encryption-as-a-service) [S28]. Keep credentials as opaque `auth`
  references resolved at egress; never return them in resources, snapshots, traces or errors.
- **Passkeys/WebAuthn:** platform passkeys (FIDO) are handled by the Mac/system browser and
  remain human-only; `webauthn-rs`/`passkey` crates are available for test relying parties
  [S36][crates]. An agent may request hand-off; it must not obtain the assertion/private key.
- **Payments:** ACP (Agentic Commerce Protocol, Apache 2.0, OpenAI/Stripe, REST+MCP,
  shared payment tokens) [S5], AP2 (verifiable digital credentials/mandates, human-present
  and human-not-present flows) [S4], and x402 (HTTP 402 native payments, Linux Foundation)
  [S6] are real emerging standards. But ACP explicitly passes payment credentials to the agent
  and AP2 is designed for agent payment execution; both conflict with Periscope's stricter
  rule that cards/CVV/one-time codes never enter the agent's view. Payments should stay in
  human hand-off in the kernel; later, the useful part of AP2 is the *verifiable intent /
  owner-signed mandate* concept for approving a consequential request, not credential
  delegation.

**Recommendation:** answer the owner's first-account question with GitHub first, mail/calendar
via JMAP or provider API second, docs third. Do not add a payment protocol now; if added
later, use only signed approval tokens bound to a request hash, with the person still typing
card details.

### 3.7 Safety, policy and agent permissions

Existing safety rules (untrusted wrapping, secret-field refusal, read vs act, hand-off,
redaction) live in `safety.rs`, `netpolicy.rs`, `handoff.rs`. New inputs from the survey:

- **WebMCP draft (16 Dec 2026)** defines page-provided JS tools with annotations:
  `readOnlyHint`, `untrustedContentHint`, `consequentialHint`, plus security sections on tool
  poisoning, output injection, over-parameterization and same-origin isolation [S1]. These
  hints come from the page, so they are untrusted; Periscope must treat them as *claims to
  verify*, not permissions. Useful mapping: `readOnlyHint` may permit read-policy tool calls
  only within the page's origin; any write/`consequentialHint` requires `act` + owner
  approval; `untrustedContentHint` taints outputs; tool registration/changes are audited; the
  agent sees the tool description wrapped as untrusted.
- **Policy language:** `cedar-policy` (Rust) or **Biscuit** (signed capabilities with
  offline attenuation, Datalog, revocation ids; Rust crate `biscuit-auth`) [S30][S31] become
  worth wrapping if policy grows beyond host allow/deny + read/act, e.g. multi-tenant hub
  policies or delegating attenuated tokens to sub-agents. Until then, plain Rust checks are
  easier to audit.
- **Prompt-injection defenses** (CaMeL, Rule of Two, taint tracking, quarantined reader) are
  already in `agent-browser-ideas.md`; the technology angle is that WebMCP gives a concrete
  tool surface to attach these rules to.
- **Honest bot identity:** Web Bot Auth uses Ed25519 keys, a key directory at
  `/.well-known/http-message-signatures-directory`, and RFC 9421 `Signature`/
  `Signature-Input`/`Signature-Agent` headers; Cloudflare verified-bot taxonomy includes
  user-driven "Agent" behavior and distinguishes Direct vs Intermediary operators
  [S2][S3]. A Rust `web-bot-auth` crate exists. This is detection-friendly honesty, not
  evasion. Anubis is the opposite pattern (proof-of-work anti-crawler) seen on small sites;
  the right response is detect-and-hand-off, not solving it in the kernel [S37].
- **Sandboxing extras:** the hub already runs engine containers; `gVisor` (`runsc`) provides
  a user-space application kernel for stronger isolation of untrusted engines/sessions
  [S29]. For the Mac, App Sandbox/Keychain/Secure Enclave are the platform equivalents.

**Recommendation:** build the WebMCP bridge with annotation-gated policy and audit; adopt
Web Bot Auth per owner/agent key as an opt-in; defer Cedar/Biscuit until there are more than
a few policy dimensions. Never let page annotations turn off checks.

**Prototype status (2026-12-18).** Two internal Rust modules landed with unit tests; neither
is wired to MCP or the contract, and neither settles the §7 questions:

- `crates/periscope/src/webmcp.rs` is the annotation-gated bridge prototype. It parses
  bounded page-supplied tool snapshots atomically (max 64 tools, 128 KiB raw, 32 KiB
  descriptors), binds calls to the current exact origin, and treats annotations as claims:
  missing hints fail closed, only explicit `readOnlyHint` without `consequentialHint` runs
  under `Policy::Read`; write, consequential or changed/removed/re-added tools need
  `Policy::Act` plus a single-use 120 s owner approval bound to the tool and descriptor
  fingerprint. Descriptions and outputs are wrapped as `<untrusted-page-content>`, and
  fixed audit records never include page descriptions, arguments or addresses.
- `crates/periscope/src/webbotauth.rs` is the opt-in Web Bot Auth prototype. It holds one
  Ed25519 key per `(person, agent)` with a 1–64 exact-origin allow list, signs RFC 9421
  `Signature-Agent`/`Signature-Input`/`Signature` headers with the `web-bot-auth` tag (60 s
  TTL), verifies them, and publishes public JWK directory documents plus signed directory
  responses. Private material is never serialized or printed and signing returns `None`
  outside opted-in origins.

Integration is the next step only after the owner answers the relevant §7 questions (key
custody/opt-in scope and whether page tools are exposed); until then no MCP tool exposes
either module and no key is stored or enabled by default.

### 3.8 Streaming, live view, input and media

The spec chooses H.264/WebRTC with audio as the hub streaming target; today v0 is JPEG over
WebSocket. Relevant tech:

- `webrtc-rs` 0.21 is an async Rust WebRTC stack with a sans-I/O core (`rtc`) and Tokio/smol
  support; `str0m` 0.26 is another sans-IO option [S19][crates]. Wrapping one avoids writing
  ICE/DTLS/SRTP/RTCP and codec packetization.
- **Neko** is a self-hosted WebRTC virtual browser with multi-user control and audio [S20];
  **Selkies** streams a Linux desktop over WebSockets by default with WebRTC opt-in, audio,
  clipboard, mic/webcam, and 60fps Full HD on capable hosts [S21]. They are proof of the
  architecture and useful references for input/audio/clipboard details; Periscope should
  keep its own session/take-over state, not embed Neko's room model.
- Encoding choice on a loaded CPU box should be adaptive; H.264 hardware/software encoder
  availability on the hub is the main risk. WebRTC gives congestion control and latency
  measurement for free compared with JPEG frames.

**Recommendation:** when the browser slice reaches live view, use `str0m`/`webrtc-rs` for
transport, copy Selkies/Neko lessons for input/audio, and keep the Mac app's "teal = person in
control" state in Periscope's control plane. Text input should be sent as composed text (IME
support), not key codes, as the spec already says.

### 3.9 Testing, tracing and visual regression

- **Trace format:** the suite trace (actions, snapshots, screenshots, console/network, token
  meter) should remain Periscope's own compact format; use `Perfetto` only as an optional
  export/viewer for engine/runner performance traces (Perfetto is Chrome/Android's tracing
  backend, has a Rust SDK, SQL trace processor and UI, and reads Chrome JSON/Firefox
  profiler/Instruments traces) [S22]. This is useful for T9 profiling of clicks, `goto`,
  visibility waits and route answers, not for user-facing test traces.
- **Screenshot diff:** `odiff` (Zig/SIMD, layout-aware, ignores regions, persistent server)
  is a strong drop-in for `toHaveScreenshot` comparisons; its benchmark claims ~6× faster
  than pixelmatch/ImageMagick [S23]. Compare on our own fixtures before switching; it is an
  external binary (or Node wrapper), so consider a small Rust binding/process pool.
- **Accessibility:** the existing axe shim stays; Playwright-compatible `expect` matchers
  and ARIA snapshots come from the walker. Platform accessibility APIs (AXUIElement/NSAccessibility)
  matter for the Mac shell's own a11y checks, not the test engine.
- **Observability:** OpenTelemetry GenAI semantic conventions now live in a separate repo
  [S-otel]; align span/metric names (LLM request, tool call, token usage) if traces are
  exported later. MCP's latest spec has a `tasks` extension for long-running operations;
  browser watches and multi-step flows can map to it when the tool surface grows [S8].

**Recommendation:** T9 profiling should add lightweight span/trace export (Perfetto JSON or
OTel) before wrapping heavy tools; `odiff` is a P1 only once screenshot assertions are in the
suite. Keep trace text-first and privacy-redacted.

### 3.10 Agent and tool interoperability

- **MCP (spec 2026-07-28):** resources, prompts, tools, **elicitation** (server asks the user
  for input), plus extensions for **Tasks** (async polling, mid-flight input, durable
  handles), **Skills over MCP**, and **MCP Apps** (inline UI) [S8]. Periscope is already an
  MCP server; the Tasks extension is a natural fit for long watches/renders, and elicitation
  could carry non-secret owner prompts (e.g. "pick a source") but must not carry card/CVV/
  password values. MCP Apps could later host approval/evidence cards in clients that support
  it.
- **WebMCP:** page-provided tools via JS; see §3.7 [S1]. A bridge would let an agent call a
  site's own checkout/search tool instead of clicking, with annotations mapped to policy.
- **A2A (Agent2Agent, Linux Foundation):** JSON-RPC 2.0 over HTTPS, Agent Cards for
  discovery, SSE streaming and push notifications, Rust SDK `a2a-lf` [S9]. Relevant only if
  Periscope sessions are exposed as peers to other agents; not needed for the two products
  now.
- **Web Bot Auth:** see §3.7; the most directly useful standard for honest agent traffic.

**Recommendation:** keep MCP as the sole agent interface; add MCP Tasks/elicitation when
watches and richer hand-offs ship; prototype WebMCP bridge early because it is a small,
high-differentiation feature with a fresh spec. Ignore A2A until a concrete multi-agent
customer need appears.

### 3.11 Storage, sync and hub topology

- **Local-first sync:** `Automerge` 3 (Rust core, WASM/JS bindings, compact CRDT format,
  sync protocol; ~10× memory reduction claimed in 3.0) fits profiles/history/bookmarks/tabs
  syncing between Mac and hub without a central merge oracle [S24]. Encrypt payloads before
  sync; keep credentials in Keychain/vault, never in the sync document.
- **Hub secrets:** OpenBao/Vault for multi-user leases and dynamic secrets [S28]. Single-user
  Mac/hub can keep `age` + keychain.
- **Connectivity:** Tailscale/WireGuard-style private networking and HTTPS device pairing are
  already in the two-products spec; nothing new to wrap here.
- **Storage isolation:** per-person/per-profile directories for caches, indexes and traces;
  authenticated resource caches encrypted at rest if retention is enabled (open question in
  request-kernel spec).

**Recommendation:** when the Mac app and hub need to share state, use Automerge with E2EE;
don't invent a sync protocol. Start with encrypted JSON blobs if CRDT complexity is not yet
justified.

### 3.12 Isolation and sandboxing

- Untrusted pages already run in browser renderer sandboxes; the risk is the **agent** and
  **network** layers: a prompt-injected tool call, a malicious plugin/source, or a compromised
  engine container.
- Options: OS user namespaces/seccomp/Landlock/`bubblewrap` for local workers; `gVisor`
  (`runsc`) or microVMs (Firecracker/Kata) for a multi-tenant hub [S29]; WASM (`extism`) for
  third-party adapters with host-controlled HTTP and resource limits [S32].
- Never put the policy engine inside the same untrusted process as the plugin; the host
  grants capabilities and enforces limits.

**Recommendation:** hub multi-tenant launch should run engines in a gVisor/VM tier or
document that it is single-tenant; source plugins, when added, run in Extism with no direct
network except host-mediated `request`. Keep `NetGuard` in the host process regardless.

### 3.13 UI, accessibility and local intelligence

- Mac shell stays Swift/AppKit; system accessibility and zoom are requirements already in
  the spec (taste ledger).
- Local classification/extraction (`fastembed`, `candle`/ONNX etc.) can support the
  "quarantined reader" idea, but adds model/runtime weight. Keep it optional and outside the
  core request path; a schema-validated parser/LLM call is enough for v0.
- The walker's role/name output is already the shared accessibility surface for both
  products; don't duplicate with a second DOM semantics layer.

**Recommendation:** no local model in the control plane for now; keep it as an optional
plugin for high-risk reads later.

## 4. Ranked adoption list

Cost: S under a day, M a few days, L a week or more. Fit: K = request kernel slice; T = test
suite effort; B = browser backlog.

| Rank | Technology / standard | Direction | What it gives | Wrap or build | Cost | Risk | Fit |
|---:|---|---|---|---|---|---|---|
| 1 | `hickory-resolver` | Network/kernel | DNSSEC/DoT/DoH resolver, resolve-pin consistency for `NetGuard` | Wrap | S | resolver config differences | K1/K2 |
| 2 | `singleflight` + `moka` | Kernel/cache | In-flight coalescing and bounded cache for K3 | Wrap | S | key design must include principal/auth/Vary | K3 |
| 3 | `feed-rs` + `dom_smoothie`/`readability` + `ammonia` | Extraction | Typed feeds, clean article text, sanitiser | Wrap | S | extraction limits/quality | K1 |
| 4 | `llms.txt` v2.1 + markdown alternates | Extraction | Fewer renders and tokens; discover `.md`/`llms.txt` | Build small | S | sparse adoption; validate origin/policy | K1/K4 |
| 5 | Web Bot Auth (`web-bot-auth`) | Identity | Honest signed agent identity, revocable keys, Cloudflare-compatible | Wrap + key mgmt | M | registration not guaranteed; key custody | B/K |
| 6 | WebMCP annotation bridge | Safety/tools | Page tools with annotation-gated policy/taint | Build | M | page-supplied hints untrusted; spec young | B |
| 7 | `adblock-rust` + Apple content-blocking conversion | Shell/network | One rule source for proxy, Chromium and WebKit blocker | Wrap | S–M | rule-list maintenance; breakage | B |
| 8 | `WKWebExtension` (macOS 15.4+) | Shell | Real extensions in WebKit tabs | Wrap | M | macOS version floor; permission UX | B |
| 9 | `webrtc-rs`/`str0m` + Selkies/Neko patterns | Streaming | Low-latency video/audio/input for hub tabs | Wrap | L | encoder availability on loaded CPU | B (post live-view v0) |
| 10 | JMAP + GitHub API connectors | Accounts | Mail/calendar/issues as resources, push/events | Build adapters | M | provider availability/auth | K4+ |
| 11 | `tantivy` | Search/graph | Local BM25/facet index over resource graph | Wrap | M | per-principal index storage | K4 |
| 12 | SearXNG / owner search API | Search | Configured federated web search source | Wrap | S | third-party ToS/rate limits | K4 |
| 13 | CORS-free `OpenSearch` discovery | Search | Site-declared search endpoints | Build | S | malformed manifests | K4 |
| 14 | `odiff` | Test/visual | Fast, layout-aware screenshot diff | Wrap | S | external binary; threshold tuning | T2/T4 |
| 15 | Perfetto-compatible spans | Test/perf | Profile T9 actions/engine without guessing | Build small | S–M | format/export overhead | T9 |
| 16 | `Automerge` | Storage/sync | Local-first encrypted sync Mac↔hub | Wrap | M | CRDT complexity; E2EE key mgmt | B |
| 17 | `OpenBao` / vault lease model | Accounts/hub | Multi-user secrets with leases/revocation | Wrap | M–L | ops weight | Hub multi-user |
| 18 | `gVisor`/microVM tier | Isolation | Stronger sandbox for untrusted engines/sessions | Wrap | M–L | performance/ops cost | Hub multi-user |
| 19 | `biscuit-auth` / `cedar-policy` | Policy | Attenuable tokens / declarative policy if rules grow | Wrap or build | M | over-engineering early | Later B |
| 20 | `extism` WASM plugins | Extensibility | Third-party source/connector adapters safely | Build host | M | plugin API surface/security | Later K4+ |
| 21 | Lightpanda lite render | Engines | Fast CDP/BiDi render/fetch tier behind `PageDriver` | Wrap/evaluate | M | layout/JS fidelity gaps | Evaluate K5 |
| 22 | MCP Tasks / elicitation / Apps | Interop | Long-running watches, richer owner prompts/UI | Wrap spec | S–M | client support varies | B |
| 23 | Passkey/WebAuthn platform support | Identity | Human-only passkey sign-in on Mac | Wrap OS | S | entitlement/Dev ID for distribution | B |
| 24 | AP2/ACP/x402 | Payments | Standard payment flows/mandates | Do not adopt yet | L | conflicts with no-credential rule; crypto/custody | Defer |

## 5. Inner-logic innovations Periscope can own

These are where "bringing inner logic" matters more than importing a library.

1. **The request kernel as a browser network stack for agents.** Reuse the browser's
   invariants one layer down: per-principal cache partition, cookie/identity jar, resolve-
   once-and-pin (DNS rebinding safety), HSTS/HTTPS-only, redirect re-check per hop, conditional
   GET/304, `Vary`-aware cache keys, coalesced in-flight requests, byte/time budgets. No other
   agent browser exposes this as one inspectable `Request -> Resource` boundary shared with
   tests.

2. **Site isolation for agents.** Borrow Chrome's process-per-site isolation idea for
   principals: each person/agent gets its own context, cookie jar, cache namespace, index
   partition and (on the hub) container/process. No authenticated cache entry or search result
   crosses principals; public responses can share a separate read-only cache. This is already
   the contract; documenting and enforcing it as the same invariant at every layer is the
   innovation.

3. **Annotation-aware WebMCP gating.** Page-provided tools with `readOnlyHint`,
   `untrustedContentHint`, `consequentialHint` are mapped to policy, taint and approval rather
   than trusted. Registration changes are audited; tool descriptions are untrusted text;
   cross-origin exposure is opt-in on both sides (echoing the spec's two-sided opt-in). This
   makes Periscope the safe way to use the new page-tools web.

4. **Extension-style source manifests with granted permissions.** A source manifest declares
   origins, auth reference, methods, rate limits, pagination and extraction (as in the
   request-kernel spec). The owner grants the source; the kernel enforces host permissions and
   revokes on demand — the browser extension permission model applied to search/account
   sources. WASM adapters only when declarative mapping is insufficient.

5. **Request-level capability tokens and mandates.** When agents delegate to sub-agents or
   the hub serves multiple users, issue attenuable tokens (Biscuit) bound to principal,
   origin(s), method set, budget and expiry. For consequential actions, an owner-signed
   approval token binds to a hash of the exact request (method, URL, body digest, headers) —
   echoing AP2's verifiable intent without exposing card data. If the request changes by one
   byte, approval is void.

6. **Honest agent identity as a profile feature.** Per-person/per-agent Ed25519 Web Bot Auth
   keys stored in the vault, with a key directory the hub/Mac can host; signed requests plus
   robots.txt/rate obedience and a stable user agent. The owner can see and revoke which
   identity a site sees. This is the anti-stealth stance turned into a product feature.

7. **Resource receipts / evidence-bound answers over the kernel.** Every resource has a
   content hash, canonical URL, fetch time, cache/transport outcome and optional quote spans.
   An agent's claim ("price is 49.90") can carry `{resource, ref, quote, hash}`; the control
   plane checks the quote exists in the stored text and can revalidate with ETag later.
   Applies to pages, JSON, feeds and API resources uniformly — a natural extension of N4 from
   `agent-browser-ideas.md` to the request kernel.

8. **Search as a view over reachable sources + graph.** Not a crawler: hits are metadata with
   source/freshness/authority; opening a hit is another `request`, often served from cache.
   Markdown-first discovery (`llms.txt`, `rel=alternate` markdown, OpenSearch) plus configured
   web search and account sources gives agents a fast, explainable "internet index" scoped to
   what the owner can reach. Blocked sources are reported as skipped, never leaked.

9. **Watches as revalidating requests.** A watch is a saved `Request -> Resource` plus a
   predicate; scheduled runs revalidate with ETag/Last-Modified (304 = no body), diff extracted
   fields, respect source rate limits, and notify the owner only on real change. This is both
   a browser feature (shipping/price/availability) and a test-fixture feature (server state
   watchers), powered by the same cache.

10. **Markdown-first reader mode for the kernel.** Resolve `llms.txt`, markdown alternates,
    `text/markdown` negotiation, readability extraction, and feed representations before
    invoking `render`. Return the smallest useful representation by default; render only when
    the extractor says `needsRender`. This saves tokens, time and attack surface, and makes
    the `auto` transport ladder honest.

11. **Effect preview at the request boundary.** N1 proposed approving a request before it
    leaves a page; with the request kernel the same idea covers HTTP tools: show method,
    origin, path, redacted body fields and a hash before a consequential request is released.
    This unifies form-submit approval and API-call approval.

12. **Quarantined reader / schema-constrained extraction.** For high-risk pages, run an
    extraction/LLM call with no tools that returns only schema-validated data, so the acting
    agent never sees raw page text. Can start as a deterministic typed extractor; local
    embeddings/models only if needed.

## 6. What not to wrap or build

- **Browser engine forks or embedded CEF for the Mac.** Already rejected; WebKit + hub tabs
  cover the need without owning monthly browser security updates.
- **Stealth, fingerprint spoofing, CAPTCHA-solving services and residential proxy farms.**
  Arms race, ToS/abuse risk, contradicts the owner's security-first stance. Detect challenges
  and hand off; use Honest Web Bot Auth instead.
- **Whole-web crawling/indexing.** Federate configured sources and per-person graphs; don't
  promise a complete index.
- **Payment credentials in the agent path.** ACP's shared payment token explicitly passes
  payment credentials through agents; AP2 executes agent payments. Keep card/CVV/OTP in the
  person's hand. Revisit only the signed-mandate parts later, with the card still human-only.
- **Arbitrary JS/eval tool for agents.** It bypasses every refusal and policy check; tests
  may keep `evaluate`, the browser agent must not.
- **Whole-session video recording by default / public live-view links with input.** Already
  rejected; passwords/cards end up in recordings and take-over links are dangerous.
- **A model inside the control plane.** Agent choice stays with the caller; local models only
  as optional quarantined readers.
- **A second policy or network path.** Every transport (HTTP, render, hand-off, test) must go
  through the same `NetGuard`, policy, withholding, audit and redaction. Do not add a side
  door for "lightweight" engines or plugins.
- **Servo/Ladybird as primary engines now.** Interesting over years, not a v0 dependency for
  parity or daily use.

## 7. Open questions to put to the owner

Status (2026-12-18): all seven remain open. The shipped K4 slice follows the safe direction of
recommendations 1 and 3 only as defaults: search sources are explicit per-person configuration
with no default third-party engine, hits are metadata-only, and the resource cache is memory-only
per session and dropped on close. Optional encrypted retention, account connectors, Web Bot Auth,
content blocking, hub tenancy and the payments split are not built and await the owner.

1. **Default search source.** Recommendation: no default third-party scraper; explicit owner
   configuration (SearXNG or a search API). Browser address-bar search can offer configured
   sources and say when none is configured.
2. **First accounts.** Recommendation: GitHub first (API, ETag, clear auth), then mail/calendar
   via JMAP or provider API, then docs. Confirm which he uses daily.
3. **Cache retention.** Recommendation: memory per session by default; optional encrypted
   per-profile retention (opt-in) so watchers/search work while the agent is away. Confirm.
4. **Honest agent identity.** Should the hub/Mac generate and publish a Web Bot Auth key
   directory per person/agent (opt-in)? It requires hosting `/.well-known/...` and a public
   identity, and registration with bot programs is not guaranteed.
5. **Mac extensions.** Ship content blocking first (from `adblock-rust` rules), then
   `WKWebExtension` support? Confirm acceptable macOS version floor (15.4+ for WebKit browser
   extension APIs).
6. **Hub multi-tenancy.** Is the first paid hub single-tenant per box or shared? That decides
   whether `gVisor`/VM isolation and `OpenBao` move forward now or later.
7. **Payments.** Confirm payments stay in human hand-off for the foreseeable roadmap; any
   signed-mandate work is separate and later.

## 8. Sources

Primary pages fetched on 2026-12-18 unless noted.

- [S1] WebMCP draft Community Group Report, 16 Dec 2026: https://webmachinelearning.github.io/webmcp/
- [S2] Cloudflare, Verified bots (classification, Direct/Intermediary): https://developers.cloudflare.com/bots/concepts/bot/signed-agents/ (canonical: `/bots/concepts/bot/verified-bots/`)
- [S3] Cloudflare, Web Bot Auth (RFC 9421 headers, Ed25519 directory, `web-bot-auth` crate): https://developers.cloudflare.com/bots/reference/bot-verification/web-bot-auth/
- [S4] Agent Payments Protocol (AP2): https://ap2-protocol.org/ and https://github.com/google-agentic-commerce/AP2
- [S5] Agentic Commerce Protocol (ACP): https://www.agenticcommerce.dev/
- [S6] x402: https://www.x402.org/
- [S7] The /llms.txt file, v2.1: https://llmstxt.org/
- [S8] Model Context Protocol specification (2026-07-28, incl. Tasks/Skills/Apps extensions): https://modelcontextprotocol.io/specification/latest
- [S9] Agent2Agent (A2A) Protocol: https://github.com/a2aproject/A2A
- [S10] WebDriver BiDi editor's draft: https://w3c.github.io/webdriver-bidi/
- [S11] Chrome DevTools Protocol: https://chromedevtools.github.io/devtools-protocol/
- [S12] Chrome DevTools for agents (`chrome-devtools-mcp`): https://github.com/ChromeDevTools/chrome-devtools-mcp
- [S13] Lightpanda: https://github.com/lightpanda-io/browser
- [S14] Servo: https://servo.org/
- [S15] Ladybird: https://ladybird.org/
- [S16] WebKit Features in Safari 18.4 (WKWebExtension, temporary extensions, notarized extensions): https://webkit.org/blog/16574/webkit-features-in-safari-18-4/
- [S17] WebKit Features in Safari 16.4 (web extensions background): https://webkit.org/blog/13966/webkit-support-for-web-extensions/
- [S18] Brave `adblock-rust`: https://github.com/brave/adblock-rust
- [S19] `webrtc-rs`: https://github.com/webrtc-rs/webrtc
- [S20] Neko: https://github.com/m1k1o/neko
- [S21] Selkies: https://github.com/selkies-project/selkies
- [S22] Perfetto: https://github.com/google/perfetto
- [S23] odiff: https://github.com/dmtrKovalenko/odiff
- [S24] Automerge: https://github.com/automerge/automerge
- [S25] Tantivy: https://github.com/quickwit-oss/tantivy
- [S26] Hickory DNS: https://github.com/hickory-dns/hickory-dns
- [S27] Stripe Smokescreen: https://github.com/stripe/smokescreen
- [S28] OpenBao: https://openbao.org/
- [S29] gVisor: https://gvisor.dev/docs/
- [S30] Eclipse Biscuit: https://www.biscuitsec.org/
- [S31] Cedar: https://www.cedarpolicy.com/
- [S32] Extism: https://github.com/extism/extism
- [S33] JMAP: https://jmap.io/
- [S34] SearXNG docs: https://docs.searxng.org/
- [S35] Mozilla Readability: https://github.com/mozilla/readability
- [S36] FIDO Passkeys: https://fidoalliance.org/passkeys/
- [S37] Anubis: https://github.com/TecharoHQ/anubis
- [S-otel] OpenTelemetry GenAI semantic conventions (moved to `open-telemetry/semantic-conventions-genai`): https://opentelemetry.io/docs/specs/semconv/gen-ai/
- Crate existence/versions checked via crates.io API on 2026-12-18: `dom_smoothie` 0.20, `feed-rs` 3.1, `lol_html` 3.0, `scraper` 0.29, `ammonia` 4.2, `moka` 0.12, `singleflight` 0.3, `hickory-resolver` 0.26, `web-bot-auth` 0.9, `webrtc` 0.21, `str0m` 0.26, `tantivy` 0.27, `automerge` 0.12, `extism` 1.42, `adblock` 0.13, `quinn` 0.11, `biscuit-auth` 7.0, `cedar-policy` 4.16, `webauthn-rs` 0.6, `passkey` 0.6, `fastembed` 8.0, `usearch` 2.26.
- Repo context: `docs/specs/2026-12-18-request-kernel.md`, `docs/research/agent-browser-ideas.md`, `docs/specs/2026-12-13-two-products.md`, `crates/periscope/src/{fetch,netpolicy,safety}.rs`, `crates/periscope-driver/src/`.

## 9. Suggested next moves

1. Finish T9 measurement (quiet-box ≤15 s target and fresh paired bench); use Perfetto/span
   profiling only if action/test costs remain opaque.
2. K1–K2 landed on `hickory-resolver` for resolve/pin and `feed-rs`/`dom_smoothie`/
   `ammonia` extraction, keeping `NetGuard` and untrusted wrapping; next are K3
   coalescing/revalidation/budgets and K5 render/hand-off continuation.
3. Markdown-first discovery (`llms.txt`, `rel="alternate"`/`Link: text/markdown`) and
   federated `search` (K4, explicit per-person sources) landed; answer the owner questions
   in §7 before adding a default provider, connectors or retention.
4. The WebMCP annotation bridge prototype is in `crates/periscope/src/webmcp.rs` (unit
   tests green; no MCP route yet). After the §7 decisions, wire it to a page-local bridge
   with owner opt-in and add descriptor-flip/output-poisoning checks.
5. The opt-in Web Bot Auth prototype is in `crates/periscope/src/webbotauth.rs` (Ed25519
   per person/agent, exact origins, signed directory; unit tests green; not wired to
   egress). After the owner decides key custody and opt-in scope, connect it to the
   request kernel and emit headers while keeping keys out of resources and logs.
6. Keep the rest (adblock-rust, WKWebExtension, WebRTC, Automerge, OpenBao, gVisor,
   Tantivy, odiff, MCP Tasks) on the ranked backlog tied to the browser table and the hub
   multi-tenancy decision.
