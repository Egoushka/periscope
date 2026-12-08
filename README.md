# periscope

A browser that agents and a person share. An agent drives a session over MCP; you watch the same session live in periscope's UI, take over (2FA, captcha, payment), then hand back.

It is a Rust workspace: a control plane (`crates/periscope`) that owns sessions, profiles and capacity, a CDP and BiDi client (`crates/periscope-driver`), and a supervisor (`crates/periscope-engined`) that runs inside each engine container. The UI is Angular (`ui/`). Design and contracts: `docs/contract.md`, `docs/driver-api.md`.

Docs: <https://hrabovskyi.online/projects/periscope/docs/>

## Quick start

```sh
PERISCOPE_PROFILE_KEY=... PERISCOPE_OWNER_TOKEN=... PERISCOPE_AGENT_TOKEN=... \
  docker compose -f deploy/compose.yaml up -d
```

This starts the control plane (`periscope`, port 8080 inside the compose network) and one service per engine: `chromium`, `firefox`, `moli`, `lightpanda`. Ports are not published; put a reverse proxy in front of `periscope:8080`. An unset token disables that tier (fail closed).

Engines are described in `session/README.md`.

First run: once the stack is up, open the control plane's `/healthz` through your reverse proxy; it answers when the control plane is ready. There is no `doctor` command (this repo is a Docker stack). When you report a problem, give the image tag, your Docker version, your OS and the engine that failed.

## Configuration

Control plane environment variables:

| Variable | Meaning |
| --- | --- |
| `PERISCOPE_ENGINE_CHROMIUM`, `PERISCOPE_ENGINE_FIREFOX`, `PERISCOPE_ENGINE_MOLI`, `PERISCOPE_ENGINE_LIGHTPANDA` | Base URL of the engine's port 9222. Unset means the engine is not available. |
| `PERISCOPE_ENGINE_STATS_<NAME>` | URL of the engine's port 9223 (stats). Default derived from the engine URL. |
| `PERISCOPE_DATA_DIR` | Data directory (`/data` in the image). |
| `PERISCOPE_PROFILE_KEY` | age identity for profiles. Secret. |
| `PERISCOPE_OWNER_TOKEN` | Bearer token for the owner's sessions (act, and profiles). Secret. |
| `PERISCOPE_AGENT_TOKEN` | Bearer token for the reader tier (read sessions, no profile). Secret. |
| `PERISCOPE_NOTIFY_URL` | URL that receives a JSON POST on hand-off. |
| `PERISCOPE_PUBLIC_URL` | Public URL of the control plane. |
| `PERISCOPE_LISTEN` | Listen address. Default `0.0.0.0:8080`. |
| `PERISCOPE_WWWROOT` | Directory of the built UI. Default `./wwwroot`. |

Tokens are sent as `Authorization: Bearer` on `/mcp`. The agent name is taken from the `X-Periscope-Agent` header.

## Licence

MIT. See `LICENSE`. Engines keep their own licences; see `session/README.md`.
