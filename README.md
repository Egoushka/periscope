<picture>
  <source media="(max-width: 600px)" srcset=".github/readme/welcome-phone.svg">
  <img alt="periscope: a browser with two steering wheels. An AI agent drives, you sit beside it. Passwords, cards and one-time codes are never the agent's to type." src=".github/readme/welcome.svg" width="100%">
</picture>

<p>
  <a href="https://github.com/Egoushka/periscope/actions/workflows/ci.yml"><img alt="CI" src="https://github.com/Egoushka/periscope/actions/workflows/ci.yml/badge.svg"></a>
  <a href="LICENSE"><img alt="Licence: MIT" src="https://img.shields.io/badge/licence-MIT-5f5a51"></a>
</p>

Give your agent a browser you can step into: it stops at passwords and payments, you take over in the same session, and it carries on.

## What you can hand an agent

- **A signed-in page, without your password.** The agent is refused the password field and calls `handoff`. You open the same session in your browser, type, and hand back. The agent goes on with the signed-in session and does not get the pages you used. Try it with [examples/handoff](examples/handoff/demo.py).
- **Risky work, with a yes or no from you.** On a payment, bank, password-manager or account-security page, and for an upload, a download or a script, the step waits for your answer in the web UI. No answer in a minute is a no. One call stops all your agents at once. The known addresses are a list, so a site it does not name is not caught ([rules](docs/contract.md#asking-the-person-approvals)).
- **Your Playwright specs, without Playwright.** `periscope-test` is a Rust runner that takes specs as they are, imports included. On one suite of 121 cases on a 24-core machine, the median run took 98 s against 158 s, with 1.0 GiB of peak memory against 3.7 GiB ([how it was measured](docs/measurements/2026-12-18-console.md)). `periscope-test bench --against playwright` measures yours.
- **One page on four screens in one call.** `screenshot_devices` returns phone, tablet, laptop and desktop pictures of the page the agent is on, with that session's cookies. Ask your agent to check a layout it just changed. Chromium only ([contract](docs/contract.md#device-pictures-screenshot_devices-tool)).
- **Cheap reading, a real browser only when needed.** The `fetch` tier reads a page as text with no browser engine. The `request` tool returns text, links, a feed or one JSON field. With `engine: auto`, periscope picks the lightest engine that fits ([MCP tools](docs/guide/mcp.md)).
- **A fence around what it reaches.** A `read` session cannot type or submit. Private network addresses are refused, `allow` and `deny` host lists limit a session, page text comes back marked as untrusted, and each call lands in an audit trail ([safety rules](docs/guide/safety.md)).

## Sign in for your agent

This starts a small shop on your machine, a headless browser with a throwaway profile, and periscope. The script plays the agent over MCP. You play the person. You need Rust, Node 24 or later, Python 3 and a Chromium or Chrome; it was run on Linux.

```sh
git clone --depth 1 https://github.com/Egoushka/periscope && cd periscope
cargo build -p periscope
(cd ui && npm ci && npm run build)
CHROMIUM_BIN=/path/to/chrome python3 examples/handoff/demo.py
```

The agent opens the sign-in page, tries the password field and is stopped:

```text
> navigate /login
  url: http://127.0.0.1:40551/login
  <untrusted-page-content>
  - heading "Sign in" [ref=e1] [level=1]
  ...
        - textbox "Password" [ref=e8] [type=password] [field=password] [required] [value-hidden]
  ...
  </untrusted-page-content>

> type the password
  Refused: the page marks its value as hidden. Call handoff(reason) so the person enters it themselves; the page is not read back afterwards.
```

The script then prints a link and a one-run owner token. Sign in to the web UI, open the session that needs you, type any email and password into the page, press Sign in, then Hand back to the agent:

```text
> handoff (returns when you hand back)
  The person handed the session back. Page content is withheld because the reason was sensitive.
  url: http://127.0.0.1:40551

> navigate /orders
  url: http://127.0.0.1:40551/orders
  <untrusted-page-content>
  - heading "Your orders" [ref=e1] [level=1]
  - list [ref=e2]
    - listitem "Order 1041: two notebooks, shipped" [ref=e3]
    - listitem "Order 1042: one desk lamp, packing" [ref=e4]
  </untrusted-page-content>
```

The orders page only opens for a signed-in visitor. The agent reads it, and never saw what you typed.

## Run your specs

[examples/specs](examples/specs/signup.spec.ts) holds two ordinary Playwright specs. You need Rust, Node 22.18 or later and a Chromium or Chrome. No `npm install`: in a checkout the runner uses its own package.

```sh
cargo build -p periscope-test
CHROMIUM_BIN=/path/to/chrome target/debug/periscope-test run --config examples/specs/playwright.config.ts
```

```text
✓  1/2 ./signup.spec.ts: joining greets the person (631ms)
✓  2/2 ./signup.spec.ts: the form starts empty (117ms)

2 passed (830ms)
```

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

A real run of these calls is recorded in [docs/demo.txt](docs/demo.txt) (including a refused request to a non-public address). Ask the same session for `https://127.0.0.1/` and it answers `navigation refused: a non-public address is not reachable`.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset=".github/readme/demo-dark.svg">
  <img alt="Terminal recording: an agent reads a page over MCP; a private address is refused (real run, docs/demo.txt)" src=".github/readme/demo-light.svg">
</picture>

<sub>One real run, quoted from <a href="docs/demo.txt">docs/demo.txt</a>: an MCP client opens a session on the `fetch` tier, reads a public page, and is refused a loopback address.</sub>

## Connect your agent

With the quickstart running, point any MCP client that speaks Streamable HTTP at `/mcp` with the agent token. In Claude Code:

```sh
claude mcp add --transport http periscope http://127.0.0.1:8080/mcp --header "Authorization: Bearer $PERISCOPE_AGENT_TOKEN"
```

To run the four browser engines as containers, use Docker Compose; see the [Compose quickstart](docs/guide/quickstart.md) and [deploy/compose.yaml](deploy/compose.yaml). The published images are release 0.1.4. Asking you before a risky step, `run_code`, the stop call and the act token (an agent token that may type) came after it, so build from source for those.

## What it does

- **One session for an agent and a person.** The agent drives it over MCP at `/mcp` (bearer tokens). You watch and take over in the web UI.
- **Hand-off.** `handoff` carries a reason and waits. With `done_when` (a URL pattern or a text) control returns on its own ([take over and hand back](docs/guide/handoff.md)).
- **Five engines.** `fetch` reads pages as text; `moli`, `lightpanda`, `chromium` and `firefox` run them. The engines run in separate containers behind the supervisor `periscope-engined` ([session/README.md](session/README.md)).
- **Saved profiles.** The owner can save a session's cookies and storage, encrypted with an age key (`PERISCOPE_PROFILE_KEY`), and start later sessions from it.
- **Scripts.** `run_code` runs several steps as one small [Rhai](https://rhai.rs/book/) script that you read before it runs.

## How it works

periscope is a Rust workspace. `crates/periscope` is the control plane: sessions, profiles, limits, the web UI API and the MCP endpoint. `crates/periscope-driver` drives engines over CDP (Chrome DevTools Protocol) and WebDriver BiDi, and the test runner in `crates/periscope-test` is built on the same driver. `ui/` is the Angular web UI. It is a preview, version 0.1.4.

## What it does not do

- It does not give an agent your passwords or card numbers. Password, card and one-time-code fields are refused; the agent hands off instead.
- It opens pages over HTTPS only, unless you set `PERISCOPE_ALLOW_HTTP=1`.
- It does not publish a port or handle TLS. Put a reverse proxy in front of the control plane.
- It does not block private networks for UDP (used by some real-time browser features). Use host firewall rules.
- `allow` and `deny` host lists work on `chromium` and `moli`; the other engines refuse a session that has them. Firefox has no request filter, so only the address check at navigation applies.
- `periscope-test` drives Chromium only, supports [a subset of Playwright's calls](docs/test/library.md), and is not on npm yet. A single click is slower than Playwright's ([66.9 ms against 47.0 ms median](docs/measurements/2026-12-24-runner-speed.md)).
- It is not a hosted service. You run it yourself.

## Where it is going

| | State | Source |
|---|---|---|
| Agent and person sharing one live browser session | Works today | [examples/handoff](examples/handoff/demo.py) |
| Playwright specs on a Rust runner | Works today from source | [docs/test/library.md](docs/test/library.md) |
| `npm install -D @periscope/test` brings the runner | Planned | [the npm package](docs/test/library.md#the-npm-package) |
| A Mac app you use as your main browser, with agents beside you | In progress | [spec](docs/specs/2026-12-13-two-products.md), [mac/](mac) |
| Tests on Firefox | Planned | [VISION.md](VISION.md) |
| Passkey sign-in and several people on one hub | Planned | [#179](https://github.com/Egoushka/periscope/issues/179), [#177](https://github.com/Egoushka/periscope/issues/177) |
| Agent tokens limited to chosen sites | Planned | [#186](https://github.com/Egoushka/periscope/issues/186) |
| DNS and UDP leaks closed or recorded for each engine | Planned | [#202](https://github.com/Egoushka/periscope/issues/202) |
| Encrypted backup of saved profiles | Planned | [#174](https://github.com/Egoushka/periscope/issues/174) |
| Recorded flows you can replay | Idea | [VISION.md](VISION.md) |
| Signed bot identity (Web Bot Auth) and tools a site offers agents (WebMCP) | Idea, internal prototypes | [VISION.md](VISION.md#whats-next) |

## Help and feedback

- Docs: [Guide](docs/guide/index.md), [MCP tools](docs/guide/mcp.md), [Configuration](docs/guide/configuration.md), [Safety rules](docs/guide/safety.md), [Troubleshooting](docs/guide/troubleshooting.md)
- Contract (rules an agent and a person can rely on): [docs/contract.md](docs/contract.md)
- Measured claims: [docs/claims.md](docs/claims.md)
- Playwright-style runner: [library](docs/test/library.md), [moving scripts over](docs/test/adoption.md)
- Problems and missing features: [open an issue](https://github.com/Egoushka/periscope/issues/new/choose). Include the engine, image tag or commit, what you did, and the output with tokens removed.
- Questions and ideas: [Discussions](https://github.com/Egoushka/periscope/discussions)
- Security problems: [report privately](https://github.com/Egoushka/periscope/security/advisories/new)

## Licence

MIT. See [LICENSE](LICENSE). The binaries contain the Public Suffix List, which is MPL-2.0; see [THIRD-PARTY-NOTICES](THIRD-PARTY-NOTICES). The browser engines keep their own licences (Lightpanda is AGPL-3.0 and runs unmodified as a separate process); see [session/README.md](session/README.md).
