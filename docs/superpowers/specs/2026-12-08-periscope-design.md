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
| B | **Compose:** one long-lived headless engine process per engine as fixed compose services (chromium-headless-shell, Firefox headless, moli, Lightpanda), one isolated browser context per session. A Rust control plane speaks CDP / WebDriver BiDi through its own thin driver, exposes MCP, and serves its own UI. The live view is a CDP screencast plus input over one WebSocket. | **Chosen.** Light on memory (no container, Xorg or WebRTC per session), no docker socket, no UDP/TURN. The control plane holds what nobody offers: hand-off, profiles, per-session contexts and the UI. Neko (WebRTC) was the first choice and stays an opt-in `full` mode for later. Playwright and .NET were dropped on 2026-12-08 (heavy; the cause of recurring test problems). |
| C | Re-enable browser-me with a per-session opt-in in wheelhouse | Rejected. It keeps him in wheelhouse, keeps the shared tabs, and stays Chromium-only. |

Sources: `~/Projects/context/research/ai-browser-2026-12/report.md` (field scan with miss pass), and the current-setup map in this design's issue (Egoushka/periscope#1).

## Design (B)

### Parts
- **periscope (control plane):** Rust (one cargo workspace), one small static or distroless container, release profile with lto and strip. Crates: `periscope-driver` (CDP and WebDriver BiDi over tokio-tungstenite), `periscope` (axum), `periscope-engined` (tiny supervisor inside each engine container).
  - Sessions API; one session = one isolated browser context on one engine process.
  - Engine registry: engines are fixed compose services configured by env (`PERISCOPE_ENGINE_<NAME>=http://host:9222`). No container per session, so no bollard and **no docker socket or socket proxy anywhere**.
  - Profile store (see "Profiles").
  - MCP server over Streamable HTTP with the official `rmcp` crate.
  - Audit log of every agent action. Hand-off state machine. Serves the UI.
  - **Tier 0 `fetch` engine lives in the control plane itself:** reqwest plus HTML-to-text, no browser.
- **Engine service** (image `ghcr.io/egoushka/periscope-session`, one compose service per engine, `ENGINE` env picks it): `periscope-engined` runs the engine process (**chromium-headless-shell**, not full Chrome; Firefox headless only where BiDi is needed; moli; Lightpanda), forwards 0.0.0.0:9222 to it, and serves `/stats` (the engine process's RSS and memory limit). No Xorg, no Neko, no WebRTC.
- **Live view:** the control plane sends CDP `Page.startScreencast` frames (Firefox: BiDi `browsingContext.captureScreenshot` polling) and takes `Input.dispatch*` / BiDi `input.performActions` back, all over **one WebSocket per session** through the lab's Traefik. No UDP port or TURN server. Neko is an opt-in future `full` mode (Firefox headed, or when he browses himself); it is not built in v0.
- **UI:** Angular (zoneless, standalone components, signals, Vitest; no Karma, no Playwright), light theme, layout in blocks (see the `yehor-ui-preferences` memory).
  - **Sessions:** a grid of live thumbnails showing engine, profile, who drives (agent name or "you") and state.
  - **Session view:** the screencast canvas large, with **Take over** and **Hand back** buttons, and the agent's action log and current goal beside it.
  - **Profiles:** "sign in once" opens a session for him to log in by hand, then saves it.
  - **New session:** pick an engine (default `auto`) and a profile, then browse.
  - UI e2e drives the UI through `periscope-driver` itself.

### Driver (no Playwright anywhere)
`periscope-driver` is our own thin client: CDP for Chromium, moli and Lightpanda; WebDriver BiDi for Firefox (and moli). One interface: navigate, evaluate, input (CDP `Input.dispatch*` / BiDi `input.performActions`), screenshot and screencast, cookies get/set, wait for network idle, create and dispose an isolated context (`Target.createBrowserContext` / `browser.createUserContext`). No Node, no bundled browsers.
- **Snapshot** is engine-agnostic: a small JS walker we inject (CDP `Runtime.evaluate` / BiDi `script.callFunction`) returns roles, accessible names, values and refs stamped as data attributes. `Accessibility.getFullAXTree` is optional enrichment where present.
- **Token cost for agents:** `snapshot` returns compact refs. After an action, the result carries a **diff against the last snapshot** by default; `snapshot(full=true)` returns everything. Screenshots only on request, downscaled.
- **Actions** resolve a ref to an element. Where the engine has no layout (Lightpanda, moli without `--layout`) they fall back to DOM-level actions: focus, set value plus input/change events, `element.click()`, `form.requestSubmit()`.
- **Language:** Rust for the control plane and the driver (2026-12-08, "something more efficient"). The Angular UI stays. The earlier .NET code was dropped, not kept.

### Engine tiers
- **Tier 0 `fetch`:** in the control plane, HTTP plus readability extraction, no JS. Reading only (`read` policy).
- **Tier 1 `light` (default for agent sessions):**
  - **moli** (github.com/lexmount/moli, Apache-2.0, Rust, CDP and WebDriver BiDi; `--layout` gives coordinate input and screenshots).
  - **Lightpanda** (AGPL-3.0, CDP; the vendor claims 123 MB against 2 GB for Chrome over 100 pages, unverified until check 13). An unmodified separate process, never linked into periscope.
- **Tier 2 `full` (chromium-headless-shell, Firefox headless):** used only (a) when the human takes over and the light engine cannot host it, or (b) when the page breaks on the light engine. Break detection: empty or missing-ref snapshot, page JS errors, or element not found after one retry.
- **Escalation** keeps the session id: export the state from the light context, create a context on the full engine, import it, replay navigation to the current URL. The agent carries on with a fresh snapshot (old refs are invalid and the tool result says so). The audit log records it.
- **Choice per session:** `engine=auto` (default: light, then escalate) or a pinned engine. A pinned engine never escalates; it fails with the reason.
- WebKit is out of v0 (v1 maybe, through WebKitWebDriver). Camoufox is v1.

### Profiles
Our own state format: cookies through the protocol (`Storage.getCookies` / BiDi `storage.getCookies`), localStorage and IndexedDB exported through `evaluate`. Encrypted at rest with `age` (key from SOPS). Not Playwright `storageState`, and not a shared user-data-dir, because two sessions on one profile (check 5) each get their own context seeded from the saved state.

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
- Capacity means closing contexts. At `session_open`, the control plane reads live free memory (host `MemAvailable`, or the engine container's limit from `/stats`) and each engine's measured per-context cost (RSS growth when a context was added, recorded from earlier sessions). When the new context does not fit, it first closes the longest-idle session that has no live viewer. When that still isn't enough, it refuses and says why.
- There is no fixed session count and no fixed idle timeout.
- Escalation is a capacity decision like any other; when it is refused the light session stays and the agent is told why.

### Deploy and wiring (homelab)
- Images `ghcr.io/egoushka/periscope` (control plane + UI) and `ghcr.io/egoushka/periscope-session` (the engines image, run once per engine) are built on a `v*` tag, the same way as feed-eater.
- Stack `stacks/periscope` in Egoushka/homelab: the control plane plus one service per engine, domain `periscope.lab.hrabovskyi.online` behind the lab's existing auth. The compose has **no docker.sock, no Neko, no published UDP port**.
- A Gatus check on `/healthz`.
- A hand-off notification through the lab's existing notifier.
- `context/wired/features.d/periscope.toml`, registered in `context/ai-setup/inventory.toml` as an MCP server for the devbox, with the D-278 tier noted.
- A new decision D-xxx: periscope replaces browser-me and playwright as the agent browser.

## Acceptance checks (machine-run; each can fail)
1. **Engines.** An e2e test opens a session on each of chromium, firefox, moli and lightpanda. It fills and submits a local test form through MCP tools, and the test server asserts the submitted values.
2. **Hand-off.**
   - The test calls `handoff`. A scripted "human" types into the page through the UI's take-over input path (the session's input WebSocket, not MCP) and presses Hand back.
   - `handoff` returns, and the next `snapshot` shows the human's change.
3. **Profiles.** The test signs in to a local test app, saves the profile, opens a fresh session with it and asserts that it is signed in.
4. **Refusal.** `type` into a password field returns a refusal that names `handoff`.
5. **Isolation.** Two concurrent sessions on one profile do not see each other's tabs.
6. **Live.** `https://periscope.lab.hrabovskyi.online/healthz` returns 200, the Gatus endpoint is green, and `ws wired periscope` passes.
7. **First real use.** A devbox agent session opens periscope through MCP and applies to one open-source program from `context/research/free-opportunities-2026-12/round2.md`, stopping at any physical step through `handoff`.
8. **Light engines.** Covered by check 1 on moli and Lightpanda; in addition the form is filled through the DOM-level fallback where the engine has no layout.
9. **Escalation.** A local page that needs a feature the light engine lacks triggers escalation to chromium. Cookies set before the escalation are still present after it, and the session id is unchanged. A session pinned to a light engine does not escalate and returns the reason.
10. **Token cost.** CI prints the snapshot size (bytes and an estimated token count) of the test form page, and the size of the diff after one action.
11. **No Playwright.** CI greps package manifests, lockfiles, Dockerfiles and source for `playwright` (case-insensitive, outside docs/) and fails when found.
12. **Control-plane idle RSS.** CI prints the idle RSS of the periscope process (`/api/stats`); image sizes go in the release PR body.
13. **Engine footprint.** CI prints idle RSS per engine process and the RSS added per context. No threshold: the numbers feed the registry.
14. **Lean compose.** A grep test fails when the v0 compose or the Dockerfiles contain `docker.sock`, `neko` or `playwright`.
15. **UI size.** CI prints the UI's initial bundle size.

## Left to the builder
- The exact base images for the engine service, and where chromium-headless-shell comes from (distro package or vendor build).
- The test-app shape.
- The Angular project layout.
- The UI is designed under the `ui-design` gate (Fable/Opus), with before/after screenshots.

## Phases
- **v0:** checks 1–6 and 8–15.
- **v0.1:** check 7, plus switching agents over (D-xxx, inventory, retire browser-me in a later PR).
- **v1:** Camoufox, opt-in Neko `full` mode (Firefox headed), WebKitWebDriver maybe, and session recording/replay.
