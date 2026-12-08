---
title: "How it works"
description: "The control plane, the engines and the tiers, and how a session moves between them."
order: 6
section: "Concepts"
---

## The parts

| Part | Where | Job |
|---|---|---|
| Control plane | `crates/periscope` | Sessions, profiles, capacity, REST, WebSocket, MCP. |
| Driver | `crates/periscope-driver` | CDP and WebDriver BiDi client. A page script, `js/walker.js`, builds the element tree. |
| Engine supervisor | `crates/periscope-engined` | PID 1 of each engine container. Starts the engine, proxies its port, serves stats. |
| UI | `ui/` | Angular app: sessions, live view, profiles, tokens, people. |

The control plane talks to an engine only through the driver. The engines are one image, `periscope-session`, started with a different `ENGINE` ([session/README.md](../../session/README.md)).

## Engines and tiers

| Engine | Protocol | Tier |
|---|---|---|
| `chromium` | CDP | full |
| `firefox` | WebDriver BiDi | full |
| `moli` | CDP | light |
| `lightpanda` | CDP | light |
| `fetch` | none | fetch |

`GET /api/engines` shows the tier, the protocol (`cdp`, `bidi` or `none`) and whether each engine is available. The `fetch` tier is built into the control plane: it downloads a page over HTTP and reads it as text, with no scripts. The tiers come from `registry.rs`. A session a person will watch or drive needs an engine that can lay out and show a page, so `fetch` has no live view.

## Choosing and moving

With `engine: auto` the control plane tries the available engines in a fixed order. For an agent the order is `moli`, `lightpanda`, `chromium`, `firefox`, `fetch`. For a session a person drives it is `chromium`, `moli`, `firefox`. The first that works and fits in memory wins. When a page needs more, it can move the session to a heavier engine. The session then reports `escalatedFrom` and the live socket sends an `escalated` event. A session with an `allow` or `deny` policy is never moved to the fetch tier; opening or escalating it there is refused.

Memory decides whether a new session fits. If it does not, periscope may close the caller's own idle sessions that have no viewer. If that is not enough, the open is refused with a "not enough memory" message.

## The engine boundary

- Each engine sits alone on its own network. Only the control plane joins all of them.
- The debugging port needs the shared `PERISCOPE_ENGINE_TOKEN`.
- Every container has a read-only root filesystem, all capabilities dropped and `no-new-privileges`.
- A page cannot reach the debugging port. Requests that carry an `Origin` header are refused, and so are host names the port does not answer to.

## The exit proxy

Inside each engine container, `periscope-engined` runs a forward proxy on `127.0.0.1:9225`. Every TCP connection the engine makes goes through it. It resolves the host itself, refuses any non-public address, and connects only to the address it checked. UDP does not pass an HTTP proxy, so each engine is told not to use WebRTC or QUIC. See [Safety rules](safety.md).

## Where data lives

Under `PERISCOPE_DATA_DIR`: encrypted profiles (`*.age` files), per-person tokens (stored as SHA-256 only), action logs and the cost book. Directories are mode 0700 and files 0600.
