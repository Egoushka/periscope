---
title: "Quickstart"
description: "Run periscope with Docker Compose, open the UI, and connect an MCP client, in about six commands."
order: 2
section: "Get started"
---

This page takes you from nothing to a running control plane and one engine you can see in the UI.

## Requirements

- Docker with the Compose plugin (`docker compose`). The stack is only defined as a compose file ([deploy/compose.yaml](../../deploy/compose.yaml)).
- A Linux host. The images are built for amd64 ([.github/workflows/ci.yml](../../.github/workflows/ci.yml)).
- `git`, to get the compose file.

You do not need Rust or Node to run the published images. To build from source you need the toolchains named in the [Dockerfile](../../Dockerfile): Rust 1.100.1 and Node 24.

> [!NOTE]
> The commands on this page were written from the compose file and the code. They were not run end to end by the author of these docs. If a step fails, see [Troubleshooting](troubleshooting.md).

## Install

Clone the repository to get the compose file:

```bash
git clone https://github.com/Egoushka/periscope.git
cd periscope
```

The compose file pulls `ghcr.io/egoushka/periscope:latest` and `ghcr.io/egoushka/periscope-session:latest`. You can pin another tag with `PERISCOPE_IMAGE` and `PERISCOPE_SESSION_IMAGE`. If the images cannot be pulled, `docker compose` builds them from the repository (`build:` in the same file).

## Create the secrets

periscope needs three secrets. Generate each one and keep it; do not paste them into a shared place.

```bash
export PERISCOPE_OWNER_TOKEN=$(openssl rand -hex 32)
export PERISCOPE_AGENT_TOKEN=$(openssl rand -hex 32)
export PERISCOPE_ENGINE_TOKEN=$(openssl rand -hex 32)
```

- `PERISCOPE_OWNER_TOKEN` is yours: it can open `act` sessions, use profiles and sign in to the UI.
- `PERISCOPE_AGENT_TOKEN` is for an agent: it can open `read` sessions only.
- `PERISCOPE_ACT_TOKEN` (optional) is for an agent that has to type or submit: `act` sessions over MCP, with the person asked before risky steps. Do not give an agent the owner token.
- `PERISCOPE_ENGINE_TOKEN` is shared between the control plane and every engine. Without it the engines refuse to start ([Troubleshooting](troubleshooting.md#an-engine-container-exits-with-periscope_engine_token-is-not-set)).

An unset owner or agent token turns that tier off (fail closed). `PERISCOPE_PROFILE_KEY` is optional here; it is only needed to save logins ([Configuration](configuration.md#profiles-and-people)).

## Reach the control plane

The compose file publishes no ports. For a first run on one machine, add a second compose file that publishes the control plane on the loopback address only:

```yaml title="compose.local.yaml"
services:
  periscope:
    ports:
      - "127.0.0.1:8080:8080"
```

For anything beyond your own machine, put a reverse proxy in front of `periscope:8080` instead and read [Configuration](configuration.md#sign-in-behind-a-proxy).

## Start it

```bash
docker compose -f deploy/compose.yaml -f compose.local.yaml up -d
```

This starts the control plane and four engine containers: `chromium`, `firefox`, `moli` and `lightpanda`. The control plane waits until every engine reports healthy, so the first start can take a while.

## Run it once

Check the control plane answers:

```bash
curl -s http://127.0.0.1:8080/healthz
```

Ask which engines it can reach:

```bash
curl -s -H "Authorization: Bearer $PERISCOPE_OWNER_TOKEN" http://127.0.0.1:8080/api/engines
```

Open a session through the REST API and read the page:

```bash
curl -s -X POST http://127.0.0.1:8080/api/sessions \
  -H "Authorization: Bearer $PERISCOPE_OWNER_TOKEN" \
  -H "Content-Type: application/json" \
  -d '{"engine":"auto","purpose":"quickstart","policy":"read","driver":"agent"}'
```

Then open `http://127.0.0.1:8080/` in a browser and sign in with the owner token. The session appears in the Sessions list.

## Connect an agent

Point an MCP client that supports Streamable HTTP at `http://127.0.0.1:8080/mcp`. Send the agent token as `Authorization: Bearer <token>`. Send an `X-Periscope-Agent` header with a name for the agent; it appears in the audit trail. The tools are listed in [MCP tools](mcp.md).

The first call is `session_open` with a `purpose`. Every other tool takes the session id it returns.

## How you know it worked

- `curl http://127.0.0.1:8080/healthz` prints `ok`.
- `/api/engines` lists the four engines with `"available": true`.
- The `POST /api/sessions` call returns a session object with an `id`, an `engine` and a `state`.
- The UI at `/` shows that session after you sign in.

If one of these fails, find the symptom in [Troubleshooting](troubleshooting.md).

## Stop it

```bash
docker compose -f deploy/compose.yaml -f compose.local.yaml down
```

Add `-v` to also delete the `periscope-data` volume. That volume holds saved profiles and action logs, so `-v` removes them.
