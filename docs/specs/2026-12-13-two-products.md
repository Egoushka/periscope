# Periscope: two products

Date: 2026-12-13. Decision record: `docs/decisions/2026-12-13-two-products-one-core.md`. This spec replaces nothing in `docs/contract.md`; where it changes a rule there, the slice that ships the change edits the contract.

The owner was not asked anything for this spec. Every line marked **his** is his own words with a source; everything else is a design call by the building session and is open to his correction.

## 1. What he said

| His words | Source |
|---|---|
| "we need to have 2 products. first is thing for testing, basically replacement of playwright or whatever it named" | session message, 2026-12-13 ~22:38Z |
| "and then browser itself with all ideas i described prev" | same |
| "how i see it is that it's on my mac or at least mirroring on mac or smth like that. or i just can connect to a hub and do all things via internet while box is loaded with tasks" | same |
| "i wanna it to be nice. I liked Zen, that is my current browser" | same |
| "it should be App on mac, design should be done by opus" | same |
| "I would love to use it as my main browser" | live test, `scratch/periscope-test-1213/results.md:75`, 2026-12-13 |
| a streamed browser not being a main browser: "it does not have any reason to not be" | session message, 2026-12-13 |
| "one way for ai to interact with browsers effectively"; "Periscope as the one browser - yes" | `scratch/incident-1213/owner-messages.txt`, 12:17 and 12:39 |
| "having all engines and possibility to have all things both for agents and human"; "they all heavy" | design spec 2026-12-08, lines 6 and 12 |
| "also it should be secured as fuck"; "it should protect proactively from all kinds of attacks just by preventing them" | memory `feedback-periscope-security-first`, 2026-12-08 |
| "passwords, cards and things i did not mentioned"; "passwords rotations"; "email masking by automation"; "google acc connected and overall some hub with apps"; "extensions (i guess)" | owner-shield spec 2026-12-08, line 3 |
| "some acts that i can construct, record or such and then replay, so flow can be just executed, not clicked by agent" | same |
| "it's not only for me, it's for other people too, so it should be accessible and managable"; "i mean we would be getting money from it" | memory `periscope-multi-user`, 2026-12-08 |
| thin CDP/BiDi drivers instead of Playwright (stored fact, not a quote) | Hindsight, bank `personal`, 2026-12-08 |
| "it's all too small and not readable for me a bit / I should have possibility to increase zoom and other accessibility features"; "it's too dense" | taste ledger lines 65 and 67, 2026-12-08 (about a Mac app) |

The full list with 20 sourced ideas is `scratch/periscope-two-products/owner-ideas.md`. Nothing he said earlier mentions Zen or a Mac app; both are new on 2026-12-13. Which theme he wants (the 2026-12-08 design says light; he praised a calm dark view elsewhere) is not known, so the design ships both and follows the system setting.

## 2. Where things stand

- v0 is a hub: a control plane, four browser engines and a no-script fetch tier, an Angular UI with a live view made of JPEG frames, and an MCP endpoint with 13 tools.
- On 2026-12-13 only the fetch tier worked (issues 24, 25, 26). Step 0 of this work fixes those first, and with them the class: `auto` no longer settles for a weaker tier in silence, and the engine list no longer says "available" for an engine that refuses.
- As a daily browser v0 has none of: tabs, address bar, history, bookmarks, downloads, uploads, copy and paste, passwords, ad blocking, sound (`results.md` section 4.3).
- His repos hold seven `@playwright/test` suites (`scratch/periscope-two-products/playwright-suites.md`): wheelhouse `packages/ui` (207 files, 703 cases), wheelhouse `packages/atlas` (25, 105), orchestrator `web/console` (7, 65), nytka `labeler` (1, 19), two one-case measuring tools and one archived one-case suite. personal-website and kiwi use Playwright as a library from scripts, with no runner.

## 3. Product 1: Periscope Test

### 3.1 What it is

A test runner and a library that drive a real browser, as Playwright does, on periscope's own driver. One Rust binary, `periscope-test`. It starts the browsers itself, so a CI job needs the binary and a browser and no server.

### 3.2 Approaches

1. **A TypeScript package with the `@playwright/test` surface, backed by the Rust runner (chosen).** His 895 cases are TypeScript. A spec keeps its text; the import resolves to `@periscope/test`. The test body runs in Node; every browser action is one message to the Rust runner, which does the locating, waiting, tracing and parallel scheduling. Cost: the surface has to be built call by call. The order is not a guess: it is the call frequency measured across his suites.
2. Rust library only, suites ported by hand. Dropped: 895 cases rewritten before the first measurement, and his web UIs are TypeScript.
3. Speak Playwright's private server protocol to the stock client. Dropped: it changes with every Playwright version.

Rust-native tests are still first class: the TypeScript package is a thin client of the same library a Rust test links directly.

### 3.3 Parts

| Part | What it does |
|---|---|
| `periscope-engines` (crate) | Finds, starts, supervises and stops a browser on this machine (Chromium, Firefox, Lightpanda, moli). Lifted from `periscope-engined`, which keeps the container and proxy parts. |
| `periscope-test` (crate, lib) | `Browser`, `Context`, `Page`, `Locator`, `expect`. Locators by role, text, label, placeholder, test id and CSS. Every action waits for its target to be attached, visible, stable and enabled; every assertion retries until it holds or the test's own time runs out. |
| `periscope-test` (binary) | Finds spec files, starts workers, hands out tests, retries, reports (list, JSON, JUnit), writes traces. Reads `playwright.config.*` for the fields his suites use (`testDir`, `projects`, `use`, `webServer`, `workers`, `retries`, `timeout`, `expect`). |
| `ts/` (`@periscope/test`) | `test`, `expect`, fixtures (`page`, `context`, `browser`, `request`), hooks, `test.describe/skip/only/step`. A Node worker per runner worker, talking to the runner over a pipe. |
| Network control | `page.route` (fulfil, abort, continue with changes), `waitForResponse`, request recording. Done at the protocol level (CDP Fetch domain, BiDi network intercepts). |
| Trace | Per test: each action with its time, target, result, a before and after screenshot, console and network. One file per failed test by default; a viewer page in the existing Angular UI. |
| Screenshots | Page and element; `toHaveScreenshot` with a stored baseline and a pixel comparison. |

Waiting has no built-in numbers. The time a test may take comes from the suite's config, as in Playwright. The worker count comes from the config, or when absent from the cores and memory free on the machine when the run starts.

### 3.4 What it will not do in the first version

Video recording, component testing, the codegen recorder, WebKit as a test engine. The recorder comes back as the browser's "flows" (section 4.9), which is where he asked for it.

### 3.5 Acceptance (each is a command that can fail)

| ID | Check |
|---|---|
| T1 | `periscope-test run` in orchestrator `web/console` runs all 65 cases with the spec files unchanged and exits 0. First proof. |
| T2 | The same for nytka `labeler` (both projects, desktop and phone), wheelhouse `packages/atlas`, wheelhouse `packages/ui`. A case that cannot run is listed by name with the missing call; the list is empty at done. |
| T3 | `periscope-test bench --against playwright <suite>` runs the suite on both tools, alternating, on the same box, the same number of times each, and writes `docs/measurements/<date>-<suite>.md`: wall time (median and spread), peak memory, and for each tool the cases that both passed and failed across identical runs (its flake rate). The file states the box load during each run. No pass mark is set in advance: the numbers are the result, and a case that flakes only on periscope is a bug with an issue. |
| T4 | A trace exists for a deliberately failing test and holds the failing action, both screenshots and the network log (`periscope-test trace check <file>`). |
| T5 | A route test: a fulfilled response is what the page shows; an aborted request fails in the page; `waitForResponse` returns the real body. |
| T6 | Two workers never share a context: a test that writes a cookie and a test that asserts it is absent pass together under every worker count from one to the box's core count. |
| T7 | The periscope CI job runs the repo's own UI tests on Periscope Test (it tests itself). |
| T8 | The scripts in personal-website (`scripts/smoke.mjs`) and kiwi (`test/voice-browser.test.ts`) run on the library binding (`@periscope/test`'s `chromium.launch()`), each exits 0. |

## 4. Product 2: Periscope Browser

### 4.1 What it is

A Mac app he uses as his main browser. Agents drive the same tabs he sees; he watches, takes over, hands back. A tab can run in three places, and the app looks the same for all three:

| Where the tab runs | His words for it | What the app shows |
|---|---|---|
| On the Mac | "it's on my mac" | the page itself, drawn by the Mac's own engine |
| On a box, watched from the Mac | "mirroring on mac" | a live picture of a session an agent is working in, with take-over |
| On a hub over the internet | "connect to a hub and do all things via internet while box is loaded with tasks" | the hub's tabs, his and the agents', as live pictures he can drive |

A tab is a session and a session has a home. The home is shown on the tab, and a tab can be moved (section 4.6).

### 4.2 The shell: decision

**Swift and AppKit for the window, with the Rust core inside the app.**

- The Rust core is the control plane that already exists (`crates/periscope`), built as a library and started inside the app, listening on a Unix socket in the app's own directory and nowhere else. So MCP, policy, audit, redaction and hand-off on the Mac are the same code as on the hub, and an agent on the Mac connects to the same 13 tools.
- Swift owns what only the platform gives: the window and its sidebar, the page views, menus and shortcuts, the pasteboard, the keychain, downloads, passkeys, picture in picture, the share sheet.
- New crate `periscope-core` holds what both the app and the hub need above the driver: tabs and their order, history, bookmarks, profiles and their sync. Swift calls it through a generated binding (UniFFI).

Considered:

1. Tauri or another web-view shell with the chrome written in Angular. Dropped: on a Mac it sits on the same system web view anyway, and what the owner liked in Zen (a sidebar that slides, a rounded page frame, native gestures, text that scales with the system) is window work, where a web shell is a layer in the way. The Angular UI stays as the hub's web face.
2. An embedded Chromium (CEF). Dropped: about 200 MB per copy, its security updates become ours to ship every few weeks, and battery use is worse than the system engine.
3. A Firefox fork, as Zen is. Dropped: see the decision record.
4. The unconventional one: no local engine at all, every tab streamed from the Mac's own headless Chromium. Dropped: no hardware video, no system text input, and a picture of a page is not a page.

### 4.3 The engine on the Mac: decision

**The system engine, WebKit (`WKWebView`), one view per tab.** Apple patches it, it is already on the machine, and it brings passkeys, protected video, content blockers and web extensions (macOS 15.4 and later) without a line of ours.

How an agent drives it: `WKWebView` has no CDP. The app implements the existing `PageDriver` seam over the view: the page walker (`js/walker.js`) is installed as a user script in an isolated world and gives the same snapshot and refs; clicks and keys are native events sent to the view; navigation, waiting and screenshots are view calls. The control plane sees one more engine, `webkit`, hosted by the app.

The cost, stated: a site that works only in Chromium will not work in a Mac tab. The answer is the thing no other browser has: "open this tab on the hub's Chromium", one command, and the tab becomes a streamed one (section 4.6).

### 4.4 Tabs on a hub

Today's live view is JPEG frames over a WebSocket. That is enough for the first slice (see it, click, type) and not for a main browser. The hub path is rebuilt in this order, each step measured before the next is chosen:

1. Input and frames as they are, shown in the Mac app. Measure frames per second and the delay from a key press to the changed frame.
2. A video stream with sound: the engine's screencast encoded as H.264 with the tab's audio, sent over WebRTC. On a box with no graphics card the encoder is software, so the stream adapts its size and rate to the processor it gets while the box is loaded, by measuring, with no fixed setting.
3. Text input done as text, not as key codes: the Mac's input methods compose locally and the result is inserted on the hub, so Ukrainian and dead keys work.

The app reaches a hub over HTTPS with the person's sign-in (the hub's existing Pocket ID sign-in; a device is paired once and holds its own key in the keychain). The hub is never opened to the internet without sign-in; how the hub is exposed beyond the tailnet is a homelab change with its own security review and is not assumed here.

### 4.5 What a main browser needs, each with its check

Every check is run by a machine: an XCUITest on the Mac started through `bin/mac`, or a Periscope Test case, against local pages served by the test.

| Need | Mac tab | Hub tab | Check |
|---|---|---|---|
| Tabs | sidebar of tabs, pinned tabs, workspaces, split view, reopen closed | the same list; a session per tab; popups open as tabs instead of being closed | B-tabs: open, switch, pin, close, reopen, drag to reorder; a `window.open` becomes a tab; the order survives a restart |
| Address bar and history | one field: address, search, history, open tabs, commands; back, forward, reload | the same, sent as `navigate`, `back`, a new `forward` and `reload` | B-nav: typed address loads; typed words search; history lists the visit and finds it by title; back and forward |
| Bookmarks | folders, import from Zen (Firefox format) | the same store, synced | B-marks: add, move, delete, import a Firefox export, survive a restart |
| Downloads | native download to the Downloads folder, list, open, reveal | the file lands in the hub's quarantine, is scanned for type and size, and the app fetches it; nothing an agent started is opened on the Mac without the person's click | B-down: a served file arrives byte-identical on the Mac from both kinds of tab; an agent-started download waits for the person |
| Uploads | native file picker | the picked file is sent to the hub for that one field and deleted after the page takes it | B-up: a form upload from both kinds of tab reaches the test server intact |
| Clipboard | native | paste sends the Mac's text as inserted text; copy reads the page's selection on the person's own key press. Each hub session gets its own clipboard, so the engine's shared one is never used. Agents get no clipboard tool. | B-clip: copy in one hub tab does not appear in another session; paste from the Mac arrives; an agent call cannot read either |
| Passwords and passkeys | a vault in the Rust core, the key in the Mac keychain; fill on his click; passkeys through the system | the vault fills the field through the hub without the value entering an agent's view (the existing rule: secret fields are never shown) | B-pass: save, fill, update; a snapshot taken by an agent after a fill shows no value; a passkey sign-in on a test relying party (Mac tab) |
| Ad and tracker blocking | filter lists compiled to WebKit content rules | the same lists enforced in the engine's exit proxy | B-ads: on a test page with listed and unlisted hosts, listed ones are never requested, on both kinds of tab; a per-site switch turns it off |
| Media | native: sound, full screen, picture in picture, media keys | step 2 of 4.4 | B-media: a test video with a tone plays; the app's audio tap hears the tone; picture in picture opens (Mac tab) |
| Shortcuts | the set he knows from Zen, all remappable | the same; the app handles them, the page gets the rest | B-keys: every listed shortcut does its action, from a table that is also the settings page |
| Logins that last | a persistent store per profile | named profiles, encrypted, as today | B-login: sign in on a test site, quit, start, still signed in; the same on a hub profile after the engine restarts |
| Text size and reach | page zoom per site, app text follows the system size, full keyboard use, VoiceOver labels | the same | B-a11y: the app's accessibility audit (XCUITest `performAccessibilityAudit`) passes; zoom persists per site |

### 4.6 Moving a tab, a profile, a login

- **Profile.** A named set of cookies and site storage, encrypted with a key that never leaves the person's devices and the hub's key store. The Mac and the hub each hold a copy; the newer write per site wins, and a conflict is shown, never merged in silence.
- **Send a tab to the hub** ("keep going while I close the lid"; "this site needs Chromium"): the app sends the address, scroll position and that site's cookies and storage to a new hub session on the same profile.
- **Pull a tab to the Mac** (an agent finished, he wants the page itself): the reverse.
- What does not move, said in the app when it matters: a passkey (it belongs to the device), a login bound to the device or the network address by the site. The move reports "this site signed you out" as a result and never retries in a loop.
- An agent can ask for a move; a move of a profile's logins to a hub the person has not paired is refused.

### 4.7 Agents in the browser

- An agent sees a tab only when the person shared it, or opened it for the agent. His own tabs are private by default. This is stricter than v0, where every session was the agent's.
- The existing rules hold on the Mac as on the hub: page text is untrusted, secret fields are never read, writes need the `act` policy, the person's input is recorded before it is sent, addresses shown to an agent are redacted.
- Hand-off is a native moment: the tab that needs him pulses in the sidebar and a system notification opens it. Teal means only "the person is in control", as in the web UI.
- Card and one-time code are typed by him (memory `periscope-payments-handoff`).

### 4.8 Security calls made here (stricter option taken each time)

- The in-app control plane listens on a Unix socket readable by his user only; no TCP port on the Mac.
- An agent's token on the Mac is per agent and per profile, shown once, revocable in settings.
- Extensions are off until section 4.10 lands with its own review; an extension is the largest hole a browser has.
- Downloads started by an agent are held for the person.
- Every part of this section that changes who can read or write a page gets an independent review in `docs/audits/` before it lands, as the repo's rules require.

### 4.9 Later parts, kept from his earlier list

Flows (record and replay), email masking, password rotation, the accounts hub, extensions, other people and a paid plan are his earlier asks. They are built after the two products stand, from the existing briefs. Which brief each maps to, and which are replaced by this spec, is listed in section 6.

### 4.10 Acceptance for the product as a whole

| ID | Check |
|---|---|
| B1 | The Mac app starts, signs in to the hub, lists its sessions, shows a live one, and a click and a typed word in the app change the page (asserted from the hub side). First proof. |
| B2 | A Mac tab loads a local test page; an agent connected to the app's MCP socket takes a snapshot, clicks a ref, and the page changes; the person's take-over stops the agent's next write. |
| B3 | Every row of the table in 4.5 passes. |
| B4 | A tab moved Mac to hub and back keeps a signed-in test session and its scroll position. |
| B5 | A day counter the app keeps locally (which browser handled each link he opened, counted on the Mac, never sent anywhere) so "main browser" is a reading and not a claim. |
| B6 | Design: every screen in `docs/design/mac/` passes the `ui-design` gate against his taste ledger and the Zen references before its slice starts. |

## 5. Order of building

Smallest proof first, one slice one landing.

| Slice | Proves |
|---|---|
| 0 | What exists works: issues 24, 25, 26; the seven live tasks re-run with engine rows |
| T-a | `periscope-engines` lifted out; `periscope-test` library drives a local Chromium: goto, locator, click, fill, expect visible and text |
| T-b | The TypeScript package and runner run orchestrator `web/console` (T1), then the bench (T3) |
| B-a | Mac app skeleton: window, sidebar, hub sign-in, one live hub session with input (B1) |
| B-b | Mac tab on WebKit behind the `PageDriver` seam, control plane in the app (B2) |
| T-c... | Remaining Playwright surface by measured call frequency; routes, traces, screenshots (T2, T4 to T8) |
| B-c... | The rows of 4.5 in the order of the table; then the video path (4.4 step 2); then moves (4.6) |

## 6. The earlier issue list

From `scratch/batches/merged/periscope-issues.md`, in its order:

| Brief | Fate |
|---|---|
| 14 security gaps | kept, next after the first proofs |
| 4 attack prevention | kept |
| 15 hand-off answer, challenge, diagnostics | kept; the diagnostics part is half done by slice 0 (honest engine health) |
| 13 UI design judge | kept for the web UI; the Mac app uses the same gate (B6) |
| 5 flows | kept, built on Periscope Test's trace format: a recorded flow is a trace that can be replayed |
| 10 owner shield extras | kept |
| 7 accounts hub | kept |
| 9 passwords | **replaced** by 4.5 (passwords and passkeys); its rotation part stays as a later slice |
| 6 email masking | kept |
| 8 extensions | **replaced** for the Mac by WebKit's web-extension support (4.3, 4.8); the hub-engine part is kept |
| 11 people | kept |
| 12 paid product | kept; this spec adds that there are now two things to price |

## 7. What only the owner can supply, when its slice arrives

- An Apple Developer membership, for a signed and notarised app other people can install and for the passkey entitlement. Until then the app is built and signed locally for his own Mac, and the passkey check in B-pass is marked as waiting on it. This is paid spend, so it is not started without his word.
- Which hubs beyond his own tailnet the app may reach.
