# periscope: a browser that agents and a person share

Status: design, 2026-12-08. Owner: Yehor. Decided by the lead session under his standing rule (decide, log why).

## Intent
Yehor wants agents to open pages, research, click and fill forms for him ("cause it's too much"). He also wants to use the same browser himself: "having all engines and possibility to have all things both for agents and human", with an **independent UI**, because "i don't want to use wheelhouse as main tool anymore" (2026-12-08).

Today this fails. browser-me and playwright are separate sidecars inside the wheelhouse stack, both switched off on the devbox (D-278). Every session shares one signed-in Chromium and its tabs. The only live view is wheelhouse's sign-in page. The engine is Chromium headless only. A session asked to fill program applications ended blocked with no browser at all.

## Goals
1. **One session, two drivers.** An agent drives a browser session over MCP. Yehor watches that same session live in periscope's UI, takes over (2FA, captcha, card), and hands back. The agent then re-reads the page and carries on.
2. **Light first, escalate on need.** Engines are pluggable in three tiers (see "Engine tiers"). Agent sessions start on the lightest engine that can do the job and move up only when needed. v0 covers fetch, moli, Lightpanda, Chromium and Firefox. WebKit is out of v0 (only reachable through Playwright's patched build or WebKitWebDriver). v1 adds Camoufox (anti-detect Firefox) and maybe WebKit through WebKitWebDriver. Reason: the full engines are heavy (Yehor, 2026-12-08: "they all heavy").
3. **Named persistent profiles.** He signs in once by hand, and later sessions open already signed in. Each session gets its own isolated context, so agents never share tabs.
4. **Human-first browsing too.** He can open a session in the UI and simply browse.
5. **Standalone.** Its own service, its own UI and domain, its own MCP endpoint. Wheelhouse, Claude Code sessions or any MCP client consume it. Nothing hosts it.

## Non-goals (v0)
- Captcha-solving services, residential proxies, stealth beyond Camoufox.
- Multi-tenant hosting for other people. It stays MIT so that can come later.
- Driving his Mac's own Safari or Chrome. That may come later as an adapter, e.g. safari-mcp.

## Anti-goals (failure even if it "works")
- Agents typing his passwords or card numbers.
- One shared tab soup.
- Becoming a wheelhouse page.
- A dev-console UI he has to squint at.
- Fixed caps: capacity comes from live free memory, not a number.

## Approaches considered
| | Approach | Verdict |
|---|---|---|
| A | Adopt **auto-browser** (MIT, 927★, Python, noVNC take-over, auth profiles, approvals) and put our UI on top | Rejected as the base. It is a 9-month-old single-author project. noVNC is a weaker live view than WebRTC, and the design is Chromium-centred. Kept as a **reference** for profiles and approvals. |
| B | **Compose:** Neko (Apache-2.0, 22.8k★, WebRTC multi-user live view) as the display. Inside each full-tier session container the vendor browser (Chromium or Firefox) runs headed on Neko's X display with a remote-debugging port. A Rust control plane speaks CDP / WebDriver BiDi to it through its own thin driver, exposes MCP and serves its own UI. | **Chosen.** It uses a mature part for the hard bit (WebRTC streaming). The control plane holds what nobody offers: hand-off, profiles, per-session engines, and the UI. Playwright and .NET were dropped on 2026-12-08 (heavy; the cause of recurring test problems). |
| C | Re-enable browser-me with a per-session opt-in in wheelhouse | Rejected. It keeps him in wheelhouse, keeps the shared tabs, and stays Chromium-only. |

Sources: `~/Projects/context/research/ai-browser-2026-12/report.md` (field scan with miss pass), and the current-setup map in this design's issue (Egoushka/periscope#1).

## Design (B)

### Parts
- **periscope (control plane):** Rust (one cargo workspace), one small static or distroless container, release profile with lto and strip.
  - Crates: `periscope-driver` (CDP and WebDriver BiDi client over tokio-tungstenite; chromiumoxide's CDP types may be used, never its browser download) and `periscope` (axum).
  - Sessions API.
  - Profile store: our own format (cookies through the protocol, plus localStorage and IndexedDB exported through `evaluate`), encrypted at rest with a vetted crate (age or chacha20poly1305), key from SOPS.
  - Engine registry.
  - MCP server over Streamable HTTP with the official `rmcp` crate.
  - Audit log of every agent action.
  - Hand-off state machine.
  - Serves the UI.
  - Starts and stops session containers (bollard) through a **docker socket proxy** that allows only create, start, stop and remove for the image labelled `periscope.session`.
- **Session container:** one per full-tier session. It is built on Neko's base image (Xorg + WebRTC) plus the distro or vendor Chromium and Mozilla Firefox. No Node, no Playwright.
  - At start it launches the chosen browser headed on the Neko display with `--remote-debugging-port` (Chromium: CDP; Firefox: WebDriver BiDi). The control plane connects with `periscope-driver` and opens or reuses a context, importing the chosen profile.
  - Neko's WebRTC stream is what the human sees and controls.
  - Headless fast-read engines (v1) skip Neko.
- **UI:** Angular, light theme, layout in blocks (see the `yehor-ui-preferences` memory).
  - **Sessions:** a grid of live thumbnails showing engine, profile, who drives (agent name or "you") and state.
  - **Session view:** the Neko WebRTC client embedded large, with **Take over** and **Hand back** buttons, and the agent's action log and current goal beside it.
  - **Profiles:** "sign in once" opens a session for him to log in by hand, then saves it.
  - **New session:** pick an engine and a profile, then browse.

### Driver (added 2026-12-08): no Playwright anywhere
`periscope-driver` is our own thin client: CDP for Chromium, moli and Lightpanda; WebDriver BiDi for Firefox and moli. One interface: navigate, evaluate, input (CDP `Input.dispatch*` / BiDi `input.performActions`), screenshot and screencast, cookies get/set, wait for network idle. No Node, no bundled browsers.
- **Snapshot** is engine-agnostic: a small JS walker we inject (CDP `Runtime.evaluate` / BiDi `script.callFunction`) returns roles, accessible names, values and refs stamped as data attributes. `Accessibility.getFullAXTree` is optional enrichment where present.
- **Actions** resolve a ref to an element. Where the engine has no layout (Lightpanda, moli without `--layout`) they fall back to DOM-level actions: focus, set value plus input/change events, `element.click()`, `form.requestSubmit()`.
- **Language:** Rust for the control plane and the driver (2026-12-08, "something more efficient"). The Angular UI stays. The earlier .NET code was dropped, not kept.

### Engine tiers (added 2026-12-08)
Engines are plugins behind one interface (open, navigate, aria snapshot with refs, click/type/select, screenshot, storageState export/import, current URL). The registry knows each engine's tier and measured footprint.
- **Tier 0 `fetch`:** HTTP plus readability extraction, no JS. Reading only (`read` policy).
- **Tier 1 `light` (default for agent sessions):**
  - **moli** (github.com/lexmount/moli, Apache-2.0, Rust kernel, CDP and WebDriver BiDi, reached with `periscope-driver` over CDP; `--layout` gives coordinate input, screenshots and screencast).
  - **Lightpanda** (AGPL-3.0, CDP; the vendor claims 123 MB against 2 GB for Chrome over 100 pages, unverified until check 10). Run as an unmodified separate process, never linked into periscope.
  - No Neko container. The human view of a light session is the CDP screencast in the UI, with input forwarded where the engine supports it.
- **Tier 2 `full` (chromium, firefox in Neko):** used only (a) when the human takes over and the light engine cannot host it, or (b) when the page breaks on the light engine. Break detection: empty or missing-ref snapshot, page JS errors, or element not found after one retry.
- **Escalation** keeps the session id. The control plane exports storageState from the light engine, starts the full engine, imports it, and replays navigation to the current URL. The agent carries on with a fresh snapshot (old refs are invalid and the tool result says so). The audit log records the escalation and its reason.
- **Choice per session:** `engine=auto` (default: light, then escalate) or a pinned engine from the caller. A pinned engine never escalates; it fails with the reason.

### Agent tool surface (MCP)
- `session_open(engine=auto|fetch|moli|lightpanda|chromium|firefox, profile?, purpose)` → returns a session id and its UI link.
- `navigate`, `snapshot` (an accessibility tree with element refs from our own JS walker, see "Driver"), `click(ref)`, `type(ref, text)`, `select(ref, value)`, `fill_form([{ref, value}])`, `screenshot`, `wait_for(text|ref)`, `tabs`, `back`.
- `handoff(reason)`:
  - The session state becomes `needs-you`, he is notified, and the call blocks until he presses Hand back.
  - It returns what changed (new URL and a fresh snapshot).
  - When the hand-off reason is a card or a password, the pages he touched are never read back as text.
- `session_close(save_profile?)`.
- Page text returned to agents is marked untrusted (D-278).

### Safety rules, enforced in code
- `type`/`fill_form` refuse password, card-number, CVC and OTP fields: autocomplete hints, input type, or a name pattern. The refusal tells the agent to call `handoff`.
- Each session carries a policy: `read` (no submit, no form typing) or `act`. Sessions with a profile and `act` need a token that only Yehor's own sessions hold. Reader-tier agents get `read` sessions without profiles.
- Cookies and storageState never leave the control plane through MCP.

### Capacity
- At `session_open`, the control plane reads free memory (cgroup or host) and each engine's measured footprint from earlier sessions. When the new session does not fit, it first closes the longest-idle session that has no live viewer. When that still isn't enough, it refuses and says why.
- There is no fixed session count and no fixed idle timeout.
- Light sessions are admitted on their own, much smaller, measured footprint. Escalation is a capacity decision like any other: it needs the full engine's footprint free (after the same idle-eviction rule), else it refuses with the reason and the light session stays.

### Deploy and wiring (homelab)
- The image `ghcr.io/egoushka/periscope` is built on a `v*` tag, the same way as feed-eater. The session image `ghcr.io/egoushka/periscope-session` is built alongside it.
- Stack `stacks/periscope` in Egoushka/homelab, with domain `periscope.lab.hrabovskyi.online` behind the lab's existing auth.
- WebRTC needs a UDP port range or a TURN server. The builder checks what the box allows and picks the option that needs no new public port where possible, e.g. Neko over TCP mux.
- A Gatus check on `/healthz`.
- A hand-off notification through the lab's existing notifier.
- `context/wired/features.d/periscope.toml`, registered in `context/ai-setup/inventory.toml` as an MCP server for the devbox, with the D-278 tier noted.
- A new decision D-xxx: periscope replaces browser-me and playwright as the agent browser.

## Acceptance checks (machine-run; each can fail)
1. **Engines.** An e2e test opens a session on each of chromium, firefox, moli and lightpanda. It fills and submits a local test form through MCP tools, and the test server asserts the submitted values.
2. **Hand-off.**
   - The test calls `handoff`. A scripted "human" types into the page through the UI's take-over input path (not MCP) and presses Hand back.
   - `handoff` returns, and the next `snapshot` shows the human's change.
3. **Profiles.** The test signs in to a local test app, saves the profile, opens a fresh session with it and asserts that it is signed in.
4. **Refusal.** `type` into a password field returns a refusal that names `handoff`.
5. **Isolation.** Two concurrent sessions on one profile do not see each other's tabs.
6. **Live.** `https://periscope.lab.hrabovskyi.online/healthz` returns 200, the Gatus endpoint is green, and `ws wired periscope` passes.
8. **Light engines.** The local test form is filled and submitted through MCP on moli and on Lightpanda; the test server asserts the values.
9. **Escalation.** A local page that needs a feature the light engine lacks (the test page requires one that neither moli nor Lightpanda implements) triggers escalation to chromium. Cookies set before the escalation are still present after it, and the session id is unchanged. A session pinned to a light engine does not escalate and returns the reason.
11. **No Playwright.** CI greps package manifests, lockfiles, Dockerfiles and source for `playwright` (case-insensitive, outside docs/) and fails when found.
12. **Idle RSS.** CI prints the idle RSS of the periscope process, and the final image size is reported in the release PR. No threshold.
10. **Footprint.** The e2e output records peak RSS per engine (container memory, from the docker stats of each run). No threshold: the numbers feed the registry's footprints.
7. **First real use.** A devbox agent session opens periscope through MCP and applies to one open-source program from `context/research/free-opportunities-2026-12/round2.md`, stopping at any physical step through `handoff`.

## Left to the builder
- The exact Neko base image tag, and how the headed browser lands on its display.
- The WebRTC transport on the box.
- The test-app shape.
- The Angular project layout.
- The UI is designed under the `ui-design` gate (Fable/Opus), with before/after screenshots.

## Phases
- **v0:** checks 1–6 and 8–12.
- **v0.1:** check 7, plus switching agents over (D-xxx, inventory, retire browser-me in a later PR).
- **v1:** Camoufox and session recording/replay.
