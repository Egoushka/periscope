# Build contract (v0): shared by the three slices

Layout: `src/Periscope` (control plane, .NET 10) | `tests/Periscope.Tests` (unit) | `tests/Periscope.E2E` (needs Docker; spec checks 1-5) | `session/` (session image) | `ui/` (Angular) | `Dockerfile` (control plane + built UI) | `.github/workflows/ci.yml` | `Periscope.slnx`.

## Session container (image `ghcr.io/egoushka/periscope-session`)
- Base: Neko base image. Env in: `ENGINE` (chromium|firefox|webkit), `NEKO_MEMBER_MULTIUSER_USER_PASSWORD`, `NEKO_MEMBER_MULTIUSER_ADMIN_PASSWORD`, standard Neko settings.
- Neko web client + API on port 8080. Playwright `launchServer({browserName: ENGINE, headless:false, port:3000, wsPath:"pw"})` on Neko's display; ws endpoint `ws://<container>:3000/pw`. `xdotool` is installed (the e2e "human" types through the X display, same input path as Neko).
- Label `periscope.session=true`. Control plane puts containers on docker network `PERISCOPE_SESSION_NETWORK` (default: bridge), adds `host.docker.internal:host-gateway`.

## Control plane config (env)
`PERISCOPE_DOCKER_HOST` (default unix:///var/run/docker.sock; a socket-proxy URL in prod) | `PERISCOPE_SESSION_IMAGE` | `PERISCOPE_DATA_DIR` (/data) | `PERISCOPE_PROFILE_KEY` (base64, 32 bytes; AES-GCM) | `PERISCOPE_OWNER_TOKEN` (act+profile sessions, Yehor's sessions only) | `PERISCOPE_AGENT_TOKEN` (reader tier: read sessions, no profile) | `PERISCOPE_NOTIFY_URL` (POST json on hand-off) | `PERISCOPE_PUBLIC_URL`. Tokens are Bearer on `/mcp`; missing config = that tier is refused (fail closed). Agent name from header `X-Periscope-Agent`.

## REST (UI + tests; no auth in-app, lab auth sits in front)
- `GET /healthz` -> 200 `ok`
- `GET /api/engines`, `GET /api/sessions`, `GET /api/sessions/{id}`
- `POST /api/sessions` `{engine, profile?, purpose, policy:"read"|"act", driver:"agent"|"human"}` -> Session
- `DELETE /api/sessions/{id}?saveProfile=<name>`
- `POST /api/sessions/{id}/takeover` ; `POST /api/sessions/{id}/handback` (releases a pending `handoff` call)
- `GET /api/sessions/{id}/actions` (audit entries `{at, actor, tool, summary, outcome}`) ; `GET /api/sessions/{id}/screenshot` (png)
- `GET /api/profiles` `[{name, createdAt}]` ; `POST /api/profiles/{name}/save-from/{sessionId}` ; `DELETE /api/profiles/{name}`
- `/neko/{id}/...` reverse proxy (HTTP+WebSocket) to that session's port 8080. The UI iframes `/neko/{id}/?usr=user&pwd=<viewerPassword>` (Session.viewerUrl is already that path).
- Session: `{id, engine, profile, policy, purpose, state:"starting"|"agent"|"human"|"needs-you"|"closed", driver, url, viewerUrl, handoffReason, createdAt, lastActivityAt, containerMemoryMb}`.

## MCP: `POST/GET /mcp` Streamable HTTP, tools exactly as in the spec ("Agent tool surface"). Tool results carry page text wrapped in `<untrusted-page-content>` markers.
