# periscope

A browser that agents and a person share. An agent drives a session over MCP; you watch the same session live in periscope's UI, take over (2FA, captcha, payment), then hand back. Chromium, Firefox and WebKit, named persistent profiles, one isolated session per container (Neko live view + Playwright).

Design: `docs/superpowers/specs/2026-12-08-periscope-design.md`. Wire contract: `docs/contract.md`.

## Run

The control plane starts session containers through the docker API, so it needs a docker socket (a socket proxy in production, see `PERISCOPE_DOCKER_HOST`).

```yaml
services:
  periscope:
    image: ghcr.io/egoushka/periscope:latest
    ports: ["8080:8080"]
    environment:
      PERISCOPE_SESSION_IMAGE: ghcr.io/egoushka/periscope-session:latest
      PERISCOPE_PROFILE_KEY: ${PERISCOPE_PROFILE_KEY}   # base64, 32 bytes: openssl rand -base64 32
      PERISCOPE_OWNER_TOKEN: ${PERISCOPE_OWNER_TOKEN}   # Bearer on /mcp: act + profiles
      PERISCOPE_AGENT_TOKEN: ${PERISCOPE_AGENT_TOKEN}   # Bearer on /mcp: read only, no profiles
      PERISCOPE_PUBLIC_URL: http://localhost:8080
      # PERISCOPE_NOTIFY_URL: POSTed as json on hand-off
      # PERISCOPE_DOCKER_HOST: unix:///var/run/docker.sock (default) or a socket-proxy URL
      # PERISCOPE_SESSION_NETWORK: docker network for sessions (default bridge)
    volumes:
      - periscope-data:/data
      - /var/run/docker.sock:/var/run/docker.sock   # local use; the image runs non-root, so add group_add: [<docker gid>]
volumes:
  periscope-data:
```

Open `http://localhost:8080` for the UI; MCP is `POST/GET /mcp` (Streamable HTTP). A missing token disables that tier. There is no in-app login: put your auth proxy in front.

## Develop

`dotnet test tests/Periscope.Tests` | `ui/`: `npm ci && npm test` | `session/smoke.sh` and `PERISCOPE_E2E=1 PERISCOPE_SESSION_IMAGE=periscope-session:ci dotnet test tests/Periscope.E2E` need docker.

MIT, see `LICENSE`.
