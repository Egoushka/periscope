<picture>
  <source media="(prefers-color-scheme: dark)" srcset=".github/readme/banner-dark.svg">
  <img alt="periscope: A browser that an AI agent drives over MCP while you watch the same session live, take over for a login or a captcha, and hand back." src=".github/readme/banner-light.svg" width="100%">
</picture>

<p>
  <a href="https://github.com/Egoushka/periscope/actions/workflows/ci.yml"><img alt="CI" src="https://github.com/Egoushka/periscope/actions/workflows/ci.yml/badge.svg"></a>
  <a href="LICENSE"><img alt="Licence: MIT" src="https://img.shields.io/badge/licence-MIT-5f5a51"></a>
</p>

A browser that an AI agent drives over MCP while you watch the same session live, take over for a login or a captcha, and hand back.

An agent that browses is a black box, and some steps are not the agent's to do: a captcha, a login, a card number.
periscope runs the browser for the agent, shows you the same session in a web UI, and lets the agent ask you to take
over. Password, card and one-time-code fields are refused for the agent, and pages you used during a take-over can stay
hidden from it afterwards.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset=".github/readme/demo-dark.svg">
  <img alt="Terminal recording: an agent reads a page over MCP; a private address is refused (real run, docs/demo.txt)" src=".github/readme/demo-light.svg">
</picture>

<sub>One real run, quoted from <a href="docs/demo.txt">docs/demo.txt</a>: an MCP client opens a session on the `fetch` tier, reads a public page, and is refused a loopback address.</sub>

## Quickstart

You need Rust, `git`, `curl` and `openssl`; nothing else. This builds the control plane from source and runs it on its
own, with the `fetch` tier only: it reads pages as text, without running scripts, so no browser and no Docker are
involved. The block below is run in a clean container by the `readme` check on every change.

```sh
git clone --depth 1 https://github.com/Egoushka/periscope && cd periscope
cargo build -p periscope
```

Start it on the loopback address, with an owner token and an agent token generated for this run:

```sh
export PERISCOPE_DATA_DIR=$PWD/data PERISCOPE_LISTEN=127.0.0.1:8080 \
  PERISCOPE_OWNER_TOKEN=$(openssl rand -hex 32) PERISCOPE_AGENT_TOKEN=$(openssl rand -hex 32)
mkdir -p "$PERISCOPE_DATA_DIR"
target/debug/periscope > periscope.log 2>&1 &
until curl -sf http://127.0.0.1:8080/healthz; do sleep 1; done
```

Act as an MCP client with the agent token. `mcp` posts one JSON-RPC message to `/mcp`; `tool` calls one tool and
prints its text. Then open the MCP session:

```sh
mcp() {
  curl -s -D headers.txt http://127.0.0.1:8080/mcp \
    -H "Authorization: Bearer $PERISCOPE_AGENT_TOKEN" -H 'X-Periscope-Agent: quickstart' \
    -H 'Content-Type: application/json' -H 'Accept: application/json, text/event-stream' \
    ${SID:+-H "Mcp-Session-Id: $SID"} -d "$1" | sed -n 's/^data: \(.\)/\1/p'
}
tool() {
  mcp '{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"'"$1"'","arguments":'"$2"'}}' |
    sed -n -e 's/.*"text":"\(.*\)"},{"type":"text".*/\1/p;t' -e 's/.*"text":"\(.*\)"}\].*/\1/p' | sed 's/\\n/\n/g'
}
mcp '{"jsonrpc":"2.0","id":0,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"quickstart","version":"0"}}}'
SID=$(sed -n 's/^mcp-session-id: *//ip' headers.txt | tr -d '\r')
mcp '{"jsonrpc":"2.0","method":"notifications/initialized"}'
```

Open a session on the `fetch` engine and read a page:

```sh
tool session_open '{"purpose":"read a page","engine":"fetch"}' | tee session.txt
SESSION=$(sed -n 's/^session: //p' session.txt)
tool navigate "{\"session\":\"$SESSION\",\"url\":\"https://example.com\"}" | tee page.txt
grep -q 'Example Domain' page.txt
```

The page needs network access to example.com. The same call to `http://127.0.0.1:8080/healthz` answers `navigation
refused: a non-public address is not reachable`.

### With real browsers and the live view

This part needs Docker, so the `readme` check does not run it. The compose file starts the control plane and four
engines (`chromium`, `firefox`, `moli`, `lightpanda`), each in its own container on its own network, and publishes no
port: put a reverse proxy in front of `periscope:8080`, or publish it on the loopback address as the
[quickstart guide](docs/guide/quickstart.md) shows. The web UI is part of the control plane image.

```text
export PERISCOPE_OWNER_TOKEN=$(openssl rand -hex 32)
export PERISCOPE_AGENT_TOKEN=$(openssl rand -hex 32)
export PERISCOPE_ENGINE_TOKEN=$(openssl rand -hex 32)
docker compose -f deploy/compose.yaml up -d
```

`PERISCOPE_ENGINE_TOKEN` is shared with the engines, which refuse to start without it. An unset owner or agent token
turns that tier off. CI's end-to-end job starts the same four engines from `deploy/compose.yaml` and
`deploy/compose.e2e.yaml` and runs the tests against them.

## What it does

- **One session for an agent and a person.** The agent drives it over MCP at `/mcp` (Streamable HTTP, bearer tokens);
  you watch and take over in the web UI. The tools are in [MCP tools](docs/guide/mcp.md).
- **Hand-off.** The agent calls `handoff` with a reason and waits. You do the step in the live view and hand back. It
  can pass `done_when` (a URL pattern or a text) so control returns on its own ([Take over and hand back](docs/guide/handoff.md)).
- **Five engines.** `fetch` reads pages as text; `moli`, `lightpanda`, `chromium` and `firefox` run a page.
  With `engine: auto` it picks the lightest one that works. The engines run in separate containers behind the
  supervisor `periscope-engined`; engine details are in [session/README.md](session/README.md).
- **Saved profiles.** The owner can save a session's cookies and storage, encrypted with an age key
  (`PERISCOPE_PROFILE_KEY`), and start later sessions from it.
- **Limits on what an agent can reach.** `read` sessions cannot type or submit; `allow` and `deny` host lists are
  enforced on every request on the browser engines; addresses that are not public are refused
  ([Safety rules](docs/guide/safety.md)).

## What it does not do

- It does not give an agent your passwords or card numbers: those fields are refused for it, and it calls `handoff` instead.
- It does not publish a port or terminate TLS. You put a reverse proxy in front of the control plane.
- It does not block private networks for UDP; compose cannot filter UDP by destination, so that needs host firewall rules.
- The `fetch` tier runs no scripts, and `allow` and `deny` host lists need a browser engine, not `fetch`.
- It is not a hosted service. You run it yourself.

## How it works

A Rust workspace. `crates/periscope` is the control plane: sessions, profiles, capacity, REST and WebSocket for the UI,
and MCP. `crates/periscope-driver` is the client for CDP (Chrome DevTools Protocol) and WebDriver BiDi.
`crates/periscope-engined` runs inside each engine container. `crates/periscope-e2e` holds the end-to-end tests, and
`ui/` is the Angular UI. The rules an agent and a person can rely on are in [docs/contract.md](docs/contract.md); the
driver is described in [docs/driver-api.md](docs/driver-api.md).

## Configuration

The control plane is configured through environment variables only. The ones above are `PERISCOPE_OWNER_TOKEN` (your
sessions and profiles, and sign-in to the UI), `PERISCOPE_AGENT_TOKEN` (read sessions, no profiles),
`PERISCOPE_PROFILE_KEY`, `PERISCOPE_DATA_DIR`, `PERISCOPE_LISTEN` and the `PERISCOPE_ENGINE_<NAME>` URLs. Every variable,
with its default, is in [Configuration](docs/guide/configuration.md); more guides are in [docs/guide](docs/guide/index.md).

## Help and feedback

- Something broke or is missing: [open an issue](https://github.com/Egoushka/periscope/issues/new/choose). Say which
  engine, the image tag or commit, what you did and the output with tokens removed
  ([Troubleshooting](docs/guide/troubleshooting.md) first).
- A question or an idea: [Discussions](https://github.com/Egoushka/periscope/discussions).
- A security problem: [report it privately](https://github.com/Egoushka/periscope/security/advisories/new).

## Licence

MIT, see [LICENSE](LICENSE). The engines keep their own licences (Lightpanda is AGPL-3.0 and runs unmodified as a
separate process); see [session/README.md](session/README.md).
