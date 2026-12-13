# Decision: two products on one core

Date: 2026-12-13. Status: accepted (owner's direction, design calls by the building session).

## What was asked

The owner, 2026-12-13 about 22:38Z: "we need to have 2 products. first is thing for testing, basically replacement of playwright or whatever it named" and "then browser itself with all ideas i described prev". On the browser: "it's on my mac or at least mirroring on mac or smth like that. or i just can connect to a hub and do all things via internet while box is loaded with tasks", "i wanna it to be nice. I liked Zen, that is my current browser", "it should be App on mac, design should be done by opus".

## Decision

Periscope becomes two products that share one core, in this repo.

| | Periscope Test | Periscope Browser |
|---|---|---|
| For | code: a test suite, a CI job | a person, with agents beside them |
| Shape | a runner binary and a library (Rust), with a TypeScript binding that runs existing `@playwright/test` specs | a Mac app (Swift shell, Rust core) and the hub it connects to |
| Holds state | none between runs | profiles, history, bookmarks, passwords |
| Safety model | the test author is trusted; the page is theirs | the page is untrusted, the agent is limited, the person decides |
| Ships as | one binary, one npm package | one `.app`, one hub image |

Shared, and built once:

- `periscope-driver`: the protocol layer (CDP, WebDriver BiDi), the page walker, refs, waiting.
- Engine launch and supervision, lifted out of `periscope-engined` into a library both products link.
- The session seam (`ContextHost`, `PageDriver`): one page behind one interface, whatever runs it.

Not shared: the safety layer (`read_checked`, `acting_page`, redaction, hand-off) belongs to the browser and the hub only. The test tool links none of it, so a test never pays for a check it has no use for and the browser's rules are never loosened to make a test pass.

## Why split

- The two have opposite defaults. A test wants raw access to its own page (script evaluation, network rewriting, storage). The browser refuses most of that to an agent on purpose. One product with both sets of defaults means a flag that turns safety off.
- They are bought and judged differently. The test tool is judged by a number (suite time, flake rate against Playwright on the same box). The browser is judged by whether the owner uses it all day.
- The test tool is the cheapest proof of the driver. Every engine bug it finds is one the browser does not ship.
- The browser is tested by the test tool: the Mac app's own checks run on Periscope Test where a page is involved.

## Why one core and one repo

Two consumers of the driver now exist, which is the owner's bar for abstracting. A fix to waiting or to a ref lands once. A second repo would add a release step between a driver fix and both products for no gain while one session builds both.

## Considered and dropped

- One product with a "test mode". Dropped: the flag that disables the safety layer is the flag an attacker wants.
- The test tool as a thin wrapper that drives the hub over MCP. Dropped: MCP is shaped for an agent (snapshots, refs, redaction), costs a network hop per action, and would put a server between a CI job and its browser.
- Speaking Playwright's own server protocol so the stock client connects. Dropped: the protocol is private to each Playwright version; every upgrade would break it.
- Forking a browser (as Zen forks Firefox). Dropped: a fork is a standing merge job against a moving engine, and the engine is not what makes this browser different.

## Consequences

- New crates: `periscope-engines` (launch and supervise, from `periscope-engined`), `periscope-test` (library and runner), `periscope-core` (what the Mac app and the hub share above the driver: tabs, history, bookmarks, profiles, sync). A new directory `mac/` holds the Swift shell; `ts/` holds the TypeScript binding.
- The control plane (`crates/periscope`) is the hub. The Mac app runs the same code in-process for its local sessions, so MCP, policy, audit and hand-off behave the same on the Mac and on the box.
- The spec is `docs/specs/2026-12-13-two-products.md`.
