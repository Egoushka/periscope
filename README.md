<picture>
  <source media="(prefers-color-scheme: dark)" srcset=".github/readme/banner-dark.svg">
  <img alt="periscope: A browser that an AI agent drives over MCP while you watch the same session live, take over for a login or a captcha, and hand back." src=".github/readme/banner-light.svg" width="100%">
</picture>

<p>
  <a href="https://github.com/Egoushka/periscope/actions/workflows/ci.yml"><img alt="CI" src="https://github.com/Egoushka/periscope/actions/workflows/ci.yml/badge.svg"></a>
  <a href="LICENSE"><img alt="Licence: MIT" src="https://img.shields.io/badge/licence-MIT-5f5a51"></a>
</p>

A browser that an AI agent drives over MCP while you watch the same session live, take over for a login or a captcha, and hand back.

<!-- readme:status:start -->
**Active**. I work on it this month.
<!-- readme:status:end -->

<picture>
  <source media="(prefers-color-scheme: dark)" srcset=".github/readme/demo-dark.svg">
  <img alt="Terminal recording: an agent reads a page over MCP; a private address is refused (real run, docs/demo.txt)" src=".github/readme/demo-light.svg">
</picture>

<sub>One real run, quoted from <a href="docs/demo.txt">docs/demo.txt</a>: an MCP client opens a session on the `fetch` tier, reads a public page, and is refused a loopback address.</sub>

## Why

An agent that browses through a real website is hard to see and hard to trust. The person running it cannot watch what the agent does, cannot step in when a page asks for a captcha, a sign-in, or a card number, and cannot be sure the agent will not type secrets into the wrong place. periscope gives the agent and the person the same browser session: the agent drives it through tools, the person can watch it and take control for the steps that must stay human. It is for developers and operators who run agents that need a real browser and need a human hand-off path.

## Who uses it

| Person | Job | How |
| --- | --- | --- |
| Developer building an agent | Let an agent read or act on web pages while keeping a person in the loop | Point the agent at `/mcp` and call `session_open`, then `navigate` and other tools ([MCP tools](docs/guide/mcp.md)) |
| Operator running an agent | Watch a live session and handle a login, captcha, or payment when the agent asks | Open the web UI, take over the session, do the step, hand back ([Take over and hand back](docs/guide/handoff.md)) |
| Team self-hosting browser automation | Run a browser the agent can use without giving it passwords or access to private network addresses | Start the control plane and engines with Docker Compose; keep secrets in environment variables ([Quickstart](docs/guide/quickstart.md)) |

## Quickstart

You need Rust, `git`, `curl`, and `openssl`. This builds the control plane from source and runs it with the `fetch` tier only (it reads pages as text, without running scripts, so no browser engine and no Docker are needed).

```sh
git clone --depth 1 https://github.com/Egoushka/periscope && cd periscope
cargo build -p periscope
```

Start it on the loopback address (127.0.0.1, your own machine only), with an owner token and an agent token generated for this run:

```sh
export PERISCOPE_DATA_DIR=$PWD/data PERISCOPE_LISTEN=127.0.0.1:8080 \
  PERISCOPE_OWNER_TOKEN=$(openssl rand -hex 32) PERISCOPE_AGENT_TOKEN=$(openssl rand -hex 32)
mkdir -p "$PERISCOPE_DATA_DIR"
target/debug/periscope > periscope.log 2>&1 &
until curl -sf http://127.0.0.1:8080/healthz; do sleep 1; done
```

Act as an MCP client with the agent token. `mcp` posts one JSON-RPC message to `/mcp`; `tool` calls one tool and prints its text:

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

Open a session and read a page:

```sh
tool session_open '{"purpose":"read a page","engine":"fetch"}' | tee session.txt
SESSION=$(sed -n 's/^session: //p' session.txt)
tool navigate "{\"session\":\"$SESSION\",\"url\":\"https://example.com\"}" | tee page.txt
grep -q 'Example Domain' page.txt
```

A real run of these calls is recorded in [docs/demo.txt](docs/demo.txt) (including a refused request to a non-public address). The same call to `http://127.0.0.1:8080/healthz` through a session answers `navigation refused: a non-public address is not reachable`.

To run real browsers and the live view, use Docker Compose (`chromium`, `firefox`, `moli`, `lightpanda`); see [Quickstart](docs/guide/quickstart.md).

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
  enforced on every connection on Chromium and moli and refused elsewhere; addresses that are not public are refused
  ([Safety rules](docs/guide/safety.md)).

## Measured

| Claim | Source | Date | Reproduced |
| --- | --- | --- | --- |
| MCP tool list and session contract are defined in code and docs (15 tools listed in `docs/contract.md`: session_open, navigate, snapshot, click, type, select, fill_form, screenshot, wait_for, tabs, back, handoff, session_close, request, search) | [docs/contract.md](docs/contract.md) "MCP" and "Request kernel"/"Federated search" sections; [crates/periscope/src/mcp.rs](crates/periscope/src/mcp.rs) | 2026-12-19 (read from source) | Source inspected; not executed as a live MCP call in this run |
| Control-plane and driver fast tests are defined as `cargo test -p periscope -p periscope-driver` and UI tests as `npm test` in `ui/` | [CLAUDE.md](CLAUDE.md) "Building and testing"; [.github/workflows/ci.yml](.github/workflows/ci.yml) `unit` job | 2026-12-19 (read from source) | Not run in this environment (no shell tool in this session); CI workflow defines the same commands |
| A real fetch-tier MCP session can open a page and refuses a non-public address | [docs/demo.txt](docs/demo.txt) (recorded run) | 2026-12-19 (file inspected) | Recorded output present in repo; not re-run in this session |

What is not measured yet:
- End-to-end agent task success rate on real websites (how often an agent completes a task without human help). A measurement would run a fixed set of tasks against public test sites, record success/failure per task, and publish the script and log.
- Time and memory overhead of a session per engine under load. A measurement would start N sessions per engine, record RSS and response times, and publish the command and raw output.
- How often hand-off is needed on real sites. A measurement would log `handoff` reasons across a defined task set and report counts by reason.

## What it does not do

- It does not give an agent your passwords or card numbers. Password, card, and one-time-code fields are refused for the agent; the agent calls `handoff` instead.
- It does not publish a port or handle TLS (the encryption used by HTTPS). Put a reverse proxy in front of the control plane.
- It does not block private networks for UDP (a network protocol used by some real-time browser features). Compose cannot filter UDP by destination; use host firewall rules.
- The `fetch` tier runs no scripts. `allow`/`deny` host lists are enforced on `chromium` and `moli`; `firefox`, `lightpanda` and `fetch` refuse a session that has them.
- It is not a hosted service. You run it yourself.
- Firefox has no request filter, so only the check at navigation time applies to it; page-initiated requests are not filtered the same way as on Chromium-family engines ([Safety rules](docs/guide/safety.md)).

## How it works

periscope is a Rust workspace. `crates/periscope` is the control plane: it owns sessions, saved profiles, limits, the web UI API (REST and WebSocket), and the MCP endpoint at `/mcp`. `crates/periscope-driver` drives browser engines over CDP (Chrome DevTools Protocol) and WebDriver BiDi. `crates/periscope-engined` runs inside each engine container and exposes the engine's debugging port and health stats. `crates/periscope-e2e` holds end-to-end tests against real engines. `ui/` is the Angular web UI.

Five engines are supported: `fetch` (text only, built in), `moli`, `lightpanda`, `chromium`, and `firefox`. With `engine: auto`, periscope picks the lightest available engine that fits the job.

## Status

Preview, version 0.1.4 (workspace version in [Cargo.toml](Cargo.toml), 2026-12-25). The control plane and driver have automated tests in CI; real-engine end-to-end tests run in CI against the four browser engines. See [docs/guide/index.md](docs/guide/index.md) for current scope notes.

## Help and feedback

- Docs: [Guide](docs/guide/index.md), [MCP tools](docs/guide/mcp.md), [Configuration](docs/guide/configuration.md), [Safety rules](docs/guide/safety.md), [Troubleshooting](docs/guide/troubleshooting.md)
- Contract (rules an agent and a person can rely on): [docs/contract.md](docs/contract.md)
- Measured claims: [docs/claims.md](docs/claims.md)
- Problems and missing features: [open an issue](https://github.com/Egoushka/periscope/issues/new/choose). Include the engine, image tag or commit, what you did, and the output with tokens removed.
- Questions and ideas: [Discussions](https://github.com/Egoushka/periscope/discussions)
- Security problems: [report privately](https://github.com/Egoushka/periscope/security/advisories/new)

## Licence

MIT. See [LICENSE](LICENSE). The binaries contain the Public Suffix List, which is MPL-2.0; see [THIRD-PARTY-NOTICES](THIRD-PARTY-NOTICES). The browser engines keep their own licences (Lightpanda is AGPL-3.0 and runs unmodified as a separate process); see [session/README.md](session/README.md).
