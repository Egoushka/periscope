# Build contract (v0): shared by the three slices

Rust workspace (2026-12-08: no .NET, no Playwright, see spec). Layout: `Cargo.toml` (workspace) | `crates/periscope-driver` (CDP + WebDriver BiDi client, JS snapshot walker; public API in `docs/driver-api.md`) | `crates/periscope` (axum control plane, rmcp MCP, bollard) | `crates/periscope-e2e` (needs Docker; spec checks 1-5, 8-10, uses periscope-driver and an rmcp client) | `session/` (session image) | `ui/` (Angular) | `Dockerfile` (control plane + built UI) | `.github/workflows/ci.yml`.

## Session container (image `ghcr.io/egoushka/periscope-session`)
- ONE image, `ENGINE` env picks the engine: `chromium|firefox` (full tier: Neko + the browser headed on Neko's display, Neko client on 8080) or `moli|lightpanda` (light tier: only the engine process, no Xorg/Neko; entrypoint override). Env also: `NEKO_MEMBER_MULTIUSER_USER_PASSWORD`, `NEKO_MEMBER_MULTIUSER_ADMIN_PASSWORD`.
- Debug endpoint always on container port 9222, reachable on the session network (0.0.0.0): CDP for chromium|moli|lightpanda (`ws://<c>:9222/devtools/...`, discover via `GET /json/version`), WebDriver BiDi for firefox (`ws://<c>:9222/session`). `xdotool` is installed in the full tier (the e2e "human" types through the X display, same input path as Neko).
- Label `periscope.session=true`. Control plane puts containers on docker network `PERISCOPE_SESSION_NETWORK` (default: bridge), adds `host.docker.internal:host-gateway`.

## Control plane config (env)
`PERISCOPE_DOCKER_HOST` (default unix:///var/run/docker.sock; a socket-proxy URL in prod) | `PERISCOPE_SESSION_IMAGE` | `PERISCOPE_DATA_DIR` (/data) | `PERISCOPE_PROFILE_KEY` (base64, 32 bytes; AES-GCM) | `PERISCOPE_OWNER_TOKEN` (act+profile sessions, Yehor's sessions only) | `PERISCOPE_AGENT_TOKEN` (reader tier: read sessions, no profile) | `PERISCOPE_NOTIFY_URL` (POST json on hand-off) | `PERISCOPE_PUBLIC_URL`. Idle RSS of the periscope process is exposed at `GET /api/stats` `{rssMb}` (check 12). Tokens are Bearer on `/mcp`; missing config = that tier is refused (fail closed). Agent name from header `X-Periscope-Agent`.

## REST (UI + tests; no auth in-app, lab auth sits in front)
- `GET /healthz` -> 200 `ok`
- `GET /api/engines` `[{name, tier:"fetch"|"light"|"full", protocol, footprintMb}]`, `GET /api/sessions`, `GET /api/sessions/{id}`
- `POST /api/sessions` `{engine:"auto"|<engine>, profile?, purpose, policy:"read"|"act", driver:"agent"|"human"}` -> Session
- `DELETE /api/sessions/{id}?saveProfile=<name>`
- `POST /api/sessions/{id}/takeover` ; `POST /api/sessions/{id}/handback` (releases a pending `handoff` call)
- `GET /api/sessions/{id}/actions` (audit entries `{at, actor, tool, summary, outcome}`) ; `GET /api/sessions/{id}/screenshot` (png)
- `GET /api/profiles` `[{name, createdAt}]` ; `POST /api/profiles/{name}/save-from/{sessionId}` ; `DELETE /api/profiles/{name}`
- Light sessions (no Neko): `GET /api/sessions/{id}/screencast` (WebSocket, binary jpeg frames) and `WS /api/sessions/{id}/input` (JSON `{type:"click"|"move"|"key"|"text"|"scroll", x?, y?, key?, text?, dy?}` forwarded where the engine supports it). Escalation to a full engine keeps the session id; the UI follows `viewer` changes.
- `/neko/{id}/...` reverse proxy (HTTP+WebSocket) to that session's port 8080. The UI iframes `/neko/{id}/?usr=user&pwd=<viewerPassword>` (Session.viewerUrl is already that path).
- Session: `{id, engine, profile, policy, purpose, state:"starting"|"agent"|"human"|"needs-you"|"closed", driver, url, viewer:"neko"|"screencast"|"none", viewerUrl, escalatedFrom?, handoffReason, createdAt, lastActivityAt, containerMemoryMb}`.

## MCP: `POST/GET /mcp` Streamable HTTP, tools exactly as in the spec ("Agent tool surface"). Tool results carry page text wrapped in `<untrusted-page-content>` markers.
